use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader, Limits};
use std::{collections::HashMap, io::Cursor, sync::Arc};

const MAX_APC_BYTES: usize = 8 * 1024 * 1024;
const MAX_DECODED_PIXELS: u64 = 1024 * 1024;
const MAX_CACHED_BYTES: usize = 4 * 1024 * 1024;
const MAX_PLACEMENTS: usize = 128;
const MAX_REPLY_BYTES: usize = 64 * 1024;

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
    pub source_x: u32,
    pub source_y: u32,
    pub source_width: Option<u32>,
    pub source_height: Option<u32>,
    pub offset_x: u16,
    pub offset_y: u16,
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
    pub fn feed(&mut self, bytes: &[u8], cursor_col: u16, cursor_row: u16) -> Vec<u8> {
        let mut replies = Vec::new();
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
                            let response = self.handle_apc(&apc, cursor_col, cursor_row);
                            if replies.len().saturating_add(response.len()) <= MAX_REPLY_BYTES {
                                replies.extend_from_slice(&response);
                            }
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
        replies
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

    fn handle_apc(&mut self, apc: &[u8], col: u16, row: u16) -> Vec<u8> {
        let Some((&b'G', remainder)) = apc.split_first() else {
            return Vec::new();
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
                return Vec::new();
            }
            if more == 0
                && let Some(transfer) = self.pending.take()
            {
                return self.finish_transfer(&transfer.header, &transfer.payload, col, row);
            }
            return Vec::new();
        }

        if more != 0 {
            if payload.len() > MAX_APC_BYTES {
                return Vec::new();
            }
            self.pending = Some(PendingTransfer {
                header: header.to_vec(),
                payload: payload.to_vec(),
            });
            return Vec::new();
        }

        self.execute(&params, payload, col, row)
    }

    fn finish_transfer(&mut self, header: &[u8], payload: &[u8], col: u16, row: u16) -> Vec<u8> {
        let params = parse_params(header);
        self.execute(&params, payload, col, row)
    }

    fn execute(
        &mut self,
        params: &HashMap<String, String>,
        payload: &[u8],
        col: u16,
        row: u16,
    ) -> Vec<u8> {
        match params.get("a").map(String::as_str).unwrap_or("t") {
            "t" | "T" => {
                let format = params.get("f").map(String::as_str).unwrap_or("32");
                if !matches!(format, "24" | "32" | "100")
                    || params.get("t").is_some_and(|medium| medium != "d")
                    || params.contains_key("o")
                {
                    return self.reply_error(params, "EINVAL");
                }
                let mut encoded = Vec::with_capacity(payload.len());
                encoded.extend(
                    payload
                        .iter()
                        .copied()
                        .filter(|byte| !byte.is_ascii_whitespace()),
                );
                let Ok(png) = STANDARD.decode(encoded) else {
                    return self.reply_error(params, "EINVAL");
                };
                let Some(image) = decode_payload(format, params, &png) else {
                    return self.reply_error(params, "EINVAL");
                };
                let requested_id = params.get("i").and_then(|value| value.parse::<u32>().ok());
                if params.get("a").is_some_and(|action| action == "t") {
                    let Some(id) = requested_id.filter(|id| *id != 0) else {
                        return self.reply_error(params, "EINVAL");
                    };
                    let image = Arc::new(image);
                    self.store_image(id, image);
                    return self.reply_ok(params, Some(id));
                }
                let id = requested_id
                    .filter(|id| *id != 0)
                    .unwrap_or_else(|| self.next_id());
                let image = Arc::new(image);
                self.store_image(id, image.clone());
                self.place_new(image, params, col, row);
                self.reply_ok(params, requested_id.filter(|id| *id != 0))
            }
            "p" => {
                let Some(id) = params.get("i").and_then(|value| value.parse::<u32>().ok()) else {
                    return self.reply_error(params, "EINVAL");
                };
                if !self.add_placement_from_cache(id, params, col, row) {
                    return self.reply_error(params, "ENOENT");
                }
                self.reply_ok(params, Some(id))
            }
            "d" => {
                self.delete(params);
                Vec::new()
            }
            "q" => self.query(params, payload),
            _ => self.reply_error(params, "EINVAL"),
        }
    }

    fn query(&self, params: &HashMap<String, String>, _payload: &[u8]) -> Vec<u8> {
        if params.get("q").is_some_and(|quiet| quiet == "1") {
            return Vec::new();
        }
        let Some(id) = params
            .get("i")
            .and_then(|value| value.parse::<u32>().ok())
            .filter(|id| *id != 0)
        else {
            return Vec::new();
        };
        if let Some(action) = params.get("e") {
            let mut fields = format!("i={id}");
            if matches!(action.as_str(), "t" | "T" | "p" | "d") {
                fields.push_str(&format!(",e={action}"));
                for key in [
                    "f", "t", "m", "c", "r", "p", "C", "x", "y", "w", "h", "X", "Y", "d",
                ] {
                    if feature_value_supported(action, key, params.get(key).map(String::as_str)) {
                        fields.push_str(&format!(",{key}={}", params[key]));
                    }
                }
            }
            return format!("\x1b_G{fields};OK\x1b\\").into_bytes();
        }
        self.reply_ok(params, Some(id))
    }

    fn reply_ok(&self, params: &HashMap<String, String>, id: Option<u32>) -> Vec<u8> {
        if params.get("q").is_some_and(|quiet| quiet == "1") {
            return Vec::new();
        }
        let Some(id) = id else {
            return Vec::new();
        };
        let placement = params
            .get("p")
            .and_then(|value| value.parse::<u32>().ok())
            .filter(|value| *value != 0);
        let placement = placement.map_or_else(String::new, |placement| format!(",p={placement}"));
        format!("\x1b_Gi={id}{placement};OK\x1b\\").into_bytes()
    }

    fn reply_error(&self, params: &HashMap<String, String>, code: &str) -> Vec<u8> {
        if params.get("q").is_some_and(|quiet| quiet == "2") {
            return Vec::new();
        }
        let Some(id) = params
            .get("i")
            .and_then(|value| value.parse::<u32>().ok())
            .filter(|id| *id != 0)
        else {
            return Vec::new();
        };
        format!("\x1b_Gi={id};{code}\x1b\\").into_bytes()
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
    ) -> bool {
        let Some(image) = self.images.get(&id).cloned() else {
            return false;
        };
        self.add_placement_inner(image, params, col, row);
        true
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
            source_x: params.get("x").and_then(|v| v.parse().ok()).unwrap_or(0),
            source_y: params.get("y").and_then(|v| v.parse().ok()).unwrap_or(0),
            source_width: params
                .get("w")
                .and_then(|v| v.parse().ok())
                .filter(|v| *v > 0),
            source_height: params
                .get("h")
                .and_then(|v| v.parse().ok())
                .filter(|v| *v > 0),
            offset_x: params.get("X").and_then(|v| v.parse().ok()).unwrap_or(0),
            offset_y: params.get("Y").and_then(|v| v.parse().ok()).unwrap_or(0),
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

fn feature_value_supported(action: &str, key: &str, value: Option<&str>) -> bool {
    match (action, key, value) {
        ("t" | "T", "f", Some("24" | "32" | "100")) => true,
        ("t" | "T", "t", Some("d")) => true,
        ("t" | "T", "m", Some("0" | "1")) => true,
        ("T" | "p", "c" | "r", Some(value)) => value.parse::<u16>().is_ok_and(|v| v > 0),
        ("T" | "p", "p", Some(value)) => value.parse::<u32>().is_ok_and(|v| v > 0),
        ("T" | "p", "x" | "y" | "w" | "h" | "X" | "Y", Some(value)) => {
            value.parse::<u32>().is_ok_and(|v| v > 0)
        }
        ("p", "C", Some("1")) => true,
        ("d", "d", Some("a" | "A" | "i" | "I")) => true,
        _ => false,
    }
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

fn decode_payload(
    format: &str,
    params: &HashMap<String, String>,
    data: &[u8],
) -> Option<DecodedImage> {
    if format == "100" {
        return decode_png(data);
    }
    let width = params.get("s")?.parse::<u32>().ok()?;
    let height = params.get("v")?.parse::<u32>().ok()?;
    let pixels = u64::from(width).checked_mul(u64::from(height))?;
    if width == 0 || height == 0 || width > 2048 || height > 2048 || pixels > MAX_DECODED_PIXELS {
        return None;
    }
    let channels = if format == "24" { 3usize } else { 4usize };
    let expected = usize::try_from(pixels).ok()?.checked_mul(channels)?;
    if data.len() != expected {
        return None;
    }
    let rgba = if channels == 4 {
        data.to_vec()
    } else {
        let mut rgba = Vec::with_capacity(usize::try_from(pixels).ok()?.checked_mul(4)?);
        for rgb in data.chunks(3) {
            rgba.extend_from_slice(rgb);
            rgba.push(0xff);
        }
        rgba
    };
    Some(DecodedImage {
        width,
        height,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::{KittyGraphics, decode_payload};
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use image::{DynamicImage, ImageFormat, RgbaImage};
    use std::io::Cursor;

    fn png_payload() -> String {
        let image = RgbaImage::from_raw(1, 1, vec![0x12, 0x34, 0x56, 0xff]).unwrap();
        let mut encoded = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(image)
            .write_to(&mut encoded, ImageFormat::Png)
            .unwrap();
        STANDARD.encode(encoded.into_inner())
    }

    fn apc(header: &str, payload: &str) -> Vec<u8> {
        format!("\x1b_G{header};{payload}\x1b\\").into_bytes()
    }

    #[test]
    fn transmit_only_stores_png_and_acknowledges_its_id() {
        let mut graphics = KittyGraphics::default();
        let replies = graphics.feed(&apc("a=t,f=100,i=42", &png_payload()), 3, 2);
        assert_eq!(replies, b"\x1b_Gi=42;OK\x1b\\");
        assert!(graphics.placements().is_empty());
        assert!(graphics.images.contains_key(&42));
    }

    #[test]
    fn put_places_cached_image_and_replaces_matching_placement_id() {
        let mut graphics = KittyGraphics::default();
        let payload = png_payload();
        graphics.feed(&apc("a=t,f=100,i=42", &payload), 0, 0);
        let replies = graphics.feed(&apc("a=p,i=42,p=9,c=2,r=3", ""), 4, 5);
        assert_eq!(replies, b"\x1b_Gi=42,p=9;OK\x1b\\");
        assert_eq!(graphics.placements().len(), 1);
        assert_eq!(graphics.placements()[0].col, 4);
        assert_eq!(graphics.placements()[0].row, 5);
        assert_eq!(graphics.placements()[0].columns, Some(2));
        assert_eq!(graphics.placements()[0].rows, Some(3));
    }

    #[test]
    fn graphics_query_reports_only_supported_features() {
        let mut graphics = KittyGraphics::default();
        let query = apc("a=q,i=7,e=T,c=2,x=1", "");
        assert_eq!(
            graphics.feed(&query, 0, 0),
            b"\x1b_Gi=7,e=T,c=2,x=1;OK\x1b\\"
        );
        assert!(graphics.images.is_empty());
    }

    #[test]
    fn graphics_reply_suppression_follows_kitty_quiet_modes() {
        let mut graphics = KittyGraphics::default();
        assert!(
            graphics
                .feed(&apc("a=t,f=100,i=42,q=1", &png_payload()), 0, 0)
                .is_empty()
        );
        let missing = graphics.feed(&apc("a=p,i=43,q=2", ""), 0, 0);
        assert!(missing.is_empty());
    }

    #[test]
    fn chunked_transmission_uses_first_header_and_replies_after_final_chunk() {
        let mut graphics = KittyGraphics::default();
        let payload = png_payload();
        let split = payload.len() / 2;
        assert!(
            graphics
                .feed(&apc("a=t,f=100,i=99,m=1", &payload[..split]), 0, 0)
                .is_empty()
        );
        let replies = graphics.feed(&apc("m=0", &payload[split..]), 0, 0);
        assert_eq!(replies, b"\x1b_Gi=99;OK\x1b\\");
        assert!(graphics.images.contains_key(&99));
    }

    #[test]
    fn raw_rgb_and_rgba_formats_decode_with_checked_dimensions() {
        let params = super::parse_params(b"s=2,v=1");
        let rgb = decode_payload("24", &params, &[1, 2, 3, 4, 5, 6]).unwrap();
        assert_eq!(rgb.rgba, [1, 2, 3, 255, 4, 5, 6, 255]);
        let rgba = decode_payload("32", &params, &[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        assert_eq!(rgba.rgba, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(decode_payload("24", &params, &[1, 2, 3]).is_none());
    }

    #[test]
    fn raw_image_dimensions_are_bounded_before_allocation() {
        let params = super::parse_params(b"s=4294967295,v=4294967295");
        assert!(decode_payload("32", &params, &[]).is_none());
    }

    #[test]
    fn raw_image_placement_preserves_crop_and_cell_pixel_offsets() {
        let mut graphics = KittyGraphics::default();
        let payload = STANDARD.encode([1, 2, 3, 4, 5, 6]);
        graphics.feed(&apc("a=T,f=24,s=2,v=1,i=88", &payload), 3, 4);
        let placed = graphics.feed(&apc("a=p,i=88,x=1,w=1,X=2,Y=3,c=1", ""), 5, 6);
        assert_eq!(placed, b"\x1b_Gi=88;OK\x1b\\");
        let placement = graphics.placements().last().unwrap();
        assert_eq!(placement.source_x, 1);
        assert_eq!(placement.source_width, Some(1));
        assert_eq!(placement.offset_x, 2);
        assert_eq!(placement.offset_y, 3);
    }
}
