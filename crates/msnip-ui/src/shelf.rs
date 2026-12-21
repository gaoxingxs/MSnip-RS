//! 98pt compact floating Top Shelf (`WindowKind::Panel`, `WindowLevel::Floating`).
//!
//! Displays recent `CaptureHistoryRing` thumbnails (loaded on demand via
//! `"msnip.thumb"` and dropped when hidden) + custom text snippets + a compact
//! 116pt right action rail (New Capture, Quick Note Pin, Clear History, Close).

use msnip_core::{CaptureHistoryEntry, Rgba as CoreRgba};
use msnip_platform::{CaptureHistoryRing, ConfigStore, ShelfStore};
use nsh_core::desktop::{
    TitleBarControls, TitleBarOptions, TitleBarStyle, WindowAttributes, WindowFrameStyle,
    WindowKind, WindowLevel, WindowPointerEvents,
};
use nsh_core::element::desktop::window as app_window;
use nsh_core::prelude::*;

use crate::pin_pool::PinPoolStore;
use crate::theme_bridge::{ThemeSignals, geek_card, to_hsla};

pub fn top_shelf_window(
    theme: ThemeSignals,
    shelf_open: Signal<bool>,
    history_rev: Signal<u64>,
    pin_rev: Signal<u64>,
    toast_msg: Signal<Option<String>>,
    on_capture: impl Fn() + Copy + 'static,
    on_open_settings: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let mut tb = TitleBarOptions::default();
    tb.style = TitleBarStyle::Hidden;
    tb.controls = TitleBarControls::App;
    tb.height = Some(px(0.0));

    let mut attrs = WindowAttributes::default();
    attrs.frame = Some(WindowFrameStyle::None);
    attrs.title_bar = Some(tb);
    attrs.level = Some(WindowLevel::Floating);
    attrs.transparent = Some(true);
    attrs.shadow = Some(false);
    attrs.resizable = Some(false);
    attrs.activate = Some(false);
    attrs.pointer_events = Some(WindowPointerEvents::Auto);
    attrs.close_on_escape = Some(true);

    app_window()
        .id("top-shelf")
        .kind(WindowKind::Panel)
        .title("MSnip Shelf")
        .default_size(size(px(860.0), px(108.0)))
        .attributes(attrs)
        .open(shelf_open)
        .on_open_change(move |e| shelf_open.set(e.open))
        .content(move || {
            view()
                .flex_1()
                .p_1()
                .bg(to_hsla(CoreRgba(0x00000000)))
                .child(
                    geek_card(theme, 14.0)
                        .flex_1()
                        .h(px(100.0))
                        .px_3()
                        .py_2()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .window_drag(true)
                        // Subtle left drag grip
                        .child(
                            view()
                                .w(px(4.0))
                                .h(px(32.0))
                                .rounded_full()
                                .bg(move || to_hsla(theme.geek().border_strong)),
                        )
                        // Horizontal history card strip
                        .child(
                            view()
                                .flex_1()
                                .h_full()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .overflow_hidden()
                                .window_drag(false)
                                .child(dynamic(move || {
                                    let _ = history_rev.get();
                                    let entries = CaptureHistoryRing::global().entries();
                                    let custom = ShelfStore::global().items();
                                    if entries.is_empty() && custom.is_empty() {
                                        return view()
                                            .flex_1()
                                            .flex_row()
                                            .items_center()
                                            .justify_center()
                                            .gap_2()
                                            .child(
                                                text("暂无最近截图")
                                                    .text_size(px(12.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(move || {
                                                        to_hsla(theme.geek().ink_secondary)
                                                    }),
                                            )
                                            .child(
                                                text("按 Alt+A 或点击右侧「截屏」后自动入架")
                                                    .text_size(px(11.5))
                                                    .text_color(move || {
                                                        to_hsla(theme.geek().ink_muted)
                                                    }),
                                            );
                                    }

                                    let mut strip =
                                        view().flex_1().h_full().flex_row().items_center().gap_2();
                                    for entry in entries.into_iter().take(6) {
                                        strip = strip.child(history_card(
                                            theme,
                                            entry,
                                            history_rev,
                                            pin_rev,
                                            toast_msg,
                                        ));
                                    }
                                    strip
                                })),
                        )
                        // Right 132pt compact action rail (2 button rows + footer count)
                        .child(
                            view()
                                .w(px(132.0))
                                .h_full()
                                .pl_3()
                                .border_l(px(1.0))
                                .border_color(move || to_hsla(theme.geek().divider))
                                .flex_col()
                                .justify_between()
                                .window_drag(false)
                                .child(
                                    view()
                                        .flex_row()
                                        .gap_1()
                                        .child(rail_btn(theme, "截屏", true, move || {
                                            shelf_open.set(false);
                                            on_capture();
                                        }))
                                        .child(rail_btn(theme, "收起", false, move || {
                                            shelf_open.set(false);
                                        })),
                                )
                                .child(
                                    view()
                                        .flex_row()
                                        .gap_1()
                                        .child(rail_btn(theme, "清空", false, move || {
                                            CaptureHistoryRing::global().clear_all();
                                            history_rev.update(|v| *v = v.wrapping_add(1));
                                            toast_msg.set(Some("已清空截图历史".into()));
                                        }))
                                        .child(rail_btn(theme, "设置", false, move || {
                                            on_open_settings();
                                        })),
                                )
                                .child(
                                    text(move || {
                                        let _ = history_rev.get();
                                        let n = CaptureHistoryRing::global().entries().len();
                                        format!("共 {n} 张最近截图")
                                    })
                                    .text_size(px(10.5))
                                    .text_color(move || to_hsla(theme.geek().ink_muted)),
                                ),
                        ),
                )
        })
}

fn history_card(
    theme: ThemeSignals,
    entry: CaptureHistoryEntry,
    history_rev: Signal<u64>,
    pin_rev: Signal<u64>,
    toast_msg: Signal<Option<String>>,
) -> impl IntoElement {
    let id_thumb = entry.id.clone();
    let entry_thumb_copy = entry.clone();
    let entry_copy = entry.clone();
    let entry_pin = entry.clone();
    let id_del = entry.id.clone();
    let dim_label = format!("{}×{}", entry.pixel_width, entry.pixel_height);

    view()
        .w(px(116.0))
        .h(px(80.0))
        .rounded(px(8.0))
        .border_curve(BorderCurve::Continuous)
        .border_1()
        .border_color(move || to_hsla(theme.geek().border))
        .bg(move || to_hsla(theme.geek().control_bg))
        .p_1()
        .flex_col()
        .justify_between()
        .child(
            view()
                .flex_1()
                .w_full()
                .rounded(px(5.0))
                .cursor(Cursor::Pointer)
                .on_press(move || {
                    if let Some(png) = CaptureHistoryRing::global().read_entry_png(&entry_thumb_copy) {
                        match msnip_platform::write_image_smart(png, None, true, false) {
                            Ok(_) => toast_msg.set(Some("已复制历史截图".into())),
                            Err(e) => toast_msg.set(Some(e)),
                        }
                    }
                })
                .child(
                    native("msnip.thumb")
                        .prop("entryId", serde_json::json!(id_thumb))
                        .flex_1()
                        .w_full()
                        .h_full(),
                ),
        )
        .child(
            view()
                .h(px(18.0))
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(dim_label)
                        .text_size(px(9.5))
                        .text_color(move || to_hsla(theme.geek().ink_muted)),
                )
                .child(
                    view()
                        .flex_row()
                        .gap_1()
                        .child(card_mini_btn(theme, "复", move || {
                            if let Some(png) = CaptureHistoryRing::global().read_entry_png(&entry_copy) {
                                match msnip_platform::write_image_smart(png, None, true, false) {
                                    Ok(_) => toast_msg.set(Some("已复制历史截图".into())),
                                    Err(e) => toast_msg.set(Some(e)),
                                }
                            }
                        }))
                        .child(card_mini_btn(theme, "贴", move || {
                            if let Some(png) = CaptureHistoryRing::global().read_entry_png(&entry_pin)
                                && let Some(img) = msnip_render::decode_png_rgba_bytes(&png)
                            {
                                let glow = ConfigStore::global().snapshot().pin_glow_strength;
                                let (_, rev) = PinPoolStore::global().add_pin(img, "历史贴图".into(), glow);
                                pin_rev.set(rev);
                                toast_msg.set(Some("已贴到桌面".into()));
                            }
                        }))
                        .child(card_mini_btn(theme, "×", move || {
                            CaptureHistoryRing::global().remove_entry(&id_del);
                            history_rev.update(|v| *v = v.wrapping_add(1));
                        })),
                ),
        )
}

fn rail_btn(
    theme: ThemeSignals,
    label: &'static str,
    primary: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    view()
        .flex_1()
        .h(px(24.0))
        .rounded(px(5.5))
        .items_center()
        .justify_center()
        .cursor(Cursor::Pointer)
        .bg(move || {
            if primary {
                to_hsla(theme.ui().cta_top)
            } else {
                to_hsla(theme.geek().control_bg)
            }
        })
        .border_1()
        .border_color(move || {
            if primary {
                to_hsla(CoreRgba(0x00000000))
            } else {
                to_hsla(theme.geek().border)
            }
        })
        .on_press(on_press)
        .child(
            text(label)
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || {
                    if primary {
                        white()
                    } else {
                        to_hsla(theme.geek().ink_primary)
                    }
                }),
        )
}

fn card_mini_btn(
    theme: ThemeSignals,
    label: &'static str,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    view()
        .px_1()
        .h(px(16.0))
        .rounded(px(3.5))
        .items_center()
        .justify_center()
        .cursor(Cursor::Pointer)
        .hover(move |s| s.bg(to_hsla(theme.geek().control_hover)))
        .on_press(on_press)
        .child(
            text(label)
                .text_size(px(9.5))
                .text_color(move || to_hsla(theme.geek().ink_secondary)),
        )
}
