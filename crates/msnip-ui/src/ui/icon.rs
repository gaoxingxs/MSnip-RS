//! One SVG icon family (Lucide-style, 24px grid, 2px round stroke).
//! Icon-only controls always carry an accessibility label.

use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    X,
    Check,
    Minus,
    Plus,
    Square,
    Copy,
    Download,
    Pin,
    Settings,
    Trash,
    RotateCw,
    FlipHorizontal,
    ChevronDown,
    Undo,
    Redo,
    Rect,
    Ellipse,
    Spotlight,
    Pen,
    Highlighter,
    Line,
    Arrow,
    Type,
    Step,
    Mosaic,
    Blur,
    Eraser,
    ScanText,
    Sigma,
    Shield,
    QrCode,
    Longshot,
    Camera,
    Collapse,
    Ghost,
    Ratio,
    Pipette,
    Caliper,
    CornerRadius,
    Watermark,
    Backdrop,
    History,
    ImageCopy,
}

impl Icon {
    pub const fn svg_markup(self) -> &'static str {
        macro_rules! svg {
            ($body:literal) => {
                concat!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
                    $body,
                    r#"</svg>"#
                )
            };
        }
        match self {
            Icon::X => svg!(r#"<path d="M18 6 6 18M6 6l12 12"/>"#),
            Icon::Check => svg!(r#"<path d="M19 6.5 9.5 16 5 11.5"/>"#),
            Icon::Minus => svg!(r#"<path d="M5 12h14"/>"#),
            Icon::Plus => svg!(r#"<path d="M12 5v14M5 12h14"/>"#),
            Icon::Square => svg!(r#"<rect x="4" y="4" width="16" height="16" rx="2"/>"#),
            Icon::Copy => svg!(
                r#"<rect x="9" y="9" width="12" height="12" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>"#
            ),
            Icon::Download => svg!(
                r#"<path d="M12 4v10m0 0 3.5-3.5M12 14 8.5 10.5"/><path d="M5 15v3.5A1.5 1.5 0 0 0 6.5 20h11a1.5 1.5 0 0 0 1.5-1.5V15"/>"#
            ),
            Icon::Pin => svg!(
                r#"<path d="M12 16.5v3.5"/><path d="M8.5 16.5h7l-1.2-4.2V7.2h1.2V4H8.5v3.2h1.2v5.1z"/>"#
            ),
            Icon::Settings => svg!(
                r#"<path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z"/><circle cx="12" cy="12" r="3"/>"#
            ),
            Icon::Trash => svg!(
                r#"<path d="M3 6h18M8 6V4a1 1 0 0 1 1-1h6a1 1 0 0 1 1 1v2m3 0-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6m5 4v6m4-6v6"/>"#
            ),
            Icon::RotateCw => {
                svg!(r#"<path d="M21 12a9 9 0 1 1-2.64-6.36L21 8"/><path d="M21 3v5h-5"/>"#)
            }
            Icon::FlipHorizontal => svg!(r#"<path d="M12 3v18M8 7 4 12l4 5V7Zm8 0 4 5-4 5V7Z"/>"#),
            Icon::ChevronDown => svg!(r#"<path d="m6 9 6 6 6-6"/>"#),
            Icon::Undo => svg!(r#"<path d="M9 14 4 9l5-5"/><path d="M4 9h10a6 6 0 0 1 0 12h-3"/>"#),
            Icon::Redo => {
                svg!(r#"<path d="m15 14 5-5-5-5"/><path d="M20 9H10a6 6 0 0 0 0 12h3"/>"#)
            }
            Icon::Rect => svg!(r#"<rect x="4" y="4" width="16" height="16" rx="2.5"/>"#),
            Icon::Ellipse => svg!(r#"<circle cx="12" cy="12" r="8"/>"#),
            Icon::Spotlight => svg!(
                r#"<circle cx="12" cy="12" r="3"/><path d="M12 4.5v2M12 17.5v2M4.5 12h2M17.5 12h2"/>"#
            ),
            Icon::Pen => svg!(
                r#"<path d="M4 20l1-4.5L16.5 4a2.1 2.1 0 0 1 3 0l.5.5a2.1 2.1 0 0 1 0 3L8.5 19 4 20Z"/><path d="m14.5 6 3.5 3.5"/>"#
            ),
            Icon::Highlighter => {
                svg!(r#"<path d="m10 13-5 5v2h2l5-5"/><path d="m14 4 6 6-7.5 7.5-6-6z"/>"#)
            }
            Icon::Line => svg!(r#"<path d="M5 19 19 5"/>"#),
            Icon::Arrow => svg!(r#"<path d="M5 19 19 5M9 5h10v10"/>"#),
            Icon::Type => svg!(r#"<path d="M5 7V5h14v2M12 5v14M9 19h6"/>"#),
            Icon::Step => {
                svg!(r#"<circle cx="12" cy="12" r="9.2"/><path d="M9 9.6 12.1 7.4v9.2"/>"#)
            }
            Icon::Mosaic => svg!(
                r#"<g fill="currentColor" stroke="none"><rect x="2.5" y="2.5" width="4" height="4"/><rect x="12.5" y="2.5" width="4" height="4"/><rect x="7.5" y="7.5" width="4" height="4"/><rect x="17.5" y="7.5" width="4" height="4"/><rect x="2.5" y="12.5" width="4" height="4"/><rect x="12.5" y="12.5" width="4" height="4"/><rect x="7.5" y="17.5" width="4" height="4"/><rect x="17.5" y="17.5" width="4" height="4"/></g>"#
            ),
            Icon::Blur => svg!(r#"<circle cx="12" cy="12" r="8" stroke-dasharray="3 3"/>"#),
            Icon::Eraser => svg!(
                r#"<path d="M8.4 20 4.8 16.4a1.4 1.4 0 0 1 0-2l9.2-9.2a1.4 1.4 0 0 1 2 0l4.2 4.2a1.4 1.4 0 0 1 0 2L11 20"/><path d="M20 20H8.4M7.3 10.4l7 7"/>"#
            ),
            Icon::ScanText => svg!(
                r#"<path d="M4 8V6a2 2 0 0 1 2-2h2M16 4h2a2 2 0 0 1 2 2v2M20 16v2a2 2 0 0 1-2 2h-2M8 20H6a2 2 0 0 1-2-2v-2"/><path d="M8 9h8M8 12h8M8 15h4"/>"#
            ),
            Icon::Sigma => svg!(r#"<path d="M19 7V4H5l6.5 8L5 20h14v-3"/>"#),
            Icon::Shield => svg!(
                r#"<path d="M12 4 6 6.4v4.9c0 3.7 2.4 6.3 6 8.2 3.6-1.9 6-4.5 6-8.2V6.4L12 4Z"/><path d="m9.5 12 1.8 1.8 3.3-3.4"/>"#
            ),
            Icon::QrCode => svg!(
                r#"<rect x="4" y="4" width="6" height="6" rx="1"/><rect x="14" y="4" width="6" height="6" rx="1"/><rect x="4" y="14" width="6" height="6" rx="1"/><rect x="14" y="14" width="3" height="3" rx="0.5"/><path d="M20 14v6h-3"/>"#
            ),
            Icon::Longshot => svg!(
                r#"<path d="M4 5h16v4H4zM4 15h16v4H4z"/><path d="M12 9v3m0 0-2-2m2 2 2-2M12 15v-3m0 0-2 2m2-2 2 2"/>"#
            ),
            Icon::Camera => svg!(
                r#"<path d="M4 7h3l2-3h6l2 3h3a1 1 0 0 1 1 1v11a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V8a1 1 0 0 1 1-1Z"/><circle cx="12" cy="13" r="3"/>"#
            ),
            Icon::Collapse => svg!(r#"<path d="M4 14h6v6M20 10h-6V4M14 10l7-7M3 21l7-7"/>"#),
            Icon::Ghost => svg!(
                r#"<path d="M9 10h.01M15 10h.01M12 2a7 7 0 0 0-7 7v13l3-3 2 2 2-2 2 2 2-2 3 3V9a7 7 0 0 0-7-7Z"/>"#
            ),
            Icon::Ratio => svg!(
                r#"<rect x="3" y="3" width="18" height="18" rx="2"/><path d="M8 16v-4a2 2 0 0 1 2-2h4"/>"#
            ),
            Icon::Pipette => svg!(
                r#"<path d="m2 22 1-1h3l9-9M3 21v-3l9-9"/><path d="m15 6 3.4-3.4a2.1 2.1 0 1 1 3 3L18 9l.4.4a2.1 2.1 0 1 1-3 3l-3.8-3.8a2.1 2.1 0 1 1 3-3l.4.4Z"/>"#
            ),
            Icon::Caliper => svg!(
                r#"<rect x="5" y="4" width="14" height="16" rx="1.5"/><path d="M5 8h5M5 12h4M5 16h5"/>"#
            ),
            Icon::CornerRadius => {
                svg!(r#"<path d="M5 20V12a7 7 0 0 1 7-7h8"/><path d="M5 20h4M20 5v4"/>"#)
            }
            Icon::Watermark => svg!(
                r#"<rect x="4" y="4" width="16" height="16" rx="2.5"/><path d="m8 16 8-8M8 10l2-2M14 16l2-2"/>"#
            ),
            Icon::Backdrop => svg!(
                r#"<rect x="4" y="4" width="16" height="16" rx="3"/><rect x="8.5" y="8.5" width="7" height="7" rx="1.5"/>"#
            ),
            Icon::History => {
                svg!(r#"<path d="M3 12a9 9 0 1 0 3-6.7L3 8"/><path d="M3 3v5h5M12 7v5l3 2"/>"#)
            }
            Icon::ImageCopy => svg!(
                r#"<rect x="8" y="8" width="13" height="13" rx="2"/><path d="M16 8V5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h3"/>"#
            ),
        }
    }
}

/// Draws an icon from the app's single family, sized in points and tinted
/// from a theme token.
pub fn icon(icon: Icon, size: f32, color: impl Fn() -> Hsla + 'static) -> impl IntoElement {
    svg(ImageSrc::svg_markup(icon.svg_markup()))
        .size(px(size))
        .flex_none()
        .text_color(color)
}
