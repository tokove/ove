use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Editor, Input, Redo, Undo};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ove_core::{DiffLineKind, DiffSourceKind, Tab, TabKind};

use crate::theme::{OvePalette, file_icon_asset, ove_color_icon, ove_icon};
use crate::workbench::{EditorHistoryOp, OveWorkbench};

pub fn render_center_stage(
    wb: &OveWorkbench,
    window: &mut Window,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
    let p = wb.palette;
    let tabs: Vec<Tab> = wb.tabs.tabs().to_vec();
    let active_id = wb.tabs.active_id();

    let waiting_quit_count = wb.waiting_quit_tab_count();
    let dirty_window_count = if waiting_quit_count == 0 && wb.pending_close_window_dirty {
        tabs.iter()
            .filter(|t| wb.tab_has_unsaved_changes(t.id))
            .count()
    } else {
        0
    };
    let waiting_close_tab = if waiting_quit_count == 0 && dirty_window_count == 0 {
        wb.waiting_close_tab().and_then(|wait_id| {
            tabs.iter()
                .find(|t| t.id == wait_id)
                .map(|t| (wait_id, t.title.clone()))
        })
    } else {
        None
    };
    let dirty_tab_prompt =
        if waiting_quit_count == 0 && dirty_window_count == 0 && waiting_close_tab.is_none() {
            wb.pending_close_dirty_tab.and_then(|dirty_id| {
                (!wb.is_waiting_to_close_tab(dirty_id)).then(|| {
                    tabs.iter()
                        .find(|t| t.id == dirty_id)
                        .map(|t| (dirty_id, t.title.clone(), t.is_dirty()))
                })?
            })
        } else {
            None
        };

    div()
        .id("ove-center-stage")
        .size_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(p.bg)
        // Unified tab bar (32px, `--panel` `#F3F1EA`, seamless active tab overlap)
        .child(render_unified_tab_bar(
            wb,
            &tabs,
            active_id,
            &wb.tab_bar_scroll_handle,
            p,
            cx,
        ))
        .when(waiting_quit_count > 0, |col| {
            col.child(
                div()
                    .px(px(12.))
                    .py(px(6.))
                    .flex_none()
                    .bg(rgb(0xF8EFE0))
                    .border_b_1()
                    .border_color(p.amber)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.text)
                            .child(format!(
                                "Waiting to save {waiting_quit_count} file(s) before quitting…"
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                conflict_btn("win-wait-discard-quit", "Discard & Quit", p.red, p)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.discard_all_and_quit(window, cx);
                                    })),
                            )
                            .child(
                                conflict_btn("win-wait-cancel-quit", "Cancel", p.muted, p)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cancel_dirty_close(cx);
                                    })),
                            ),
                    ),
            )
        })
        .when(dirty_window_count > 0, |col| {
            col.child(
                div()
                    .px(px(12.))
                    .py(px(6.))
                    .flex_none()
                    .bg(rgb(0xF8EFE0))
                    .border_b_1()
                    .border_color(p.amber)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.text)
                            .child(format!(
                                "You have {dirty_window_count} unsaved file(s). Save before closing?"
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                conflict_btn("win-save-quit", "Save All & Quit", p.accent2, p)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save_all_and_quit(window, cx);
                                    })),
                            )
                            .child(
                                conflict_btn("win-discard-quit", "Discard & Quit", p.red, p)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.discard_all_and_quit(window, cx);
                                    })),
                            )
                            .child(
                                conflict_btn("win-cancel-quit", "Cancel", p.muted, p).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.cancel_dirty_close(cx);
                                    }),
                                ),
                            ),
                    ),
            )
        })
        .when_some(waiting_close_tab, |col, (wait_id, title)| {
            col.child(
                div()
                    .px(px(12.))
                    .py(px(6.))
                    .flex_none()
                    .bg(rgb(0xF8EFE0))
                    .border_b_1()
                    .border_color(p.amber)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.text)
                            .child(format!("Waiting to save & close {title}…")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                conflict_btn(
                                    ("tab-wait-discard-close", wait_id),
                                    "Discard & Close",
                                    p.red,
                                    p,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.confirm_discard_and_close_tab(wait_id, window, cx);
                                    },
                                )),
                            )
                            .child(
                                conflict_btn(
                                    ("tab-wait-cancel-close", wait_id),
                                    "Cancel",
                                    p.muted,
                                    p,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.cancel_tab_close_intent(wait_id, cx);
                                    },
                                )),
                            ),
                    ),
            )
        })
        .when_some(dirty_tab_prompt, |col, (dirty_id, title, is_buffer_dirty)| {
            let prompt_msg = if is_buffer_dirty {
                format!("Unsaved changes in {title}.")
            } else {
                format!("Pending save in {title}.")
            };
            col.child(
                div()
                    .px(px(12.))
                    .py(px(6.))
                    .flex_none()
                    .bg(rgb(0xF8EFE0))
                    .border_b_1()
                    .border_color(p.amber)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.text)
                            .child(prompt_msg),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                conflict_btn(
                                    ("tab-save-close", dirty_id),
                                    "Save & Close",
                                    p.accent2,
                                    p,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.confirm_save_and_close_tab(dirty_id, window, cx);
                                    },
                                )),
                            )
                            .child(
                                conflict_btn(
                                    ("tab-discard-close", dirty_id),
                                    "Discard & Close",
                                    p.red,
                                    p,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.confirm_discard_and_close_tab(dirty_id, window, cx);
                                    },
                                )),
                            )
                            .child(
                                conflict_btn(("tab-cancel-close", dirty_id), "Cancel", p.muted, p)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cancel_dirty_close(cx);
                                    })),
                            ),
                    ),
            )
        })
        .child(match wb.tabs.active_tab() {
            Some(tab) => match &tab.kind {
                TabKind::Code(code) => render_code_view(wb, tab.id, code, cx).into_any_element(),
                TabKind::Web(web) => {
                    render_web_view(wb, tab.id, web, window, cx).into_any_element()
                }
                TabKind::Diff(diff) => render_diff_view(wb, tab.id, diff, cx).into_any_element(),
            },
            None => render_empty_stage(p).into_any_element(),
        })
}

fn render_unified_tab_bar(
    wb: &OveWorkbench,
    tabs: &[Tab],
    active_id: Option<u64>,
    scroll_handle: &ScrollHandle,
    p: OvePalette,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
    let wheel_handle = scroll_handle.clone();
    div()
        .h(px(32.))
        .w_full()
        .flex_none()
        .flex()
        .items_center()
        .overflow_hidden()
        .bg(p.panel)
        .border_b_1()
        .border_color(p.border)
        .child(
            div()
                .id("center-tabs-strip")
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_x_scroll()
                .track_scroll(scroll_handle)
                .on_scroll(move |event: &ScrollEvent, _, _| {
                    let delta = match event.delta {
                        ScrollDelta::Lines(pt) => pt.y * 32.0,
                        ScrollDelta::Pixels(pt) => f32::from(pt.y),
                    };
                    if delta.abs() > 0.1 {
                        let mut off = wheel_handle.offset();
                        let max_x = f32::from(wheel_handle.max_offset().x);
                        let next_x = (f32::from(off.x) + delta).clamp(-max_x, 0.0);
                        off.x = px(next_x);
                        wheel_handle.set_offset(off);
                    }
                })
                .flex()
                .items_end()
                .children(tabs.iter().map(|tab| {
                    let id = tab.id;
                    let is_active = active_id == Some(id);
                    let is_dirty = wb.tab_has_unsaved_changes(id);

                    let (icon_asset, label, suffix, tooltip_text) = match &tab.kind {
                        TabKind::Code(c) => {
                            let ext = std::path::Path::new(&tab.title)
                                .extension()
                                .and_then(|e| e.to_str())
                                .map(|s| s.to_ascii_lowercase());
                            (
                                file_icon_asset(&tab.title, ext.as_deref(), false, false),
                                tab.title.clone(),
                                None,
                                c.relative_path.clone(),
                            )
                        }
                        TabKind::Web(w) => ("ove-icons/globe.svg", w.title.clone(), None, w.url.clone()),
                        TabKind::Diff(d) => {
                            let name = d
                                .relative_path
                                .rsplit('/')
                                .next()
                                .unwrap_or(&d.relative_path)
                                .to_string();
                            (
                                "ove-icons/diffi.svg",
                                name,
                                Some("· Diff".to_string()),
                                format!("Diff · {}", d.relative_path),
                            )
                        }
                    };

                    // Active tab height 33px + margin-bottom -1px seamlessly bridges the bottom hairline
                    div()
                        .id(("center-tab", id))
                        .h(if is_active { px(33.) } else { px(32.) })
                        .when(is_active, |t| t.mb(px(-1.)))
                        .pl(px(12.))
                        .pr(px(10.))
                        .flex_none()
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .bg(if is_active { p.bg } else { p.panel })
                        .border_r_1()
                        .border_color(p.border)
                        .text_size(px(12.5))
                        .text_color(if is_active { p.text } else { p.muted })
                        .tooltip(move |window, cx| Tooltip::new(tooltip_text.clone()).build(window, cx))
                        .hover(move |s| {
                            if is_active {
                                s
                            } else {
                                s.text_color(p.text)
                            }
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.activate_tab(id, window, cx);
                        }))
                        .on_aux_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                            if event.is_middle_click() {
                                cx.stop_propagation();
                                this.request_close_tab(id, window, cx);
                            }
                        }))
                        .child(ove_color_icon(icon_asset))
                        .child(div().max_w(px(170.)).truncate().child(label))
                        .when_some(suffix, |row, suf| {
                            row.child(div().text_color(p.dim).child(suf))
                        })
                        .when(is_dirty, |row| {
                            row.child(div().w(px(6.)).h(px(6.)).rounded_full().bg(p.accent))
                        })
                        .child(
                            div()
                                .id(("center-tab-close", id))
                                .w(px(16.))
                                .h(px(16.))
                                .rounded(px(4.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover(move |s| s.bg(p.hover))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.request_close_tab(id, window, cx);
                                }))
                                .child(ove_icon(IconName::X, 11., p.dim)),
                        )
                })),
        )
}

fn render_code_view(
    wb: &OveWorkbench,
    tab_id: u64,
    code: &ove_core::CodeTab,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
    let p = wb.palette;
    let editor_entity = wb.code_editors.get(&tab_id).cloned();
    let segments: Vec<String> = code
        .relative_path
        .split('/')
        .map(ToString::to_string)
        .collect();
    let filename = segments.last().cloned().unwrap_or_default();
    let ext = std::path::Path::new(&filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    let icon_asset = file_icon_asset(&filename, ext.as_deref(), false, false);
    let is_dirty = wb.tab_has_unsaved_changes(tab_id);
    let has_conflict = code.disk_conflict;
    let rel_for_compare = code.relative_path.clone();

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .bg(p.bg)
        // Path breadcrumb: height 28px, padding 0 12px
        .child(
            div()
                .h(px(28.))
                .px(px(12.))
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .bg(p.bg)
                .border_b_1()
                .border_color(p.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .text_size(px(12.))
                        .child(ove_color_icon(icon_asset))
                        .children(segments.iter().enumerate().flat_map(|(i, seg)| {
                            let is_last = i + 1 == segments.len();
                            let mut els: Vec<AnyElement> = Vec::with_capacity(2);
                            if i > 0 {
                                els.push(div().text_color(p.dim).child("›").into_any_element());
                            }
                            els.push(
                                div()
                                    .text_color(if is_last { p.text } else { p.muted })
                                    .child(seg.clone())
                                    .into_any_element(),
                            );
                            els
                        })),
                )
                // Breadcrumb right side: Save chip when dirty + compact editor options menu (`⋯`)
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .when(is_dirty, |row| {
                            row.child(
                                div()
                                    .id(("crumb-save-btn", tab_id))
                                    .px(px(7.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .cursor_pointer()
                                    .text_size(px(11.5))
                                    .bg(p.accent_soft)
                                    .text_color(p.accent2)
                                    .hover(|s| s.bg(p.hover))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.format_and_save_code_tab(tab_id, window, cx);
                                    }))
                                    .child("Save · Ctrl+S"),
                            )
                        })
                        .child(
                            div()
                                .id(("editor-menu-btn", tab_id))
                                .w(px(22.))
                                .h(px(22.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(if wb.show_editor_menu {
                                    p.hover
                                } else {
                                    rgba(0x00000000).into()
                                })
                                .hover(move |s| s.bg(p.hover))
                                .tooltip(|window, cx| Tooltip::new("Editor options").build(window, cx))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_editor_menu(cx);
                                }))
                                .child(ove_icon(IconName::Ellipsis, 13., p.muted)),
                        ),
                ),
        )
        // Compact editor options bar (shown when `⋯` is opened)
        .when(wb.show_editor_menu, |col| {
            let wrap_on = wb.editor_soft_wrap;
            col.child(
                div()
                    .px(px(12.))
                    .py(px(5.))
                    .flex_none()
                    .bg(p.panel)
                    .border_b_1()
                    .border_color(p.border)
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        div()
                            .id(("editor-toggle-wrap", tab_id))
                            .h(px(22.))
                            .px(px(8.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .bg(if wrap_on { p.accent_soft } else { p.bg })
                            .border_1()
                            .border_color(if wrap_on { p.accent_border } else { p.border2 })
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .text_size(px(11.5))
                            .text_color(if wrap_on { p.accent2 } else { p.text })
                            .hover(move |s| s.bg(p.hover))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_editor_soft_wrap(window, cx);
                            }))
                            .when(wrap_on, |btn| {
                                btn.child(ove_icon(IconName::Check, 11., p.accent2))
                            })
                            .child(if wrap_on {
                                "Word Wrap: On"
                            } else {
                                "Word Wrap: Off"
                            }),
                    ),
            )
        })
        // External disk-change conflict bar (only shown when dirty file changes on disk)
        .when(has_conflict, |col| {
            col.child(
                div()
                    .px(px(12.))
                    .py(px(5.))
                    .flex_none()
                    .bg(rgb(0xF8EFE0))
                    .border_b_1()
                    .border_color(p.amber)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.text)
                            .child("File changed on disk while unsaved. Your buffer is preserved."),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                conflict_btn(("conflict-cmp", tab_id), "Compare Disk", p.accent2, p)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_disk_conflict_diff(
                                            tab_id,
                                            rel_for_compare.clone(),
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                conflict_btn(("conflict-rel", tab_id), "Reload Disk", p.text, p)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.reload_code_tab_from_disk(tab_id, window, cx);
                                    })),
                            )
                            .child(
                                conflict_btn(("conflict-overwrite", tab_id), "Overwrite Disk", p.red, p)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.force_save_code_tab(tab_id, window, cx);
                                    })),
                            ),
                    ),
            )
        })
        // GPUI Kit Source Code Editor styled with warm-paper HighlightTheme
        .child(if let Some(editor_state) = editor_entity {
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .bg(p.bg)
                .capture_action(cx.listener(move |this, _: &Undo, _, cx| {
                    this.mark_pending_editor_history_op(tab_id, EditorHistoryOp::Undo);
                    cx.propagate();
                }))
                .capture_action(cx.listener(move |this, _: &Redo, _, cx| {
                    this.mark_pending_editor_history_op(tab_id, EditorHistoryOp::Redo);
                    cx.propagate();
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.on_editor_focused(cx);
                    }),
                )
                .child(
                    Editor::new(&editor_state)
                        .appearance(false)
                        .bordered(false)
                        .h(relative(1.0)),
                )
                .into_any_element()
        } else {
            div().flex_1().into_any_element()
        })
}

/// Browser navigation and address bar above WebView2.
fn render_web_view(
    wb: &OveWorkbench,
    tab_id: u64,
    web: &ove_core::WebTab,
    window: &mut Window,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
    let p = wb.palette;
    let host_entity = wb.web_hosts.get(&tab_id).cloned();
    let url_input = wb.web_url_inputs.get(&tab_id).cloned();
    let nav_snap = host_entity.as_ref().map(|h| h.read(cx).snapshot());
    let addr_focused = url_input
        .as_ref()
        .is_some_and(|i| i.read(cx).focus_handle(cx).is_focused(window));

    let can_back = nav_snap.as_ref().is_some_and(|s| s.can_go_back);
    let can_fwd = nav_snap.as_ref().is_some_and(|s| s.can_go_forward);
    let is_loading = nav_snap.as_ref().is_some_and(|s| s.is_loading);
    let current_url_for_ext = nav_snap
        .as_ref()
        .map(|s| s.current_url.clone())
        .unwrap_or_else(|| web.url.clone());

    let addr_tooltip = current_url_for_ext.clone();
    let web_menu_open = wb.show_web_menu;
    let zoom_toast_percent = wb.visible_web_zoom_toast(tab_id);

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .bg(p.bg)
        // Focused navigation bar: Back, Forward, Reload/Stop, clean URL-only Address Bar, `⋯` menu
        .child(
            div()
                .h(px(34.))
                .px(px(6.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(2.))
                .bg(p.bg)
                .border_b_1()
                .border_color(p.border)
                .child(
                    nav_btn(("web-back", tab_id), IconName::ArrowLeft, can_back, p).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.web_go_back(tab_id, window, cx);
                        }),
                    ),
                )
                .child(
                    nav_btn(("web-fwd", tab_id), IconName::ArrowRight, can_fwd, p).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.web_go_forward(tab_id, window, cx);
                        }),
                    ),
                )
                .child(if is_loading {
                    nav_btn(("web-stop", tab_id), IconName::X, true, p)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.web_stop(tab_id, cx);
                        }))
                        .into_any_element()
                } else {
                    nav_btn(("web-reload", tab_id), IconName::RotateCw, true, p)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.web_reload(tab_id, window, cx);
                        }))
                        .into_any_element()
                })
                .child(
                    div()
                        .id(("web-addr-pill", tab_id))
                        .flex_1()
                        .min_w_0()
                        .h(px(24.))
                        .mx(px(4.))
                        .px(px(8.))
                        .rounded(px(6.))
                        .bg(p.panel)
                        .border_1()
                        .border_color(if addr_focused { p.accent_ring } else { p.border })
                        .flex()
                        .items_center()
                        .tooltip(move |window, cx| {
                            Tooltip::new(addr_tooltip.clone()).build(window, cx)
                        })
                        .child(if let Some(input) = url_input {
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&input).appearance(false).bordered(false))
                                .into_any_element()
                        } else {
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.))
                                .text_color(p.text)
                                .truncate()
                                .child(web.url.clone())
                                .into_any_element()
                        }),
                )
                .when_some(zoom_toast_percent, |bar, pct| {
                    bar.child(
                        div()
                            .id(("web-zoom-pill", tab_id))
                            .h(px(22.))
                            .px(px(7.))
                            .mr(px(2.))
                            .flex_none()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .bg(p.accent_soft)
                            .border_1()
                            .border_color(p.accent_border)
                            .flex()
                            .items_center()
                            .font_family("monospace")
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.accent2)
                            .hover(move |s| s.bg(p.hover))
                            .tooltip(|window, cx| {
                                Tooltip::new("Reset zoom to 100%").build(window, cx)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.web_zoom_reset(tab_id, cx);
                            }))
                            .child(format!("{pct}%")),
                    )
                })
                .child(
                    div()
                        .id(("web-menu-btn", tab_id))
                        .w(px(26.))
                        .h(px(24.))
                        .flex_none()
                        .rounded(px(5.))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(if web_menu_open {
                            p.hover
                        } else {
                            rgba(0x00000000).into()
                        })
                        .hover(move |s| s.bg(p.hover))
                        .tooltip(|window, cx| Tooltip::new("Page menu").build(window, cx))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_web_menu(cx);
                        }))
                        .child(ove_icon(IconName::Ellipsis, 14., p.muted)),
                ),
        )
        // Inline non-overlapping `⋯` menu strip (only DevTools and Open in Browser)
        .when(web_menu_open, |col| {
            let ext_url = current_url_for_ext.clone();
            col.child(
                div()
                    .id(("web-menu-panel", tab_id))
                    .w_full()
                    .flex_none()
                    .px(px(10.))
                    .py(px(6.))
                    .bg(p.panel)
                    .border_b_1()
                    .border_color(p.border)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        web_menu_action(
                            ("web-devtools", tab_id),
                            IconName::Bug,
                            "DevTools",
                            p,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.show_web_menu = false;
                            this.web_open_devtools(tab_id, cx);
                        })),
                    )
                    .child(
                        web_menu_action(
                            ("web-open-ext", tab_id),
                            IconName::ExternalLink,
                            "Open in Browser",
                            p,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.show_web_menu = false;
                            cx.open_url(&ext_url);
                            cx.notify();
                        })),
                    ),
            )
        })
        .child(if let Some(host) = host_entity {
            div().flex_1().min_h_0().w_full().child(host).into_any_element()
        } else {
            div().flex_1().into_any_element()
        })
}

fn render_diff_view(
    wb: &OveWorkbench,
    tab_id: u64,
    diff: &ove_core::DiffTab,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
    let p = wb.palette;
    let lines = wb.diff_contents.get(&tab_id).cloned().unwrap_or_default();
    let is_loading = wb.diff_loading.contains(&tab_id);
    let show_loading_placeholder = is_loading && lines.is_empty();
    let rel_path = diff.relative_path.clone();

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .bg(p.bg)
        .child(
            div()
                .h(px(28.))
                .px(px(12.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .bg(p.bg)
                .border_b_1()
                .border_color(p.border)
                .text_size(px(12.))
                .child(ove_color_icon("ove-icons/diffi.svg"))
                .child(div().text_color(p.text).child(rel_path.clone()))
                .child(div().text_color(p.dim).child("·"))
                .child(
                    div()
                        .font_family("monospace")
                        .text_color(p.green)
                        .child(format!("+{}", diff.added)),
                )
                .child(
                    div()
                        .font_family("monospace")
                        .text_color(p.red)
                        .child(format!("−{}", diff.removed)),
                )
                .child(div().flex_1())
                .when(is_loading && !lines.is_empty(), |hdr| {
                    hdr.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.dim)
                            .child("Refreshing…"),
                    )
                })
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(p.dim)
                        .child(match diff.source {
                            DiffSourceKind::HeadVsWorkingTree => "HEAD ↔ Working tree",
                            DiffSourceKind::BufferVsDisk => "Buffer ↔ Disk",
                        }),
                )
                .child(
                    div()
                        .id(("diff-open-src", tab_id))
                        .ml(px(6.))
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_size(px(11.5))
                        .text_color(p.muted)
                        .hover(|s| s.bg(p.hover).text_color(p.text))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_file_by_rel_path(&rel_path, window, cx);
                        }))
                        .child("Open"),
                ),
        )
        .child(
            div()
                .id(("diff-lines-scroll", tab_id))
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_x_hidden()
                .overflow_y_scrollbar()
                .pt(px(6.))
                .pb(px(12.))
                .flex()
                .flex_col()
                .font_family("monospace")
                .text_size(px(12.5))
                .when(show_loading_placeholder, |col| {
                    col.child(
                        div()
                            .px(px(14.))
                            .py(px(12.))
                            .text_size(px(12.))
                            .text_color(p.muted)
                            .child("Computing diff…"),
                    )
                })
                .children(lines.into_iter().map(|line| {
                    if line.kind == DiffLineKind::HunkHeader {
                        return div()
                            .w_full()
                            .min_h(px(22.))
                            .py(px(2.))
                            .px(px(12.))
                            .bg(p.diff_hunk_bg)
                            .border_y_1()
                            .border_color(p.border)
                            .flex()
                            .items_center()
                            .text_size(px(11.5))
                            .text_color(p.muted)
                            .whitespace_normal()
                            .child(line.text)
                            .into_any_element();
                    }
                    let (row_bg, gutter_bg, sign, sign_color) = match line.kind {
                        DiffLineKind::Added => (p.diff_add_bg, p.diff_add_gutter, "+", p.green),
                        DiffLineKind::Removed => (p.diff_del_bg, p.diff_del_gutter, "−", p.red),
                        DiffLineKind::Context | DiffLineKind::HunkHeader => (p.bg, p.bg, " ", p.dim),
                    };
                    let old_ln = line
                        .old_line
                        .map(|n| format!("{n:>4}"))
                        .unwrap_or_else(|| "    ".to_string());
                    let new_ln = line
                        .new_line
                        .map(|n| format!("{n:>4}"))
                        .unwrap_or_else(|| "    ".to_string());
                    let body_text = if line.text.is_empty() {
                        " ".to_string()
                    } else {
                        line.text
                    };

                    div()
                        .w_full()
                        .min_h(px(20.))
                        .bg(row_bg)
                        .flex()
                        .items_stretch()
                        .child(
                            div()
                                .w(px(40.))
                                .flex_none()
                                .pr(px(8.))
                                .pt(px(2.))
                                .bg(gutter_bg)
                                .text_color(p.dim)
                                .flex()
                                .justify_end()
                                .child(old_ln),
                        )
                        .child(
                            div()
                                .w(px(40.))
                                .flex_none()
                                .pr(px(8.))
                                .pt(px(2.))
                                .bg(gutter_bg)
                                .text_color(p.dim)
                                .flex()
                                .justify_end()
                                .child(new_ln),
                        )
                        .child(
                            div()
                                .w(px(20.))
                                .flex_none()
                                .pt(px(2.))
                                .flex()
                                .justify_center()
                                .text_color(sign_color)
                                .child(sign),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .py(px(2.))
                                .pr(px(12.))
                                .whitespace_normal()
                                .line_height(px(18.))
                                .text_color(p.text)
                                .child(body_text),
                        )
                        .into_any_element()
                })),
        )
}

fn web_menu_action(
    id: impl Into<ElementId>,
    icon: IconName,
    label: &'static str,
    p: OvePalette,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(22.))
        .px(px(8.))
        .rounded(px(5.))
        .cursor_pointer()
        .bg(p.bg)
        .border_1()
        .border_color(p.border2)
        .flex()
        .items_center()
        .gap(px(5.))
        .text_size(px(11.5))
        .text_color(p.text)
        .hover(move |s| s.bg(p.hover))
        .child(ove_icon(icon, 12., p.muted))
        .child(label)
}

fn nav_btn(id: impl Into<ElementId>, icon: IconName, enabled: bool, p: OvePalette) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(24.))
        .h(px(24.))
        .rounded(px(5.))
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .hover(move |s| s.bg(p.hover))
        .child(ove_icon(icon, 14., if enabled { p.muted } else { p.dim }))
}

fn conflict_btn(
    id: impl Into<ElementId>,
    label: &'static str,
    color: Hsla,
    p: OvePalette,
) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(7.))
        .py(px(2.))
        .rounded(px(4.))
        .cursor_pointer()
        .bg(p.bg)
        .border_1()
        .border_color(p.border2)
        .text_size(px(11.5))
        .text_color(color)
        .hover(move |s| s.bg(p.hover))
        .child(label)
}

fn render_empty_stage(p: OvePalette) -> impl IntoElement {
    div()
        .flex_1()
        .bg(p.bg)
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.))
        .child(
            div()
                .font_family("EB Garamond")
                .text_size(px(30.))
                .text_color(p.wordmark)
                .child("ove"),
        )
        .child(
            div()
                .text_size(px(12.5))
                .text_color(p.muted)
                .child("Open a file from Files, or press Ctrl+P to search files or enter a URL"),
        )
}
