//! Wires `msnip-ui` OCR, multi-barcode, one-click sensitive redaction, LaTeX formula,
//! and safe URL-opening callbacks onto the isolated [`VisionWorkerHost`] (`--vision-worker`).

use std::process::Command;
use std::sync::OnceLock;

use msnip_core::ocr::{SensitiveBoxMatch, SensitiveMatchKind, SensitiveTextDetector};
use msnip_platform::ocr_backends::TesseractPipeEngine;
use msnip_platform::vision_worker::{VisionWorkerHost, VisionWorkerHostConfig};
use msnip_ui::{CaptureCropPayload, LatexHookResult, OcrHookResult};

static VISION_HOST: OnceLock<VisionWorkerHost> = OnceLock::new();

/// Returns the process-wide lazy [`VisionWorkerHost`] managing the `--vision-worker` child.
pub fn shared_vision_host() -> &'static VisionWorkerHost {
    VISION_HOST.get_or_init(|| VisionWorkerHost::new(VisionWorkerHostConfig::default()))
}

/// Registers all M4 vision hooks into `msnip-ui` at startup.
pub fn register_vision_hooks() {
    msnip_ui::register_ocr_hook(handle_ocr);
    msnip_ui::register_barcode_hook(handle_barcodes);
    msnip_ui::register_redact_hook(handle_redact);
    msnip_ui::register_latex_hook(handle_latex);
    msnip_ui::register_open_url_hook(handle_open_url);
}

fn handle_ocr(crop: CaptureCropPayload) -> Result<OcrHookResult, String> {
    let status = TesseractPipeEngine::default()
        .probe_status()
        .map_err(|e| {
            log::warn!("Tesseract probe failed: {e}");
            "未安装 Tesseract OCR 引擎（请在 设置 → 识别与隐私 点击一键安装）".to_owned()
        })?;
    let resp = shared_vision_host()
        .recognize_ocr(&crop.rgba, crop.width, crop.height, false, false)
        .map_err(|e| e.to_string())?;
    let sensitive_matches =
        SensitiveTextDetector::detect_sensitive_boxes_dual_pass(&resp.observations, &[], |r| r);
    let engine_label = if status.has_chinese {
        format!("Tesseract ({})", status.language_spec)
    } else {
        format!("Tesseract ({} · 缺少中文包 chi_sim)", status.language_spec)
    };
    Ok(OcrHookResult {
        observations: resp.observations,
        barcodes: resp.barcode_items,
        sensitive_matches,
        engine_label,
    })
}

fn handle_barcodes(
    crop: CaptureCropPayload,
) -> Result<Vec<msnip_core::ocr::DetectedBarcode>, String> {
    let items = shared_vision_host()
        .detect_barcodes(&crop.rgba, crop.width, crop.height)
        .map_err(|e| e.to_string())?;
    // The pure-Rust fallback only decodes a narrow Code 39 subset. Lead with the
    // normal "nothing found" result and keep the missing-tool hint as context
    // rather than making it look like the scan tool itself failed to run.
    if items.is_empty() && !msnip_platform::binary_in_path("zbarimg") {
        return Err(
            "未识别到二维码或条码（未安装 zbarimg，当前仅内置有限码制解码；安装 zbar / zbar-tools 可支持完整二维码与条码）"
                .to_owned(),
        );
    }
    Ok(items)
}

fn handle_redact(crop: CaptureCropPayload) -> Result<Vec<SensitiveBoxMatch>, String> {
    TesseractPipeEngine::default()
        .probe_status()
        .map_err(|e| {
            log::warn!("Tesseract probe failed for redact: {e}");
            "一键打码依赖本地 Tesseract OCR（请在 设置 → 识别与隐私 一键安装）".to_owned()
        })?;
    let rects = shared_vision_host()
        .detect_sensitive_boxes(&crop.rgba, crop.width, crop.height)
        .map_err(|e| e.to_string())?;
    Ok(rects
        .into_iter()
        .map(|rect| SensitiveBoxMatch::new(SensitiveMatchKind::ApiKey, rect, ""))
        .collect())
}

fn handle_latex(crop: CaptureCropPayload) -> Result<LatexHookResult, String> {
    let resp = shared_vision_host()
        .recognize_formula(&crop.rgba, crop.width, crop.height)
        .map_err(|e| e.to_string())?;
    let latex = resp
        .observations
        .into_iter()
        .map(|o| o.text.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    Ok(LatexHookResult {
        latex,
        engine_label: "Offline Spatial (Tesseract)".to_owned(),
    })
}

fn handle_open_url(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("mailto:"))
    {
        return Err(format!("不支持的链接协议: {trimmed}"));
    }

    #[cfg(target_os = "linux")]
    let status = Command::new("xdg-open").arg(trimmed).spawn();
    #[cfg(target_os = "macos")]
    let status = Command::new("open").arg(trimmed).spawn();
    #[cfg(target_os = "windows")]
    let status = Command::new("cmd").args(["/C", "start", "", trimmed]).spawn();

    status.map(|_| ()).map_err(|e| format!("打开链接失败: {e}"))
}
