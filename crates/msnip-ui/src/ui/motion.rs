//! Shared motion tokens. Every transition in the app reads these values so
//! interaction feedback stays consistent and honors reduced motion.

pub const INSTANT_MS: f32 = 120.0;
pub const FAST_MS: f32 = 180.0;
pub const BASE_MS: f32 = 240.0;
pub const SLOW_MS: f32 = 360.0;
pub const PRESS_SCALE: f32 = 0.97;
pub const ICON_PRESS_SCALE: f32 = 0.95;
