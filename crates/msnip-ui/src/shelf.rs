//! 98pt compact floating Top Shelf (`WindowKind::Panel`, `WindowLevel::Floating`).
//!
//! Displays recent `CaptureHistoryRing` thumbnails (loaded on demand via
//! `"msnip.thumb"` and dropped when hidden) + custom text snippets + a compact
//! 132pt right action rail (New Capture, Quick Note Pin, Clear History, Close).

use msnip_core::CaptureHistoryEntry;
use msnip_platform::{CaptureHistoryRing, ConfigStore, ShelfStore};
use nsh_core::desktop::{
    TitleBarControls, TitleBarOptions, TitleBarStyle, WindowAttributes, WindowFrameStyle,
    WindowKind, WindowLevel, WindowPointerEvents,
};
use nsh_core::element::desktop::{WindowRef, current_window, window as app_window};
use nsh_core::prelude::*;

use crate::pin_pool::PinPoolStore;
use crate::theme_bridge::{ThemeSignals, geek_card, to_hsla};
use crate::ui::{
    ButtonSize, ButtonVariant, Icon, button as ui_button, icon_button, text_button,
};

pub fn top_shelf_window(
    theme: ThemeSignals,
    shelf_open: Signal<bool>,
    history_rev: Signal<u64>,
    pin_rev: Signal<u64>,
    toast_msg: Signal<Option<SharedString>>,
    on_capture: impl Fn() + Copy + 'static,
    on_open_settings: impl Fn() + Copy + 'static,
    window_ref_out: Stored<Option<WindowRef>>,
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
            let _ = window_ref_out.replace(Some(current_window()));
            let entries = computed(move || {
                let _ = history_rev.get();
                CaptureHistoryRing::global()
                    .entries()
                    .into_iter()
                    .take(6)
                    .collect::<Vec<_>>()
            });
            let is_empty = move || {
                let _ = history_rev.get();
                CaptureHistoryRing::global().entries().is_empty()
                    && ShelfStore::global().items().is_empty()
            };
            view()
                .flex_1()
                .p_1()
                .bg(move || to_hsla(theme.geek().clear))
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
                                .child(when(is_empty, move || {
                                    view()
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
                                        )
                                }))
                                .child(
                                    view().flex_1().h_full().flex_row().items_center().gap_2().child(
                                        each(
                                            entries,
                                            |entry| entry.id.clone(),
                                            move |entry, _| {
                                                history_card(
                                                    theme,
                                                    entry,
                                                    history_rev,
                                                    pin_rev,
                                                    toast_msg,
                                                )
                                            },
                                        ),
                                    ),
                                ),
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
                                        .child(rail_btn(
                                            theme,
                                            "截屏",
                                            true,
                                            move || {
                                                shelf_open.set(false);
                                                on_capture();
                                            },
                                        ))
                                        .child(rail_btn(
                                            theme,
                                            "收起",
                                            false,
                                            move || {
                                                shelf_open.set(false);
                                            },
                                        )),
                                )
                                .child(
                                    view()
                                        .flex_row()
                                        .gap_1()
                                        .child(rail_btn(
                                            theme,
                                            "清空",
                                            false,
                                            move || {
                                                spawn(async move {
                                                    let _ = blocking(|| {
                                                        CaptureHistoryRing::global().clear_all();
                                                    })
                                                    .await;
                                                    history_rev.update(|v| {
                                                        *v = v.wrapping_add(1)
                                                    });
                                                    toast_msg.set(Some(SharedString::from(
                                                        "已清空截图历史",
                                                    )));
                                                });
                                            },
                                        ))
                                        .child(rail_btn(
                                            theme,
                                            "设置",
                                            false,
                                            move || {
                                                on_open_settings();
                                            },
                                        )),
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
    entry: ReadSignal<CaptureHistoryEntry>,
    history_rev: Signal<u64>,
    pin_rev: Signal<u64>,
    toast_msg: Signal<Option<SharedString>>,
) -> impl IntoElement {
    let entry_thumb = entry;
    let entry_copy = entry;
    let entry_pin = entry;
    let entry_del = entry;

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
            ui_button(theme, ButtonVariant::Ghost, ButtonSize::Fill)
                .flex_1()
                .w_full()
                .accessibility_label(|| Some("复制历史截图".into()))
                .on_press(move || {
                    let e = entry_thumb.get_untracked();
                    spawn(async move {
                        let res = blocking(move || {
                            let Some(png) =
                                CaptureHistoryRing::global().read_entry_png(&e)
                            else {
                                return Err("历史截图文件不存在".to_owned());
                            };
                            msnip_platform::write_image_smart(png, None, true, false)
                                .map(|_| "已复制历史截图".to_owned())
                        })
                        .await
                        .unwrap_or_else(|err| Err(format!("复制任务失败: {err}")));
                        match res {
                            Ok(msg) => toast_msg.set(Some(SharedString::from(msg))),
                            Err(e) => toast_msg.set(Some(SharedString::from(e))),
                        }
                    });
                })
                .child(
                    native("msnip.thumb")
                        .prop("entryId", move || {
                            serde_json::json!(entry_thumb.get().id)
                        })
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
                    text(move || {
                        let e = entry.get();
                        format!("{}×{}", e.pixel_width, e.pixel_height)
                    })
                    .text_size(px(9.5))
                    .text_color(move || to_hsla(theme.geek().ink_muted)),
                )
                .child(
                    view()
                        .flex_row()
                        .gap_1()
                        .child(icon_button(
                            theme,
                            ButtonVariant::Ghost,
                            ButtonSize::IconMicro,
                            Icon::Copy,
                            || "复制历史截图".into(),
                            move || {
                                let e = entry_copy.get_untracked();
                                spawn(async move {
                                    let res = blocking(move || {
                                        let Some(png) = CaptureHistoryRing::global()
                                            .read_entry_png(&e)
                                        else {
                                            return Err(
                                                "历史截图文件不存在".to_owned()
                                            );
                                        };
                                        msnip_platform::write_image_smart(
                                            png, None, true, false,
                                        )
                                        .map(|_| "已复制历史截图".to_owned())
                                    })
                                    .await
                                    .unwrap_or_else(|err| {
                                        Err(format!("复制任务失败: {err}"))
                                    });
                                    match res {
                                        Ok(msg) => toast_msg
                                            .set(Some(SharedString::from(msg))),
                                        Err(e) => toast_msg
                                            .set(Some(SharedString::from(e))),
                                    }
                                });
                            },
                        ))
                        .child(icon_button(
                            theme,
                            ButtonVariant::Ghost,
                            ButtonSize::IconMicro,
                            Icon::Pin,
                            || "贴到桌面".into(),
                            move || {
                                let e = entry_pin.get_untracked();
                                spawn(async move {
                                    let res = blocking(move || {
                                        let png = CaptureHistoryRing::global()
                                            .read_entry_png(&e)?;
                                        let img = msnip_render::decode_png_rgba_bytes(
                                            &png,
                                        )?;
                                        let glow = ConfigStore::global()
                                            .snapshot()
                                            .pin_glow_strength;
                                        Some(PinPoolStore::global().add_pin(
                                            img,
                                            "历史贴图".into(),
                                            glow,
                                        ))
                                    })
                                    .await
                                    .unwrap_or(None);
                                    if let Some((_, rev)) = res {
                                        pin_rev.set(rev);
                                        toast_msg.set(Some(SharedString::from(
                                            "已贴到桌面",
                                        )));
                                    } else {
                                        toast_msg.set(Some(SharedString::from(
                                            "贴图失败：历史文件不存在",
                                        )));
                                    }
                                });
                            },
                        ))
                        .child(icon_button(
                            theme,
                            ButtonVariant::Ghost,
                            ButtonSize::IconMicro,
                            Icon::X,
                            || "删除历史截图".into(),
                            move || {
                                let e = entry_del.get_untracked();
                                spawn(async move {
                                    let _ = blocking(move || {
                                        CaptureHistoryRing::global()
                                            .remove_entry(&e.id);
                                    })
                                    .await;
                                    history_rev.update(|v| {
                                        *v = v.wrapping_add(1)
                                    });
                                });
                            },
                        )),
                ),
        )
}

fn rail_btn(
    theme: ThemeSignals,
    label: &'static str,
    primary: bool,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    text_button(
        theme,
        if primary {
            ButtonVariant::Primary
        } else {
            ButtonVariant::Secondary
        },
        ButtonSize::Toolbar,
        move || label.to_owned(),
        on_press,
    )
    .flex_1()
}
