//! Binary stdin/stdout pipe protocol for the offline `--vision-worker` subprocess:
//! zero temp files on disk, raw 8-bit sRGB RGBA pixel payloads, 25-second idle
//! exit timeout, model compilation/preparation tracking, and read deadline policy.
//!
//! 1:1 wire-compatible port of `VisionWorkerProtocol.swift`.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::geometry::{PixelSampler, Rect};
use crate::ocr::barcode::{BarcodeSymbology, DetectedBarcode};
use crate::ocr::formatter::OCRLineObservation;
use crate::ocr::preprocessor::RgbaImage;

/// Subprocess idle exit timeout in seconds (reclaims 100% of neural/OCR memory).
pub const VISION_WORKER_IDLE_TIMEOUT_SECS: u64 = 25;
/// Subprocess idle exit timeout in milliseconds.
pub const VISION_WORKER_IDLE_TIMEOUT_MS: u32 = 25_000;
/// Request header magic (`'MSVW'`).
pub const VISION_WORKER_REQUEST_MAGIC: u32 = 0x4D53_5657;
/// Response header magic (`'MSVR'`).
pub const VISION_WORKER_RESPONSE_MAGIC: u32 = 0x4D53_5652;
/// Optional trailing symbology table magic (`'SYMB'`) appended only when rich
/// non-default barcode symbologies are present.
const SYMBOLOGY_EXTENSION_MAGIC: u32 = 0x5359_4D42;

/// Operation code carried in `VisionWorkerRequestHeader`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum VisionWorkerOp {
    Ocr = 1,
    Barcodes = 2,
    SensitiveBoxes = 3,
    Formula = 4,
}

impl VisionWorkerOp {
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            1 => Some(Self::Ocr),
            2 => Some(Self::Barcodes),
            3 => Some(Self::SensitiveBoxes),
            4 => Some(Self::Formula),
            _ => None,
        }
    }

    #[inline]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Fixed 20-byte little-endian request header preceding raw RGBA8 pixel payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisionWorkerRequestHeader {
    pub op: VisionWorkerOp,
    pub exact_code_mode: bool,
    pub detect_barcodes: bool,
    pub width: u32,
    pub height: u32,
    pub payload_length: u32,
}

impl VisionWorkerRequestHeader {
    pub const MAGIC: u32 = VISION_WORKER_REQUEST_MAGIC;
    pub const BYTE_SIZE: usize = 20;
    pub const MAX_PAYLOAD_BYTES: usize = 64 * 1024 * 1024;
    pub const MAX_DIMENSION: u32 = 16_384;

    pub const fn new(
        op: VisionWorkerOp,
        exact_code_mode: bool,
        detect_barcodes: bool,
        width: u32,
        height: u32,
        payload_length: u32,
    ) -> Self {
        Self {
            op,
            exact_code_mode,
            detect_barcodes,
            width,
            height,
            payload_length,
        }
    }

    /// Encodes the 20-byte request header (exact byte-for-byte match to Swift).
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::BYTE_SIZE);
        VisionWorkerCodec::append_u32(Self::MAGIC, &mut out);
        out.push(self.op.as_u8());
        let flags: u8 = (if self.exact_code_mode { 1 } else { 0 })
            | (if self.detect_barcodes { 2 } else { 0 });
        out.push(flags);
        out.push(0);
        out.push(0);
        VisionWorkerCodec::append_u32(self.width, &mut out);
        VisionWorkerCodec::append_u32(self.height, &mut out);
        VisionWorkerCodec::append_u32(self.payload_length, &mut out);
        out
    }

    /// Decodes and validates a 20-byte request header (guards magic, op, bounds,
    /// and exact `width * height * 4 == payload_length`).
    pub fn decode(data: &[u8]) -> Option<Self> {
        if data.len() != Self::BYTE_SIZE {
            return None;
        }
        let mut off = 0usize;
        if VisionWorkerCodec::read_u32(data, &mut off)? != Self::MAGIC {
            return None;
        }
        let op = VisionWorkerOp::from_u8(VisionWorkerCodec::read_u8(data, &mut off)?)?;
        let flags = VisionWorkerCodec::read_u8(data, &mut off)?;
        off += 2; // reserved bytes
        let w = VisionWorkerCodec::read_u32(data, &mut off)?;
        let h = VisionWorkerCodec::read_u32(data, &mut off)?;
        let len = VisionWorkerCodec::read_u32(data, &mut off)?;

        if w == 0 || h == 0 || w > Self::MAX_DIMENSION || h > Self::MAX_DIMENSION {
            return None;
        }
        let expected = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
        let li = len as usize;
        if li == 0 || li > Self::MAX_PAYLOAD_BYTES || li != expected {
            return None;
        }
        Some(Self {
            op,
            exact_code_mode: (flags & 1) != 0,
            detect_barcodes: (flags & 2) != 0,
            width: w,
            height: h,
            payload_length: len,
        })
    }
}

/// Decoded 12-byte response frame header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisionWorkerResponseHeader {
    pub ok: bool,
    pub status: u32,
    pub payload_length: usize,
}

/// Response returned from `--vision-worker` over stdout pipe.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VisionWorkerResponse {
    pub observations: Vec<OCRLineObservation>,
    pub barcodes: Vec<String>,
    pub sensitive_boxes: Vec<Rect>,
    pub barcode_items: Vec<DetectedBarcode>,
}

impl VisionWorkerResponse {
    pub const MAGIC: u32 = VISION_WORKER_RESPONSE_MAGIC;
    pub const HEADER_BYTE_SIZE: usize = 12;
    pub const MAX_PAYLOAD_BYTES: usize = 8 * 1024 * 1024;

    pub fn new(
        observations: Vec<OCRLineObservation>,
        barcodes: Vec<String>,
        sensitive_boxes: Vec<Rect>,
        barcode_items: Vec<DetectedBarcode>,
    ) -> Self {
        let resolved_barcodes = if barcodes.is_empty() && !barcode_items.is_empty() {
            barcode_items.iter().map(|b| b.payload.clone()).collect()
        } else {
            barcodes
        };
        Self {
            observations,
            barcodes: resolved_barcodes,
            sensitive_boxes,
            barcode_items,
        }
    }

    /// Encodes the full response frame (`[12-byte header][body]`).
    pub fn encode_frame(&self) -> Vec<u8> {
        let mut body = Vec::new();
        VisionWorkerCodec::append_u32(self.observations.len() as u32, &mut body);
        for obs in &self.observations {
            VisionWorkerCodec::append_rect(obs.rect, &mut body);
            VisionWorkerCodec::append_string(&obs.text, &mut body);
        }
        VisionWorkerCodec::append_u32(self.barcodes.len() as u32, &mut body);
        for code in &self.barcodes {
            VisionWorkerCodec::append_string(code, &mut body);
        }
        VisionWorkerCodec::append_u32(self.sensitive_boxes.len() as u32, &mut body);
        for &rect in &self.sensitive_boxes {
            VisionWorkerCodec::append_rect(rect, &mut body);
        }
        if !self.barcode_items.is_empty() {
            VisionWorkerCodec::append_u32(self.barcode_items.len() as u32, &mut body);
            for item in &self.barcode_items {
                VisionWorkerCodec::append_rect(item.rect, &mut body);
                body.push(if item.is_qr_code() { 1 } else { 0 });
                VisionWorkerCodec::append_string(&item.payload, &mut body);
            }
            // Append optional symbology table only when rich non-default symbologies exist,
            // preserving byte-for-byte parity with Swift for standard QR/non-QR frames.
            let has_rich_symbology = self
                .barcode_items
                .iter()
                .any(|item| !matches!(item.symbology, BarcodeSymbology::Qr | BarcodeSymbology::Unknown));
            if has_rich_symbology {
                VisionWorkerCodec::append_u32(SYMBOLOGY_EXTENSION_MAGIC, &mut body);
                VisionWorkerCodec::append_u32(self.barcode_items.len() as u32, &mut body);
                for item in &self.barcode_items {
                    body.push(item.symbology.to_tag());
                }
            }
        }

        let mut frame = Vec::with_capacity(Self::HEADER_BYTE_SIZE + body.len());
        VisionWorkerCodec::append_u32(Self::MAGIC, &mut frame);
        VisionWorkerCodec::append_u32(0, &mut frame); // status = ok
        VisionWorkerCodec::append_u32(body.len() as u32, &mut frame);
        frame.extend_from_slice(&body);
        frame
    }

    /// Encodes a non-zero status error frame with empty body.
    pub fn encode_error_frame(status: u32) -> Vec<u8> {
        let code = if status == 0 { 1 } else { status };
        let mut frame = Vec::with_capacity(Self::HEADER_BYTE_SIZE);
        VisionWorkerCodec::append_u32(Self::MAGIC, &mut frame);
        VisionWorkerCodec::append_u32(code, &mut frame);
        VisionWorkerCodec::append_u32(0, &mut frame);
        frame
    }

    pub fn decode_header(data: &[u8]) -> Option<VisionWorkerResponseHeader> {
        if data.len() != Self::HEADER_BYTE_SIZE {
            return None;
        }
        let mut off = 0usize;
        if VisionWorkerCodec::read_u32(data, &mut off)? != Self::MAGIC {
            return None;
        }
        let status = VisionWorkerCodec::read_u32(data, &mut off)?;
        let len = VisionWorkerCodec::read_u32(data, &mut off)? as usize;
        if len > Self::MAX_PAYLOAD_BYTES {
            return None;
        }
        Some(VisionWorkerResponseHeader {
            ok: status == 0,
            status,
            payload_length: len,
        })
    }

    pub fn decode_body(data: &[u8]) -> Option<Self> {
        let mut off = 0usize;
        let obs_count = VisionWorkerCodec::read_u32(data, &mut off)? as usize;
        let mut obs = Vec::with_capacity(obs_count.min(4096));
        for _ in 0..obs_count {
            let rect = VisionWorkerCodec::read_rect(data, &mut off)?;
            let text = VisionWorkerCodec::read_string(data, &mut off)?;
            obs.push(OCRLineObservation::new(rect, text));
        }

        let code_count = VisionWorkerCodec::read_u32(data, &mut off)? as usize;
        let mut codes = Vec::with_capacity(code_count.min(256));
        for _ in 0..code_count {
            codes.push(VisionWorkerCodec::read_string(data, &mut off)?);
        }

        let box_count = VisionWorkerCodec::read_u32(data, &mut off)? as usize;
        let mut boxes = Vec::with_capacity(box_count.min(1024));
        for _ in 0..box_count {
            boxes.push(VisionWorkerCodec::read_rect(data, &mut off)?);
        }

        let mut items = Vec::new();
        if off < data.len() {
            let item_count = VisionWorkerCodec::read_u32(data, &mut off)? as usize;
            items.reserve(item_count.min(256));
            for _ in 0..item_count {
                let rect = VisionWorkerCodec::read_rect(data, &mut off)?;
                let qr_byte = VisionWorkerCodec::read_u8(data, &mut off)?;
                let payload = VisionWorkerCodec::read_string(data, &mut off)?;
                items.push(DetectedBarcode::new(payload, rect, qr_byte != 0));
            }
            if off < data.len() {
                let ext_magic = VisionWorkerCodec::read_u32(data, &mut off)?;
                if ext_magic != SYMBOLOGY_EXTENSION_MAGIC {
                    return None;
                }
                let sym_count = VisionWorkerCodec::read_u32(data, &mut off)? as usize;
                if sym_count != items.len() {
                    return None;
                }
                for item in &mut items {
                    let tag = VisionWorkerCodec::read_u8(data, &mut off)?;
                    item.symbology = BarcodeSymbology::from_tag(tag);
                }
            }
        }
        Some(Self::new(obs, codes, boxes, items))
    }

    /// Convenience helper that decodes a complete `[header][body]` frame buffer.
    pub fn decode_frame(frame: &[u8]) -> Option<Self> {
        if frame.len() < Self::HEADER_BYTE_SIZE {
            return None;
        }
        let hdr = Self::decode_header(&frame[..Self::HEADER_BYTE_SIZE])?;
        if !hdr.ok || frame.len() != Self::HEADER_BYTE_SIZE + hdr.payload_length {
            return None;
        }
        Self::decode_body(&frame[Self::HEADER_BYTE_SIZE..])
    }
}

/// Low-level RGBA validation & little-endian binary codec helpers.
pub struct VisionWorkerCodec;

impl VisionWorkerCodec {
    /// Extracts tightly-packed 8-bit sRGB RGBA pixels from a `PixelSampler`
    /// while validating protocol dimension and payload limits.
    pub fn extract_rgba(sampler: &PixelSampler) -> Option<RgbaImage> {
        let w = sampler.width();
        let h = sampler.height();
        if w == 0
            || h == 0
            || w > VisionWorkerRequestHeader::MAX_DIMENSION as usize
            || h > VisionWorkerRequestHeader::MAX_DIMENSION as usize
        {
            return None;
        }
        let total = w.checked_mul(h)?.checked_mul(4)?;
        if total > VisionWorkerRequestHeader::MAX_PAYLOAD_BYTES {
            return None;
        }
        RgbaImage::from_pixel_sampler(sampler)
    }

    /// Validates raw RGBA payload dimensions against protocol bounds.
    pub fn validate_rgba(width: u32, height: u32, data: &[u8]) -> bool {
        if width == 0
            || height == 0
            || width > VisionWorkerRequestHeader::MAX_DIMENSION
            || height > VisionWorkerRequestHeader::MAX_DIMENSION
        {
            return false;
        }
        let Some(total) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return false;
        };
        total <= VisionWorkerRequestHeader::MAX_PAYLOAD_BYTES && data.len() == total
    }

    /// Rebuilds a zero-copy `PixelSampler` from raw RGBA8 pixel bytes.
    pub fn to_pixel_sampler(rgba: Vec<u8>, width: u32, height: u32) -> Option<PixelSampler> {
        if !Self::validate_rgba(width, height, &rgba) {
            return None;
        }
        Some(PixelSampler::from_rgba(
            width as usize,
            height as usize,
            width as usize * 4,
            Arc::from(rgba),
        ))
    }

    pub fn append_u32(value: u32, out: &mut Vec<u8>) {
        out.extend_from_slice(&value.to_le_bytes());
    }

    pub fn append_f32(value: f64, out: &mut Vec<u8>) {
        Self::append_u32((value as f32).to_bits(), out);
    }

    pub fn append_rect(r: Rect, out: &mut Vec<u8>) {
        Self::append_f32(r.x, out);
        Self::append_f32(r.y, out);
        Self::append_f32(r.width, out);
        Self::append_f32(r.height, out);
    }

    pub fn append_string(s: &str, out: &mut Vec<u8>) {
        let bytes = s.as_bytes();
        Self::append_u32(bytes.len() as u32, out);
        out.extend_from_slice(bytes);
    }

    pub fn read_u8(data: &[u8], off: &mut usize) -> Option<u8> {
        let b = *data.get(*off)?;
        *off += 1;
        Some(b)
    }

    pub fn read_u32(data: &[u8], off: &mut usize) -> Option<u32> {
        let slice = data.get(*off..off.checked_add(4)?)?;
        *off += 4;
        Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
    }

    pub fn read_rect(data: &[u8], off: &mut usize) -> Option<Rect> {
        let x = f32::from_bits(Self::read_u32(data, off)?) as f64;
        let y = f32::from_bits(Self::read_u32(data, off)?) as f64;
        let w = f32::from_bits(Self::read_u32(data, off)?) as f64;
        let h = f32::from_bits(Self::read_u32(data, off)?) as f64;
        Some(Rect::new(x, y, w, h))
    }

    pub fn read_string(data: &[u8], off: &mut usize) -> Option<String> {
        let len = Self::read_u32(data, off)? as usize;
        let end = off.checked_add(len)?;
        let slice = data.get(*off..end)?;
        *off = end;
        std::str::from_utf8(slice).ok().map(str::to_owned)
    }
}

/// Offline model compilation group (`text` vs `formula`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VisionModelGroup {
    Text,
    Formula,
}

impl VisionModelGroup {
    pub const fn from_op(op: VisionWorkerOp) -> Self {
        match op {
            VisionWorkerOp::Formula => Self::Formula,
            VisionWorkerOp::Ocr | VisionWorkerOp::Barcodes | VisionWorkerOp::SensitiveBoxes => {
                Self::Text
            }
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Formula => "formula",
            Self::Text => "text",
        }
    }

    /// Standalone barcode scans do not exercise the text recognition model.
    pub const fn proves_prepared(op: VisionWorkerOp) -> bool {
        !matches!(op, VisionWorkerOp::Barcodes)
    }
}

/// Tracks which offline model groups are compiled and cached for the current OS build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisionModelPreparationRecord {
    pub os_build: String,
    pub text_ready: bool,
    pub formula_ready: bool,
    pub cache_dir_seen: bool,
}

impl VisionModelPreparationRecord {
    pub fn new(
        os_build: impl Into<String>,
        text_ready: bool,
        formula_ready: bool,
        cache_dir_seen: bool,
    ) -> Self {
        Self {
            os_build: os_build.into(),
            text_ready,
            formula_ready,
            cache_dir_seen,
        }
    }

    /// Parses `"<osBuild>|<groups>|<0|1>"` format (exact parity with Swift).
    pub fn from_serialized(serialized: &str) -> Option<Self> {
        let parts: Vec<&str> = serialized.split('|').collect();
        if parts.len() != 3 || parts[0].is_empty() {
            return None;
        }
        let names: Vec<&str> = parts[1].split(',').filter(|s| !s.is_empty()).collect();
        Some(Self {
            os_build: parts[0].to_owned(),
            text_ready: names.contains(&"text"),
            formula_ready: names.contains(&"formula"),
            cache_dir_seen: parts[2] == "1",
        })
    }

    /// Serializes to `"<osBuild>|<formula,text>|<0|1>"`.
    pub fn serialized(&self) -> String {
        let names = match (self.formula_ready, self.text_ready) {
            (true, true) => "formula,text",
            (true, false) => "formula",
            (false, true) => "text",
            (false, false) => "",
        };
        let seen = if self.cache_dir_seen { "1" } else { "0" };
        format!("{}|{}|{}", self.os_build, names, seen)
    }

    pub const fn is_prepared(&self, group: VisionModelGroup) -> bool {
        match group {
            VisionModelGroup::Formula => self.formula_ready,
            VisionModelGroup::Text => self.text_ready,
        }
    }

    /// Invalidates all prepared groups if the OS build changed or a previously
    /// observed model cache directory disappeared, while preserving `cache_dir_seen`.
    pub fn validated(
        record: Option<&Self>,
        current_build: &str,
        cache_dir_present: bool,
    ) -> Self {
        let mut next = record.cloned().unwrap_or_else(|| {
            Self::new(current_build, false, false, false)
        });
        if next.os_build != current_build || (next.cache_dir_seen && !cache_dir_present) {
            next = Self::new(current_build, false, false, next.cache_dir_seen);
        }
        next.cache_dir_seen = next.cache_dir_seen || cache_dir_present;
        next
    }

    pub fn needs_preparation(
        group: VisionModelGroup,
        record: Option<&Self>,
        current_build: &str,
        cache_dir_present: bool,
    ) -> bool {
        !Self::validated(record, current_build, cache_dir_present).is_prepared(group)
    }

    pub fn marking(
        group: VisionModelGroup,
        record: Option<&Self>,
        current_build: &str,
        cache_dir_present: bool,
    ) -> Self {
        let mut next = Self::validated(record, current_build, cache_dir_present);
        match group {
            VisionModelGroup::Formula => next.formula_ready = true,
            VisionModelGroup::Text => next.text_ready = true,
        }
        next
    }
}

/// Read deadline & idle exit timeout policy for `--vision-worker`.
pub struct VisionWorkerTimeouts;

impl VisionWorkerTimeouts {
    pub const IDLE_TIMEOUT_SECS: u64 = VISION_WORKER_IDLE_TIMEOUT_SECS;
    pub const IDLE_TIMEOUT_MS: u32 = VISION_WORKER_IDLE_TIMEOUT_MS;
    pub const PREPARATION_MS: u32 = 120_000;

    pub const fn read_timeout_ms(
        op: VisionWorkerOp,
        is_long_strip: bool,
        worker_warm: bool,
        needs_preparation: bool,
    ) -> u32 {
        if needs_preparation {
            return Self::PREPARATION_MS;
        }
        let base = match op {
            VisionWorkerOp::Barcodes => 6_000,
            _ if is_long_strip => 22_000,
            _ => 12_000,
        };
        base + if worker_warm { 0 } else { 10_000 }
    }
}
