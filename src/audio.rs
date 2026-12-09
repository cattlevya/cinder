use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const WA_SAMPLE_RATE: u32 = 16_000;
pub const WA_FRAME_SAMPLES: usize = 960;
pub const NOTIF_SAMPLE_RATE: u32 = 44_100;
const MIC_QUEUE_CAP: usize = 4;

fn push_latest_mic_frame(
    mic_tx: &async_channel::Sender<Vec<i16>>,
    mic_rx_drop: &async_channel::Receiver<Vec<i16>>,
    frame: Vec<i16>,
) -> bool {
    match mic_tx.try_send(frame) {
        Ok(()) => true,
        Err(async_channel::TrySendError::Full(frame)) => {
            let _ = mic_rx_drop.try_recv();
            !matches!(
                mic_tx.try_send(frame),
                Err(async_channel::TrySendError::Closed(_))
            )
        }
        Err(async_channel::TrySendError::Closed(_)) => false,
    }
}

/// Computes a perceptually curved RMS loudness in `0.0..=1.0` from 16-bit PCM samples.
pub fn compute_pcm_rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&s| {
            let n = f64::from(s) / 32768.0;
            n * n
        })
        .sum();
    let rms = (sum_sq / samples.len() as f64).sqrt() as f32;
    // Slight speech boost so normal talking animates vividly without clipping on loud peaks.
    (rms * 3.4).sqrt().clamp(0.0, 1.0)
}

pub fn store_atomic_f32(slot: &AtomicU32, val: f32) {
    slot.store(val.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
}

pub fn read_atomic_f32(slot: &AtomicU32) -> f32 {
    let v = f32::from_bits(slot.load(Ordering::Relaxed));
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn smooth_level(slot: &AtomicU32, target: f32) {
    let prev = read_atomic_f32(slot);
    let next = if target > prev {
        prev * 0.35 + target * 0.65
    } else {
        prev * 0.68 + target * 0.32
    };
    store_atomic_f32(slot, next);
}

pub struct CallAudioBridge {
    mic_rx: async_channel::Receiver<Vec<i16>>,
    speaker_tx: async_channel::Sender<Vec<i16>>,
    pub mic_level: Arc<AtomicU32>,
    pub remote_level: Arc<AtomicU32>,
    muted: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    pub has_mic: bool,
    pub has_speaker: bool,
    in_thread: Option<JoinHandle<()>>,
    out_thread: Option<JoinHandle<()>>,
}

impl CallAudioBridge {
    /// Starts live 16 kHz mono PCM capture and playout threads. Falls back cleanly to silent
    /// timing/draining if the host has no microphone or speaker available.
    pub fn start() -> Self {
        let (mic_tx, mic_rx) = async_channel::bounded::<Vec<i16>>(MIC_QUEUE_CAP);
        let (speaker_tx, speaker_rx) = async_channel::bounded::<Vec<i16>>(32);
        let mic_level = Arc::new(AtomicU32::new(0.0_f32.to_bits()));
        let remote_level = Arc::new(AtomicU32::new(0.0_f32.to_bits()));
        let muted = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let (has_mic, in_thread) = spawn_capture_worker(
            mic_tx,
            mic_rx.clone(),
            Arc::clone(&mic_level),
            Arc::clone(&muted),
            Arc::clone(&stop),
        );
        let (has_speaker, out_thread) =
            spawn_playout_worker(speaker_rx, Arc::clone(&remote_level), Arc::clone(&stop));

        Self {
            mic_rx,
            speaker_tx,
            mic_level,
            remote_level,
            muted,
            stop,
            has_mic,
            has_speaker,
            in_thread: Some(in_thread),
            out_thread: Some(out_thread),
        }
    }

    /// Headless non-device bridge for tests.
    #[cfg(test)]
    pub fn dummy_for_test() -> Self {
        let (mic_tx, mic_rx) = async_channel::bounded::<Vec<i16>>(MIC_QUEUE_CAP);
        let (speaker_tx, speaker_rx) = async_channel::bounded::<Vec<i16>>(16);
        let mic_level = Arc::new(AtomicU32::new(0.0_f32.to_bits()));
        let remote_level = Arc::new(AtomicU32::new(0.0_f32.to_bits()));
        let muted = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let in_t = spawn_silent_capture(
            mic_tx,
            mic_rx.clone(),
            Arc::clone(&mic_level),
            Arc::clone(&muted),
            Arc::clone(&stop),
        );
        let out_t = spawn_silent_playout(speaker_rx, Arc::clone(&remote_level), Arc::clone(&stop));

        Self {
            mic_rx,
            speaker_tx,
            mic_level,
            remote_level,
            muted,
            stop,
            has_mic: false,
            has_speaker: false,
            in_thread: Some(in_t),
            out_thread: Some(out_t),
        }
    }

    pub fn mic_source(&self) -> async_channel::Receiver<Vec<i16>> {
        self.mic_rx.clone()
    }

    pub fn speaker_sink(&self) -> async_channel::Sender<Vec<i16>> {
        self.speaker_tx.clone()
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
        if muted {
            store_atomic_f32(&self.mic_level, 0.0);
        }
    }
}

impl Drop for CallAudioBridge {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.mic_rx.close();
        self.speaker_tx.close();
        if let Some(h) = self.in_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.out_thread.take() {
            let _ = h.join();
        }
    }
}

fn spawn_silent_capture(
    mic_tx: async_channel::Sender<Vec<i16>>,
    mic_rx_drop: async_channel::Receiver<Vec<i16>>,
    mic_level: Arc<AtomicU32>,
    muted: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    std::thread::Builder::new()
        .name("wa-audio-silent-in".to_string())
        .spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let _ = muted.load(Ordering::Relaxed);
                store_atomic_f32(&mic_level, 0.0);
                if !push_latest_mic_frame(
                    &mic_tx,
                    &mic_rx_drop,
                    vec![0i16; WA_FRAME_SAMPLES],
                ) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(60));
            }
        })
        .expect("spawn silent capture thread")
}

fn spawn_silent_playout(
    speaker_rx: async_channel::Receiver<Vec<i16>>,
    remote_level: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    std::thread::Builder::new()
        .name("wa-audio-silent-out".to_string())
        .spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match speaker_rx.recv_blocking() {
                    Ok(frame) => {
                        let rms = compute_pcm_rms(&frame);
                        smooth_level(&remote_level, rms);
                    }
                    Err(_) => break,
                }
            }
            store_atomic_f32(&remote_level, 0.0);
        })
        .expect("spawn silent playout thread")
}

#[cfg(not(windows))]
fn spawn_capture_worker(
    mic_tx: async_channel::Sender<Vec<i16>>,
    mic_rx_drop: async_channel::Receiver<Vec<i16>>,
    mic_level: Arc<AtomicU32>,
    muted: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) -> (bool, JoinHandle<()>) {
    (
        false,
        spawn_silent_capture(mic_tx, mic_rx_drop, mic_level, muted, stop),
    )
}

#[cfg(not(windows))]
fn spawn_playout_worker(
    speaker_rx: async_channel::Receiver<Vec<i16>>,
    remote_level: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
) -> (bool, JoinHandle<()>) {
    (false, spawn_silent_playout(speaker_rx, remote_level, stop))
}

fn compute_waveform_64(samples: &[i16]) -> Vec<u8> {
    if samples.is_empty() {
        return vec![0; 64];
    }
    let len = samples.len();
    (0..64)
        .map(|i| {
            let start = i * len / 64;
            let end = ((i + 1) * len / 64).max(start + 1).min(len);
            let peak = samples[start..end]
                .iter()
                .map(|&s| s.unsigned_abs() as f32 / 32768.0)
                .fold(0.0_f32, f32::max);
            (peak.sqrt() * 100.0).round().clamp(2.0, 100.0) as u8
        })
        .collect()
}

fn ogg_crc32(data: &[u8]) -> u32 {
    const POLY: u32 = 0x04C1_1DB7;
    let mut crc: u32 = 0;
    for &byte in data {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            if (crc & 0x8000_0000) != 0 {
                crc = (crc << 1) ^ POLY;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

fn write_ogg_page(
    out: &mut Vec<u8>,
    header_type: u8,
    granule_pos: u64,
    serial: u32,
    page_seq: u32,
    packets: &[&[u8]],
) {
    let mut lacing = Vec::new();
    let mut body_len = 0usize;
    for pkt in packets {
        body_len += pkt.len();
        let mut rem = pkt.len();
        while rem >= 255 {
            lacing.push(255u8);
            rem -= 255;
        }
        lacing.push(rem as u8);
    }
    let page_start = out.len();
    out.reserve(27 + lacing.len() + body_len);
    out.extend_from_slice(b"OggS");
    out.push(0); // stream structure version
    out.push(header_type);
    out.extend_from_slice(&granule_pos.to_le_bytes());
    out.extend_from_slice(&serial.to_le_bytes());
    out.extend_from_slice(&page_seq.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // CRC placeholder
    out.push(lacing.len() as u8);
    out.extend_from_slice(&lacing);
    for pkt in packets {
        out.extend_from_slice(pkt);
    }
    let crc = ogg_crc32(&out[page_start..]);
    out[page_start + 22..page_start + 26].copy_from_slice(&crc.to_le_bytes());
}

/// Encodes 16 kHz mono 16-bit PCM samples into an RFC 7845 Ogg Opus stream plus WhatsApp's
/// duration in seconds and 64-byte waveform array (`0..=100`).
pub fn encode_pcm16k_to_ogg_opus(samples: &[i16]) -> Result<(Vec<u8>, u32, Vec<u8>), String> {
    const FRAME_SAMPLES: usize = 320; // 20 ms at 16 kHz
    const GRANULE_PER_20MS: u64 = 960; // 48 kHz Ogg Opus clock

    if samples.len() < FRAME_SAMPLES {
        return Err("Recording is too short".to_string());
    }
    let mut enc = opus::Encoder::new(WA_SAMPLE_RATE, opus::Channels::Mono, opus::Application::Voip)
        .map_err(|e| format!("Opus encoder init failed: {e}"))?;
    let lookahead_16k = enc.get_lookahead().unwrap_or(104).max(0) as u64;
    let pre_skip_48k = (lookahead_16k * 3).min(u64::from(u16::MAX)) as u16;

    let duration_secs = ((samples.len() as f64) / f64::from(WA_SAMPLE_RATE))
        .ceil()
        .max(1.0) as u32;
    let waveform = compute_waveform_64(samples);

    let serial = (samples.len() as u32) ^ 0x4349_4E44;
    let mut out = Vec::with_capacity(samples.len() / 4 + 256);

    // Page 0: OpusHead (RFC 7845)
    let mut head = Vec::with_capacity(19);
    head.extend_from_slice(b"OpusHead");
    head.push(1); // version
    head.push(1); // channel count (mono)
    head.extend_from_slice(&pre_skip_48k.to_le_bytes());
    head.extend_from_slice(&WA_SAMPLE_RATE.to_le_bytes()); // original sample rate 16 kHz
    head.extend_from_slice(&0i16.to_le_bytes()); // output gain
    head.push(0); // channel mapping family
    write_ogg_page(&mut out, 0x02, 0, serial, 0, &[&head]);

    // Page 1: OpusTags
    let vendor = b"cinder";
    let mut tags = Vec::with_capacity(16 + vendor.len());
    tags.extend_from_slice(b"OpusTags");
    tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    tags.extend_from_slice(vendor);
    tags.extend_from_slice(&0u32.to_le_bytes()); // comment count
    write_ogg_page(&mut out, 0x00, 0, serial, 1, &[&tags]);

    let mut packets: Vec<Vec<u8>> = Vec::new();
    let mut enc_buf = [0u8; 4000];
    let mut idx = 0usize;
    while idx < samples.len() {
        let end = (idx + FRAME_SAMPLES).min(samples.len());
        let mut frame = [0i16; FRAME_SAMPLES];
        frame[..(end - idx)].copy_from_slice(&samples[idx..end]);
        let n = enc
            .encode(&frame, &mut enc_buf)
            .map_err(|e| format!("Opus encode failed: {e}"))?;
        packets.push(enc_buf[..n].to_vec());
        idx += FRAME_SAMPLES;
    }

    let total_pkts = packets.len();
    let mut page_seq = 2u32;
    let mut granule = u64::from(pre_skip_48k);
    for (chunk_idx, chunk) in packets.chunks(25).enumerate() {
        let is_last = (chunk_idx + 1) * 25 >= total_pkts;
        granule += (chunk.len() as u64) * GRANULE_PER_20MS;
        let refs: Vec<&[u8]> = chunk.iter().map(Vec::as_slice).collect();
        let hdr_type = if is_last { 0x04 } else { 0x00 };
        write_ogg_page(&mut out, hdr_type, granule, serial, page_seq, &refs);
        page_seq += 1;
    }

    Ok((out, duration_secs, waveform))
}

/// Decodes an Ogg Opus buffer produced by WhatsApp Voice Notes into 16 kHz mono 16-bit PCM.
#[cfg(test)]
pub fn decode_ogg_opus_to_pcm16k(ogg_bytes: &[u8]) -> Result<(Vec<i16>, f64), String> {
    let never_stop = AtomicBool::new(false);
    decode_ogg_opus_to_pcm16k_cancelable(ogg_bytes, &never_stop)
}

pub(crate) fn decode_ogg_opus_to_pcm16k_cancelable(
    ogg_bytes: &[u8],
    stop: &AtomicBool,
) -> Result<(Vec<i16>, f64), String> {
    if stop.load(Ordering::Relaxed) {
        return Err("Stopped".to_string());
    }
    let mut dec = opus::Decoder::new(WA_SAMPLE_RATE, opus::Channels::Mono)
        .map_err(|e| format!("Opus decoder init failed: {e}"))?;
    let mut packets: Vec<Vec<u8>> = Vec::new();
    let mut pos = 0usize;
    let mut carry: Vec<u8> = Vec::new();
    while pos + 27 <= ogg_bytes.len() {
        if &ogg_bytes[pos..pos + 4] != b"OggS" {
            break;
        }
        let nseg = ogg_bytes[pos + 26] as usize;
        if pos + 27 + nseg > ogg_bytes.len() {
            break;
        }
        let seg_table = &ogg_bytes[pos + 27..pos + 27 + nseg];
        let body_size: usize = seg_table.iter().map(|&b| usize::from(b)).sum();
        let body_start = pos + 27 + nseg;
        if body_start + body_size > ogg_bytes.len() {
            break;
        }
        let mut off = body_start;
        for &lacing in seg_table {
            let l = usize::from(lacing);
            carry.extend_from_slice(&ogg_bytes[off..off + l]);
            off += l;
            if lacing < 255 {
                packets.push(std::mem::take(&mut carry));
            }
        }
        pos = body_start + body_size;
    }

    let mut pcm = Vec::new();
    let mut frame_buf = vec![0i16; 1920];
    for (idx, pkt) in packets.into_iter().enumerate() {
        if idx & 31 == 0 && stop.load(Ordering::Relaxed) {
            return Err("Stopped".to_string());
        }
        if pkt.starts_with(b"OpusHead") || pkt.starts_with(b"OpusTags") || pkt.is_empty() {
            continue;
        }
        if let Ok(decoded_len) = dec.decode(&pkt, &mut frame_buf, false) {
            pcm.extend_from_slice(&frame_buf[..decoded_len]);
        }
    }
    if pcm.is_empty() {
        return Err("No playable Opus audio frames found".to_string());
    }
    let dur_secs = pcm.len() as f64 / f64::from(WA_SAMPLE_RATE);
    Ok((pcm, dur_secs))
}

pub struct VoiceNoteRecorder {
    samples: Arc<Mutex<Vec<i16>>>,
    bars: Arc<Mutex<Vec<f32>>>,
    level: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    started_at: Instant,
    paused_total: Duration,
    paused_since: Option<Instant>,
    worker: Option<JoinHandle<()>>,
}

impl VoiceNoteRecorder {
    pub fn start() -> Result<Self, String> {
        let samples = Arc::new(Mutex::new(Vec::with_capacity(WA_SAMPLE_RATE as usize * 15)));
        let bars = Arc::new(Mutex::new(Vec::with_capacity(180)));
        let level = Arc::new(AtomicU32::new(0.0_f32.to_bits()));
        let stop = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let worker = spawn_voice_note_capture(
            Arc::clone(&samples),
            Arc::clone(&bars),
            Arc::clone(&level),
            Arc::clone(&stop),
            Arc::clone(&paused),
        )?;
        Ok(Self {
            samples,
            bars,
            level,
            stop,
            paused,
            started_at: Instant::now(),
            paused_total: Duration::ZERO,
            paused_since: None,
            worker: Some(worker),
        })
    }

    #[cfg(test)]
    pub fn dummy_for_test(initial_bars: Vec<f32>) -> Self {
        let stop = Arc::new(AtomicBool::new(true));
        Self {
            samples: Arc::new(Mutex::new(vec![0; WA_SAMPLE_RATE as usize])),
            bars: Arc::new(Mutex::new(initial_bars)),
            level: Arc::new(AtomicU32::new(0.25_f32.to_bits())),
            stop,
            paused: Arc::new(AtomicBool::new(false)),
            started_at: Instant::now() - Duration::from_secs(3),
            paused_total: Duration::ZERO,
            paused_since: None,
            worker: None,
        }
    }

    pub fn elapsed_secs(&self) -> f32 {
        let cur_pause = self
            .paused_since
            .map(|t| t.elapsed())
            .unwrap_or(Duration::ZERO);
        self.started_at
            .elapsed()
            .saturating_sub(self.paused_total + cur_pause)
            .as_secs_f32()
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn toggle_pause(&mut self) {
        if self.is_paused() {
            if let Some(since) = self.paused_since.take() {
                self.paused_total += since.elapsed();
            }
            self.paused.store(false, Ordering::SeqCst);
        } else {
            self.paused_since = Some(Instant::now());
            self.paused.store(true, Ordering::SeqCst);
            store_atomic_f32(&self.level, 0.0);
        }
    }

    pub fn live_level(&self) -> f32 {
        read_atomic_f32(&self.level)
    }

    pub fn recent_bars(&self) -> Vec<f32> {
        self.bars
            .lock()
            .map(|b| b.clone())
            .unwrap_or_default()
    }

    pub fn cancel(mut self) {
        self.stop_worker();
    }

    pub fn finish_ogg_opus(mut self) -> Result<(Vec<u8>, u32, Vec<u8>), String> {
        self.stop_worker();
        let pcm = self
            .samples
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        encode_pcm16k_to_ogg_opus(&pcm)
    }

    fn stop_worker(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

impl Drop for VoiceNoteRecorder {
    fn drop(&mut self) {
        self.stop_worker();
    }
}

#[derive(Debug, Clone)]
pub struct AudioPlayerSnapshot {
    pub position_secs: f64,
    pub duration_secs: f64,
    pub is_playing: bool,
    pub is_ended: bool,
    pub speed: f32,
    pub waveform: Option<Vec<u8>>,
    pub error: Option<String>,
}

impl Default for AudioPlayerSnapshot {
    fn default() -> Self {
        Self {
            position_secs: 0.0,
            duration_secs: 0.0,
            is_playing: false,
            is_ended: false,
            speed: 1.0,
            waveform: None,
            error: None,
        }
    }
}

pub fn synthetic_voice_waveform(seed: &str, bar_count: usize) -> Vec<f32> {
    if bar_count == 0 {
        return Vec::new();
    }
    let mut h: u64 = 0x9E37_79B9_7F4A_7C15;
    for b in seed.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h ^= h >> 27;
    }
    (0..bar_count)
        .map(|i| {
            let x = h.wrapping_add((i as u64).wrapping_mul(0x94D0_49BB_1331_11EB));
            let z = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            let unit = ((z >> 32) as u32) as f32 / (u32::MAX as f32);
            let phrase = ((i as f32 * 0.42 + (h & 7) as f32).sin() * 0.5 + 0.5).powf(0.8);
            (0.16 + 0.84 * (0.55 * unit + 0.45 * phrase)).clamp(0.16, 1.0)
        })
        .collect()
}

pub fn resample_waveform_bars(raw: &[u8], bar_count: usize) -> Vec<f32> {
    if bar_count == 0 {
        return Vec::new();
    }
    if raw.is_empty() {
        return vec![0.32; bar_count];
    }
    (0..bar_count)
        .map(|i| {
            let start = (i * raw.len()) / bar_count;
            let end = (((i + 1) * raw.len()) / bar_count)
                .max(start + 1)
                .min(raw.len());
            let peak = raw[start..end].iter().copied().max().unwrap_or(0);
            (0.15 + (peak.min(100) as f32 / 100.0) * 0.85).clamp(0.15, 1.0)
        })
        .collect()
}

enum InlineAudioBackend {
    OggOpus {
        state: Arc<Mutex<AudioPlayerSnapshot>>,
        stop: Arc<AtomicBool>,
        paused: Arc<AtomicBool>,
        seek_req: Arc<Mutex<Option<f64>>>,
        speed_bits: Arc<AtomicU32>,
        worker: Option<JoinHandle<()>>,
    },
    MediaFoundation(crate::video::VideoPlayerHandle),
}

pub struct InlineAudioPlayer {
    backend: InlineAudioBackend,
}

impl InlineAudioPlayer {
    pub fn open_with_speed(
        path: std::path::PathBuf,
        initial_speed: f32,
        ctx: egui::Context,
    ) -> Self {
        let clamped_speed = initial_speed.clamp(0.5, 2.5);
        let is_ogg = std::fs::File::open(&path)
            .ok()
            .and_then(|mut f| {
                use std::io::Read;
                let mut hdr = [0u8; 4];
                f.read_exact(&mut hdr).ok().map(|()| &hdr == b"OggS")
            })
            .unwrap_or_else(|| {
                path.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("ogg") || e.eq_ignore_ascii_case("opus"))
            });
        if is_ogg {
            let state = Arc::new(Mutex::new(AudioPlayerSnapshot {
                is_playing: true,
                speed: clamped_speed,
                ..Default::default()
            }));
            let stop = Arc::new(AtomicBool::new(false));
            let paused = Arc::new(AtomicBool::new(false));
            let seek_req = Arc::new(Mutex::new(None));
            let speed_bits = Arc::new(AtomicU32::new(clamped_speed.to_bits()));
            let p_clone = path.clone();
            let s_clone = Arc::clone(&state);
            let stop_c = Arc::clone(&stop);
            let pause_c = Arc::clone(&paused);
            let seek_c = Arc::clone(&seek_req);
            let speed_c = Arc::clone(&speed_bits);
            let worker = std::thread::Builder::new()
                .name("wa-ogg-play".to_string())
                .spawn(move || {
                    play_ogg_file_worker(&p_clone, s_clone, stop_c, pause_c, seek_c, speed_c, ctx);
                })
                .ok();
            Self {
                backend: InlineAudioBackend::OggOpus {
                    state,
                    stop,
                    paused,
                    seek_req,
                    speed_bits,
                    worker,
                },
            }
        } else {
            Self {
                backend: InlineAudioBackend::MediaFoundation(crate::video::VideoPlayerHandle::open(
                    path, true, false, false, ctx,
                )),
            }
        }
    }

    pub fn snapshot(&self) -> AudioPlayerSnapshot {
        match &self.backend {
            InlineAudioBackend::OggOpus { state, .. } => state
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default(),
            InlineAudioBackend::MediaFoundation(v) => {
                let s = v.snapshot();
                AudioPlayerSnapshot {
                    position_secs: s.position_secs,
                    duration_secs: s.duration_secs,
                    is_playing: s.is_playing,
                    is_ended: s.is_ended,
                    speed: 1.0,
                    waveform: None,
                    error: s.error,
                }
            }
        }
    }

    pub fn toggle_play(&self) {
        match &self.backend {
            InlineAudioBackend::OggOpus { state, paused, .. } => {
                let next_paused = !paused.load(Ordering::Relaxed);
                paused.store(next_paused, Ordering::SeqCst);
                if let Ok(mut st) = state.lock() {
                    st.is_playing = !next_paused;
                }
            }
            InlineAudioBackend::MediaFoundation(v) => v.toggle_play(),
        }
    }

    pub fn seek(&self, target_secs: f64) {
        let clamped = target_secs.max(0.0);
        match &self.backend {
            InlineAudioBackend::OggOpus {
                state,
                seek_req,
                ..
            } => {
                if let Ok(mut req) = seek_req.lock() {
                    *req = Some(clamped);
                }
                if let Ok(mut st) = state.lock() {
                    st.position_secs = if st.duration_secs > 0.0 {
                        clamped.min(st.duration_secs)
                    } else {
                        clamped
                    };
                    st.is_ended = false;
                }
            }
            InlineAudioBackend::MediaFoundation(v) => v.seek(clamped),
        }
    }

    pub fn supports_speed(&self) -> bool {
        matches!(self.backend, InlineAudioBackend::OggOpus { .. })
    }

    pub fn set_speed(&self, speed: f32) {
        let clamped = speed.clamp(0.5, 2.5);
        if let InlineAudioBackend::OggOpus {
            state, speed_bits, ..
        } = &self.backend
        {
            speed_bits.store(clamped.to_bits(), Ordering::Relaxed);
            if let Ok(mut st) = state.lock() {
                st.speed = clamped;
            }
        }
    }
}

impl Drop for InlineAudioPlayer {
    fn drop(&mut self) {
        if let InlineAudioBackend::OggOpus { stop, worker, .. } = &mut self.backend {
            stop.store(true, Ordering::SeqCst);
            if let Some(h) = worker.take() {
                let _ = h.join();
            }
        }
    }
}

#[cfg(not(windows))]
fn spawn_voice_note_capture(
    _samples: Arc<Mutex<Vec<i16>>>,
    _bars: Arc<Mutex<Vec<f32>>>,
    _level: Arc<AtomicU32>,
    _stop: Arc<AtomicBool>,
    _paused: Arc<AtomicBool>,
) -> Result<JoinHandle<()>, String> {
    Err("Voice note recording via microphone is only supported on Windows.".to_string())
}

#[cfg(not(windows))]
fn play_ogg_file_worker(
    _path: &std::path::Path,
    state: Arc<Mutex<AudioPlayerSnapshot>>,
    _stop: Arc<AtomicBool>,
    _paused: Arc<AtomicBool>,
    _seek_req: Arc<Mutex<Option<f64>>>,
    _speed_bits: Arc<AtomicU32>,
    ctx: egui::Context,
) {
    if let Ok(mut st) = state.lock() {
        st.is_playing = false;
        st.error = Some("Audio playback unsupported on this platform".to_string());
    }
    ctx.request_repaint();
}

#[cfg(windows)]
mod winmm {
    use super::*;
    use std::ptr::{null, null_mut};

    const WAVE_FORMAT_PCM: u16 = 1;
    const WAVE_MAPPER: u32 = 0xFFFF_FFFF;
    const CALLBACK_EVENT: u32 = 0x0005_0000;
    const WHDR_DONE: u32 = 0x0000_0001;
    const WHDR_PREPARED: u32 = 0x0000_0002;
    const MMSYSERR_NOERROR: u32 = 0;
    const WAIT_OBJECT_0: u32 = 0;

    #[repr(C, packed(1))]
    #[derive(Clone, Copy)]
    pub struct WaveFormatEx {
        w_format_tag: u16,
        n_channels: u16,
        n_samples_per_sec: u32,
        n_avg_bytes_per_sec: u32,
        n_block_align: u16,
        w_bits_per_sample: u16,
        cb_size: u16,
    }

    impl WaveFormatEx {
        fn wa_pcm() -> Self {
            Self::mono_pcm(WA_SAMPLE_RATE)
        }

        fn mono_pcm(sample_rate: u32) -> Self {
            Self {
                w_format_tag: WAVE_FORMAT_PCM,
                n_channels: 1,
                n_samples_per_sec: sample_rate,
                n_avg_bytes_per_sec: sample_rate * 2,
                n_block_align: 2,
                w_bits_per_sample: 16,
                cb_size: 0,
            }
        }
    }

    #[repr(C)]
    pub struct WaveHdr {
        lp_data: *mut u8,
        dw_buffer_length: u32,
        dw_bytes_recorded: u32,
        dw_user: usize,
        dw_flags: u32,
        dw_loops: u32,
        lp_next: *mut WaveHdr,
        reserved: usize,
    }

    #[link(name = "winmm")]
    unsafe extern "system" {
        fn waveInGetNumDevs() -> u32;
        fn waveOutGetNumDevs() -> u32;
        fn waveInOpen(
            phwi: *mut isize,
            u_device_id: u32,
            pwfx: *const WaveFormatEx,
            dw_callback: usize,
            dw_instance: usize,
            fdw_open: u32,
        ) -> u32;
        fn waveInPrepareHeader(hwi: isize, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveInUnprepareHeader(hwi: isize, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveInAddBuffer(hwi: isize, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveInStart(hwi: isize) -> u32;
        fn waveInReset(hwi: isize) -> u32;
        fn waveInClose(hwi: isize) -> u32;

        fn waveOutOpen(
            phwo: *mut isize,
            u_device_id: u32,
            pwfx: *const WaveFormatEx,
            dw_callback: usize,
            dw_instance: usize,
            fdw_open: u32,
        ) -> u32;
        fn waveOutPrepareHeader(hwo: isize, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveOutUnprepareHeader(hwo: isize, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveOutWrite(hwo: isize, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveOutPause(hwo: isize) -> u32;
        fn waveOutRestart(hwo: isize) -> u32;
        fn waveOutReset(hwo: isize) -> u32;
        fn waveOutClose(hwo: isize) -> u32;
        fn mciSendStringW(
            lpstr_command: *const u16,
            lpstr_return_string: *mut u16,
            u_return_length: u32,
            hwnd_callback: isize,
        ) -> u32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateEventW(
            lp_event_attributes: *mut core::ffi::c_void,
            b_manual_reset: i32,
            b_initial_state: i32,
            lp_name: *const u16,
        ) -> isize;
        fn WaitForSingleObject(h_handle: isize, dw_milliseconds: u32) -> u32;
        fn CloseHandle(h_object: isize) -> i32;
    }

    unsafe fn read_hdr_flags(hdr: *const WaveHdr) -> u32 {
        unsafe { std::ptr::read_volatile(std::ptr::addr_of!((*hdr).dw_flags)) }
    }

    unsafe fn read_hdr_bytes_recorded(hdr: *const WaveHdr) -> u32 {
        unsafe { std::ptr::read_volatile(std::ptr::addr_of!((*hdr).dw_bytes_recorded)) }
    }

    struct WaveSlot {
        hdr: *mut WaveHdr,
        buf: Vec<i16>,
    }

    impl Drop for WaveSlot {
        fn drop(&mut self) {
            if !self.hdr.is_null() {
                unsafe {
                    drop(Box::from_raw(self.hdr));
                }
                self.hdr = null_mut();
            }
        }
    }

    impl WaveSlot {
        fn new(samples: usize) -> Self {
            let mut buf = vec![0i16; samples];
            let byte_len = (samples * 2) as u32;
            let hdr = Box::into_raw(Box::new(WaveHdr {
                lp_data: buf.as_mut_ptr().cast::<u8>(),
                dw_buffer_length: byte_len,
                dw_bytes_recorded: 0,
                dw_user: 0,
                dw_flags: 0,
                dw_loops: 0,
                lp_next: null_mut(),
                reserved: 0,
            }));
            Self { hdr, buf }
        }

        fn hdr_ptr(&self) -> *mut WaveHdr {
            self.hdr
        }

        fn reset_ptrs(&mut self) {
            unsafe {
                let hdr = &mut *self.hdr;
                hdr.lp_data = self.buf.as_mut_ptr().cast::<u8>();
                hdr.dw_buffer_length = (self.buf.len() * 2) as u32;
                hdr.dw_bytes_recorded = 0;
                hdr.dw_flags = 0;
            }
        }

        fn set_buffer_length(&mut self, len: u32) {
            unsafe {
                (*self.hdr).dw_buffer_length = len;
            }
        }

        fn clear_done(&mut self) {
            unsafe {
                let hdr = &mut *self.hdr;
                hdr.dw_flags &= !WHDR_DONE;
                hdr.dw_bytes_recorded = 0;
            }
        }
    }

    pub fn spawn_capture_worker(
        mic_tx: async_channel::Sender<Vec<i16>>,
        mic_rx_drop: async_channel::Receiver<Vec<i16>>,
        mic_level: Arc<AtomicU32>,
        muted: Arc<AtomicBool>,
        stop: Arc<AtomicBool>,
    ) -> (bool, JoinHandle<()>) {
        if unsafe { waveInGetNumDevs() } == 0 {
            tracing::warn!("winmm waveInGetNumDevs returned 0; falling back to silent capture");
            return (
                false,
                spawn_silent_capture(mic_tx, mic_rx_drop, mic_level, muted, stop),
            );
        }

        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();
        let handle = std::thread::Builder::new()
            .name("wa-audio-winmm-in".to_string())
            .spawn(move || {
                let fmt = WaveFormatEx::wa_pcm();
                let ev = unsafe { CreateEventW(null_mut(), 0, 0, null()) };
                let mut hwi: isize = 0;
                let res = unsafe {
                    waveInOpen(
                        &mut hwi,
                        WAVE_MAPPER,
                        &fmt,
                        ev as usize,
                        0,
                        if ev != 0 { CALLBACK_EVENT } else { 0 },
                    )
                };
                if res != MMSYSERR_NOERROR || hwi == 0 {
                    tracing::warn!("winmm waveInOpen failed with MMRESULT={res}");
                    if ev != 0 {
                        unsafe {
                            let _ = CloseHandle(ev);
                        }
                    }
                    let _ = ready_tx.send(false);
                    while !stop.load(Ordering::Relaxed) {
                        store_atomic_f32(&mic_level, 0.0);
                        if !push_latest_mic_frame(
                            &mic_tx,
                            &mic_rx_drop,
                            vec![0i16; WA_FRAME_SAMPLES],
                        ) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(60));
                    }
                    return;
                }

                let mut slots: Vec<WaveSlot> =
                    (0..4).map(|_| WaveSlot::new(WA_FRAME_SAMPLES)).collect();
                let hdr_size = std::mem::size_of::<WaveHdr>() as u32;
                for (i, slot) in slots.iter_mut().enumerate() {
                    slot.reset_ptrs();
                    unsafe {
                        let prep_res = waveInPrepareHeader(hwi, slot.hdr_ptr(), hdr_size);
                        if prep_res != MMSYSERR_NOERROR {
                            tracing::warn!(
                                "winmm waveInPrepareHeader slot {i} failed: MMRESULT={prep_res}"
                            );
                        }
                        let add_res = waveInAddBuffer(hwi, slot.hdr_ptr(), hdr_size);
                        if add_res != MMSYSERR_NOERROR {
                            tracing::warn!(
                                "winmm waveInAddBuffer slot {i} failed: MMRESULT={add_res}"
                            );
                        }
                    }
                }
                let start_res = unsafe { waveInStart(hwi) };
                if start_res != MMSYSERR_NOERROR {
                    tracing::warn!("winmm waveInStart failed with MMRESULT={start_res}");
                    unsafe {
                        let _ = waveInReset(hwi);
                        for slot in &mut slots {
                            if (read_hdr_flags(slot.hdr_ptr()) & WHDR_PREPARED) != 0 {
                                let _ = waveInUnprepareHeader(hwi, slot.hdr_ptr(), hdr_size);
                            }
                        }
                        let _ = waveInClose(hwi);
                        if ev != 0 {
                            let _ = CloseHandle(ev);
                        }
                    }
                    let _ = ready_tx.send(false);
                    while !stop.load(Ordering::Relaxed) {
                        store_atomic_f32(&mic_level, 0.0);
                        if !push_latest_mic_frame(
                            &mic_tx,
                            &mic_rx_drop,
                            vec![0i16; WA_FRAME_SAMPLES],
                        ) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(60));
                    }
                    return;
                }
                let _ = ready_tx.send(true);

                while !stop.load(Ordering::Relaxed) {
                    if ev != 0 {
                        let _ = unsafe { WaitForSingleObject(ev, 70) };
                    } else {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    for slot in &mut slots {
                        let flags = unsafe { read_hdr_flags(slot.hdr_ptr()) };
                        if (flags & WHDR_DONE) != 0 {
                            let is_muted = muted.load(Ordering::Relaxed);
                            let frame = if is_muted {
                                store_atomic_f32(&mic_level, 0.0);
                                vec![0i16; WA_FRAME_SAMPLES]
                            } else {
                                let bytes_rec =
                                    unsafe { read_hdr_bytes_recorded(slot.hdr_ptr()) } as usize;
                                let rec_samples = (bytes_rec / 2).min(slot.buf.len());
                                let mut out = vec![0i16; WA_FRAME_SAMPLES];
                                out[..rec_samples].copy_from_slice(&slot.buf[..rec_samples]);
                                smooth_level(&mic_level, compute_pcm_rms(&out));
                                out
                            };
                            if !push_latest_mic_frame(&mic_tx, &mic_rx_drop, frame) {
                                stop.store(true, Ordering::Relaxed);
                                break;
                            }
                            slot.clear_done();
                            unsafe {
                                let add_res = waveInAddBuffer(hwi, slot.hdr_ptr(), hdr_size);
                                if add_res != MMSYSERR_NOERROR {
                                    let _ = waveInPrepareHeader(hwi, slot.hdr_ptr(), hdr_size);
                                    let retry_res =
                                        waveInAddBuffer(hwi, slot.hdr_ptr(), hdr_size);
                                    if retry_res != MMSYSERR_NOERROR {
                                        tracing::warn!(
                                            "winmm waveInAddBuffer requeue failed: MMRESULT={retry_res}"
                                        );
                                    }
                                }
                            }
                        }
                    }
                }

                unsafe {
                    let _ = waveInReset(hwi);
                    for slot in &mut slots {
                        if (read_hdr_flags(slot.hdr_ptr()) & WHDR_PREPARED) != 0 {
                            let _ = waveInUnprepareHeader(hwi, slot.hdr_ptr(), hdr_size);
                        }
                    }
                    let _ = waveInClose(hwi);
                    if ev != 0 {
                        let _ = CloseHandle(ev);
                    }
                }
                store_atomic_f32(&mic_level, 0.0);
            })
            .expect("spawn winmm capture thread");

        let ok = ready_rx.recv_timeout(Duration::from_secs(2)).unwrap_or(false);
        (ok, handle)
    }

    pub fn spawn_playout_worker(
        speaker_rx: async_channel::Receiver<Vec<i16>>,
        remote_level: Arc<AtomicU32>,
        stop: Arc<AtomicBool>,
    ) -> (bool, JoinHandle<()>) {
        if unsafe { waveOutGetNumDevs() } == 0 {
            tracing::warn!("winmm waveOutGetNumDevs returned 0; falling back to silent playout");
            return (false, spawn_silent_playout(speaker_rx, remote_level, stop));
        }

        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();
        let handle = std::thread::Builder::new()
            .name("wa-audio-winmm-out".to_string())
            .spawn(move || {
                let fmt = WaveFormatEx::wa_pcm();
                let ev = unsafe { CreateEventW(null_mut(), 0, 0, null()) };
                let mut hwo: isize = 0;
                let res = unsafe {
                    waveOutOpen(
                        &mut hwo,
                        WAVE_MAPPER,
                        &fmt,
                        ev as usize,
                        0,
                        if ev != 0 { CALLBACK_EVENT } else { 0 },
                    )
                };
                if res != MMSYSERR_NOERROR || hwo == 0 {
                    tracing::warn!("winmm waveOutOpen failed with MMRESULT={res}");
                    if ev != 0 {
                        unsafe {
                            let _ = CloseHandle(ev);
                        }
                    }
                    let _ = ready_tx.send(false);
                    while !stop.load(Ordering::Relaxed) {
                        match speaker_rx.recv_blocking() {
                            Ok(frame) => smooth_level(&remote_level, compute_pcm_rms(&frame)),
                            Err(_) => break,
                        }
                    }
                    store_atomic_f32(&remote_level, 0.0);
                    return;
                }

                let _ = ready_tx.send(true);
                let mut slots: Vec<WaveSlot> =
                    (0..12).map(|_| WaveSlot::new(WA_FRAME_SAMPLES * 2)).collect();
                let mut in_flight = vec![false; slots.len()];
                let hdr_size = std::mem::size_of::<WaveHdr>() as u32;

                while !stop.load(Ordering::Relaxed) {
                    let Ok(frame) = speaker_rx.recv_blocking() else {
                        break;
                    };
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    if frame.is_empty() {
                        continue;
                    }
                    smooth_level(&remote_level, compute_pcm_rms(&frame));

                    for idx in 0..slots.len() {
                        if in_flight[idx]
                            && (unsafe { read_hdr_flags(slots[idx].hdr_ptr()) } & WHDR_DONE) != 0
                        {
                            unsafe {
                                let _ = waveOutUnprepareHeader(
                                    hwo,
                                    slots[idx].hdr_ptr(),
                                    hdr_size,
                                );
                            }
                            in_flight[idx] = false;
                        }
                    }

                    let free_idx = match in_flight.iter().position(|used| !*used) {
                        Some(idx) => Some(idx),
                        None if ev != 0 => {
                            let _ = unsafe { WaitForSingleObject(ev, 45) } == WAIT_OBJECT_0;
                            for idx in 0..slots.len() {
                                if in_flight[idx]
                                    && (unsafe { read_hdr_flags(slots[idx].hdr_ptr()) } & WHDR_DONE)
                                        != 0
                                {
                                    unsafe {
                                        let _ = waveOutUnprepareHeader(
                                            hwo,
                                            slots[idx].hdr_ptr(),
                                            hdr_size,
                                        );
                                    }
                                    in_flight[idx] = false;
                                }
                            }
                            in_flight.iter().position(|used| !*used)
                        }
                        None => None,
                    };

                    if let Some(idx) = free_idx {
                        if frame.len() > slots[idx].buf.len() {
                            slots[idx].buf.resize(frame.len(), 0);
                        }
                        let copy_len = frame.len();
                        slots[idx].buf[..copy_len].copy_from_slice(&frame[..copy_len]);
                        slots[idx].reset_ptrs();
                        slots[idx].set_buffer_length((copy_len * 2) as u32);
                        unsafe {
                            let prep_res =
                                waveOutPrepareHeader(hwo, slots[idx].hdr_ptr(), hdr_size);
                            if prep_res == MMSYSERR_NOERROR {
                                let write_res =
                                    waveOutWrite(hwo, slots[idx].hdr_ptr(), hdr_size);
                                if write_res == MMSYSERR_NOERROR {
                                    in_flight[idx] = true;
                                } else {
                                    tracing::warn!(
                                        "winmm waveOutWrite failed with MMRESULT={write_res}"
                                    );
                                    let _ = waveOutUnprepareHeader(
                                        hwo,
                                        slots[idx].hdr_ptr(),
                                        hdr_size,
                                    );
                                }
                            } else {
                                tracing::warn!(
                                    "winmm waveOutPrepareHeader failed with MMRESULT={prep_res}"
                                );
                            }
                        }
                    }
                }

                unsafe {
                    let _ = waveOutReset(hwo);
                    for (idx, slot) in slots.iter_mut().enumerate() {
                        if in_flight[idx] || (read_hdr_flags(slot.hdr_ptr()) & WHDR_PREPARED) != 0 {
                            let _ = waveOutUnprepareHeader(hwo, slot.hdr_ptr(), hdr_size);
                        }
                    }
                    let _ = waveOutClose(hwo);
                    if ev != 0 {
                        let _ = CloseHandle(ev);
                    }
                }
                store_atomic_f32(&remote_level, 0.0);
            })
            .expect("spawn winmm playout thread");

        let ok = ready_rx.recv_timeout(Duration::from_secs(2)).unwrap_or(false);
        (ok, handle)
    }

    pub fn spawn_voice_note_capture(
        samples: Arc<Mutex<Vec<i16>>>,
        bars: Arc<Mutex<Vec<f32>>>,
        level: Arc<AtomicU32>,
        stop: Arc<AtomicBool>,
        paused: Arc<AtomicBool>,
    ) -> Result<JoinHandle<()>, String> {
        if unsafe { waveInGetNumDevs() } == 0 {
            return Err("No microphone detected on this PC.".to_string());
        }
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let stop_thread = Arc::clone(&stop);
        let paused_thread = Arc::clone(&paused);
        let handle = std::thread::Builder::new()
            .name("wa-ptt-rec".to_string())
            .spawn(move || {
                let fmt = WaveFormatEx::wa_pcm();
                let ev = unsafe { CreateEventW(null_mut(), 0, 0, null()) };
                let mut hwi: isize = 0;
                let res = unsafe {
                    waveInOpen(
                        &mut hwi,
                        WAVE_MAPPER,
                        &fmt,
                        ev as usize,
                        0,
                        if ev != 0 { CALLBACK_EVENT } else { 0 },
                    )
                };
                if res != MMSYSERR_NOERROR || hwi == 0 {
                    if ev != 0 {
                        unsafe {
                            let _ = CloseHandle(ev);
                        }
                    }
                    let _ = ready_tx.send(Err(format!("Microphone open failed (code {res})")));
                    return;
                }

                let mut slots: Vec<WaveSlot> =
                    (0..4).map(|_| WaveSlot::new(WA_FRAME_SAMPLES)).collect();
                let hdr_size = std::mem::size_of::<WaveHdr>() as u32;
                for slot in &mut slots {
                    slot.reset_ptrs();
                    unsafe {
                        let _ = waveInPrepareHeader(hwi, slot.hdr_ptr(), hdr_size);
                        let _ = waveInAddBuffer(hwi, slot.hdr_ptr(), hdr_size);
                    }
                }
                let start_res = unsafe { waveInStart(hwi) };
                if start_res != MMSYSERR_NOERROR {
                    unsafe {
                        let _ = waveInReset(hwi);
                        for slot in &mut slots {
                            if (read_hdr_flags(slot.hdr_ptr()) & WHDR_PREPARED) != 0 {
                                let _ = waveInUnprepareHeader(hwi, slot.hdr_ptr(), hdr_size);
                            }
                        }
                        let _ = waveInClose(hwi);
                        if ev != 0 {
                            let _ = CloseHandle(ev);
                        }
                    }
                    let _ = ready_tx.send(Err(format!("Microphone start failed (code {start_res})")));
                    return;
                }
                let _ = ready_tx.send(Ok(()));

                while !stop_thread.load(Ordering::Relaxed) {
                    if ev != 0 {
                        let _ = unsafe { WaitForSingleObject(ev, 60) };
                    } else {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    for slot in &mut slots {
                        if (unsafe { read_hdr_flags(slot.hdr_ptr()) } & WHDR_DONE) != 0 {
                            let bytes_rec =
                                unsafe { read_hdr_bytes_recorded(slot.hdr_ptr()) } as usize;
                            let count = (bytes_rec / 2).min(slot.buf.len());
                            if count > 0 {
                                let slice = &slot.buf[..count];
                                if !paused_thread.load(Ordering::Relaxed) {
                                    let rms = compute_pcm_rms(slice);
                                    smooth_level(&level, rms);
                                    if let Ok(mut guard) = samples.lock() {
                                        guard.extend_from_slice(slice);
                                    }
                                    if let Ok(mut b) = bars.lock() {
                                        b.push(rms);
                                        if b.len() > 180 {
                                            let excess = b.len() - 180;
                                            b.drain(..excess);
                                        }
                                    }
                                } else {
                                    store_atomic_f32(&level, 0.0);
                                }
                            }
                            if !stop_thread.load(Ordering::Relaxed) {
                                slot.clear_done();
                                unsafe {
                                    let _ = waveInAddBuffer(hwi, slot.hdr_ptr(), hdr_size);
                                }
                            }
                        }
                    }
                }

                unsafe {
                    let _ = waveInReset(hwi);
                    for slot in &mut slots {
                        if (read_hdr_flags(slot.hdr_ptr()) & WHDR_PREPARED) != 0 {
                            let _ = waveInUnprepareHeader(hwi, slot.hdr_ptr(), hdr_size);
                        }
                    }
                    let _ = waveInClose(hwi);
                    if ev != 0 {
                        let _ = CloseHandle(ev);
                    }
                }
                store_atomic_f32(&level, 0.0);
            })
            .map_err(|e| format!("Capture thread failed: {e}"))?;

        match ready_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(())) => Ok(handle),
            Ok(Err(e)) => {
                stop.store(true, Ordering::SeqCst);
                let _ = handle.join();
                Err(e)
            }
            Err(_) => {
                // Do not block the UI thread joining if the OS audio driver hung inside waveInOpen.
                stop.store(true, Ordering::SeqCst);
                drop(handle);
                Err("Microphone initialization timed out.".to_string())
            }
        }
    }

    pub fn play_ogg_file_worker(
        path: &std::path::Path,
        state: Arc<Mutex<AudioPlayerSnapshot>>,
        stop: Arc<AtomicBool>,
        paused: Arc<AtomicBool>,
        seek_req: Arc<Mutex<Option<f64>>>,
        speed_bits: Arc<AtomicU32>,
        ctx: egui::Context,
    ) {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) => {
                if let Ok(mut st) = state.lock() {
                    st.is_playing = false;
                    st.error = Some(format!("Read audio failed: {e}"));
                }
                ctx.request_repaint();
                return;
            }
        };
        let (pcm, dur_secs) = match decode_ogg_opus_to_pcm16k_cancelable(&bytes, &stop) {
            Ok(v) => v,
            Err(e) => {
                if let Ok(mut st) = state.lock() {
                    st.is_playing = false;
                    st.error = Some(e);
                }
                ctx.request_repaint();
                return;
            }
        };
        let wf = compute_waveform_64(&pcm);
        if let Ok(mut st) = state.lock() {
            st.duration_secs = dur_secs;
            st.waveform = Some(wf);
        }
        ctx.request_repaint();

        if unsafe { waveOutGetNumDevs() } == 0 {
            if let Ok(mut st) = state.lock() {
                st.is_playing = false;
                st.error = Some("No speaker device found".to_string());
            }
            ctx.request_repaint();
            return;
        }

        let fmt = WaveFormatEx::wa_pcm();
        let ev = unsafe { CreateEventW(null_mut(), 0, 0, null()) };
        let mut hwo: isize = 0;
        let res = unsafe {
            waveOutOpen(
                &mut hwo,
                WAVE_MAPPER,
                &fmt,
                ev as usize,
                0,
                if ev != 0 { CALLBACK_EVENT } else { 0 },
            )
        };
        if res != MMSYSERR_NOERROR || hwo == 0 {
            if ev != 0 {
                unsafe {
                    let _ = CloseHandle(ev);
                }
            }
            if let Ok(mut st) = state.lock() {
                st.is_playing = false;
                st.error = Some(format!("Audio device error ({res})"));
            }
            ctx.request_repaint();
            return;
        }

        let mut slots: Vec<WaveSlot> = (0..6).map(|_| WaveSlot::new(WA_FRAME_SAMPLES * 2)).collect();
        let mut in_flight = vec![false; slots.len()];
        let hdr_size = std::mem::size_of::<WaveHdr>() as u32;
        let mut pos_f = 0.0_f64;
        let mut seek_floor_sample = 0.0_f64;
        let mut was_paused = false;

        let apply_pending_seek =
            |pos_f: &mut f64,
             seek_floor_sample: &mut f64,
             in_flight: &mut [bool],
             slots: &mut [WaveSlot],
             was_paused: bool| {
                let req = seek_req.lock().ok().and_then(|mut g| g.take());
                let Some(target_secs) = req else {
                    return false;
                };
                let target_sample =
                    (target_secs * f64::from(WA_SAMPLE_RATE)).clamp(0.0, pcm.len() as f64);
                *pos_f = target_sample;
                *seek_floor_sample = target_sample;
                unsafe {
                    let _ = waveOutReset(hwo);
                    for (s, slot) in slots.iter_mut().enumerate() {
                        if in_flight[s] || (read_hdr_flags(slot.hdr_ptr()) & WHDR_PREPARED) != 0 {
                            let _ = waveOutUnprepareHeader(hwo, slot.hdr_ptr(), hdr_size);
                        }
                        in_flight[s] = false;
                    }
                    if was_paused {
                        let _ = waveOutPause(hwo);
                    }
                }
                if let Ok(mut st) = state.lock() {
                    st.position_secs = (target_sample / f64::from(WA_SAMPLE_RATE)).min(dur_secs);
                    st.is_ended = false;
                }
                ctx.request_repaint();
                true
            };

        while !stop.load(Ordering::Relaxed) {
            let _ = apply_pending_seek(
                &mut pos_f,
                &mut seek_floor_sample,
                &mut in_flight,
                &mut slots,
                was_paused,
            );

            let is_paused = paused.load(Ordering::Relaxed);
            if is_paused != was_paused {
                was_paused = is_paused;
                unsafe {
                    if is_paused {
                        let _ = waveOutPause(hwo);
                    } else {
                        let _ = waveOutRestart(hwo);
                    }
                }
            }
            if is_paused {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }

            for s in 0..slots.len() {
                if in_flight[s]
                    && (unsafe { read_hdr_flags(slots[s].hdr_ptr()) } & WHDR_DONE) != 0
                {
                    unsafe {
                        let _ = waveOutUnprepareHeader(hwo, slots[s].hdr_ptr(), hdr_size);
                    }
                    in_flight[s] = false;
                }
            }

            if (pos_f as usize) >= pcm.len() {
                if !in_flight.iter().any(|u| *u) {
                    break;
                }
                if ev != 0 {
                    let _ = unsafe { WaitForSingleObject(ev, 35) };
                } else {
                    std::thread::sleep(Duration::from_millis(15));
                }
                continue;
            }

            let Some(free_s) = in_flight.iter().position(|u| !*u) else {
                if ev != 0 {
                    let _ = unsafe { WaitForSingleObject(ev, 35) };
                } else {
                    std::thread::sleep(Duration::from_millis(15));
                }
                continue;
            };

            let speed = f32::from_bits(speed_bits.load(Ordering::Relaxed)).clamp(0.5, 2.5) as f64;
            if slots[free_s].buf.len() < WA_FRAME_SAMPLES {
                slots[free_s].buf.resize(WA_FRAME_SAMPLES, 0);
            }
            let mut written = 0usize;
            while written < WA_FRAME_SAMPLES && (pos_f as usize) < pcm.len() {
                let i0 = pos_f as usize;
                let frac = pos_f - (i0 as f64);
                let s0 = f64::from(pcm[i0]);
                let s1 = f64::from(pcm.get(i0 + 1).copied().unwrap_or(pcm[i0]));
                slots[free_s].buf[written] =
                    (s0 + (s1 - s0) * frac).round().clamp(-32768.0, 32767.0) as i16;
                written += 1;
                pos_f += speed;
            }
            if written == 0 {
                continue;
            }
            slots[free_s].reset_ptrs();
            slots[free_s].set_buffer_length((written * 2) as u32);
            unsafe {
                if waveOutPrepareHeader(hwo, slots[free_s].hdr_ptr(), hdr_size)
                    == MMSYSERR_NOERROR
                {
                    if waveOutWrite(hwo, slots[free_s].hdr_ptr(), hdr_size) == MMSYSERR_NOERROR
                    {
                        in_flight[free_s] = true;
                    } else {
                        let _ = waveOutUnprepareHeader(hwo, slots[free_s].hdr_ptr(), hdr_size);
                    }
                }
            }
            let queued_count = in_flight.iter().filter(|u| **u).count();
            let audible_sample = (pos_f
                - (queued_count.saturating_sub(1) as f64 * (WA_FRAME_SAMPLES as f64) * speed))
                .max(seek_floor_sample)
                .min(pcm.len() as f64);
            if let Ok(mut st) = state.lock() {
                st.position_secs = (audible_sample / f64::from(WA_SAMPLE_RATE)).min(dur_secs);
            }
            ctx.request_repaint();
        }

        unsafe {
            let _ = waveOutReset(hwo);
            for (s, slot) in slots.iter_mut().enumerate() {
                if in_flight[s] || (read_hdr_flags(slot.hdr_ptr()) & WHDR_PREPARED) != 0 {
                    let _ = waveOutUnprepareHeader(hwo, slot.hdr_ptr(), hdr_size);
                }
            }
            let _ = waveOutClose(hwo);
            if ev != 0 {
                let _ = CloseHandle(ev);
            }
        }
        if let Ok(mut st) = state.lock() {
            st.is_playing = false;
            if !stop.load(Ordering::Relaxed) {
                st.is_ended = true;
                st.position_secs = dur_secs;
            }
        }
        ctx.request_repaint();
    }

    fn run_mci(cmd: &str) -> u32 {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = std::ffi::OsStr::new(cmd)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe { mciSendStringW(wide.as_ptr(), null_mut(), 0, 0) }
    }

    pub fn play_pcm_one_shot(samples: &[i16], sample_rate: u32) -> bool {
        if samples.is_empty() || unsafe { waveOutGetNumDevs() } == 0 {
            return false;
        }
        let fmt = WaveFormatEx::mono_pcm(sample_rate);
        let ev = unsafe { CreateEventW(null_mut(), 0, 0, null()) };
        let mut hwo: isize = 0;
        let res = unsafe {
            waveOutOpen(
                &mut hwo,
                WAVE_MAPPER,
                &fmt,
                ev as usize,
                0,
                if ev != 0 { CALLBACK_EVENT } else { 0 },
            )
        };
        if res != MMSYSERR_NOERROR || hwo == 0 {
            if ev != 0 {
                unsafe {
                    let _ = CloseHandle(ev);
                }
            }
            return false;
        }
        let byte_len = (samples.len() * 2) as u32;
        let mut buf = samples.to_vec();
        let mut hdr = Box::new(WaveHdr {
            lp_data: buf.as_mut_ptr().cast::<u8>(),
            dw_buffer_length: byte_len,
            dw_bytes_recorded: 0,
            dw_user: 0,
            dw_flags: 0,
            dw_loops: 0,
            lp_next: null_mut(),
            reserved: 0,
        });
        let hdr_ptr: *mut WaveHdr = &mut *hdr;
        let hdr_size = std::mem::size_of::<WaveHdr>() as u32;
        let mut played = false;
        unsafe {
            if waveOutPrepareHeader(hwo, hdr_ptr, hdr_size) == MMSYSERR_NOERROR {
                if waveOutWrite(hwo, hdr_ptr, hdr_size) == MMSYSERR_NOERROR {
                    played = true;
                    let max_wait_ms = ((samples.len() as u64 * 1000) / u64::from(sample_rate)) + 500;
                    let started = Instant::now();
                    while (read_hdr_flags(hdr_ptr) & WHDR_DONE) == 0
                        && started.elapsed().as_millis() < u128::from(max_wait_ms)
                    {
                        if ev != 0 {
                            let _ = WaitForSingleObject(ev, 50);
                        } else {
                            std::thread::sleep(Duration::from_millis(25));
                        }
                    }
                }
                let _ = waveOutReset(hwo);
                let _ = waveOutUnprepareHeader(hwo, hdr_ptr, hdr_size);
            }
            let _ = waveOutClose(hwo);
            if ev != 0 {
                let _ = CloseHandle(ev);
            }
        }
        played
    }

    pub fn play_custom_file(path: &std::path::Path, volume: f32) -> bool {
        if !path.is_file() {
            return false;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(ext.as_str(), "ogg" | "opus") {
            let Ok(bytes) = std::fs::read(path) else {
                return false;
            };
            let never = AtomicBool::new(false);
            let Ok((mut pcm, _)) = super::decode_ogg_opus_to_pcm16k_cancelable(&bytes, &never)
            else {
                return false;
            };
            let max_samples = WA_SAMPLE_RATE as usize * 8;
            if pcm.len() > max_samples {
                pcm.truncate(max_samples);
            }
            let gain = volume.clamp(0.0, 1.0);
            for s in &mut pcm {
                *s = ((f32::from(*s) * gain).round()).clamp(-32767.0, 32767.0) as i16;
            }
            return play_pcm_one_shot(&pcm, WA_SAMPLE_RATE);
        }

        let safe_path = path.to_string_lossy().replace('"', "");
        let _ = run_mci("close cinder_notif");
        if run_mci(&format!("open \"{safe_path}\" alias cinder_notif")) != 0 {
            return false;
        }
        let vol_1000 = (volume.clamp(0.0, 1.0) * 1000.0).round() as u32;
        let _ = run_mci(&format!("setaudio cinder_notif volume to {vol_1000}"));
        if run_mci("play cinder_notif") != 0 {
            let _ = run_mci("close cinder_notif");
            return false;
        }
        true
    }
}

#[cfg(windows)]
fn spawn_voice_note_capture(
    samples: Arc<Mutex<Vec<i16>>>,
    bars: Arc<Mutex<Vec<f32>>>,
    level: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
) -> Result<JoinHandle<()>, String> {
    winmm::spawn_voice_note_capture(samples, bars, level, stop, paused)
}

#[cfg(windows)]
fn play_ogg_file_worker(
    path: &std::path::Path,
    state: Arc<Mutex<AudioPlayerSnapshot>>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    seek_req: Arc<Mutex<Option<f64>>>,
    speed_bits: Arc<AtomicU32>,
    ctx: egui::Context,
) {
    winmm::play_ogg_file_worker(path, state, stop, paused, seek_req, speed_bits, ctx);
}

#[cfg(windows)]
fn spawn_capture_worker(
    mic_tx: async_channel::Sender<Vec<i16>>,
    mic_rx_drop: async_channel::Receiver<Vec<i16>>,
    mic_level: Arc<AtomicU32>,
    muted: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) -> (bool, JoinHandle<()>) {
    winmm::spawn_capture_worker(mic_tx, mic_rx_drop, mic_level, muted, stop)
}

#[cfg(windows)]
fn spawn_playout_worker(
    speaker_rx: async_channel::Receiver<Vec<i16>>,
    remote_level: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
) -> (bool, JoinHandle<()>) {
    winmm::spawn_playout_worker(speaker_rx, remote_level, stop)
}

#[derive(Clone, Copy)]
struct ChimeNote {
    start_s: f32,
    freq_hz: f32,
    decay_s: f32,
    gain: f32,
    harm_2: f32,
    harm_3: f32,
    wood_ratio: f32,
}

fn mix_chime_notes(total_secs: f32, notes: &[ChimeNote], volume: f32) -> Vec<i16> {
    let gain = volume.clamp(0.0, 1.0);
    if gain <= 0.001 || notes.is_empty() {
        return Vec::new();
    }
    let sr = NOTIF_SAMPLE_RATE as f32;
    let total_samples = ((total_secs * sr).round() as usize).max(1);
    let mut acc = vec![0.0_f32; total_samples];
    let attack_s = 0.0045_f32;
    let two_pi = 2.0 * std::f32::consts::PI;

    for note in notes {
        let start_idx = ((note.start_s * sr).round() as usize).min(total_samples);
        let tail_end = (((note.start_s + note.decay_s * 3.8) * sr).ceil() as usize)
            .min(total_samples);
        for (i, slot) in acc.iter_mut().enumerate().take(tail_end).skip(start_idx) {
            let t = (i - start_idx) as f32 / sr;
            let atk = if t < attack_s {
                let u = t / attack_s;
                0.5 - 0.5 * (u * std::f32::consts::PI).cos()
            } else {
                1.0
            };
            let env = (-t / note.decay_s.max(0.02)).exp() * atk;
            let h2_env = (-t / (note.decay_s * 0.55).max(0.015)).exp() * atk;
            let h3_env = (-t / (note.decay_s * 0.30).max(0.010)).exp() * atk;
            let w_env = (-t / 0.038).exp() * atk;
            let p1 = two_pi * note.freq_hz * t;
            let sample = (p1.sin() * env)
                + note.harm_2 * ((p1 * 2.0).sin() * h2_env)
                + note.harm_3 * ((p1 * 3.0).sin() * h3_env)
                + note.wood_ratio * ((p1 * 2.76).sin() * w_env);
            *slot += sample * note.gain;
        }
    }

    let fade_len = ((0.020 * sr) as usize).min(total_samples / 4).max(1);
    for k in 0..fade_len {
        let idx = total_samples - 1 - k;
        acc[idx] *= k as f32 / fade_len as f32;
    }

    let peak = acc.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
    let norm = if peak > 0.85 { 0.85 / peak } else { 1.0 };
    acc.into_iter()
        .map(|s| {
            let shaped = (s * norm * 1.15).tanh() * gain;
            (shaped * 27_000.0).clamp(-32_767.0, 32_767.0) as i16
        })
        .collect()
}

fn mix_pitch_droplets(total_secs: f32, droplets: &[(f32, f32, f32, f32, f32)], volume: f32) -> Vec<i16> {
    let gain = volume.clamp(0.0, 1.0);
    if gain <= 0.001 || total_secs <= 0.02 {
        return Vec::new();
    }
    let sr = NOTIF_SAMPLE_RATE as f32;
    let total_samples = ((total_secs * sr).round() as usize).max(1);
    let mut acc = vec![0.0_f32; total_samples];
    let two_pi = std::f32::consts::TAU;

    for &(start_s, dur_s, f_start, f_end, note_gain) in droplets {
        let start_idx = ((start_s * sr).round() as usize).min(total_samples);
        let len = ((dur_s * sr).round() as usize).min(total_samples - start_idx);
        let atk_samples = (0.003 * sr).max(1.0);
        let mut phase = 0.0_f32;
        for (i, slot) in acc[start_idx..(start_idx + len)].iter_mut().enumerate() {
            let frac = (i as f32 / (len.max(1) as f32)).clamp(0.0, 1.0);
            let freq = f_start + (f_end - f_start) * frac.powf(0.75);
            phase += two_pi * freq / sr;
            let atk = if (i as f32) < atk_samples {
                let u = i as f32 / atk_samples;
                0.5 - 0.5 * (u * std::f32::consts::PI).cos()
            } else {
                1.0
            };
            let env = (1.0 - frac).powf(1.6) * atk;
            let s = phase.sin() + 0.20 * (phase * 2.0).sin() * (1.0 - frac);
            *slot += s * env * note_gain;
        }
    }

    let peak = acc.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
    let norm = if peak > 0.85 { 0.85 / peak } else { 1.0 };
    acc.into_iter()
        .map(|s| {
            let shaped = (s * norm * 1.15).tanh() * gain;
            (shaped * 27_000.0).clamp(-32_767.0, 32_767.0) as i16
        })
        .collect()
}

fn mix_circles_chime(volume: f32) -> Vec<i16> {
    let gain = volume.clamp(0.0, 1.0);
    if gain <= 0.001 {
        return Vec::new();
    }
    let sr = NOTIF_SAMPLE_RATE as f32;
    let total_secs = 1.32_f32;
    let total_samples = ((total_secs * sr).round() as usize).max(1);
    let mut dry = vec![0.0_f32; total_samples];
    let two_pi = std::f32::consts::TAU;

    // Bouncy E-major glass-marimba arpeggio motif inspired by Apple's iOS Circles tone
    let notes = [
        (0.000_f32, 659.25_f32, 0.16_f32, 0.78_f32), // E5
        (0.112, 830.61, 0.16, 0.84),                  // G#5
        (0.224, 987.77, 0.17, 0.90),                  // B5
        (0.336, 1318.51, 0.22, 1.00),                 // E6
        (0.448, 987.77, 0.17, 0.82),                  // B5
        (0.560, 830.61, 0.18, 0.76),                  // G#5
        (0.672, 1318.51, 0.30, 0.96),                 // E6 resolving chime
    ];
    for (start_s, freq_hz, decay_s, note_gain) in notes {
        let start_idx = ((start_s * sr).round() as usize).min(total_samples);
        let max_len = ((decay_s * 5.0 * sr).round() as usize).min(total_samples - start_idx);
        let atk_samples = 0.0035 * sr;
        for (i, slot) in dry[start_idx..(start_idx + max_len)].iter_mut().enumerate() {
            let t = i as f32 / sr;
            let atk = if (i as f32) < atk_samples {
                let u = i as f32 / atk_samples;
                0.5 - 0.5 * (u * std::f32::consts::PI).cos()
            } else {
                1.0
            };
            let env = (-t / decay_s).exp() * atk;
            let h2_env = (-t / (decay_s * 0.55)).exp() * atk;
            let h4_env = (-t / 0.045).exp() * atk;
            let p1 = two_pi * freq_hz * t;
            let s = p1.sin() * env
                + 0.24 * (p1 * 2.0).sin() * h2_env
                + 0.10 * (p1 * 4.0).sin() * h4_env;
            *slot += s * note_gain;
        }
    }

    // Apply circular ping-pong-inspired smoothed delay taps (+224ms and +448ms)
    let mut wet = dry.clone();
    let tap1 = (0.224 * sr).round() as usize;
    let tap2 = (0.448 * sr).round() as usize;
    let mut lp1 = 0.0_f32;
    let mut lp2 = 0.0_f32;
    for i in 0..total_samples {
        if i >= tap1 {
            lp1 = lp1 * 0.45 + dry[i - tap1] * 0.55;
            wet[i] += lp1 * 0.36;
        }
        if i >= tap2 {
            lp2 = lp2 * 0.60 + dry[i - tap2] * 0.40;
            wet[i] += lp2 * 0.16;
        }
    }

    let fade_len = ((0.030 * sr) as usize).min(total_samples / 4).max(1);
    for k in 0..fade_len {
        let idx = total_samples - 1 - k;
        wet[idx] *= k as f32 / fade_len as f32;
    }

    let peak = wet.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
    let norm = if peak > 0.85 { 0.85 / peak } else { 1.0 };
    wet.into_iter()
        .map(|s| {
            let shaped = (s * norm * 1.15).tanh() * gain;
            (shaped * 27_000.0).clamp(-32_767.0, 32_767.0) as i16
        })
        .collect()
}

/// Synthesizes warm 44.1 kHz mono PCM for Cinder's built-in iPhone-inspired alert tones.
pub fn synthesize_notification_chime_pcm(
    sound: crate::prefs::NotificationSound,
    volume: f32,
) -> Vec<i16> {
    use crate::prefs::NotificationSound;
    match sound {
        NotificationSound::Circles => mix_circles_chime(volume),
        NotificationSound::BubblePop => mix_pitch_droplets(
            0.36,
            &[
                (0.000, 0.115, 520.0, 1080.0, 0.92),
                (0.110, 0.145, 760.0, 1520.0, 1.00),
            ],
            volume,
        ),
        NotificationSound::MusicBox => mix_chime_notes(
            0.72,
            &[
                ChimeNote { start_s: 0.000, freq_hz: 1046.50, decay_s: 0.18, gain: 0.86, harm_2: 0.26, harm_3: 0.10, wood_ratio: 0.04 },
                ChimeNote { start_s: 0.095, freq_hz: 1318.51, decay_s: 0.18, gain: 0.90, harm_2: 0.26, harm_3: 0.10, wood_ratio: 0.04 },
                ChimeNote { start_s: 0.190, freq_hz: 1567.98, decay_s: 0.19, gain: 0.94, harm_2: 0.24, harm_3: 0.08, wood_ratio: 0.04 },
                ChimeNote { start_s: 0.285, freq_hz: 2093.00, decay_s: 0.26, gain: 1.00, harm_2: 0.20, harm_3: 0.06, wood_ratio: 0.02 },
            ],
            volume,
        ),
        NotificationSound::KittyBell => mix_chime_notes(
            0.52,
            &[
                ChimeNote { start_s: 0.000, freq_hz: 2093.00, decay_s: 0.11, gain: 0.88, harm_2: 0.35, harm_3: 0.18, wood_ratio: 0.00 },
                ChimeNote { start_s: 0.000, freq_hz: 3135.96, decay_s: 0.09, gain: 0.45, harm_2: 0.22, harm_3: 0.08, wood_ratio: 0.00 },
                ChimeNote { start_s: 0.110, freq_hz: 2349.32, decay_s: 0.15, gain: 0.96, harm_2: 0.34, harm_3: 0.16, wood_ratio: 0.00 },
                ChimeNote { start_s: 0.110, freq_hz: 3520.00, decay_s: 0.12, gain: 0.46, harm_2: 0.20, harm_3: 0.06, wood_ratio: 0.00 },
            ],
            volume,
        ),
        NotificationSound::Sparkle => mix_chime_notes(
            0.74,
            &[
                ChimeNote { start_s: 0.000, freq_hz: 880.00, decay_s: 0.14, gain: 0.78, harm_2: 0.24, harm_3: 0.08, wood_ratio: 0.00 },
                ChimeNote { start_s: 0.055, freq_hz: 1108.73, decay_s: 0.14, gain: 0.82, harm_2: 0.24, harm_3: 0.08, wood_ratio: 0.00 },
                ChimeNote { start_s: 0.110, freq_hz: 1318.51, decay_s: 0.15, gain: 0.86, harm_2: 0.24, harm_3: 0.08, wood_ratio: 0.00 },
                ChimeNote { start_s: 0.165, freq_hz: 1760.00, decay_s: 0.18, gain: 0.92, harm_2: 0.22, harm_3: 0.06, wood_ratio: 0.00 },
                ChimeNote { start_s: 0.220, freq_hz: 2217.46, decay_s: 0.26, gain: 0.98, harm_2: 0.18, harm_3: 0.05, wood_ratio: 0.00 },
            ],
            volume,
        ),
        NotificationSound::PeachDrop => mix_chime_notes(
            0.50,
            &[
                ChimeNote { start_s: 0.000, freq_hz: 783.99, decay_s: 0.09, gain: 0.86, harm_2: 0.18, harm_3: 0.04, wood_ratio: 0.24 },
                ChimeNote { start_s: 0.085, freq_hz: 987.77, decay_s: 0.09, gain: 0.92, harm_2: 0.18, harm_3: 0.04, wood_ratio: 0.22 },
                ChimeNote { start_s: 0.170, freq_hz: 1174.66, decay_s: 0.14, gain: 0.98, harm_2: 0.16, harm_3: 0.04, wood_ratio: 0.18 },
            ],
            volume,
        ),
        NotificationSound::TriTone => mix_chime_notes(
            0.66,
            &[
                ChimeNote { start_s: 0.00, freq_hz: 783.99, decay_s: 0.13, gain: 0.88, harm_2: 0.28, harm_3: 0.08, wood_ratio: 0.08 },
                ChimeNote { start_s: 0.11, freq_hz: 987.77, decay_s: 0.14, gain: 0.94, harm_2: 0.28, harm_3: 0.08, wood_ratio: 0.08 },
                ChimeNote { start_s: 0.22, freq_hz: 1174.66, decay_s: 0.21, gain: 1.00, harm_2: 0.26, harm_3: 0.08, wood_ratio: 0.06 },
            ],
            volume,
        ),
        NotificationSound::Note => mix_chime_notes(
            0.54,
            &[
                ChimeNote { start_s: 0.00, freq_hz: 587.33, decay_s: 0.18, gain: 1.00, harm_2: 0.34, harm_3: 0.14, wood_ratio: 0.10 },
                ChimeNote { start_s: 0.00, freq_hz: 1174.66, decay_s: 0.11, gain: 0.24, harm_2: 0.10, harm_3: 0.00, wood_ratio: 0.00 },
            ],
            volume,
        ),
        NotificationSound::Rebound => mix_chime_notes(
            0.58,
            &[
                ChimeNote { start_s: 0.00, freq_hz: 698.46, decay_s: 0.09, gain: 0.86, harm_2: 0.22, harm_3: 0.06, wood_ratio: 0.18 },
                ChimeNote { start_s: 0.125, freq_hz: 932.33, decay_s: 0.19, gain: 1.00, harm_2: 0.30, harm_3: 0.10, wood_ratio: 0.12 },
            ],
            volume,
        ),
        NotificationSound::Bamboo => mix_chime_notes(
            0.40,
            &[
                ChimeNote { start_s: 0.00, freq_hz: 880.00, decay_s: 0.07, gain: 0.92, harm_2: 0.14, harm_3: 0.04, wood_ratio: 0.32 },
                ChimeNote { start_s: 0.105, freq_hz: 1318.51, decay_s: 0.10, gain: 0.98, harm_2: 0.14, harm_3: 0.04, wood_ratio: 0.28 },
            ],
            volume,
        ),
        NotificationSound::Chord => mix_chime_notes(
            0.70,
            &[
                ChimeNote { start_s: 0.000, freq_hz: 523.25, decay_s: 0.24, gain: 0.72, harm_2: 0.20, harm_3: 0.05, wood_ratio: 0.02 },
                ChimeNote { start_s: 0.018, freq_hz: 659.25, decay_s: 0.24, gain: 0.72, harm_2: 0.20, harm_3: 0.05, wood_ratio: 0.02 },
                ChimeNote { start_s: 0.036, freq_hz: 783.99, decay_s: 0.24, gain: 0.72, harm_2: 0.20, harm_3: 0.05, wood_ratio: 0.02 },
                ChimeNote { start_s: 0.054, freq_hz: 987.77, decay_s: 0.26, gain: 0.76, harm_2: 0.18, harm_3: 0.04, wood_ratio: 0.02 },
            ],
            volume,
        ),
        NotificationSound::Glass => mix_chime_notes(
            0.60,
            &[
                ChimeNote { start_s: 0.00, freq_hz: 1318.51, decay_s: 0.20, gain: 0.90, harm_2: 0.32, harm_3: 0.16, wood_ratio: 0.00 },
                ChimeNote { start_s: 0.012, freq_hz: 1975.53, decay_s: 0.15, gain: 0.52, harm_2: 0.18, harm_3: 0.06, wood_ratio: 0.00 },
            ],
            volume,
        ),
        NotificationSound::Pulse => mix_chime_notes(
            0.52,
            &[
                ChimeNote { start_s: 0.00, freq_hz: 783.99, decay_s: 0.12, gain: 0.86, harm_2: 0.18, harm_3: 0.04, wood_ratio: 0.04 },
                ChimeNote { start_s: 0.18, freq_hz: 783.99, decay_s: 0.16, gain: 0.96, harm_2: 0.20, harm_3: 0.05, wood_ratio: 0.04 },
            ],
            volume,
        ),
        NotificationSound::Popcorn => mix_chime_notes(
            0.46,
            &[
                ChimeNote { start_s: 0.000, freq_hz: 659.25, decay_s: 0.065, gain: 0.88, harm_2: 0.16, harm_3: 0.04, wood_ratio: 0.22 },
                ChimeNote { start_s: 0.095, freq_hz: 880.00, decay_s: 0.065, gain: 0.92, harm_2: 0.16, harm_3: 0.04, wood_ratio: 0.22 },
                ChimeNote { start_s: 0.190, freq_hz: 1174.66, decay_s: 0.110, gain: 1.00, harm_2: 0.16, harm_3: 0.04, wood_ratio: 0.18 },
            ],
            volume,
        ),
        NotificationSound::Aurora => mix_chime_notes(
            0.78,
            &[
                ChimeNote { start_s: 0.00, freq_hz: 523.25, decay_s: 0.18, gain: 0.82, harm_2: 0.26, harm_3: 0.10, wood_ratio: 0.00 },
                ChimeNote { start_s: 0.12, freq_hz: 783.99, decay_s: 0.20, gain: 0.88, harm_2: 0.26, harm_3: 0.10, wood_ratio: 0.00 },
                ChimeNote { start_s: 0.24, freq_hz: 1174.66, decay_s: 0.26, gain: 0.96, harm_2: 0.24, harm_3: 0.08, wood_ratio: 0.00 },
            ],
            volume,
        ),
        NotificationSound::Custom | NotificationSound::Silent => Vec::new(),
    }
}

fn notif_sound_tx() -> &'static std::sync::mpsc::SyncSender<(crate::model::NotifySoundConfig, bool)> {
    static TX: std::sync::OnceLock<std::sync::mpsc::SyncSender<(crate::model::NotifySoundConfig, bool)>> =
        std::sync::OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<(crate::model::NotifySoundConfig, bool)>(6);
        let _ = std::thread::Builder::new()
            .name("wa-notif-sound".into())
            .spawn(move || {
                let mut last_alert_at: Option<Instant> = None;
                while let Ok((cfg, is_preview)) = rx.recv() {
                    if !is_preview
                        && last_alert_at.is_some_and(|t| t.elapsed() < Duration::from_millis(350))
                    {
                        continue;
                    }
                    if !is_preview {
                        last_alert_at = Some(Instant::now());
                    }
                    #[cfg(windows)]
                    {
                        let played_custom = cfg.sound == crate::prefs::NotificationSound::Custom
                            && cfg
                                .custom_path
                                .as_deref()
                                .is_some_and(|p| winmm::play_custom_file(p, cfg.volume));
                        if !played_custom {
                            let target_sound = if cfg.sound == crate::prefs::NotificationSound::Custom {
                                crate::prefs::NotificationSound::Circles
                            } else {
                                cfg.sound
                            };
                            let pcm = synthesize_notification_chime_pcm(target_sound, cfg.volume);
                            let _ = winmm::play_pcm_one_shot(&pcm, NOTIF_SAMPLE_RATE);
                        }
                    }
                    #[cfg(not(windows))]
                    {
                        let _ = cfg;
                    }
                }
            });
        tx
    })
}

/// Plays a notification alert chime non-blockingly for an incoming message or call.
pub fn play_notification_sound(cfg: crate::model::NotifySoundConfig) {
    if std::env::var_os("CINDER_SCREENSHOT").is_some()
        || cfg.sound == crate::prefs::NotificationSound::Silent
        || cfg.volume <= 0.005
    {
        return;
    }
    let _ = notif_sound_tx().try_send((cfg, false));
}

/// Plays an immediate notification sound preview from Settings without alert coalescing.
pub fn play_notification_sound_preview(cfg: crate::model::NotifySoundConfig) {
    if std::env::var_os("CINDER_SCREENSHOT").is_some()
        || cfg.sound == crate::prefs::NotificationSound::Silent
        || cfg.volume <= 0.005
    {
        return;
    }
    let _ = notif_sound_tx().try_send((cfg, true));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_rms_maps_silence_to_zero_and_speech_to_unit_range() {
        let silence = vec![0i16; WA_FRAME_SAMPLES];
        assert_eq!(compute_pcm_rms(&silence), 0.0);
        assert_eq!(compute_pcm_rms(&[]), 0.0);

        let tone: Vec<i16> = (0..WA_FRAME_SAMPLES)
            .map(|i| ((i as f32 * 0.15).sin() * 8000.0) as i16)
            .collect();
        let lvl = compute_pcm_rms(&tone);
        assert!(lvl > 0.35 && lvl <= 1.0, "Unexpected speech RMS level: {lvl}");
    }

    #[test]
    fn dummy_audio_bridge_produces_960_sample_frames_and_respects_mute() {
        let bridge = CallAudioBridge::dummy_for_test();
        let mic = bridge.mic_source();
        let frame = mic.recv_blocking().expect("Must produce a capture frame");
        assert_eq!(frame.len(), WA_FRAME_SAMPLES);
        assert!(frame.iter().all(|&s| s == 0));

        bridge.set_muted(true);
        assert_eq!(read_atomic_f32(&bridge.mic_level), 0.0);

        let spk = bridge.speaker_sink();
        let loud = vec![12000i16; WA_FRAME_SAMPLES];
        spk.send_blocking(loud).expect("Playout sink must accept frame");
        for _ in 0..40 {
            if read_atomic_f32(&bridge.remote_level) > 0.1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            read_atomic_f32(&bridge.remote_level) > 0.1,
            "Playout must update remote RMS level"
        );
    }

    #[test]
    fn voip_dtls_rcgen_default_keypair_is_p256_for_rtc_dtls() {
        let ck = rcgen::generate_simple_self_signed(vec!["wa-voip".to_owned()])
            .expect("rcgen default self-signed cert must succeed");
        assert!(
            ck.signing_key.is_compatible(&rcgen::PKCS_ECDSA_P256_SHA256),
            "rtc-dtls 0.21.1 requires rcgen::KeyPair::generate() to produce ECDSA P-256 (rcgen =0.14.10)"
        );
    }

    #[test]
    fn voip_libopus_codec_round_trip_at_16khz_60ms() {
        let mut enc = whatsapp_rust::voip::audio::WaOpusEncoder::new()
            .expect("WaOpusEncoder must initialize when voip-libopus is active");
        let mut dec = whatsapp_rust::voip::audio::WaOpusDecoder::new()
            .expect("WaOpusDecoder must initialize when voip-libopus is active");
        let tone: Vec<i16> = (0..WA_FRAME_SAMPLES)
            .map(|i| {
                let t = i as f32 / WA_SAMPLE_RATE as f32;
                (12000.0 * (2.0 * std::f32::consts::PI * 440.0 * t).sin()) as i16
            })
            .collect();
        let encoded = enc.encode(&tone).expect("libopus encode 60ms frame");
        assert!(!encoded.is_empty());
        let decoded = dec.decode(&encoded).expect("libopus decode 60ms frame");
        assert_eq!(decoded.len(), WA_FRAME_SAMPLES);
        assert!(compute_pcm_rms(decoded) > 0.1);
    }

    #[test]
    fn mic_ring_queue_keeps_newest_frames_when_full() {
        let (tx, rx) = async_channel::bounded::<Vec<i16>>(MIC_QUEUE_CAP);
        for i in 1..=8_i16 {
            assert!(push_latest_mic_frame(&tx, &rx, vec![i; WA_FRAME_SAMPLES]));
        }
        let mut got = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            got.push(frame[0]);
        }
        assert_eq!(got, vec![5, 6, 7, 8]);
    }

    #[cfg(all(windows, target_pointer_width = "64"))]
    #[test]
    fn winmm_abi_struct_sizes_match_windows_x64() {
        assert_eq!(std::mem::size_of::<winmm::WaveFormatEx>(), 18);
        assert_eq!(std::mem::size_of::<winmm::WaveHdr>(), 48);
    }

    #[test]
    fn ogg_opus_encoder_produces_valid_pages_and_round_trips_via_decoder() {
        // 0.6s sine wave at 16 kHz mono
        let samples: Vec<i16> = (0..9600)
            .map(|i| {
                let t = i as f32 / WA_SAMPLE_RATE as f32;
                (10000.0 * (2.0 * std::f32::consts::PI * 330.0 * t).sin()) as i16
            })
            .collect();
        let (ogg, secs, waveform) = encode_pcm16k_to_ogg_opus(&samples).expect("encode ogg opus");
        assert!(ogg.starts_with(b"OggS"));
        assert!(ogg.windows(8).any(|w| w == b"OpusHead"));
        assert!(ogg.windows(8).any(|w| w == b"OpusTags"));
        assert_eq!(secs, 1);
        assert_eq!(waveform.len(), 64);
        assert!(waveform.iter().any(|&v| v > 20));

        let (decoded, dur) = decode_ogg_opus_to_pcm16k(&ogg).expect("decode ogg opus");
        assert!(decoded.len() >= 9000);
        assert!(dur > 0.5);
        assert!(compute_pcm_rms(&decoded) > 0.1);
    }

    #[test]
    fn synthetic_and_resampled_waveforms_stay_normalized() {
        let syn_a = synthetic_voice_waveform("msg-1", 28);
        let syn_b = synthetic_voice_waveform("msg-1", 28);
        assert_eq!(syn_a.len(), 28);
        assert_eq!(syn_a, syn_b);
        assert!(syn_a.iter().all(|&v| (0.15..=1.0).contains(&v)));
        let min_v = syn_a.iter().copied().fold(f32::INFINITY, f32::min);
        let max_v = syn_a.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        assert!(max_v - min_v > 0.15, "Synthetic waveform should not be flat");

        let res = resample_waveform_bars(&[0, 50, 100, 25], 16);
        assert_eq!(res.len(), 16);
        assert!(res.iter().all(|&v| (0.15..=1.0).contains(&v)));
        assert!((res[8] - 1.0).abs() < 0.01);
    }

    #[test]
    fn notification_sound_presets_synthesize_valid_chimes_and_scale_with_volume() {
        assert_eq!(
            crate::prefs::NotificationSound::default(),
            crate::prefs::NotificationSound::Circles
        );
        for preset in crate::prefs::NotificationSound::PRESETS {
            let pcm = synthesize_notification_chime_pcm(preset, 0.85);
            assert!(
                pcm.len() >= NOTIF_SAMPLE_RATE as usize / 4,
                "Preset {preset:?} should synthesize audible chime buffer"
            );
            assert!(
                compute_pcm_rms(&pcm) > 0.02,
                "Preset {preset:?} RMS too quiet"
            );
        }
        assert!(synthesize_notification_chime_pcm(crate::prefs::NotificationSound::Silent, 1.0).is_empty());
        assert!(synthesize_notification_chime_pcm(crate::prefs::NotificationSound::Custom, 1.0).is_empty());
        let soft = synthesize_notification_chime_pcm(crate::prefs::NotificationSound::Circles, 0.2);
        let loud = synthesize_notification_chime_pcm(crate::prefs::NotificationSound::Circles, 0.9);
        assert!(compute_pcm_rms(&loud) > compute_pcm_rms(&soft));
    }
}
