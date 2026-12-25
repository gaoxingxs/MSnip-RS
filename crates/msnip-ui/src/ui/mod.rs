//! MSnip's styled UI layer over `nsh/base`.
//!
//! Features compose these controls instead of hand-building pressable views
//! or writing colors, radii and font sizes directly.

pub mod button;
pub mod icon;
pub mod motion;

pub use button::{
    ButtonSize, ButtonVariant, button, choice_button, icon_button, icon_text_button,
    icon_toggle_button, pill_button, primary_button, segmented, segmented_track,
    text_button, toggle_label_button, toggle_text_button,
};
pub use icon::{Icon, icon};
