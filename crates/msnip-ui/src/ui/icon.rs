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
            Icon::Check => svg!(r#"<path d="M20 6 9 17l-5-5"/>"#),
            Icon::Minus => svg!(r#"<path d="M5 12h14"/>"#),
            Icon::Plus => svg!(r#"<path d="M12 5v14M5 12h14"/>"#),
            Icon::Square => svg!(r#"<rect x="4" y="4" width="16" height="16" rx="2"/>"#),
            Icon::Copy => svg!(r#"<rect x="9" y="9" width="12" height="12" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>"#),
            Icon::Download => svg!(r#"<path d="M12 3v12m0 0 4-4m-4 4-4-4M4 19h16"/>"#),
            Icon::Pin => svg!(r#"<path d="M12 17v5"/><path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z"/>"#),
            Icon::Settings => svg!(r#"<path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z"/><circle cx="12" cy="12" r="3"/>"#),
            Icon::Trash => svg!(r#"<path d="M3 6h18M8 6V4a1 1 0 0 1 1-1h6a1 1 0 0 1 1 1v2m3 0-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6m5 4v6m4-6v6"/>"#),
            Icon::RotateCw => svg!(r#"<path d="M21 12a9 9 0 1 1-2.64-6.36L21 8"/><path d="M21 3v5h-5"/>"#),
            Icon::FlipHorizontal => svg!(r#"<path d="M12 3v18M8 7 4 12l4 5V7Zm8 0 4 5-4 5V7Z"/>"#),
            Icon::ChevronDown => svg!(r#"<path d="m6 9 6 6 6-6"/>"#),
            Icon::Undo => svg!(r#"<path d="M9 14 4 9l5-5"/><path d="M4 9h10a6 6 0 0 1 0 12h-3"/>"#),
            Icon::Redo => svg!(r#"<path d="m15 14 5-5-5-5"/><path d="M20 9H10a6 6 0 0 0 0 12h3"/>"#),
            Icon::Rect => svg!(r#"<rect x="4" y="4" width="16" height="16" rx="2"/>"#),
            Icon::Ellipse => svg!(r#"<circle cx="12" cy="12" r="8"/>"#),
            Icon::Spotlight => svg!(r#"<circle cx="12" cy="12" r="3"/><path d="M12 2v3m0 14v3M2 12h3m14 0h3"/>"#),
            Icon::Pen => svg!(r#"<path d="M12 20h9"/><path d="M16.5 3.5a2.12 2.12 0 1 1 3 3L7 19l-4 1 1-4z"/>"#),
            Icon::Highlighter => svg!(r#"<path d="m9 11-6 6v3h3l6-6"/><path d="m15 5 4 4-6 6-4-4 6-6Z"/>"#),
            Icon::Line => svg!(r#"<path d="M5 19 19 5"/>"#),
            Icon::Arrow => svg!(r#"<path d="M7 17 17 7M7 7h10v10"/>"#),
            Icon::Type => svg!(r#"<path d="M4 7V4h16v3M9 20h6M12 4v16"/>"#),
            Icon::Step => svg!(r#"<path d="M10 6h11M10 12h11M10 18h11M4 6h1v4M4 10h2M6 18H4c0-1 2-2 2-3"/>"#),
            Icon::Mosaic => svg!(r#"<rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><rect x="14" y="14" width="7" height="7" rx="1"/>"#),
            Icon::Blur => svg!(r#"<circle cx="12" cy="12" r="8" stroke-dasharray="3 3"/>"#),
            Icon::Eraser => svg!(r#"<path d="m7 21-4-4a2 2 0 0 1 0-2.83l9.17-9.17a2 2 0 0 1 2.83 0l4.17 4.17a2 2 0 0 1 0 2.83L11 21H7Z"/><path d="M22 21H7m-1.5-8.5 6 6"/>"#),
            Icon::ScanText => svg!(r#"<path d="M3 7V5a2 2 0 0 1 2-2h2m10 0h2a2 2 0 0 1 2 2v2m0 10v2a2 2 0 0 1-2 2h-2M7 21H5a2 2 0 0 1-2-2v-2"/><path d="M7 8h10M7 12h10M7 16h6"/>"#),
            Icon::Sigma => svg!(r#"<path d="M18 7V4H6l6 8-6 8h12v-3"/>"#),
            Icon::Shield => svg!(r#"<path d="M12 2 4 5v6c0 5 3.4 8.6 8 11 4.6-2.4 8-6 8-11V5l-8-3Z"/><path d="m9 12 2 2 4-4"/>"#),
            Icon::QrCode => svg!(r#"<rect x="3" y="3" width="7" height="7"/><rect x="14" y="3" width="7" height="7"/><rect x="3" y="14" width="7" height="7"/><path d="M14 14h3v3h-3zM20 14v3m0 3h-3m-3 0v-3"/>"#),
            Icon::Longshot => svg!(r#"<path d="M4 5h16v4H4zM4 15h16v4H4z"/><path d="M12 9v3m0 0-2-2m2 2 2-2M12 15v-3m0 0-2 2m2-2 2 2"/>"#),
            Icon::Camera => svg!(r#"<path d="M4 7h3l2-3h6l2 3h3a1 1 0 0 1 1 1v11a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V8a1 1 0 0 1 1-1Z"/><circle cx="12" cy="13" r="3"/>"#),
            Icon::Collapse => svg!(r#"<path d="M4 14h6v6M20 10h-6V4M14 10l7-7M3 21l7-7"/>"#),
            Icon::Ghost => svg!(r#"<path d="M9 10h.01M15 10h.01M12 2a7 7 0 0 0-7 7v13l3-3 2 2 2-2 2 2 2-2 3 3V9a7 7 0 0 0-7-7Z"/>"#),
            Icon::Ratio => svg!(r#"<rect x="3" y="3" width="18" height="18" rx="2"/><path d="M8 16v-4a2 2 0 0 1 2-2h4"/>"#),
            Icon::Pipette => svg!(r#"<path d="m2 22 1-1h3l9-9M3 21v-3l9-9"/><path d="m15 6 3.4-3.4a2.1 2.1 0 1 1 3 3L18 9l.4.4a2.1 2.1 0 1 1-3 3l-3.8-3.8a2.1 2.1 0 1 1 3-3l.4.4Z"/>"#),
            Icon::Caliper => svg!(r#"<path d="M4 4h16v4H4zM8 8v3m4-3v6m4-6v3M4 14h16"/>"#),
            Icon::CornerRadius => svg!(r#"<path d="M4 20V10a6 6 0 0 1 6-6h10"/><path d="M4 20h4m12-16v4" stroke-dasharray="2 2"/>"#),
            Icon::Watermark => svg!(r#"<path d="M4 6h16M4 12h16M4 18h16"/><path d="m8 6-4 6m10-6-4 6m10-6-4 6"/>"#),
            Icon::Backdrop => svg!(r#"<rect x="3" y="3" width="18" height="18" rx="2"/><path d="M3 9h18M9 21v-6"/>"#),
            Icon::History => svg!(r#"<path d="M3 12a9 9 0 1 0 3-6.7L3 8"/><path d="M3 3v5h5M12 7v5l3 2"/>"#),
            Icon::ImageCopy => svg!(r#"<rect x="8" y="8" width="13" height="13" rx="2"/><path d="M16 8V5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h3"/>"#),
        }
    }
}

/// Draws an icon from the app's single family, sized in points and tinted
/// from a theme token.
pub fn icon(
    icon: Icon,
    size: f32,
    color: impl Fn() -> Hsla + 'static,
) -> impl IntoElement {
    svg(ImageSrc::svg_markup(icon.svg_markup()))
        .size(px(size))
        .flex_none()
        .text_color(color)
}
