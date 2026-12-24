# MSnip-RS Design System

## Visual language

MSnip-RS is a compact desktop capture utility for Linux, macOS and Windows. Its
visual language is **Carbon Dark / Daylight Porcelain** with three surface tiers
(Classic, Frosted Acrylic, Liquid Glass). Presentation code reads semantic roles
from `msnip_core::theme` through `ThemeSignals`; raw colors live only in the
theme source.

### Semantic tokens

- Surfaces: `window_bg`, `bar_bg`, `card_bg`, `control_bg`, `input_bg`, `overlay_dim`
- Lines: `border`, `border_strong`, `divider`, `card_border`
- Text: `ink_primary`, `ink_secondary`, `ink_muted`, `on_accent`
- Actions: `accent`, `accent_soft`, `danger`, `emerald`, `amber`
- Effects: `card_grad_*`, `window_grad_*`, `*_shadow_*`, `card_sheen_*`
- Capture overlay: `selection_border`, `selection_dash`, `handle_fill`, `hud_bg`,
  `hud_fg`, `caliper`, `loupe_bg`, `pin_glow_*`, `pin_rim`
- Annotation preset colors remain data colors (`ANNOTATION_PRESET_COLORS`).

### Type and spacing

The app uses compact desktop sizing: body 12–13 pt, labels 11–12 pt, section
titles 13 pt semibold. Controls are 24–32 pt tall (toolbar 26 pt, primary CTA
26–28 pt, settings rows compact). Spacing follows a 2/4/8/12/16/20/24 pt scale
throughout the styled `ui/` components; features compose those components and
only set layout (flex, size, margin, alignment).

### Component layer

`crates/msnip-ui/src/ui/` owns the styled layer over `nsh_base` (`button`,
`Input`, etc.). Features import `ui::{button, icon_button, Icon, ButtonVariant,
ButtonSize}` and never hand-build controls from pressable views.

### Motion tokens

`ui::motion` defines the app's shared values:

- `INSTANT = 120ms` — hover wash, color changes
- `FAST = 180ms` — press, control state
- `BASE = 240ms` — selection movement, glyph swaps
- `SLOW = 360ms` — reveals (toasts, panels)
- `ENTER_EASE = cubic-bezier(0.22, 1, 0.36, 1)` — soft settle
- Press scale: 0.97 (buttons), 0.95 (icon buttons)
- Reduced motion: all transitions become instant and presses do not scale.

## Motion inventory

### Settings Center (`WindowKind::Normal`)

| Change | Motion |
| --- | --- |
| Button/segment/tab hover | Color wash, `INSTANT`, ease-out; reduced motion: instant |
| Button/segment press | Scale 0.97, `FAST`, soft settle; reduced motion: no scale |
| Tab / segmented selection | Selected background swaps with `FAST` transition; reduced motion: instant |
| Tab content change | `when` switches subtree at once (desktop page change); no slide; reduced motion: same |
| Toast appears / dismisses | `when` in layout with `FAST` opacity/translate transition; reduced motion: instant |
| OCR guidance probe completes | Guidance block appears in place with `FAST` opacity; reduced motion: instant |
| Language/appearance/surface change | Native color transition `FAST`; reduced motion: instant |

### Capture Toolbar

| Change | Motion |
| --- | --- |
| Tool button hover/press | Wash `INSTANT` + scale 0.97 `FAST`; reduced motion: no scale |
| Tool selected | `accent_soft` background + accent icon/text, `FAST`; reduced motion: instant |
| Subbar appears / hides | `when` mounts subbar; no ambient animation; reduced motion: same |
| Stroke/color swatch selected | Accent border/dot, `FAST`; reduced motion: instant |
| Processing (OCR etc.) | Silent OCR toast shows elapsed status; toolbar buttons stay put |

### Top Shelf

| Change | Motion |
| --- | --- |
| Rail/card button hover/press | Wash `INSTANT` + scale 0.97 `FAST`; reduced motion: no scale |
| History rows added/removed | `each` keyed by entry id; existing rows keep identity; reduced motion: same |
| Shelf window open/close | Platform panel presentation; no app animation |

### Pin Window

| Change | Motion |
| --- | --- |
| Pin hover action pill | Native `group_hover` opacity `INSTANT`; reduced motion: instant |
| Pin action buttons hover/press | Wash + scale 0.97 `FAST`; reduced motion: no scale |
| Rotate/flip/zoom | Native redraw; no app animation |
| Ghost toggle | Native redraw; no app animation |

### OCR / LaTeX Panels

| Change | Motion |
| --- | --- |
| Panel button hover/press | Wash + scale 0.97 `FAST`; reduced motion: no scale |
| Tab/segmented changes | `FAST` color transition; reduced motion: instant |
| Guidance banner list | `each` keyed by platform; stable rows; reduced motion: same |
| Result text/tabs | `when` swaps pane at once; no slide |

### Toast HUD

| Change | Motion |
| --- | --- |
| Toast shown | Window opens with content; text is visible immediately |
| Auto-dismiss | Timer (nsh `timer`) clears the message; no animation required |
