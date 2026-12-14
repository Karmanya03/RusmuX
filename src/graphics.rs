use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader, Limits};
use std::{collections::HashMap, io::Cursor, sync::Arc};

const MAX_APC_BYTES: usize = 8 * 1024 * 1024;
const MAX_DECODED_PIXELS: u64 = 1024 * 1024;
const MAX_CACHED_BYTES: usize = 4 * 1024 * 1024;
const MAX_PLACEMENTS: usize = 128;

#[derive(Clone)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone)]
pub struct ImagePlacement {
    pub image: Arc<DecodedImage>,
    pub col: u16,
    pub row: u16,
    pub placement_id: Option<u32>,
    pub columns: Option<u16>,
    pub rows: Option<u16>,
}

#[derive(Default)]
pub struct KittyGraphics {
    scan: ScanState,
    apc: Vec<u8>,
    overflow: bool,
    pending: Option<PendingTransfer>,
    next_id: u32,
    images: HashMap<u32, Arc<DecodedImage>>,
    cached_bytes: usize,
    placements: Vec<ImagePlacement>,
}

#[derive(Clone, Copy, Default)]
enum ScanState {
    #[default]
    Ground,
    Escape,
    ApcStart,
    Apc,
    ApcEscape,
    IgnoreApc,
    IgnoreApcEscape,
}

struct PendingTransfer {
    header: Vec<u8>,
    payload: Vec<u8>,
}

impl KittyGraphics {
    pub fn placements(&self) -> &[ImagePlacement] {
        &self.placements
    }

    /// Collect Kitty APC graphics sequences from PTY output without changing
    /// the normal VT parser's byte stream. Only bounded, direct PNG transfers
    /// are decoded; file and shared-memory paths are intentionally unsupported.
    pub fn feed(&mut self, bytes: &[u8], cursor_col: u16, cursor_row: u16) {
        for &byte in bytes {
            match self.scan {
                ScanState::Ground => {
                    if byte == 0x1b {
                        self.scan = ScanState::Escape;
                    }
                }
                ScanState::Escape => {
                    self.scan = match byte {
                        b'_' => ScanState::ApcStart,
                        0x1b => ScanState::Escape,
                        _ => ScanState::Ground,
                    };
                }
                ScanState::ApcStart => {
                    self.apc.clear();
                    self.overflow = false;
                    if byte == b'G' {
                        self.apc.push(byte);
                        self.scan = ScanState::Apc;
                    } else if byte == 0x1b {
                        self.scan = ScanState::IgnoreApcEscape;
                    } else {
                        self.scan = ScanState::IgnoreApc;
                    }
                }
                ScanState::Apc => {
                    if byte == 0x1b {
                        self.scan = ScanState::ApcEscape;
                    } else {
                        self.push_apc(byte);
                    }
                }
                ScanState::ApcEscape => match byte {
                    b'\\' => {
                        if !self.overflow {
                            let apc = std::mem::take(&mut self.apc);
                            self.handle_apc(&apc, cursor_col, cursor_row);
                        }
                        self.overflow = false;
                        self.scan = ScanState::Ground;
                    }
                    0x1b => {
                        self.push_apc(0x1b);
                        if self.overflow {
                            self.scan = ScanState::IgnoreApcEscape;
                        }
                    }
                    _ => {
                        self.push_apc(0x1b);
                        self.push_apc(byte);
                        self.scan = if self.overflow {
                            ScanState::IgnoreApc
                        } else {
                            ScanState::Apc
                        };
                    }
                },
                ScanState::IgnoreApc => {
                    if byte == 0x1b {
                        self.scan = ScanState::IgnoreApcEscape;
                    }
                }
                ScanState::IgnoreApcEscape => {
                    self.scan = if byte == b'\\' {
                        ScanState::Ground
                    } else if byte == 0x1b {
                        ScanState::IgnoreApcEscape
                    } else {
                        ScanState::IgnoreApc
                    };
                }
            }
        }
    }

    fn push_apc(&mut self, byte: u8) {
        if self.apc.len() >= MAX_APC_BYTES {
            self.apc.clear();
            self.overflow = true;
            self.scan = ScanState::IgnoreApc;
        } else {
            self.apc.push(byte);
        }
    }

    fn handle_apc(&mut self, apc: &[u8], col: u16, row: u16) {
        let Some((&b'G', remainder)) = apc.split_first() else {
            return;
        };
        let (header, payload) =
            if let Some(separator) = remainder.iter().position(|byte| *byte == b';') {
                let (header, payload_with_separator) = remainder.split_at(separator);
                (header, &payload_with_separator[1..])
            } else {
                (remainder, &[] as &[u8])
            };
        let params = parse_params(header);
        let more = params
            .get("m")
            .and_then(|s| s.parse::<u8>().ok())
            .unwrap_or(0);

        if let Some(pending) = &mut self.pending {
            if append_bounded(&mut pending.payload, payload).is_err() {
                self.pending = None;
                return;
            }
            if more == 0
                && let Some(transfer) = self.pending.take()
            {
                self.finish_transfer(&transfer.header, &transfer.payload, col, row);
            }
            return;
        }

        if more != 0 {
            if payload.len() > MAX_APC_BYTES {
                return;
            }
            self.pending = Some(PendingTransfer {
                header: header.to_vec(),
                payload: payload.to_vec(),
            });
            return;
        }

        self.execute(&params, payload, col, row);
    }

    fn finish_transfer(&mut self, header: &[u8], payload: &[u8], col: u16, row: u16) {
        let params = parse_params(header);
        self.execute(&params, payload, col, row);
    }

    fn execute(&mut self, params: &HashMap<String, String>, payload: &[u8], col: u16, row: u16) {
        match params.get("a").map(String::as_str).unwrap_or("T") {
            "T" => {
                if params.get("f").is_some_and(|format| format != "100")
                    || params.get("t").is_some_and(|medium| medium != "d")
                    || params.get("o").is_some()
                {
                    return;
                }
                let mut encoded = Vec::with_capacity(payload.len());
                encoded.extend(
                    payload
                        .iter()
                        .copied()
                        .filter(|byte| !byte.is_ascii_whitespace()),
                );
                let Ok(png) = STANDARD.decode(encoded) else {
                    return;
                };
                let Some(image) = decode_png(&png) else {
                    return;
                };
                let id = params
                    .get("i")
                    .and_then(|value| value.parse::<u32>().ok())
                    .filter(|id| *id != 0)
                    .unwrap_or_else(|| self.next_id());
                let image = Arc::new(image);
                self.store_image(id, image.clone());
                self.place_new(image, params, col, row);
            }
            "p" => {
                let Some(id) = params.get("i").and_then(|value| value.parse::<u32>().ok()) else {
                    return;
                };
                self.add_placement_from_cache(id, params, col, row);
            }
            "d" => self.delete(params),
            _ => {}
        }
    }

    fn next_id(&mut self) -> u32 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        while self.images.contains_key(&self.next_id) {
            self.next_id = self.next_id.wrapping_add(1).max(1);
        }
        self.next_id
    }

    fn store_image(&mut self, id: u32, image: Arc<DecodedImage>) {
        if let Some(old) = self.images.remove(&id) {
            self.cached_bytes = self.cached_bytes.saturating_sub(old.rgba.len());
            self.placements
                .retain(|placement| !Arc::ptr_eq(&placement.image, &old));
        }
        while self.cached_bytes.saturating_add(image.rgba.len()) > MAX_CACHED_BYTES
            || self.images.len() >= 16
        {
            let Some(oldest_id) = self.images.keys().copied().min() else {
                return;
            };
            self.evict(oldest_id);
        }
        self.cached_bytes = self.cached_bytes.saturating_add(image.rgba.len());
        self.images.insert(id, image);
    }

    fn evict(&mut self, id: u32) {
        if let Some(image) = self.images.remove(&id) {
            self.cached_bytes = self.cached_bytes.saturating_sub(image.rgba.len());
            self.placements
                .retain(|placement| !Arc::ptr_eq(&placement.image, &image));
        }
    }

    fn place_new(
        &mut self,
        image: Arc<DecodedImage>,
        params: &HashMap<String, String>,
        col: u16,
        row: u16,
    ) {
        self.add_placement_inner(image, params, col, row);
    }

    fn add_placement_from_cache(
        &mut self,
        id: u32,
        params: &HashMap<String, String>,
        col: u16,
        row: u16,
    ) {
        let Some(image) = self.images.get(&id).cloned() else {
            return;
        };
        self.add_placement_inner(image, params, col, row);
    }

    fn add_placement_inner(
        &mut self,
        image: Arc<DecodedImage>,
        params: &HashMap<String, String>,
        col: u16,
        row: u16,
    ) {
        let placement_id = params
            .get("p")
            .and_then(|value| value.parse::<u32>().ok())
            .filter(|value| *value != 0);
        if let Some(placement_id) = placement_id {
            self.placements.retain(|placement| {
                !(Arc::ptr_eq(&placement.image, &image)
                    && placement.placement_id == Some(placement_id))
            });
        }
        if self.placements.len() >= MAX_PLACEMENTS {
            self.placements.remove(0);
        }
        self.placements.push(ImagePlacement {
            image,
            col,
            row,
            placement_id,
            columns: params.get("c").and_then(|v| v.parse().ok()),
            rows: params.get("r").and_then(|v| v.parse().ok()),
        });
    }

    fn delete(&mut self, params: &HashMap<String, String>) {
        match params.get("d").map(String::as_str).unwrap_or("a") {
            "a" | "A" => self.placements.clear(),
            "i" | "I" => {
                if let Some(id) = params.get("i").and_then(|value| value.parse::<u32>().ok()) {
                    let image = self.images.get(&id).cloned();
                    if let Some(image) = image {
                        if let Some(placement_id) = params
                            .get("p")
                            .and_then(|value| value.parse::<u32>().ok())
                            .filter(|value| *value != 0)
                        {
                            self.placements.retain(|placement| {
                                !(Arc::ptr_eq(&placement.image, &image)
                                    && placement.placement_id == Some(placement_id))
                            });
                        } else {
                            self.placements
                                .retain(|placement| !Arc::ptr_eq(&placement.image, &image));
                        }
                        if params.get("d").is_some_and(|v| v == "I")
                            && !self
                                .placements
                                .iter()
                                .any(|placement| Arc::ptr_eq(&placement.image, &image))
                        {
                            self.evict(id);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn append_bounded(target: &mut Vec<u8>, bytes: &[u8]) -> Result<(), ()> {
    if target.len().saturating_add(bytes.len()) > MAX_APC_BYTES {
        return Err(());
    }
    target.extend_from_slice(bytes);
    Ok(())
}

fn parse_params(header: &[u8]) -> HashMap<String, String> {
    String::from_utf8_lossy(header)
        .split(',')
        .filter_map(|part| part.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

fn decode_png(data: &[u8]) -> Option<DecodedImage> {
    if data.is_empty() || data.len() > MAX_APC_BYTES {
        return None;
    }
    let mut reader = ImageReader::with_format(Cursor::new(data), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(24 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let (width, height) = (image.width(), image.height());
    let pixels = u64::from(width).checked_mul(u64::from(height))?;
    if pixels == 0 || pixels > MAX_DECODED_PIXELS {
        return None;
    }
    Some(DecodedImage {
        width,
        height,
        rgba: image.into_rgba8().into_raw(),
    })
}
