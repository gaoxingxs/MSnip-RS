//! 1x real-desktop matrix image verifier (`textedit`, `terminal`, `chrome`).
//!
//! Direct Rust port of `scripts/longshot-replay/ReplayDesktop.swift`.

use std::path::Path;

use crate::input::{Raster, ReplayError};
use crate::ruler::{ReplayRuler, RulerAudit};

/// Expected dimensions and ruler metadata for 1x real-desktop matrix captures (`990px` wide).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopFixture {
    pub height: usize,
    pub ruler_page_top: Option<i64>,
    pub hidden_top: usize,
}

impl DesktopFixture {
    pub fn parse(name: &str) -> Result<Self, ReplayError> {
        let fields: Vec<&str> = name.split('-').collect();
        if fields.len() != 3
            || !matches!(fields[0], "textedit" | "terminal" | "chrome")
            || !matches!(fields[1], "full" | "short")
        {
            return Err(ReplayError::new(format!("未知的 1× 实机用例 {name}")));
        }
        let full = fields[1] == "full";
        let terminal = fields[0] == "terminal";
        let distance = match fields[2] {
            "gentle" => 150 * if terminal { 30 } else { 12 },
            "fast" => 26 * if terminal { 225 } else { 150 },
            "updown" => 30 * if terminal { 135 } else { 90 },
            "uptop" => 44 * if terminal { 135 } else { 90 },
            other => return Err(ReplayError::new(format!("未知的实机滚法 {other}"))),
        };
        let height = if full { 700 } else { 100 } + distance;
        let ruler_page_top = if fields[0] == "chrome" {
            let base = if full { 33 } else { 333 };
            let extra = if fields[2] == "updown" { 180 } else { 0 };
            Some(base + extra)
        } else {
            None
        };
        let hidden_top = if full { 20 } else { 0 };
        Ok(Self {
            height,
            ruler_page_top,
            hidden_top,
        })
    }

    pub fn verify_size(&self, width: usize, actual_height: usize) -> Result<(), ReplayError> {
        if width == 990 && actual_height == self.height {
            Ok(())
        } else {
            Err(ReplayError::new(format!(
                "图为 {width} × {actual_height} px，应为 990 × {} px",
                self.height
            )))
        }
    }
}

/// Validates a 1x desktop exported PNG against its expected dimensions and (for Chrome) ruler rows.
pub fn check_desktop_image(name: &str, path: &Path) -> Result<String, ReplayError> {
    let fixture = DesktopFixture::parse(name)?;
    let image = Raster::read_png(path)?;
    fixture.verify_size(image.w, image.h)?;
    if let Some(top) = fixture.ruler_page_top {
        let audit = RulerAudit::new(ReplayRuler::new(250, 1), "effects", top, &image);
        audit.verify_desktop_rows(fixture.hidden_top)?;
    }
    let summary = format!(
        "✅ {name}\t990 × {} px\t{}",
        image.h,
        if fixture.ruler_page_top.is_none() {
            "覆盖范围通过"
        } else {
            "覆盖范围和逐行刻度通过"
        }
    );
    Ok(summary)
}
