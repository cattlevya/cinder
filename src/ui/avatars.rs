use crate::model::{AvatarFetchOutcome, UiCommand, avatar_initials, safe_jid_filename};
use crate::ui::theme::avatar_color;
use egui::{ColorImage, TextureHandle, TextureOptions, Vec2};
use image::GenericImageView;
use image::imageops::FilterType;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

const AVATAR_PX: u32 = 96;
const TRANSIENT_RETRY_COOLDOWN: Duration = Duration::from_secs(15);

struct DecodedAvatar {
    jid: String,
    fallback_jid: Option<String>,
    is_group: bool,
    image: Option<ColorImage>,
    disk_missing: bool,
}

struct AvatarDecodeJob {
    jid: String,
    fallback_jid: Option<String>,
    is_group: bool,
    path: PathBuf,
    tx: std::sync::mpsc::Sender<DecodedAvatar>,
    ctx: egui::Context,
}

fn avatar_decode_pool_tx() -> &'static std::sync::mpsc::Sender<AvatarDecodeJob> {
    static POOL: OnceLock<std::sync::mpsc::Sender<AvatarDecodeJob>> = OnceLock::new();
    POOL.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<AvatarDecodeJob>();
        let rx = Arc::new(Mutex::new(rx));
        for worker_idx in 0..2 {
            let rx_w = Arc::clone(&rx);
            let _ = std::thread::Builder::new()
                .name(format!("wa-avatar-dec-{worker_idx}"))
                .spawn(move || loop {
                    let job = {
                        let Ok(guard) = rx_w.lock() else {
                            break;
                        };
                        guard.recv()
                    };
                    let Ok(job) = job else {
                        break;
                    };
                    let (image, disk_missing) = match std::fs::read(&job.path) {
                        Ok(bytes) if !bytes.is_empty() => {
                            (make_circular_avatar_image(&bytes, AVATAR_PX).ok(), false)
                        }
                        _ => (None, true),
                    };
                    let _ = job.tx.send(DecodedAvatar {
                        jid: job.jid,
                        fallback_jid: job.fallback_jid,
                        is_group: job.is_group,
                        image,
                        disk_missing,
                    });
                    job.ctx.request_repaint();
                });
        }
        tx
    })
}

pub struct AvatarCache {
    avatars_dir: PathBuf,
    textures: HashMap<String, TextureHandle>,
    requested: HashSet<String>,
    unavailable: HashSet<String>,
    disk_checked: HashSet<String>,
    disk_missing: HashSet<String>,
    decoding: HashSet<String>,
    decoded_tx: std::sync::mpsc::Sender<DecodedAvatar>,
    decoded_rx: std::sync::mpsc::Receiver<DecodedAvatar>,
    retry_after: HashMap<String, Instant>,
    pub connected: bool,
}

impl AvatarCache {
    pub fn new(avatars_dir: PathBuf) -> Self {
        let (decoded_tx, decoded_rx) = std::sync::mpsc::channel();
        Self {
            avatars_dir,
            textures: HashMap::new(),
            requested: HashSet::new(),
            unavailable: HashSet::new(),
            disk_checked: HashSet::new(),
            disk_missing: HashSet::new(),
            decoding: HashSet::new(),
            decoded_tx,
            decoded_rx,
            retry_after: HashMap::new(),
            connected: false,
        }
    }

    pub fn set_connected(&mut self, connected: bool) {
        if connected && !self.connected {
            self.requested.clear();
            self.retry_after.clear();
        }
        self.connected = connected;
    }

    /// Uploads up to 3 background-decoded circular avatars per frame so scrolling stays 60fps.
    pub fn poll_decoded(&mut self, ctx: &egui::Context, cmd_tx: &UnboundedSender<UiCommand>) {
        let mut uploaded = 0usize;
        for _ in 0..3 {
            let Ok(item) = self.decoded_rx.try_recv() else {
                break;
            };
            uploaded += 1;
            self.decoding.remove(&item.jid);
            if let Some(img) = item.image {
                let handle = ctx.load_texture(
                    format!("wa_avatar_{}", safe_jid_filename(&item.jid)),
                    img,
                    TextureOptions::LINEAR,
                );
                if self.textures.len() >= 512 && !self.textures.contains_key(&item.jid) {
                    if let Some(evict) = self.textures.keys().next().cloned() {
                        self.textures.remove(&evict);
                        self.disk_checked.remove(&evict);
                        self.disk_missing.remove(&evict);
                    }
                }
                self.textures.insert(item.jid.clone(), handle);
                self.disk_missing.remove(&item.jid);
                self.unavailable.remove(&item.jid);
            } else if item.disk_missing {
                self.disk_missing.insert(item.jid.clone());
                if self.connected
                    && !self.requested.contains(&item.jid)
                    && self
                        .retry_after
                        .get(&item.jid)
                        .is_none_or(|until| Instant::now() >= *until)
                {
                    self.requested.insert(item.jid.clone());
                    let _ = cmd_tx.send(UiCommand::FetchAvatar {
                        jid: item.jid,
                        fallback_jid: item.fallback_jid,
                        is_group: item.is_group,
                        force: false,
                    });
                }
            } else {
                self.unavailable.insert(item.jid);
            }
        }
        if uploaded == 3 {
            ctx.request_repaint();
        }
    }

    fn spawn_disk_decode(
        &mut self,
        ctx: &egui::Context,
        jid: &str,
        fallback_jid: Option<&str>,
        is_group: bool,
        path: PathBuf,
    ) {
        if !self.decoding.insert(jid.to_string()) {
            return;
        }
        let _ = avatar_decode_pool_tx().send(AvatarDecodeJob {
            jid: jid.to_string(),
            fallback_jid: fallback_jid.map(ToString::to_string),
            is_group,
            path,
            tx: self.decoded_tx.clone(),
            ctx: ctx.clone(),
        });
    }

    pub fn on_avatar_loaded(
        &mut self,
        ctx: &egui::Context,
        jid: &str,
        outcome: AvatarFetchOutcome,
    ) {
        self.requested.remove(jid);
        match outcome {
            AvatarFetchOutcome::Found(p) => {
                self.retry_after.remove(jid);
                self.disk_checked.insert(jid.to_string());
                self.disk_missing.remove(jid);
                self.decoding.remove(jid);
                self.spawn_disk_decode(ctx, jid, None, false, p);
            }
            AvatarFetchOutcome::NotFound => {
                self.textures.remove(jid);
                self.retry_after.remove(jid);
                self.unavailable.insert(jid.to_string());
            }
            AvatarFetchOutcome::TransientError => {
                self.textures.remove(jid);
                self.retry_after
                    .insert(jid.to_string(), Instant::now() + TRANSIENT_RETRY_COOLDOWN);
            }
        }
    }

    pub fn force_refresh(
        &mut self,
        jid: &str,
        fallback_jid: Option<&str>,
        is_group: bool,
        cmd_tx: &UnboundedSender<UiCommand>,
    ) {
        self.textures.remove(jid);
        self.disk_checked.remove(jid);
        self.disk_missing.remove(jid);
        self.decoding.remove(jid);
        self.requested.insert(jid.to_string());
        self.unavailable.remove(jid);
        self.retry_after.remove(jid);
        let _ = cmd_tx.send(UiCommand::FetchAvatar {
            jid: jid.to_string(),
            fallback_jid: fallback_jid.map(ToString::to_string),
            is_group,
            force: true,
        });
    }

    pub fn cached_file_for(&self, jid: &str, fallback_jid: Option<&str>) -> Option<PathBuf> {
        for candidate in std::iter::once(jid).chain(fallback_jid) {
            if candidate.is_empty() {
                continue;
            }
            let p = self
                .avatars_dir
                .join(format!("{}.img", safe_jid_filename(candidate)));
            if p.exists() && std::fs::metadata(&p).is_ok_and(|m| m.len() > 0) {
                return Some(p);
            }
        }
        None
    }

    pub fn cached_full_file_for(&self, jid: &str, fallback_jid: Option<&str>) -> Option<PathBuf> {
        for candidate in std::iter::once(jid).chain(fallback_jid) {
            if candidate.is_empty() {
                continue;
            }
            let p = self
                .avatars_dir
                .join(format!("{}_full.img", safe_jid_filename(candidate)));
            if p.exists() && std::fs::metadata(&p).is_ok_and(|m| m.len() > 0) {
                return Some(p);
            }
        }
        None
    }

    pub fn clear_for_refresh(&mut self) {
        self.requested.clear();
        self.unavailable.clear();
        self.disk_checked.clear();
        self.disk_missing.clear();
        self.decoding.clear();
        self.retry_after.clear();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn paint_avatar(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        cmd_tx: &UnboundedSender<UiCommand>,
        jid: &str,
        fallback_jid: Option<&str>,
        name: &str,
        is_group: bool,
        diameter: f32,
    ) {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(diameter), egui::Sense::empty());
        if !ui.is_rect_visible(rect) {
            let color = avatar_color(if jid.is_empty() { name } else { jid });
            ui.painter()
                .circle_filled(rect.center(), diameter * 0.5, color);
            return;
        }

        if !jid.is_empty() && !self.textures.contains_key(jid) && !self.unavailable.contains(jid) {
            let first_check = self.disk_checked.insert(jid.to_string());
            if first_check {
                let disk_path = self
                    .avatars_dir
                    .join(format!("{}.img", safe_jid_filename(jid)));
                self.spawn_disk_decode(ctx, jid, fallback_jid, is_group, disk_path);
            } else if self.connected
                && !self.decoding.contains(jid)
                && !self.requested.contains(jid)
                && self
                    .retry_after
                    .get(jid)
                    .is_none_or(|until| Instant::now() >= *until)
            {
                if self.disk_missing.contains(jid) {
                    self.requested.insert(jid.to_string());
                    let _ = cmd_tx.send(UiCommand::FetchAvatar {
                        jid: jid.to_string(),
                        fallback_jid: fallback_jid.map(ToString::to_string),
                        is_group,
                        force: false,
                    });
                } else {
                    let disk_path = self
                        .avatars_dir
                        .join(format!("{}.img", safe_jid_filename(jid)));
                    self.spawn_disk_decode(ctx, jid, fallback_jid, is_group, disk_path);
                }
            }
        }

        let has_tex = self.textures.contains_key(jid);
        let fade_t = ctx.animate_bool_with_time_and_easing(
            ui.make_persistent_id(("wa_av_fade", jid)),
            has_tex,
            0.18,
            egui::emath::easing::cubic_out,
        );
        if !has_tex || fade_t < 0.99 {
            let color = avatar_color(if jid.is_empty() { name } else { jid });
            ui.painter()
                .circle_filled(rect.center(), diameter * 0.5, color);
            crate::ui::icons::paint_ink_centered_text(
                ui.painter(),
                rect.center(),
                avatar_initials(name),
                egui::FontId::proportional((diameter * 0.36).max(10.0)),
                egui::Color32::WHITE,
            );
        }
        if let Some(tex) = self.textures.get(jid) {
            let alpha = (255.0 * fade_t).round().clamp(0.0, 255.0) as u8;
            egui::Image::new((tex.id(), Vec2::splat(diameter)))
                .tint(egui::Color32::from_rgba_unmultiplied(255, 255, 255, alpha))
                .paint_at(ui, rect);
        }
    }
}

/// Decodes image bytes, center-crops to a square, resizes, and applies an anti-aliased circle alpha mask.
pub fn make_circular_avatar_image(bytes: &[u8], target_px: u32) -> Result<ColorImage, String> {
    let img = image::load_from_memory(bytes).map_err(|e| format!("Decode avatar failed: {e}"))?;
    let (w, h) = img.dimensions();
    let side = w.min(h).max(1);
    let crop_x = (w.saturating_sub(side)) / 2;
    let crop_y = (h.saturating_sub(side)) / 2;
    let cropped = img.crop_imm(crop_x, crop_y, side, side);
    let resized = cropped.resize_exact(target_px, target_px, FilterType::Triangle);
    let mut rgba = resized.to_rgba8();

    let center = target_px as f32 / 2.0;
    let radius = center;
    let feather = 1.25_f32;

    for (x, y, px) in rgba.enumerate_pixels_mut() {
        let dx = x as f32 + 0.5 - center;
        let dy = y as f32 + 0.5 - center;
        let dist = (dx * dx + dy * dy).sqrt();
        if dist >= radius {
            px.0[3] = 0;
        } else if dist > radius - feather {
            let coverage = ((radius - dist) / feather).clamp(0.0, 1.0);
            px.0[3] = ((px.0[3] as f32) * coverage).round() as u8;
        }
    }

    Ok(ColorImage::from_rgba_unmultiplied(
        [target_px as usize, target_px as usize],
        rgba.as_raw(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};

    #[test]
    fn circular_mask_clears_corners_and_keeps_center() {
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(40, 40, Rgba([20, 120, 220, 255]));
        let mut buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png).unwrap();

        let out = make_circular_avatar_image(buf.get_ref(), 96).unwrap();
        assert_eq!(out.resolution(), [96, 96]);
        let pixels = out.pixels();
        assert_eq!(pixels[0].a(), 0);
        assert_eq!(pixels[95].a(), 0);
        assert_eq!(pixels[48 * 96 + 48].a(), 255);
    }
}
