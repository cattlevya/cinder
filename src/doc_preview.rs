use egui::ColorImage;
use flate2::read::DeflateDecoder;
use image::GenericImageView;
use roxmltree::{Document as XmlDoc, Node};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;

const ZIP_MAX_ENTRIES: usize = 2048;
const ZIP_MAX_TEXT_ENTRY_BYTES: usize = 16 * 1024 * 1024;
const ZIP_MAX_IMAGE_ENTRY_BYTES: usize = 8 * 1024 * 1024;
const TEXT_PREVIEW_MAX_BYTES: usize = 512 * 1024;
const SHEET_MAX_ROWS: usize = 500;
const SHEET_MAX_COLS: usize = 40;
const A4_ASPECT: f32 = 1.4142;
const SLIDE_ASPECT: f32 = 9.0 / 16.0;
const PAGE_CHAR_BUDGET: usize = 2600;
const PAGE_BLOCK_BUDGET: usize = 26;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocAlign {
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocRun {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub code: bool,
    pub size_pt: Option<u16>,
    pub color: Option<[u8; 3]>,
}

impl DocRun {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            code: false,
            size_pt: None,
            color: None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum DocBlock {
    Paragraph {
        align: DocAlign,
        heading: Option<u8>,
        list_prefix: Option<String>,
        runs: Vec<DocRun>,
        space_before: f32,
        space_after: f32,
    },
    Table {
        rows: Vec<Vec<String>>,
        has_header: bool,
    },
    Image {
        key: String,
    },
    CodeBlock {
        text: String,
    },
    HorizontalRule,
}

#[derive(Debug, Clone)]
pub struct DocSheetPage {
    pub aspect_ratio: f32,
    pub blocks: Vec<DocBlock>,
}

#[derive(Debug, Clone)]
pub struct SpreadsheetSheet {
    pub name: String,
    pub rows: Vec<Vec<String>>,
    pub col_count: usize,
    pub truncated_note: Option<String>,
}

#[derive(Debug, Clone)]
pub enum ParsedDocument {
    Pages {
        format_label: String,
        pages: Vec<DocSheetPage>,
        embedded_images: HashMap<String, ColorImage>,
        notice: Option<String>,
    },
    Spreadsheet {
        format_label: String,
        sheets: Vec<SpreadsheetSheet>,
    },
    Image {
        format_label: String,
        image: ColorImage,
    },
    ArchiveList {
        format_label: String,
        entries: Vec<(String, u64)>,
    },
    Unsupported {
        format_label: String,
        reason: String,
    },
}

pub enum PdfWorkerEvent {
    Loaded {
        page_count: u32,
        page_aspects: Vec<f32>,
    },
    PageRendered {
        page_index: u32,
        width_px: u32,
        image: ColorImage,
    },
    Error(String),
}

enum PdfWorkerCmd {
    RenderPage { page_index: u32, width_px: u32 },
}

pub struct PdfPreviewHandle {
    cmd_tx: Option<Sender<PdfWorkerCmd>>,
    pub evt_rx: Receiver<PdfWorkerEvent>,
}

impl Drop for PdfPreviewHandle {
    fn drop(&mut self) {
        self.cmd_tx.take();
    }
}

impl PdfPreviewHandle {
    pub fn open(bytes: Arc<Vec<u8>>, ctx: egui::Context) -> Self {
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<PdfWorkerCmd>();
        let (evt_tx, evt_rx) = std::sync::mpsc::channel::<PdfWorkerEvent>();

        std::thread::Builder::new()
            .name("cinder-pdf-preview".to_string())
            .spawn(move || {
                run_pdf_worker(bytes, cmd_rx, evt_tx, ctx);
            })
            .ok();

        Self {
            cmd_tx: Some(cmd_tx),
            evt_rx,
        }
    }

    pub fn request_page(&self, page_index: u32, width_px: u32) {
        if let Some(tx) = &self.cmd_tx {
            let _ = tx.send(PdfWorkerCmd::RenderPage {
                page_index,
                width_px: width_px.clamp(240, 2560),
            });
        }
    }
}

pub fn is_pdf_document(filename: &str, mime_type: &str, bytes: &[u8]) -> bool {
    if bytes.starts_with(b"%PDF-") {
        return true;
    }
    let ext = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    ext == "pdf" || mime_type.eq_ignore_ascii_case("application/pdf")
}

#[cfg(windows)]
mod win_pdf {
    use super::{ColorImage, PdfWorkerCmd, PdfWorkerEvent};
    use std::io::Cursor;
    use std::sync::mpsc::{Receiver, Sender, TryRecvError};
    use std::sync::Arc;
    use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
    use windows::Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream};
    use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
    use windows::UI::Color;
    use windows::core::HRESULT;

    const RPC_E_CHANGED_MODE: HRESULT = HRESULT(0x80010106u32 as i32);
    const MAX_RENDER_STREAM_BYTES: usize = 64 * 1024 * 1024;

    struct WinRtApartmentGuard {
        should_uninit: bool,
    }

    impl WinRtApartmentGuard {
        fn enter() -> Result<Self, String> {
            match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
                Ok(()) => Ok(Self {
                    should_uninit: true,
                }),
                Err(err) if err.code() == RPC_E_CHANGED_MODE => Ok(Self {
                    should_uninit: false,
                }),
                Err(err) => Err(format!("WinRT initialization failed: {err}")),
            }
        }
    }

    impl Drop for WinRtApartmentGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { RoUninitialize() };
            }
        }
    }

    fn load_pdf_document(bytes: &[u8]) -> Result<PdfDocument, String> {
        let stream = InMemoryRandomAccessStream::new()
            .map_err(|e| format!("Could not create PDF memory stream: {e}"))?;
        let out = stream
            .GetOutputStreamAt(0)
            .map_err(|e| format!("Could not open PDF stream writer: {e}"))?;
        let writer = DataWriter::CreateDataWriter(&out)
            .map_err(|e| format!("Could not initialize PDF stream writer: {e}"))?;
        writer
            .WriteBytes(bytes)
            .map_err(|e| format!("Could not buffer PDF bytes: {e}"))?;
        writer
            .StoreAsync()
            .map_err(|e| format!("PDF stream store failed: {e}"))?
            .join()
            .map_err(|e| format!("PDF stream store join failed: {e}"))?;
        writer
            .FlushAsync()
            .map_err(|e| format!("PDF stream flush failed: {e}"))?
            .join()
            .map_err(|e| format!("PDF stream flush join failed: {e}"))?;
        let _ = writer.DetachStream();
        stream
            .Seek(0)
            .map_err(|e| format!("PDF stream seek failed: {e}"))?;

        match PdfDocument::LoadFromStreamAsync(&stream)
            .and_then(|op| op.join())
        {
            Ok(doc) => Ok(doc),
            Err(err) => {
                let code = err.code().0 as u32;
                // E_ACCESSDENIED (0x80070005) or wrong password on encrypted PDF
                if code == 0x80070005 || err.message().to_ascii_lowercase().contains("password") {
                    Err("This PDF is password-protected. Save or open externally to enter the password.".to_string())
                } else {
                    Err(format!("Could not parse PDF document: {err}"))
                }
            }
        }
    }

    fn render_page_png_bytes(
        doc: &PdfDocument,
        page_index: u32,
        target_width: u32,
    ) -> Result<(Vec<u8>, u32, u32), String> {
        let page = doc
            .GetPage(page_index)
            .map_err(|e| format!("Could not load PDF page {}: {e}", page_index + 1))?;
        let size = page
            .Size()
            .map_err(|e| format!("Could not read PDF page size: {e}"))?;
        let w_pts = size.Width.max(1.0);
        let h_pts = size.Height.max(1.0);
        let target_w = target_width.clamp(120, 2560);
        let target_h = ((target_w as f32) * (h_pts / w_pts))
            .round()
            .clamp(120.0, 3840.0) as u32;

        let options = PdfPageRenderOptions::new()
            .map_err(|e| format!("Could not allocate PDF render options: {e}"))?;
        options
            .SetDestinationWidth(target_w)
            .map_err(|e| format!("SetDestinationWidth failed: {e}"))?;
        options
            .SetDestinationHeight(target_h)
            .map_err(|e| format!("SetDestinationHeight failed: {e}"))?;
        options
            .SetBackgroundColor(Color {
                A: 255,
                R: 255,
                G: 255,
                B: 255,
            })
            .map_err(|e| format!("SetBackgroundColor failed: {e}"))?;
        options
            .SetIsIgnoringHighContrast(true)
            .map_err(|e| format!("SetIsIgnoringHighContrast failed: {e}"))?;

        let out_stream = InMemoryRandomAccessStream::new()
            .map_err(|e| format!("Could not allocate PDF render stream: {e}"))?;
        page.RenderWithOptionsToStreamAsync(&out_stream, &options)
            .map_err(|e| format!("PDF page render failed: {e}"))?
            .join()
            .map_err(|e| format!("PDF page render join failed: {e}"))?;

        let byte_len = out_stream
            .Size()
            .map_err(|e| format!("Could not read rendered PDF stream size: {e}"))?;
        if byte_len == 0 || (byte_len as usize) > MAX_RENDER_STREAM_BYTES {
            return Err("Rendered PDF page stream out of bounds".to_string());
        }
        out_stream
            .Seek(0)
            .map_err(|e| format!("Could not rewind PDF render stream: {e}"))?;
        let input = out_stream
            .GetInputStreamAt(0)
            .map_err(|e| format!("Could not read PDF render stream: {e}"))?;
        let reader = DataReader::CreateDataReader(&input)
            .map_err(|e| format!("Could not create PDF DataReader: {e}"))?;
        let loaded = reader
            .LoadAsync(byte_len as u32)
            .map_err(|e| format!("PDF DataReader load failed: {e}"))?
            .join()
            .map_err(|e| format!("PDF DataReader join failed: {e}"))?;
        let mut raw = vec![0u8; loaded as usize];
        reader
            .ReadBytes(&mut raw)
            .map_err(|e| format!("PDF DataReader ReadBytes failed: {e}"))?;
        let _ = reader.DetachStream();
        Ok((raw, target_w, target_h))
    }

    pub fn run_worker(
        bytes: Arc<Vec<u8>>,
        cmd_rx: Receiver<PdfWorkerCmd>,
        evt_tx: Sender<PdfWorkerEvent>,
        ctx: egui::Context,
    ) {
        let _guard = match WinRtApartmentGuard::enter() {
            Ok(g) => g,
            Err(err) => {
                let _ = evt_tx.send(PdfWorkerEvent::Error(err));
                ctx.request_repaint();
                return;
            }
        };

        let doc = match load_pdf_document(&bytes) {
            Ok(d) => d,
            Err(err) => {
                let _ = evt_tx.send(PdfWorkerEvent::Error(err));
                ctx.request_repaint();
                return;
            }
        };

        if doc.IsPasswordProtected().unwrap_or(false) {
            let _ = evt_tx.send(PdfWorkerEvent::Error(
                "This PDF is password-protected. Save or open externally to enter the password."
                    .to_string(),
            ));
            ctx.request_repaint();
            return;
        }

        let page_count = doc.PageCount().unwrap_or(0);
        if page_count == 0 {
            let _ = evt_tx.send(PdfWorkerEvent::Error(
                "This PDF contains no pages.".to_string(),
            ));
            ctx.request_repaint();
            return;
        }

        let capped_probe = page_count.min(200);
        let mut page_aspects = Vec::with_capacity(page_count as usize);
        let mut last_aspect = super::A4_ASPECT;
        for idx in 0..capped_probe {
            if let Ok(page) = doc.GetPage(idx)
                && let Ok(sz) = page.Size()
                && sz.Width > 1.0
                && sz.Height > 1.0
            {
                last_aspect = (sz.Height / sz.Width).clamp(0.4, 3.0);
            }
            page_aspects.push(last_aspect);
        }
        while page_aspects.len() < page_count as usize {
            page_aspects.push(last_aspect);
        }

        if evt_tx
            .send(PdfWorkerEvent::Loaded {
                page_count,
                page_aspects,
            })
            .is_err()
        {
            return;
        }
        ctx.request_repaint();

        while let Ok(first_cmd) = cmd_rx.recv() {
            let mut latest_per_page: Vec<(u32, u32)> = Vec::new();
            let push_cmd = |list: &mut Vec<(u32, u32)>, cmd: PdfWorkerCmd| match cmd {
                PdfWorkerCmd::RenderPage {
                    page_index,
                    width_px,
                } => {
                    if let Some(existing) = list.iter_mut().find(|(p, _)| *p == page_index) {
                        existing.1 = width_px;
                    } else {
                        list.push((page_index, width_px));
                    }
                }
            };
            push_cmd(&mut latest_per_page, first_cmd);
            loop {
                match cmd_rx.try_recv() {
                    Ok(cmd) => push_cmd(&mut latest_per_page, cmd),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                }
            }

            for (page_index, width_px) in latest_per_page {
                if page_index >= page_count {
                    continue;
                }
                if let Ok((png_bytes, _, _)) = render_page_png_bytes(&doc, page_index, width_px)
                    && let Ok(img) = image::load_from_memory(&png_bytes)
                {
                    let rgba = img.to_rgba8();
                    let w = rgba.width() as usize;
                    let h = rgba.height() as usize;
                    let color_img = ColorImage::from_rgba_unmultiplied([w, h], rgba.as_raw());
                    if evt_tx
                        .send(PdfWorkerEvent::PageRendered {
                            page_index,
                            width_px,
                            image: color_img,
                        })
                        .is_err()
                    {
                        return;
                    }
                    ctx.request_repaint();
                }
            }
        }
    }

    pub fn extract_page_count_and_thumbnail(
        bytes: &[u8],
        max_width: u32,
    ) -> Option<(Vec<u8>, u32, u32, u32)> {
        let _guard = WinRtApartmentGuard::enter().ok()?;
        let doc = load_pdf_document(bytes).ok()?;
        if doc.IsPasswordProtected().unwrap_or(false) {
            return None;
        }
        let page_count = doc.PageCount().ok()?;
        if page_count == 0 {
            return None;
        }
        let (png_bytes, _, _) = render_page_png_bytes(&doc, 0, max_width.clamp(160, 480)).ok()?;
        let dyn_img = image::load_from_memory(&png_bytes).ok()?;
        let rgb = dyn_img.to_rgb8();
        let tw = rgb.width();
        let th = rgb.height();
        let mut jpg = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg, 78);
        encoder.encode_image(&rgb).ok()?;
        let _ = Cursor::new(&jpg);
        Some((jpg, tw, th, page_count))
    }
}

fn run_pdf_worker(
    bytes: Arc<Vec<u8>>,
    cmd_rx: Receiver<PdfWorkerCmd>,
    evt_tx: Sender<PdfWorkerEvent>,
    ctx: egui::Context,
) {
    #[cfg(windows)]
    {
        win_pdf::run_worker(bytes, cmd_rx, evt_tx, ctx);
    }
    #[cfg(not(windows))]
    {
        let _ = (bytes, cmd_rx);
        let _ = evt_tx.send(PdfWorkerEvent::Error(
            "In-app PDF preview is currently supported on Windows.".to_string(),
        ));
        ctx.request_repaint();
    }
}

/// Extracts `(jpeg_thumbnail_bytes, thumb_width, thumb_height, page_count)` for a PDF buffer.
pub fn extract_pdf_page_count_and_thumbnail(
    bytes: &[u8],
    max_width: u32,
) -> Option<(Vec<u8>, u32, u32, u32)> {
    #[cfg(windows)]
    {
        win_pdf::extract_page_count_and_thumbnail(bytes, max_width)
    }
    #[cfg(not(windows))]
    {
        let _ = (bytes, max_width);
        None
    }
}

#[derive(Clone)]
struct ZipCentralEntry {
    name: String,
    compression_method: u16,
    compressed_size: u64,
    uncompressed_size: u64,
    local_header_offset: u64,
}

pub struct ZipArchiveReader<'a> {
    data: &'a [u8],
    entries: Vec<ZipCentralEntry>,
}

fn read_u16_le(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32_le(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

impl<'a> ZipArchiveReader<'a> {
    pub fn from_bytes(data: &'a [u8]) -> Result<Self, String> {
        if data.len() < 22 {
            return Err("File is too small to be a valid ZIP archive.".to_string());
        }
        let search_start = data.len().saturating_sub(22 + 65535);
        let mut eocd_pos = None;
        let mut i = data.len() - 22;
        loop {
            if data.get(i..i + 4) == Some(b"PK\x05\x06") {
                let comment_len = read_u16_le(data, i + 20).unwrap_or(0) as usize;
                if i + 22 + comment_len == data.len() {
                    eocd_pos = Some(i);
                    break;
                }
            }
            if i == search_start {
                break;
            }
            i -= 1;
        }
        let eocd = eocd_pos.ok_or_else(|| "Missing ZIP End of Central Directory.".to_string())?;
        let total_entries = read_u16_le(data, eocd + 10).unwrap_or(0) as usize;
        let cd_size = read_u32_le(data, eocd + 12).unwrap_or(0) as usize;
        let cd_offset = read_u32_le(data, eocd + 16).unwrap_or(0) as usize;

        if cd_offset
            .checked_add(cd_size)
            .is_none_or(|end| end > data.len())
        {
            return Err("Corrupt ZIP central directory offset.".to_string());
        }

        let mut entries = Vec::with_capacity(total_entries.min(ZIP_MAX_ENTRIES));
        let mut pos = cd_offset;
        let cd_end = cd_offset + cd_size;

        while pos + 46 <= cd_end && entries.len() < ZIP_MAX_ENTRIES {
            if data.get(pos..pos + 4) != Some(b"PK\x01\x02") {
                break;
            }
            let method = read_u16_le(data, pos + 10).unwrap_or(0);
            let comp_size = read_u32_le(data, pos + 20).unwrap_or(0) as u64;
            let uncomp_size = read_u32_le(data, pos + 24).unwrap_or(0) as u64;
            let name_len = read_u16_le(data, pos + 28).unwrap_or(0) as usize;
            let extra_len = read_u16_le(data, pos + 30).unwrap_or(0) as usize;
            let comment_len = read_u16_le(data, pos + 32).unwrap_or(0) as usize;
            let local_off = read_u32_le(data, pos + 42).unwrap_or(0) as u64;

            let name_start = pos + 46;
            let next_pos = name_start + name_len + extra_len + comment_len;
            if next_pos > cd_end {
                break;
            }
            let raw_name = &data[name_start..name_start + name_len];
            let name = String::from_utf8_lossy(raw_name).replace('\\', "/");
            entries.push(ZipCentralEntry {
                name,
                compression_method: method,
                compressed_size: comp_size,
                uncompressed_size: uncomp_size,
                local_header_offset: local_off,
            });
            pos = next_pos;
        }

        Ok(Self { data, entries })
    }

    pub fn entries(&self) -> Vec<(String, u64)> {
        self.entries
            .iter()
            .filter(|e| !e.name.ends_with('/'))
            .map(|e| (e.name.clone(), e.uncompressed_size))
            .collect()
    }

    pub fn has_entry(&self, target: &str) -> bool {
        self.entries
            .iter()
            .any(|e| e.name.eq_ignore_ascii_case(target))
    }

    pub fn read_entry(&self, target: &str, max_bytes: usize) -> Option<Vec<u8>> {
        let entry = self
            .entries
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(target))?;
        let off = entry.local_header_offset as usize;
        if self.data.get(off..off + 4) != Some(b"PK\x03\x04") {
            return None;
        }
        let local_name_len = read_u16_le(self.data, off + 26)? as usize;
        let local_extra_len = read_u16_le(self.data, off + 28)? as usize;
        let data_start = off.checked_add(30 + local_name_len + local_extra_len)?;
        let comp_len = usize::try_from(entry.compressed_size).ok()?;
        let data_end = data_start.checked_add(comp_len)?;
        let compressed_slice = self.data.get(data_start..data_end)?;

        if entry.uncompressed_size > (max_bytes as u64).saturating_mul(2)
            && entry.uncompressed_size != u32::MAX as u64
        {
            return None;
        }

        match entry.compression_method {
            0 => {
                if compressed_slice.len() > max_bytes {
                    None
                } else {
                    Some(compressed_slice.to_vec())
                }
            }
            8 => {
                let mut decoder = DeflateDecoder::new(compressed_slice);
                let mut out = Vec::new();
                let mut limited = (&mut decoder).take((max_bytes + 1) as u64);
                limited.read_to_end(&mut out).ok()?;
                if out.len() > max_bytes {
                    out.truncate(max_bytes);
                }
                Some(out)
            }
            _ => None,
        }
    }
}

pub fn parse_document_bytes(filename: &str, mime_type: &str, bytes: &[u8]) -> ParsedDocument {
    let ext = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if bytes.is_empty() {
        return ParsedDocument::Unsupported {
            format_label: format_badge_for(&ext),
            reason: "This document appears to be empty.".to_string(),
        };
    }

    // Image sent as Document
    if matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp"
    ) || mime_type.starts_with("image/")
        || looks_like_image_magic(bytes)
    {
        if let Ok(dyn_img) = image::load_from_memory(bytes) {
            let resized = if dyn_img.width() > 2200 || dyn_img.height() > 2200 {
                dyn_img.resize(2200, 2200, image::imageops::FilterType::Triangle)
            } else {
                dyn_img
            };
            let (w, h) = resized.dimensions();
            let rgba = resized.to_rgba8();
            return ParsedDocument::Image {
                format_label: if ext.is_empty() {
                    "Image".to_string()
                } else {
                    ext.to_ascii_uppercase()
                },
                image: ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba.as_raw()),
            };
        }
    }

    if bytes.starts_with(b"PK\x03\x04") {
        if let Ok(zip) = ZipArchiveReader::from_bytes(bytes) {
            if ext == "docx"
                || zip.has_entry("word/document.xml")
                || mime_type.contains("wordprocessingml")
            {
                return parse_docx(&zip);
            }
            if ext == "xlsx"
                || zip.has_entry("xl/workbook.xml")
                || mime_type.contains("spreadsheetml")
            {
                return parse_xlsx(&zip);
            }
            if ext == "pptx"
                || zip.has_entry("ppt/presentation.xml")
                || mime_type.contains("presentationml")
            {
                return parse_pptx(&zip);
            }
            if matches!(ext.as_str(), "odt" | "ods" | "odp") || zip.has_entry("content.xml") {
                return parse_opendocument(&zip, &ext);
            }
            return ParsedDocument::ArchiveList {
                format_label: if ext.is_empty() {
                    "ZIP".to_string()
                } else {
                    ext.to_ascii_uppercase()
                },
                entries: zip.entries(),
            };
        }
    }

    if ext == "rtf" || bytes.starts_with(b"{\\rtf") || mime_type.contains("rtf") {
        return parse_rtf(bytes);
    }

    if ext == "csv" || ext == "tsv" || mime_type == "text/csv" {
        let delim = if ext == "tsv" { '\t' } else { ',' };
        return parse_delimited_table(
            bytes,
            delim,
            if ext == "tsv" { "TSV" } else { "CSV" },
        );
    }

    if matches!(ext.as_str(), "md" | "markdown") || mime_type == "text/markdown" {
        return parse_markdown(bytes);
    }

    if ext == "doc" || bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]) {
        return parse_legacy_ole2_text(bytes, &ext);
    }

    if is_text_extension(&ext, mime_type) || looks_mostly_text(bytes) {
        return parse_plain_or_code_text(bytes, &ext);
    }

    ParsedDocument::Unsupported {
        format_label: format_badge_for(&ext),
        reason: format!(
            "In-app preview is not available for .{} files yet. You can save or open it with an installed app.",
            if ext.is_empty() { "bin" } else { &ext }
        ),
    }
}

fn format_badge_for(ext: &str) -> String {
    if ext.is_empty() {
        "FILE".to_string()
    } else {
        ext.to_ascii_uppercase()
    }
}

fn looks_like_image_magic(b: &[u8]) -> bool {
    b.starts_with(b"\x89PNG\r\n\x1A\n")
        || b.starts_with(b"\xFF\xD8\xFF")
        || b.starts_with(b"GIF87a")
        || b.starts_with(b"GIF89a")
        || (b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP")
}

fn is_text_extension(ext: &str, mime: &str) -> bool {
    mime.starts_with("text/")
        || mime.contains("json")
        || mime.contains("xml")
        || mime.contains("yaml")
        || matches!(
            ext,
            "txt"
                | "log"
                | "json"
                | "xml"
                | "yaml"
                | "yml"
                | "toml"
                | "ini"
                | "cfg"
                | "conf"
                | "env"
                | "rs"
                | "py"
                | "js"
                | "jsx"
                | "ts"
                | "tsx"
                | "java"
                | "kt"
                | "c"
                | "cpp"
                | "h"
                | "hpp"
                | "cs"
                | "go"
                | "rb"
                | "php"
                | "sql"
                | "sh"
                | "ps1"
                | "bat"
                | "html"
                | "css"
                | "scss"
                | "gitignore"
        )
}

fn looks_mostly_text(bytes: &[u8]) -> bool {
    let sample = &bytes[..bytes.len().min(4096)];
    if sample.is_empty() {
        return false;
    }
    if sample.starts_with(b"\xFF\xFE") || sample.starts_with(b"\xFE\xFF") {
        return true;
    }
    if sample.contains(&0) {
        return false;
    }
    let bad = sample
        .iter()
        .filter(|&&b| b < 0x09 || (b > 0x0D && b < 0x20 && b != 0x1B))
        .count();
    bad * 100 <= sample.len() * 2
}

fn decode_text_bom(bytes: &[u8]) -> (String, bool) {
    let capped = &bytes[..bytes.len().min(TEXT_PREVIEW_MAX_BYTES)];
    let truncated = bytes.len() > TEXT_PREVIEW_MAX_BYTES;
    if capped.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return (String::from_utf8_lossy(&capped[3..]).into_owned(), truncated);
    }
    if capped.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = capped[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return (String::from_utf16_lossy(&units), truncated);
    }
    if capped.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = capped[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return (String::from_utf16_lossy(&units), truncated);
    }
    (String::from_utf8_lossy(capped).into_owned(), truncated)
}

#[derive(Default, Clone)]
struct DocxStyleDef {
    heading: Option<u8>,
    bold: bool,
    italic: bool,
    size_pt: Option<u16>,
    color: Option<[u8; 3]>,
    align: Option<DocAlign>,
}

fn attr_val<'a>(node: Node<'a, 'a>, suffix: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name() == suffix || a.name().ends_with(&format!(":{suffix}")))
        .map(|a| a.value())
}

fn has_child_named<'a>(node: Node<'a, 'a>, name: &str) -> bool {
    node.children().any(|c| c.tag_name().name() == name)
}

fn first_child_named<'a>(node: Node<'a, 'a>, name: &str) -> Option<Node<'a, 'a>> {
    node.children().find(|c| c.tag_name().name() == name)
}

fn parse_hex_rgb(hex: &str) -> Option<[u8; 3]> {
    let clean = hex.trim().trim_start_matches('#');
    if clean.eq_ignore_ascii_case("auto") || clean.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
    let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
    let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
    // Keep very light/white text legible on white paper sheet
    if r > 235 && g > 235 && b > 235 {
        return None;
    }
    Some([r, g, b])
}

fn parse_docx_on_off(node: Node<'_, '_>) -> bool {
    match attr_val(node, "val") {
        None => true,
        Some(v) => !matches!(v.to_ascii_lowercase().as_str(), "0" | "false" | "off"),
    }
}

fn parse_docx_styles(xml_bytes: &[u8]) -> HashMap<String, DocxStyleDef> {
    let mut map = HashMap::new();
    let Ok(xml_str) = std::str::from_utf8(xml_bytes) else {
        return map;
    };
    let Ok(doc) = XmlDoc::parse(xml_str) else {
        return map;
    };
    for node in doc.descendants() {
        if node.tag_name().name() != "style" {
            continue;
        }
        let Some(style_id) = attr_val(node, "styleId") else {
            continue;
        };
        let mut def = DocxStyleDef::default();
        let name_str = first_child_named(node, "name")
            .and_then(|n| attr_val(n, "val"))
            .unwrap_or(style_id);
        def.heading = infer_heading_level(style_id, name_str);

        if let Some(ppr) = first_child_named(node, "pPr")
            && let Some(jc) = first_child_named(ppr, "jc")
            && let Some(val) = attr_val(jc, "val")
        {
            def.align = parse_docx_align(val);
        }
        if let Some(rpr) = first_child_named(node, "rPr") {
            if let Some(b) = first_child_named(rpr, "b") {
                def.bold = parse_docx_on_off(b);
            }
            if let Some(it) = first_child_named(rpr, "i") {
                def.italic = parse_docx_on_off(it);
            }
            if let Some(sz) = first_child_named(rpr, "sz")
                && let Some(half_pts) = attr_val(sz, "val").and_then(|v| v.parse::<u16>().ok())
            {
                def.size_pt = Some((half_pts / 2).clamp(8, 48));
            }
            if let Some(col) = first_child_named(rpr, "color")
                && let Some(v) = attr_val(col, "val")
            {
                def.color = parse_hex_rgb(v);
            }
        }
        map.insert(style_id.to_string(), def);
    }
    map
}

fn infer_heading_level(style_id: &str, style_name: &str) -> Option<u8> {
    let lower_id = style_id.to_ascii_lowercase();
    let lower_name = style_name.to_ascii_lowercase();
    for s in [lower_id.as_str(), lower_name.as_str()] {
        if s == "title" {
            return Some(1);
        }
        if s == "subtitle" {
            return Some(2);
        }
        if let Some(rest) = s.strip_prefix("heading") {
            let trimmed = rest.trim();
            if let Ok(lvl) = trimmed.parse::<u8>() {
                return Some(lvl.clamp(1, 6));
            }
        }
    }
    None
}

fn parse_docx_align(val: &str) -> Option<DocAlign> {
    match val.to_ascii_lowercase().as_str() {
        "center" => Some(DocAlign::Center),
        "right" | "end" => Some(DocAlign::Right),
        "both" | "distribute" => Some(DocAlign::Justify),
        "left" | "start" => Some(DocAlign::Left),
        _ => None,
    }
}

fn parse_rels_map(xml_bytes: &[u8]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(xml_str) = std::str::from_utf8(xml_bytes) else {
        return out;
    };
    let Ok(doc) = XmlDoc::parse(xml_str) else {
        return out;
    };
    for node in doc.descendants() {
        if node.tag_name().name() == "Relationship"
            && let (Some(id), Some(target)) = (node.attribute("Id"), node.attribute("Target"))
        {
            out.insert(id.to_string(), target.replace('\\', "/"));
        }
    }
    out
}

fn decode_zip_image(zip: &ZipArchiveReader<'_>, entry_path: &str) -> Option<ColorImage> {
    let raw = zip.read_entry(entry_path, ZIP_MAX_IMAGE_ENTRY_BYTES)?;
    let dyn_img = image::load_from_memory(&raw).ok()?;
    let resized = if dyn_img.width() > 1400 || dyn_img.height() > 1400 {
        dyn_img.resize(1400, 1400, image::imageops::FilterType::Triangle)
    } else {
        dyn_img
    };
    let (w, h) = resized.dimensions();
    let rgba = resized.to_rgba8();
    Some(ColorImage::from_rgba_unmultiplied(
        [w as usize, h as usize],
        rgba.as_raw(),
    ))
}

fn resolve_rel_path(base_dir: &str, target: &str) -> String {
    if let Some(stripped) = target.strip_prefix('/') {
        return stripped.to_string();
    }
    let mut parts: Vec<&str> = if base_dir.is_empty() {
        Vec::new()
    } else {
        base_dir.split('/').filter(|s| !s.is_empty()).collect()
    };
    for seg in target.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

enum DocxItem {
    Block(DocBlock),
    PageBreak,
}

fn parse_docx_paragraph(
    p_node: Node<'_, '_>,
    styles: &HashMap<String, DocxStyleDef>,
    rels: &HashMap<String, String>,
    zip: &ZipArchiveReader<'_>,
    embedded_images: &mut HashMap<String, ColorImage>,
    items_out: &mut Vec<DocxItem>,
) {
    let mut style_def = None;
    let mut align = DocAlign::Left;
    let mut is_list = false;
    let mut indent_level = 0usize;
    let mut has_bottom_border = false;

    if let Some(ppr) = first_child_named(p_node, "pPr") {
        if let Some(ps) = first_child_named(ppr, "pStyle")
            && let Some(sid) = attr_val(ps, "val")
        {
            style_def = styles.get(sid).cloned().or_else(|| {
                infer_heading_level(sid, sid).map(|h| DocxStyleDef {
                    heading: Some(h),
                    ..Default::default()
                })
            });
        }
        if let Some(ref sd) = style_def
            && let Some(a) = sd.align
        {
            align = a;
        }
        if let Some(jc) = first_child_named(ppr, "jc")
            && let Some(val) = attr_val(jc, "val")
            && let Some(a) = parse_docx_align(val)
        {
            align = a;
        }
        if let Some(num_pr) = first_child_named(ppr, "numPr") {
            is_list = true;
            if let Some(ilvl) = first_child_named(num_pr, "ilvl")
                && let Some(v) = attr_val(ilvl, "val").and_then(|s| s.parse::<usize>().ok())
            {
                indent_level = v.min(4);
            }
        }
        if let Some(pbdr) = first_child_named(ppr, "pBdr")
            && has_child_named(pbdr, "bottom")
        {
            has_bottom_border = true;
        }
    }

    let heading = style_def.as_ref().and_then(|s| s.heading);
    let mut runs: Vec<DocRun> = Vec::new();
    let mut pending_images: Vec<String> = Vec::new();

    for child in p_node.children() {
        let tag = child.tag_name().name();
        if tag == "r" || tag == "hyperlink" {
            let r_nodes: Vec<Node<'_, '_>> = if tag == "hyperlink" {
                child
                    .children()
                    .filter(|c| c.tag_name().name() == "r")
                    .collect()
            } else {
                vec![child]
            };

            for r in r_nodes {
                let mut bold = style_def.as_ref().is_some_and(|s| s.bold);
                let mut italic = style_def.as_ref().is_some_and(|s| s.italic);
                let mut underline = false;
                let mut strike = false;
                let mut size_pt = style_def.as_ref().and_then(|s| s.size_pt);
                let mut color = style_def.as_ref().and_then(|s| s.color);

                if let Some(rpr) = first_child_named(r, "rPr") {
                    if let Some(b) = first_child_named(rpr, "b") {
                        bold = parse_docx_on_off(b);
                    }
                    if let Some(it) = first_child_named(rpr, "i") {
                        italic = parse_docx_on_off(it);
                    }
                    if let Some(u) = first_child_named(rpr, "u") {
                        let val = attr_val(u, "val").unwrap_or("single");
                        underline = !val.eq_ignore_ascii_case("none");
                    }
                    if let Some(st) = first_child_named(rpr, "strike") {
                        strike = parse_docx_on_off(st);
                    }
                    if let Some(sz) = first_child_named(rpr, "sz")
                        && let Some(v) = attr_val(sz, "val").and_then(|s| s.parse::<u16>().ok())
                    {
                        size_pt = Some((v / 2).clamp(8, 48));
                    }
                    if let Some(col) = first_child_named(rpr, "color")
                        && let Some(v) = attr_val(col, "val")
                    {
                        color = parse_hex_rgb(v);
                    }
                }

                for rc in r.children() {
                    match rc.tag_name().name() {
                        "t" | "delText" => {
                            if let Some(txt) = rc.text()
                                && !txt.is_empty()
                            {
                                runs.push(DocRun {
                                    text: txt.to_string(),
                                    bold,
                                    italic,
                                    underline,
                                    strike,
                                    code: false,
                                    size_pt,
                                    color,
                                });
                            }
                        }
                        "tab" => {
                            runs.push(DocRun::plain("    "));
                        }
                        "br" => {
                            if attr_val(rc, "type") == Some("page") {
                                if !runs.is_empty() {
                                    items_out.push(DocxItem::Block(DocBlock::Paragraph {
                                        align,
                                        heading,
                                        list_prefix: None,
                                        runs: std::mem::take(&mut runs),
                                        space_before: 0.0,
                                        space_after: 4.0,
                                    }));
                                }
                                items_out.push(DocxItem::PageBreak);
                            } else {
                                runs.push(DocRun::plain("\n"));
                            }
                        }
                        "lastRenderedPageBreak" => {
                            if runs.is_empty() {
                                items_out.push(DocxItem::PageBreak);
                            }
                        }
                        "drawing" | "pict" => {
                            for desc in rc.descendants() {
                                if (desc.tag_name().name() == "blip"
                                    || desc.tag_name().name() == "imagedata")
                                    && let Some(rid) =
                                        attr_val(desc, "embed").or_else(|| attr_val(desc, "id"))
                                    && let Some(target) = rels.get(rid)
                                {
                                    let resolved = resolve_rel_path("word", target);
                                    if !embedded_images.contains_key(&resolved)
                                        && embedded_images.len() < 32
                                        && let Some(img) = decode_zip_image(zip, &resolved)
                                    {
                                        embedded_images.insert(resolved.clone(), img);
                                    }
                                    if embedded_images.contains_key(&resolved) {
                                        pending_images.push(resolved);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    let list_prefix = if is_list {
        let pad = "  ".repeat(indent_level);
        Some(format!("{pad}•"))
    } else {
        None
    };

    let has_text = runs.iter().any(|r| !r.text.is_empty());
    if has_text {
        let space_before = match heading {
            Some(1) => 8.0,
            Some(_) => 6.0,
            None => 0.0,
        };
        let space_after = match heading {
            Some(_) => 4.0,
            None => 5.0,
        };
        items_out.push(DocxItem::Block(DocBlock::Paragraph {
            align,
            heading,
            list_prefix,
            runs,
            space_before,
            space_after,
        }));
    } else if has_bottom_border {
        items_out.push(DocxItem::Block(DocBlock::HorizontalRule));
    }

    for img_key in pending_images {
        items_out.push(DocxItem::Block(DocBlock::Image { key: img_key }));
    }
}

fn extract_node_plain_text(node: Node<'_, '_>) -> String {
    let mut buf = String::new();
    for desc in node.descendants() {
        match desc.tag_name().name() {
            "t" | "delText" => {
                if let Some(t) = desc.text() {
                    buf.push_str(t);
                }
            }
            "tab" => buf.push(' '),
            "br" => buf.push('\n'),
            "p" => {
                if !buf.is_empty() && !buf.ends_with('\n') {
                    buf.push('\n');
                }
            }
            _ => {}
        }
    }
    buf.trim().to_string()
}

fn parse_docx_table(tbl_node: Node<'_, '_>) -> Option<DocBlock> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    for tr in tbl_node.children().filter(|c| c.tag_name().name() == "tr") {
        let mut cells = Vec::new();
        for tc in tr.children().filter(|c| c.tag_name().name() == "tc") {
            let mut cell_parts = Vec::new();
            for p in tc.children().filter(|c| c.tag_name().name() == "p") {
                let txt = extract_node_plain_text(p);
                if !txt.is_empty() {
                    cell_parts.push(txt);
                }
            }
            cells.push(cell_parts.join("\n"));
        }
        if !cells.is_empty() {
            rows.push(cells);
        }
    }
    if rows.is_empty() {
        None
    } else {
        Some(DocBlock::Table {
            has_header: rows.len() > 1,
            rows,
        })
    }
}

fn paginate_docx_items(items: Vec<DocxItem>) -> Vec<DocSheetPage> {
    let mut pages = Vec::new();
    let mut cur_blocks = Vec::new();
    let mut cur_chars = 0usize;

    for item in items {
        match item {
            DocxItem::PageBreak => {
                if !cur_blocks.is_empty() {
                    pages.push(DocSheetPage {
                        aspect_ratio: A4_ASPECT,
                        blocks: std::mem::take(&mut cur_blocks),
                    });
                    cur_chars = 0;
                }
            }
            DocxItem::Block(block) => {
                let weight = block_char_weight(&block);
                if !cur_blocks.is_empty()
                    && (cur_chars + weight > PAGE_CHAR_BUDGET
                        || cur_blocks.len() >= PAGE_BLOCK_BUDGET)
                {
                    pages.push(DocSheetPage {
                        aspect_ratio: A4_ASPECT,
                        blocks: std::mem::take(&mut cur_blocks),
                    });
                    cur_chars = 0;
                }
                cur_chars += weight;
                cur_blocks.push(block);
            }
        }
    }

    if !cur_blocks.is_empty() || pages.is_empty() {
        pages.push(DocSheetPage {
            aspect_ratio: A4_ASPECT,
            blocks: cur_blocks,
        });
    }
    pages
}

fn block_char_weight(block: &DocBlock) -> usize {
    match block {
        DocBlock::Paragraph { runs, .. } => {
            let chars: usize = runs.iter().map(|r| r.text.len()).sum();
            chars.max(40)
        }
        DocBlock::Table { rows, .. } => (rows.len() * 90).max(120),
        DocBlock::Image { .. } => 650,
        DocBlock::CodeBlock { text } => text.len().max(80),
        DocBlock::HorizontalRule => 30,
    }
}

fn paginate_blocks(blocks: Vec<DocBlock>, aspect_ratio: f32) -> Vec<DocSheetPage> {
    paginate_docx_items(blocks.into_iter().map(DocxItem::Block).collect())
        .into_iter()
        .map(|mut p| {
            p.aspect_ratio = aspect_ratio;
            p
        })
        .collect()
}

fn parse_docx(zip: &ZipArchiveReader<'_>) -> ParsedDocument {
    let Some(doc_xml) = zip.read_entry("word/document.xml", ZIP_MAX_TEXT_ENTRY_BYTES) else {
        return ParsedDocument::Unsupported {
            format_label: "DOCX".to_string(),
            reason: "Missing word/document.xml inside this Word document.".to_string(),
        };
    };
    let Ok(xml_str) = std::str::from_utf8(&doc_xml) else {
        return ParsedDocument::Unsupported {
            format_label: "DOCX".to_string(),
            reason: "Word document XML is not valid UTF-8.".to_string(),
        };
    };
    let Ok(xml) = XmlDoc::parse(xml_str) else {
        return ParsedDocument::Unsupported {
            format_label: "DOCX".to_string(),
            reason: "Could not parse Word document XML.".to_string(),
        };
    };

    let styles = zip
        .read_entry("word/styles.xml", ZIP_MAX_TEXT_ENTRY_BYTES)
        .map(|b| parse_docx_styles(&b))
        .unwrap_or_default();
    let rels = zip
        .read_entry("word/_rels/document.xml.rels", ZIP_MAX_TEXT_ENTRY_BYTES)
        .map(|b| parse_rels_map(&b))
        .unwrap_or_default();

    let mut embedded_images = HashMap::new();
    let mut items = Vec::new();

    if let Some(body) = xml.descendants().find(|n| n.tag_name().name() == "body") {
        for child in body.children() {
            match child.tag_name().name() {
                "p" => parse_docx_paragraph(
                    child,
                    &styles,
                    &rels,
                    zip,
                    &mut embedded_images,
                    &mut items,
                ),
                "tbl" => {
                    if let Some(tbl) = parse_docx_table(child) {
                        items.push(DocxItem::Block(tbl));
                    }
                }
                "sdt" => {
                    for p in child.descendants().filter(|n| n.tag_name().name() == "p") {
                        parse_docx_paragraph(
                            p,
                            &styles,
                            &rels,
                            zip,
                            &mut embedded_images,
                            &mut items,
                        );
                    }
                }
                _ => {}
            }
        }
    }

    let pages = paginate_docx_items(items);
    ParsedDocument::Pages {
        format_label: "DOCX".to_string(),
        pages,
        embedded_images,
        notice: None,
    }
}

fn parse_pptx(zip: &ZipArchiveReader<'_>) -> ParsedDocument {
    let mut slide_paths: Vec<(usize, String)> = zip
        .entries()
        .into_iter()
        .filter_map(|(name, _)| {
            let lower = name.to_ascii_lowercase();
            let rest = lower.strip_prefix("ppt/slides/slide")?;
            let num_str = rest.strip_suffix(".xml")?;
            let num = num_str.parse::<usize>().ok()?;
            Some((num, name))
        })
        .collect();
    slide_paths.sort_by_key(|(n, _)| *n);

    if slide_paths.is_empty() {
        return ParsedDocument::Unsupported {
            format_label: "PPTX".to_string(),
            reason: "No slides found inside this PowerPoint presentation.".to_string(),
        };
    }

    let mut pages = Vec::new();
    let mut embedded_images = HashMap::new();

    for (idx, slide_path) in slide_paths.into_iter().take(120) {
        let Some(raw) = zip.read_entry(&slide_path, ZIP_MAX_TEXT_ENTRY_BYTES) else {
            continue;
        };
        let Ok(xml_str) = std::str::from_utf8(&raw) else {
            continue;
        };
        let Ok(xml) = XmlDoc::parse(xml_str) else {
            continue;
        };

        let slide_file = slide_path.rsplit('/').next().unwrap_or("");
        let rel_path = format!("ppt/slides/_rels/{slide_file}.rels");
        let slide_rels = zip
            .read_entry(&rel_path, ZIP_MAX_TEXT_ENTRY_BYTES)
            .map(|b| parse_rels_map(&b))
            .unwrap_or_default();

        let mut blocks = Vec::new();
        blocks.push(DocBlock::Paragraph {
            align: DocAlign::Left,
            heading: Some(4),
            list_prefix: None,
            runs: vec![DocRun {
                text: format!("Slide {idx}"),
                bold: true,
                italic: false,
                underline: false,
                strike: false,
                code: false,
                size_pt: Some(11),
                color: Some([110, 120, 130]),
            }],
            space_before: 0.0,
            space_after: 4.0,
        });

        let mut is_first_shape = true;
        for node in xml.descendants() {
            match node.tag_name().name() {
                "sp" => {
                    for p in node.descendants().filter(|n| n.tag_name().name() == "p") {
                        let mut runs = Vec::new();
                        let is_title = is_first_shape;
                        for r in p.children().filter(|c| c.tag_name().name() == "r") {
                            let mut bold = is_title;
                            let mut italic = false;
                            if let Some(rpr) = first_child_named(r, "rPr") {
                                if attr_val(rpr, "b") == Some("1") {
                                    bold = true;
                                }
                                if attr_val(rpr, "i") == Some("1") {
                                    italic = true;
                                }
                            }
                            if let Some(t_node) = first_child_named(r, "t")
                                && let Some(txt) = t_node.text()
                                && !txt.is_empty()
                            {
                                runs.push(DocRun {
                                    text: txt.to_string(),
                                    bold,
                                    italic,
                                    underline: false,
                                    strike: false,
                                    code: false,
                                    size_pt: if is_title { Some(18) } else { Some(12) },
                                    color: None,
                                });
                            }
                        }
                        if !runs.is_empty() {
                            blocks.push(DocBlock::Paragraph {
                                align: DocAlign::Left,
                                heading: if is_title { Some(1) } else { None },
                                list_prefix: if !is_title {
                                    Some("•".to_string())
                                } else {
                                    None
                                },
                                runs,
                                space_before: 2.0,
                                space_after: 4.0,
                            });
                            is_first_shape = false;
                        }
                    }
                }
                "tbl" => {
                    let mut rows = Vec::new();
                    for tr in node.children().filter(|c| c.tag_name().name() == "tr") {
                        let mut cells = Vec::new();
                        for tc in tr.children().filter(|c| c.tag_name().name() == "tc") {
                            let mut txt = String::new();
                            for t in tc.descendants().filter(|n| n.tag_name().name() == "t") {
                                if let Some(s) = t.text() {
                                    if !txt.is_empty() {
                                        txt.push(' ');
                                    }
                                    txt.push_str(s);
                                }
                            }
                            cells.push(txt.trim().to_string());
                        }
                        if !cells.is_empty() {
                            rows.push(cells);
                        }
                    }
                    if !rows.is_empty() {
                        blocks.push(DocBlock::Table {
                            has_header: rows.len() > 1,
                            rows,
                        });
                    }
                }
                "blip" => {
                    if let Some(rid) = attr_val(node, "embed")
                        && let Some(target) = slide_rels.get(rid)
                    {
                        let resolved = resolve_rel_path("ppt/slides", target);
                        if !embedded_images.contains_key(&resolved)
                            && embedded_images.len() < 32
                            && let Some(img) = decode_zip_image(zip, &resolved)
                        {
                            embedded_images.insert(resolved.clone(), img);
                        }
                        if embedded_images.contains_key(&resolved) {
                            blocks.push(DocBlock::Image { key: resolved });
                        }
                    }
                }
                _ => {}
            }
        }

        pages.push(DocSheetPage {
            aspect_ratio: SLIDE_ASPECT,
            blocks,
        });
    }

    ParsedDocument::Pages {
        format_label: "PPTX".to_string(),
        pages,
        embedded_images,
        notice: None,
    }
}

fn col_ref_to_index(cell_ref: &str) -> Option<usize> {
    let mut col = 0usize;
    let mut saw_alpha = false;
    for b in cell_ref.bytes() {
        if b.is_ascii_alphabetic() {
            saw_alpha = true;
            col = col * 26 + ((b.to_ascii_uppercase() - b'A') as usize + 1);
        } else {
            break;
        }
    }
    saw_alpha.then(|| col.saturating_sub(1))
}

fn parse_xlsx_shared_strings(xml_bytes: &[u8]) -> Vec<String> {
    let mut strings = Vec::new();
    let Ok(xml_str) = std::str::from_utf8(xml_bytes) else {
        return strings;
    };
    let Ok(doc) = XmlDoc::parse(xml_str) else {
        return strings;
    };
    for si in doc.descendants().filter(|n| n.tag_name().name() == "si") {
        let mut s = String::new();
        for t in si.descendants().filter(|n| n.tag_name().name() == "t") {
            if let Some(txt) = t.text() {
                s.push_str(txt);
            }
        }
        strings.push(s);
    }
    strings
}

fn parse_xlsx(zip: &ZipArchiveReader<'_>) -> ParsedDocument {
    let Some(wb_raw) = zip.read_entry("xl/workbook.xml", ZIP_MAX_TEXT_ENTRY_BYTES) else {
        return ParsedDocument::Unsupported {
            format_label: "XLSX".to_string(),
            reason: "Missing xl/workbook.xml inside this Excel workbook.".to_string(),
        };
    };
    let Ok(wb_str) = std::str::from_utf8(&wb_raw) else {
        return ParsedDocument::Unsupported {
            format_label: "XLSX".to_string(),
            reason: "Excel workbook XML is invalid UTF-8.".to_string(),
        };
    };
    let Ok(wb_doc) = XmlDoc::parse(wb_str) else {
        return ParsedDocument::Unsupported {
            format_label: "XLSX".to_string(),
            reason: "Could not parse Excel workbook XML.".to_string(),
        };
    };

    let rels = zip
        .read_entry("xl/_rels/workbook.xml.rels", ZIP_MAX_TEXT_ENTRY_BYTES)
        .map(|b| parse_rels_map(&b))
        .unwrap_or_default();
    let shared_strings = zip
        .read_entry("xl/sharedStrings.xml", ZIP_MAX_TEXT_ENTRY_BYTES)
        .map(|b| parse_xlsx_shared_strings(&b))
        .unwrap_or_default();

    let mut sheet_targets: Vec<(String, String)> = Vec::new();
    for (idx, sh) in wb_doc
        .descendants()
        .filter(|n| n.tag_name().name() == "sheet")
        .enumerate()
    {
        let name = sh
            .attribute("name")
            .unwrap_or(&format!("Sheet {}", idx + 1))
            .to_string();
        let path = attr_val(sh, "id")
            .and_then(|rid| rels.get(rid))
            .map(|t| resolve_rel_path("xl", t))
            .unwrap_or_else(|| format!("xl/worksheets/sheet{}.xml", idx + 1));
        sheet_targets.push((name, path));
    }

    if sheet_targets.is_empty() {
        sheet_targets.push((
            "Sheet1".to_string(),
            "xl/worksheets/sheet1.xml".to_string(),
        ));
    }

    let mut sheets = Vec::new();
    for (name, path) in sheet_targets.into_iter().take(24) {
        let Some(sheet_raw) = zip.read_entry(&path, ZIP_MAX_TEXT_ENTRY_BYTES) else {
            continue;
        };
        let Ok(sheet_str) = std::str::from_utf8(&sheet_raw) else {
            continue;
        };
        let Ok(sheet_doc) = XmlDoc::parse(sheet_str) else {
            continue;
        };

        let mut rows: Vec<Vec<String>> = Vec::new();
        let mut max_col = 0usize;
        let mut truncated_rows = false;
        let mut truncated_cols = false;

        for row_node in sheet_doc
            .descendants()
            .filter(|n| n.tag_name().name() == "row")
        {
            if rows.len() >= SHEET_MAX_ROWS {
                truncated_rows = true;
                break;
            }
            let mut row_cells: Vec<String> = Vec::new();
            for cell in row_node
                .children()
                .filter(|c| c.tag_name().name() == "c")
            {
                let col_idx = cell
                    .attribute("r")
                    .and_then(col_ref_to_index)
                    .unwrap_or(row_cells.len());
                if col_idx >= SHEET_MAX_COLS {
                    truncated_cols = true;
                    continue;
                }
                while row_cells.len() <= col_idx {
                    row_cells.push(String::new());
                }
                let cell_type = cell.attribute("t").unwrap_or("");
                let val = if cell_type == "inlineStr" {
                    cell.descendants()
                        .filter(|n| n.tag_name().name() == "t")
                        .filter_map(|t| t.text())
                        .collect::<Vec<_>>()
                        .join("")
                } else if let Some(v_node) = first_child_named(cell, "v") {
                    let raw_v = v_node.text().unwrap_or("");
                    match cell_type {
                        "s" => raw_v
                            .parse::<usize>()
                            .ok()
                            .and_then(|idx| shared_strings.get(idx))
                            .cloned()
                            .unwrap_or_default(),
                        "b" => {
                            if raw_v == "1" {
                                "TRUE".to_string()
                            } else {
                                "FALSE".to_string()
                            }
                        }
                        _ => raw_v.to_string(),
                    }
                } else {
                    String::new()
                };
                row_cells[col_idx] = val;
            }
            max_col = max_col.max(row_cells.len());
            rows.push(row_cells);
        }

        for r in &mut rows {
            r.resize(max_col, String::new());
        }
        let truncated_note = match (truncated_rows, truncated_cols) {
            (true, true) => Some(format!(
                "Preview capped at {SHEET_MAX_ROWS} rows and {SHEET_MAX_COLS} columns."
            )),
            (true, false) => Some(format!("Preview capped at first {SHEET_MAX_ROWS} rows.")),
            (false, true) => Some(format!("Preview capped at first {SHEET_MAX_COLS} columns.")),
            (false, false) => None,
        };
        sheets.push(SpreadsheetSheet {
            name,
            rows,
            col_count: max_col.max(1),
            truncated_note,
        });
    }

    if sheets.is_empty() {
        return ParsedDocument::Unsupported {
            format_label: "XLSX".to_string(),
            reason: "Could not read any worksheet from this Excel file.".to_string(),
        };
    }

    ParsedDocument::Spreadsheet {
        format_label: "XLSX".to_string(),
        sheets,
    }
}

fn parse_opendocument(zip: &ZipArchiveReader<'_>, ext: &str) -> ParsedDocument {
    let badge = if ext.is_empty() {
        "ODF".to_string()
    } else {
        ext.to_ascii_uppercase()
    };
    let Some(content_raw) = zip.read_entry("content.xml", ZIP_MAX_TEXT_ENTRY_BYTES) else {
        return ParsedDocument::ArchiveList {
            format_label: badge,
            entries: zip.entries(),
        };
    };
    let Ok(xml_str) = std::str::from_utf8(&content_raw) else {
        return ParsedDocument::Unsupported {
            format_label: badge,
            reason: "OpenDocument content.xml is not valid UTF-8.".to_string(),
        };
    };
    let Ok(doc) = XmlDoc::parse(xml_str) else {
        return ParsedDocument::Unsupported {
            format_label: badge,
            reason: "Could not parse OpenDocument XML.".to_string(),
        };
    };

    if ext == "ods" {
        let mut sheets = Vec::new();
        for table in doc.descendants().filter(|n| n.tag_name().name() == "table") {
            let name = attr_val(table, "name").unwrap_or("Sheet").to_string();
            let mut rows = Vec::new();
            let mut max_col = 0usize;
            for tr in table
                .children()
                .filter(|c| c.tag_name().name() == "table-row")
            {
                if rows.len() >= SHEET_MAX_ROWS {
                    break;
                }
                let mut cells = Vec::new();
                for tc in tr
                    .children()
                    .filter(|c| c.tag_name().name() == "table-cell")
                {
                    if cells.len() >= SHEET_MAX_COLS {
                        break;
                    }
                    let txt: String = tc
                        .descendants()
                        .filter(|n| n.is_text())
                        .filter_map(|n| n.text())
                        .collect::<Vec<_>>()
                        .join(" ");
                    cells.push(txt.trim().to_string());
                }
                while cells.last().is_some_and(|s| s.is_empty()) {
                    cells.pop();
                }
                if !cells.is_empty() {
                    max_col = max_col.max(cells.len());
                    rows.push(cells);
                }
            }
            for r in &mut rows {
                r.resize(max_col, String::new());
            }
            if !rows.is_empty() {
                sheets.push(SpreadsheetSheet {
                    name,
                    rows,
                    col_count: max_col.max(1),
                    truncated_note: None,
                });
            }
        }
        if !sheets.is_empty() {
            return ParsedDocument::Spreadsheet {
                format_label: badge,
                sheets,
            };
        }
    }

    let mut blocks = Vec::new();
    for node in doc.descendants() {
        match node.tag_name().name() {
            "h" | "p" => {
                let is_heading = node.tag_name().name() == "h";
                let txt: String = node
                    .descendants()
                    .filter(|n| n.is_text())
                    .filter_map(|n| n.text())
                    .collect::<Vec<_>>()
                    .join("");
                let trimmed = txt.trim();
                if !trimmed.is_empty() {
                    blocks.push(DocBlock::Paragraph {
                        align: DocAlign::Left,
                        heading: is_heading.then_some(2),
                        list_prefix: None,
                        runs: vec![DocRun {
                            text: trimmed.to_string(),
                            bold: is_heading,
                            italic: false,
                            underline: false,
                            strike: false,
                            code: false,
                            size_pt: if is_heading { Some(14) } else { None },
                            color: None,
                        }],
                        space_before: if is_heading { 6.0 } else { 0.0 },
                        space_after: 4.0,
                    });
                }
            }
            _ => {}
        }
    }
    ParsedDocument::Pages {
        format_label: badge,
        pages: paginate_blocks(blocks, A4_ASPECT),
        embedded_images: HashMap::new(),
        notice: None,
    }
}

fn parse_delimited_table(bytes: &[u8], delim: char, label: &str) -> ParsedDocument {
    let (raw, truncated) = decode_text_bom(bytes);
    let mut rows = Vec::new();
    let mut max_col = 1usize;
    let mut truncated_rows = false;

    for line in raw.lines() {
        if rows.len() >= SHEET_MAX_ROWS {
            truncated_rows = true;
            break;
        }
        let mut cells = Vec::new();
        let mut cur = String::new();
        let mut in_quotes = false;
        let mut chars = line.chars().peekable();
        while let Some(ch) = chars.next() {
            if in_quotes {
                if ch == '"' {
                    if chars.peek() == Some(&'"') {
                        chars.next();
                        cur.push('"');
                    } else {
                        in_quotes = false;
                    }
                } else {
                    cur.push(ch);
                }
            } else if ch == '"' && cur.is_empty() {
                in_quotes = true;
            } else if ch == delim {
                cells.push(std::mem::take(&mut cur));
                if cells.len() >= SHEET_MAX_COLS {
                    break;
                }
            } else {
                cur.push(ch);
            }
        }
        if cells.len() < SHEET_MAX_COLS {
            cells.push(cur);
        }
        max_col = max_col.max(cells.len());
        rows.push(cells);
    }

    for r in &mut rows {
        r.resize(max_col, String::new());
    }
    let note = if truncated || truncated_rows {
        Some(format!("Preview capped at {SHEET_MAX_ROWS} rows."))
    } else {
        None
    };

    ParsedDocument::Spreadsheet {
        format_label: label.to_string(),
        sheets: vec![SpreadsheetSheet {
            name: label.to_string(),
            rows,
            col_count: max_col,
            truncated_note: note,
        }],
    }
}

fn parse_markdown(bytes: &[u8]) -> ParsedDocument {
    let (text, truncated) = decode_text_bom(bytes);
    let mut blocks = Vec::new();
    let mut in_code = false;
    let mut code_buf = String::new();

    for line in text.lines() {
        let trimmed = line.trim_end();
        if trimmed.trim_start().starts_with("```") {
            if in_code {
                blocks.push(DocBlock::CodeBlock {
                    text: std::mem::take(&mut code_buf),
                });
                in_code = false;
            } else {
                in_code = true;
            }
            continue;
        }
        if in_code {
            if !code_buf.is_empty() {
                code_buf.push('\n');
            }
            code_buf.push_str(trimmed);
            continue;
        }
        if trimmed.trim().is_empty() {
            continue;
        }
        if trimmed.trim() == "---" || trimmed.trim() == "***" {
            blocks.push(DocBlock::HorizontalRule);
            continue;
        }

        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ') {
            let heading_txt = trimmed[hashes + 1..].trim();
            blocks.push(DocBlock::Paragraph {
                align: DocAlign::Left,
                heading: Some(hashes as u8),
                list_prefix: None,
                runs: parse_markdown_inline_runs(heading_txt, true),
                space_before: 6.0,
                space_after: 4.0,
            });
            continue;
        }

        let (list_prefix, body_slice) = if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            (Some("•".to_string()), rest)
        } else {
            (None, trimmed)
        };
        blocks.push(DocBlock::Paragraph {
            align: DocAlign::Left,
            heading: None,
            list_prefix,
            runs: parse_markdown_inline_runs(body_slice, false),
            space_before: 0.0,
            space_after: 4.0,
        });
    }

    if in_code && !code_buf.is_empty() {
        blocks.push(DocBlock::CodeBlock { text: code_buf });
    }

    ParsedDocument::Pages {
        format_label: "MD".to_string(),
        pages: paginate_blocks(blocks, A4_ASPECT),
        embedded_images: HashMap::new(),
        notice: truncated.then(|| "Long document truncated at 512 KB for preview.".to_string()),
    }
}

fn parse_markdown_inline_runs(input: &str, force_bold: bool) -> Vec<DocRun> {
    let mut runs = Vec::new();
    let mut rest = input;
    let mut plain = String::new();
    let flush_plain = |buf: &mut String, out: &mut Vec<DocRun>| {
        if !buf.is_empty() {
            out.push(DocRun {
                text: std::mem::take(buf),
                bold: force_bold,
                italic: false,
                underline: false,
                strike: false,
                code: false,
                size_pt: None,
                color: None,
            });
        }
    };

    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("**")
            && let Some(end) = after.find("**")
        {
            flush_plain(&mut plain, &mut runs);
            runs.push(DocRun {
                text: after[..end].to_string(),
                bold: true,
                italic: false,
                underline: false,
                strike: false,
                code: false,
                size_pt: None,
                color: None,
            });
            rest = &after[end + 2..];
            continue;
        }
        if let Some(after) = rest.strip_prefix('`')
            && let Some(end) = after.find('`')
        {
            flush_plain(&mut plain, &mut runs);
            runs.push(DocRun {
                text: after[..end].to_string(),
                bold: force_bold,
                italic: false,
                underline: false,
                strike: false,
                code: true,
                size_pt: None,
                color: None,
            });
            rest = &after[end + 1..];
            continue;
        }
        if let Some(ch) = rest.chars().next() {
            plain.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    flush_plain(&mut plain, &mut runs);
    runs
}

fn parse_rtf(bytes: &[u8]) -> ParsedDocument {
    let raw = String::from_utf8_lossy(&bytes[..bytes.len().min(TEXT_PREVIEW_MAX_BYTES)]);
    let mut out = String::new();
    let mut group_stack: Vec<bool> = vec![false];
    let mut chars = raw.chars().peekable();

    while let Some(c) = chars.next() {
        let skip = *group_stack.last().unwrap_or(&false);
        match c {
            '{' => {
                group_stack.push(skip);
            }
            '}' => {
                if group_stack.len() > 1 {
                    group_stack.pop();
                }
            }
            '\\' => match chars.peek().copied() {
                Some('\\' | '{' | '}') => {
                    let lit = chars.next().unwrap();
                    if !skip {
                        out.push(lit);
                    }
                }
                Some('\'') => {
                    chars.next();
                    let h1 = chars.next();
                    let h2 = chars.next();
                    if !skip
                        && let (Some(a), Some(b)) = (h1, h2)
                        && let Ok(byte) = u8::from_str_radix(&format!("{a}{b}"), 16)
                    {
                        out.push(byte as char);
                    }
                }
                _ => {
                    let mut word = String::new();
                    while let Some(&nc) = chars.peek() {
                        if nc.is_ascii_alphabetic() {
                            word.push(nc);
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    let mut num_str = String::new();
                    if chars.peek() == Some(&'-') {
                        num_str.push('-');
                        chars.next();
                    }
                    while let Some(&nc) = chars.peek() {
                        if nc.is_ascii_digit() {
                            num_str.push(nc);
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    if chars.peek() == Some(&' ') {
                        chars.next();
                    }
                    if matches!(
                        word.as_str(),
                        "fonttbl"
                            | "colortbl"
                            | "stylesheet"
                            | "info"
                            | "pict"
                            | "object"
                            | "header"
                            | "footer"
                            | "headerl"
                            | "headerr"
                            | "footerl"
                            | "footerr"
                    ) && let Some(top) = group_stack.last_mut()
                    {
                        *top = true;
                    } else if !skip {
                        match word.as_str() {
                            "par" | "line" => out.push('\n'),
                            "tab" => out.push('\t'),
                            "u" => {
                                if let Ok(code) = num_str.parse::<i32>()
                                    && let Some(ch) = u32::try_from(code).ok().and_then(char::from_u32)
                                {
                                    out.push(ch);
                                }
                                if chars.peek() == Some(&'?') {
                                    chars.next();
                                }
                            }
                            _ => {}
                        }
                    }
                }
            },
            '\r' | '\n' => {}
            other => {
                if !skip {
                    out.push(other);
                }
            }
        }
    }

    let blocks: Vec<DocBlock> = out
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .map(|l| DocBlock::Paragraph {
            align: DocAlign::Left,
            heading: None,
            list_prefix: None,
            runs: vec![DocRun::plain(l.to_string())],
            space_before: 0.0,
            space_after: 5.0,
        })
        .collect();

    ParsedDocument::Pages {
        format_label: "RTF".to_string(),
        pages: paginate_blocks(blocks, A4_ASPECT),
        embedded_images: HashMap::new(),
        notice: None,
    }
}

fn parse_legacy_ole2_text(bytes: &[u8], ext: &str) -> ParsedDocument {
    // Legacy binary Word (.doc): extract longest readable runs safely without panic.
    let badge = if ext.is_empty() {
        "DOC".to_string()
    } else {
        ext.to_ascii_uppercase()
    };
    if badge != "DOC" && badge != "WPS" {
        return ParsedDocument::Unsupported {
            format_label: badge.clone(),
            reason: format!(
                "Legacy binary .{ext} format cannot be rendered accurately in-app. Save or open with Microsoft Word / LibreOffice."
            ),
        };
    }

    let cap = bytes.len().min(2 * 1024 * 1024);
    let slice = &bytes[..cap];
    let mut paragraphs = Vec::new();
    let mut seen = HashSet::new();

    // Scan UTF-16LE spans >= 12 chars containing spaces
    let mut i = 0usize;
    while i + 1 < slice.len() {
        let mut span = String::new();
        let mut j = i;
        while j + 1 < slice.len() {
            let unit = u16::from_le_bytes([slice[j], slice[j + 1]]);
            if unit == 0x000D || unit == 0x000A {
                break;
            }
            if (0x0020..=0x007E).contains(&unit) || (0x00A0..=0x024F).contains(&unit) {
                if let Some(ch) = char::from_u32(unit as u32) {
                    span.push(ch);
                }
                j += 2;
            } else {
                break;
            }
        }
        let trimmed = span.trim();
        if trimmed.len() >= 12
            && trimmed.contains(' ')
            && !trimmed.contains("Microsoft Word")
            && !trimmed.contains("Normal.dot")
            && seen.insert(trimmed.to_string())
        {
            paragraphs.push(trimmed.to_string());
        }
        i = if j > i { j + 2 } else { i + 2 };
    }

    if paragraphs.is_empty() {
        return ParsedDocument::Unsupported {
            format_label: badge,
            reason: "Legacy binary .doc layout could not be extracted. Save or open in Word.".to_string(),
        };
    }

    let blocks = paragraphs
        .into_iter()
        .take(300)
        .map(|p| DocBlock::Paragraph {
            align: DocAlign::Left,
            heading: None,
            list_prefix: None,
            runs: vec![DocRun::plain(p)],
            space_before: 0.0,
            space_after: 5.0,
        })
        .collect();

    ParsedDocument::Pages {
        format_label: badge,
        pages: paginate_blocks(blocks, A4_ASPECT),
        embedded_images: HashMap::new(),
        notice: Some(
            "Text preview extracted from legacy binary .doc (formatting and tables may be omitted)."
                .to_string(),
        ),
    }
}

fn parse_plain_or_code_text(bytes: &[u8], ext: &str) -> ParsedDocument {
    let (mut text, truncated) = decode_text_bom(bytes);
    let badge = if ext.is_empty() {
        "TXT".to_string()
    } else {
        ext.to_ascii_uppercase()
    };

    if ext == "json"
        && bytes.len() <= 256 * 1024
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&text)
        && let Ok(pretty) = serde_json::to_string_pretty(&val)
    {
        text = pretty;
    }

    let is_code = matches!(
        ext,
        "json"
            | "xml"
            | "yaml"
            | "yml"
            | "toml"
            | "ini"
            | "cfg"
            | "conf"
            | "rs"
            | "py"
            | "js"
            | "jsx"
            | "ts"
            | "tsx"
            | "java"
            | "kt"
            | "c"
            | "cpp"
            | "h"
            | "hpp"
            | "cs"
            | "go"
            | "rb"
            | "php"
            | "sql"
            | "sh"
            | "ps1"
            | "bat"
            | "html"
            | "css"
            | "scss"
    );

    let blocks: Vec<DocBlock> = if is_code {
        text.lines()
            .collect::<Vec<_>>()
            .chunks(36)
            .map(|chunk| DocBlock::CodeBlock {
                text: chunk.join("\n"),
            })
            .collect()
    } else {
        text.lines()
            .map(|l| DocBlock::Paragraph {
                align: DocAlign::Left,
                heading: None,
                list_prefix: None,
                runs: vec![DocRun::plain(if l.is_empty() { " " } else { l })],
                space_before: 0.0,
                space_after: 3.0,
            })
            .collect()
    };

    ParsedDocument::Pages {
        format_label: badge,
        pages: paginate_blocks(blocks, A4_ASPECT),
        embedded_images: HashMap::new(),
        notice: truncated.then(|| "Large file truncated at 512 KB for preview.".to_string()),
    }
}

#[cfg(test)]
pub(crate) fn build_test_zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    use std::io::Write;

    let mut archive = Vec::new();
    let mut cd_records = Vec::new();

    for (name, payload, deflate) in entries {
        let local_offset = archive.len() as u32;
        let (method, compressed) = if *deflate {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
            enc.write_all(payload).unwrap();
            (8u16, enc.finish().unwrap())
        } else {
            (0u16, payload.to_vec())
        };
        let name_bytes = name.as_bytes();
        let crc = crc32_simple(payload);

        // Local file header
        archive.extend_from_slice(b"PK\x03\x04");
        archive.extend_from_slice(&20u16.to_le_bytes());
        archive.extend_from_slice(&0u16.to_le_bytes());
        archive.extend_from_slice(&method.to_le_bytes());
        archive.extend_from_slice(&0u16.to_le_bytes());
        archive.extend_from_slice(&0u16.to_le_bytes());
        archive.extend_from_slice(&crc.to_le_bytes());
        archive.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        archive.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        archive.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        archive.extend_from_slice(&0u16.to_le_bytes());
        archive.extend_from_slice(name_bytes);
        archive.extend_from_slice(&compressed);

        // Central directory header
        cd_records.extend_from_slice(b"PK\x01\x02");
        cd_records.extend_from_slice(&20u16.to_le_bytes());
        cd_records.extend_from_slice(&20u16.to_le_bytes());
        cd_records.extend_from_slice(&0u16.to_le_bytes());
        cd_records.extend_from_slice(&method.to_le_bytes());
        cd_records.extend_from_slice(&0u16.to_le_bytes());
        cd_records.extend_from_slice(&0u16.to_le_bytes());
        cd_records.extend_from_slice(&crc.to_le_bytes());
        cd_records.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        cd_records.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        cd_records.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        cd_records.extend_from_slice(&0u16.to_le_bytes());
        cd_records.extend_from_slice(&0u16.to_le_bytes());
        cd_records.extend_from_slice(&0u16.to_le_bytes());
        cd_records.extend_from_slice(&0u16.to_le_bytes());
        cd_records.extend_from_slice(&0u32.to_le_bytes());
        cd_records.extend_from_slice(&local_offset.to_le_bytes());
        cd_records.extend_from_slice(name_bytes);
    }

    let cd_offset = archive.len() as u32;
    let cd_size = cd_records.len() as u32;
    archive.extend_from_slice(&cd_records);

    // EOCD
    archive.extend_from_slice(b"PK\x05\x06");
    archive.extend_from_slice(&0u16.to_le_bytes());
    archive.extend_from_slice(&0u16.to_le_bytes());
    archive.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    archive.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    archive.extend_from_slice(&cd_size.to_le_bytes());
    archive.extend_from_slice(&cd_offset.to_le_bytes());
    archive.extend_from_slice(&0u16.to_le_bytes());
    archive
}

#[cfg(test)]
fn crc32_simple(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip_reader_supports_stored_and_deflated_and_rejects_corrupt() {
        let zip_bytes = build_test_zip(&[
            ("hello.txt", b"Hello stored world", false),
            ("nested/deflated.txt", b"Hello deflated OOXML payload!", true),
        ]);
        let reader = ZipArchiveReader::from_bytes(&zip_bytes).unwrap();
        assert_eq!(
            reader.read_entry("hello.txt", 1024).unwrap(),
            b"Hello stored world"
        );
        assert_eq!(
            reader.read_entry("nested/deflated.txt", 1024).unwrap(),
            b"Hello deflated OOXML payload!"
        );
        assert!(ZipArchiveReader::from_bytes(b"not a zip").is_err());
    }

    #[test]
    fn parse_docx_extracts_headings_runs_tables_and_page_breaks() {
        let doc_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr><w:pStyle w:val="Heading1"/></w:pPr>
      <w:r><w:t>Laporan Pengujian</w:t></w:r>
    </w:p>
    <w:p>
      <w:r><w:rPr><w:b/></w:rPr><w:t>Tim QA</w:t></w:r>
      <w:r><w:t> Team Alpha</w:t></w:r>
    </w:p>
    <w:tbl>
      <w:tr>
        <w:tc><w:p><w:r><w:t>No</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>Status</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:tc><w:p><w:r><w:t>1</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>Pass</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
    <w:p><w:r><w:br w:type="page"/></w:r></w:p>
    <w:p><w:r><w:t>Halaman Dua</w:t></w:r></w:p>
  </w:body>
</w:document>"#;

        let styles_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:styleId="Heading1">
    <w:name w:val="heading 1"/>
    <w:rPr><w:b/><w:sz w:val="36"/></w:rPr>
  </w:style>
</w:styles>"#;

        let docx = build_test_zip(&[
            ("word/document.xml", doc_xml, true),
            ("word/styles.xml", styles_xml, true),
        ]);
        match parse_document_bytes("Laporan.docx", "", &docx) {
            ParsedDocument::Pages {
                format_label,
                pages,
                ..
            } => {
                assert_eq!(format_label, "DOCX");
                assert_eq!(pages.len(), 2);
                assert!(matches!(
                    &pages[0].blocks[0],
                    DocBlock::Paragraph { heading: Some(1), .. }
                ));
                assert!(matches!(&pages[0].blocks[2], DocBlock::Table { rows, .. } if rows.len() == 2));
                match &pages[1].blocks[0] {
                    DocBlock::Paragraph { runs, .. } => assert_eq!(runs[0].text, "Halaman Dua"),
                    other => panic!("Expected page 2 paragraph, got {other:?}"),
                }
            }
            other => panic!("Expected Pages, got {other:?}"),
        }
    }

    #[test]
    fn parse_xlsx_reads_shared_strings_and_cells() {
        let wb = br#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Nilai" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
        let rels = br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Target="worksheets/sheet1.xml"/></Relationships>"#;
        let sst = br#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><si><t>Nama</t></si><si><t>Skor</t></si></sst>"#;
        let sh1 = br#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>SampleApp</t></is></c><c r="B2"><v>98</v></c></row></sheetData></worksheet>"#;

        let xlsx = build_test_zip(&[
            ("xl/workbook.xml", wb, true),
            ("xl/_rels/workbook.xml.rels", rels, true),
            ("xl/sharedStrings.xml", sst, true),
            ("xl/worksheets/sheet1.xml", sh1, true),
        ]);
        match parse_document_bytes("Data.xlsx", "", &xlsx) {
            ParsedDocument::Spreadsheet {
                format_label,
                sheets,
            } => {
                assert_eq!(format_label, "XLSX");
                assert_eq!(sheets.len(), 1);
                assert_eq!(sheets[0].name, "Nilai");
                assert_eq!(sheets[0].rows[0], vec!["Nama", "Skor"]);
                assert_eq!(sheets[0].rows[1], vec!["SampleApp", "98"]);
            }
            other => panic!("Expected Spreadsheet, got {other:?}"),
        }
    }

    #[test]
    fn parse_pptx_extracts_slides_with_widescreen_aspect() {
        let slide1 = br#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Judul Presentasi</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
        let slide2 = br#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Kesimpulan</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
        let pres = br#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"/>"#;

        let pptx = build_test_zip(&[
            ("ppt/presentation.xml", pres, true),
            ("ppt/slides/slide1.xml", slide1, true),
            ("ppt/slides/slide2.xml", slide2, true),
        ]);
        match parse_document_bytes("Deck.pptx", "", &pptx) {
            ParsedDocument::Pages {
                format_label,
                pages,
                ..
            } => {
                assert_eq!(format_label, "PPTX");
                assert_eq!(pages.len(), 2);
                assert!((pages[0].aspect_ratio - SLIDE_ASPECT).abs() < 0.01);
            }
            other => panic!("Expected PPTX Pages, got {other:?}"),
        }
    }

    #[test]
    fn parse_csv_markdown_rtf_json_and_zip_work() {
        match parse_document_bytes("a.csv", "", b"ColA,ColB\n\"x,y\",42") {
            ParsedDocument::Spreadsheet { sheets, .. } => {
                assert_eq!(sheets[0].rows[1], vec!["x,y", "42"]);
            }
            other => panic!("Expected CSV spreadsheet, got {other:?}"),
        }

        match parse_document_bytes("note.md", "", b"# Judul\n- **Bold** item") {
            ParsedDocument::Pages {
                format_label,
                pages,
                ..
            } => {
                assert_eq!(format_label, "MD");
                assert!(!pages[0].blocks.is_empty());
            }
            other => panic!("Expected MD pages, got {other:?}"),
        }

        match parse_document_bytes(
            "doc.rtf",
            "",
            br"{\rtf1\ansi{\fonttbl\f0 Arial;}Halo Dunia\par Baris Dua}",
        ) {
            ParsedDocument::Pages {
                format_label,
                pages,
                ..
            } => {
                assert_eq!(format_label, "RTF");
                assert_eq!(pages[0].blocks.len(), 2);
            }
            other => panic!("Expected RTF pages, got {other:?}"),
        }

        match parse_document_bytes("cfg.json", "", br#"{"ok":true}"#) {
            ParsedDocument::Pages { format_label, .. } => assert_eq!(format_label, "JSON"),
            other => panic!("Expected JSON pages, got {other:?}"),
        }

        let plain_zip = build_test_zip(&[("readme.txt", b"hi", false)]);
        match parse_document_bytes("bundle.zip", "", &plain_zip) {
            ParsedDocument::ArchiveList { entries, .. } => {
                assert_eq!(entries, vec![("readme.txt".to_string(), 2)]);
            }
            other => panic!("Expected ArchiveList, got {other:?}"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_pdf_engine_loads_and_renders_minimal_pdf() {
        let pdf_body = b"%PDF-1.4\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] >> endobj\n";
        let xref_off = pdf_body.len();
        let mut pdf = pdf_body.to_vec();
        let trailer = format!(
            "xref\n0 4\n\
0000000000 65535 f \n\
0000000009 00000 n \n\
0000000058 00000 n \n\
0000000115 00000 n \n\
trailer << /Size 4 /Root 1 0 R >>\n\
startxref\n{xref_off}\n%%EOF\n"
        );
        pdf.extend_from_slice(trailer.as_bytes());

        let (jpg, tw, th, pages) =
            extract_pdf_page_count_and_thumbnail(&pdf, 200).expect("WinRT PDF render failed");
        assert_eq!(pages, 1);
        assert!(tw >= 120 && th >= 120);
        assert!(!jpg.is_empty());
    }
}
