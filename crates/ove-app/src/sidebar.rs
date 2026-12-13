use std::ops::Range;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Escape as InputEscape, Input, Textarea};
use gpui_kit::component::scroll::{ScrollableElement, Scrollbar};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ove_core::{
    FileChangeKind, GitDiffSummary, SearchIntent, SearchMatch, WebSearchTarget,
    format_url_host_and_path, parse_file_line_query,
};

use crate::theme::{OvePalette, file_icon_asset, ove_icon, scaled_color_icon};
use crate::workbench::{
    FileTreeAction, FilesContextMenuTarget, GitAction, LeftTab, OveWorkbench, RecentHistory,
    SearchMode, VisibleTreeRow,
};

pub fn render_left_sidebar(
    wb: &OveWorkbench,
    window: &mut Window,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
    let scale = wb.sidebar_scale();
    let p = wb.palette;
    let left_tab = wb.left_tab;
    let diff = wb.git_summary.clone();

    div()
        .id("ove-left-rail")
        .size_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(p.panel)
        // 32px segmented switcher (Files | Diff [N] | Search)
        .child(render_segmented_bar(
            left_tab,
            diff.is_git_repo.then_some(diff.files.len()),
            scale,
            p,
            cx,
        ))
        .child(match left_tab {
            LeftTab::Files => render_files_panel(wb, window, p, cx).into_any_element(),
            LeftTab::Diff => render_diff_panel(wb, window, &diff, p, cx).into_any_element(),
            LeftTab::Search => render_search_panel(wb, window, p, cx).into_any_element(),
        })
}

fn render_segmented_bar(
    active: LeftTab,
    diff_count: Option<usize>,
    scale: f32,
    p: OvePalette,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
    let scaled = |value| px(value * scale);
    div()
        .h(scaled(32.))
        .px(px(6.))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(2.))
        .bg(p.panel)
        .border_b_1()
        .border_color(p.border)
        .child(seg_button(
            "seg-files",
            IconName::Folder,
            "Files",
            None,
            active == LeftTab::Files,
            scale,
            p,
            cx.listener(|this, _, _, cx| {
                this.left_tab = LeftTab::Files;
                cx.notify();
            }),
        ))
        .when_some(diff_count, |bar, count| {
            bar.child(seg_button(
                "seg-diff",
                IconName::GitPullRequest,
                "Diff",
                (count > 0).then_some(count),
                active == LeftTab::Diff,
                scale,
                p,
                cx.listener(|this, _, _, cx| {
                    if !this.git_summary.is_git_repo {
                        return;
                    }
                    this.files_context_menu = None;
                    this.dismiss_blank_create_action_if_empty(cx);
                    this.left_tab = LeftTab::Diff;
                    this.trigger_git_refresh(cx);
                    cx.notify();
                }),
            ))
        })
        .child(seg_button(
            "seg-search",
            IconName::Search,
            "Search",
            None,
            active == LeftTab::Search,
            scale,
            p,
            cx.listener(|this, _, window, cx| {
                this.focus_search(window, cx);
            }),
        ))
}

#[allow(clippy::too_many_arguments)]
fn seg_button(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    badge: Option<usize>,
    is_on: bool,
    scale: f32,
    p: OvePalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let scaled = |value| px(value * scale);
    div()
        .id(id)
        .flex_1()
        .h(scaled(24.))
        .rounded(px(5.))
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(5.))
        .text_size(scaled(12.))
        .border_1()
        .border_color(if is_on {
            p.border2
        } else {
            rgba(0x00000000).into()
        })
        .bg(if is_on {
            p.bg
        } else {
            rgba(0x00000000).into()
        })
        .when(is_on, |btn| {
            btn.shadow(vec![BoxShadow {
                color: rgba(0x00000008).into(),
                offset: point(px(0.), px(1.)),
                blur_radius: px(0.),
                spread_radius: px(0.),
                inset: false,
            }])
        })
        .text_color(if is_on { p.text } else { p.muted })
        .hover(move |s| {
            if is_on {
                s
            } else {
                s.bg(p.hover).text_color(p.text)
            }
        })
        .on_click(on_click)
        .child(ove_icon(icon, 13., if is_on { p.text } else { p.muted }))
        .child(label)
        .when_some(badge, |btn, count| {
            btn.child(
                div()
                    .px(px(5.))
                    .rounded(px(8.))
                    .text_size(scaled(10.5))
                    .line_height(scaled(15.))
                    .bg(if is_on { p.accent_soft } else { p.hover })
                    .text_color(if is_on { p.accent2 } else { p.muted })
                    .child(format!("{count}")),
            )
        })
}

fn render_files_panel(
    wb: &OveWorkbench,
    _window: &mut Window,
    p: OvePalette,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
    let confirm_delete_target = match &wb.file_action {
        Some(FileTreeAction::ConfirmDelete { target }) => Some(target.clone()),
        _ => None,
    };
    let row_count = wb.visible_tree_rows.len();

    div()
        .id("files-panel-wrap")
        .relative()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .when(wb.git_status_ready && !wb.git_summary.is_git_repo, |col| {
            col.child(div().px(px(8.)).py(px(4.)).child(git_action_button(
                "git-initialize",
                if wb.git_busy {
                    "Initializing…"
                } else {
                    "Initialize Git"
                },
                !wb.git_busy,
                wb.sidebar_scale(),
                p,
                cx.listener(|this, _, window, cx| {
                    this.start_git_action(GitAction::Initialize, window, cx);
                }),
            )))
            .when_some(wb.git_action_error.clone(), |col, error| {
                col.child(git_action_error(error, wb.sidebar_scale(), p))
            })
        })
        // Delete confirmation card pinned cleanly above the virtualized tree
        .when_some(confirm_delete_target, |col, target| {
            col.child(render_delete_confirm_card(wb, &target, p, cx))
        })
        // Virtualized file tree: only renders rows inside the visible viewport + small overscan
        .child(
            div()
                .id("files-tree-viewport")
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_files_context_menu(
                            FilesContextMenuTarget::Root,
                            event.position,
                            window,
                            cx,
                        );
                    }),
                )
                .child(
                    uniform_list(
                        "files-tree-virtual",
                        row_count,
                        cx.processor(|this, range: Range<usize>, window, cx| {
                            render_visible_tree_range(this, range, window, cx)
                        }),
                    )
                    .size_full()
                    .pt(px(2.))
                    .pb(px(8.))
                    .track_scroll(&wb.files_tree_scroll_handle),
                )
                .child(Scrollbar::vertical(&wb.files_tree_scroll_handle)),
        )
}

fn render_visible_tree_range(
    wb: &OveWorkbench,
    range: Range<usize>,
    window: &mut Window,
    cx: &mut Context<OveWorkbench>,
) -> Vec<AnyElement> {
    let scale = wb.sidebar_scale();
    let scaled = |value| px(value * scale);
    let p = wb.palette;
    let active_path = wb.active_code_rel_path();
    let selected_path = wb.selected_tree_path.as_deref().or(active_path.as_deref());
    let root_name = wb.workspace_name();
    let menu_open = wb.files_context_menu.is_some();
    let root_menu_active = matches!(
        wb.files_context_menu.as_ref(),
        Some((FilesContextMenuTarget::Root, _))
    );
    let action_focused = wb.file_action_input.read(cx).focus_handle(cx).is_focused(window);
    let action_error = wb.file_action_error.as_deref();
    let sidebar_w = wb.layout_state.sidebar_width / scale;

    let mut out = Vec::with_capacity(range.len());
    for row_idx in range {
        let Some(row) = wb.visible_tree_rows.get(row_idx) else {
            continue;
        };
        match row {
            VisibleTreeRow::Root => {
                out.push(
                    div()
                        .id("tree-root-row")
                        .h(scaled(24.))
                        .w_full()
                        .pl(px(6.))
                        .pr(px(8.))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .text_size(scaled(12.5))
                        .text_color(p.text)
                        .bg(if root_menu_active {
                            p.accent_soft
                        } else {
                            rgba(0x00000000).into()
                        })
                        .hover(move |s| {
                            if root_menu_active {
                                s
                            } else {
                                s.bg(p.hover)
                            }
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dismiss_files_context_menu(cx);
                            this.toggle_root_dir(cx);
                        }))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.open_files_context_menu(
                                    FilesContextMenuTarget::Root,
                                    event.position,
                                    window,
                                    cx,
                                );
                            }),
                        )
                        .child(
                            div()
                                .w(px(16.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(ove_icon(
                                    if wb.root_collapsed {
                                        IconName::ChevronRight
                                    } else {
                                        IconName::ChevronDown
                                    },
                                    12.,
                                    p.dim,
                                )),
                        )
                        .child(div().mr(px(6.)).child(scaled_color_icon(
                            wb.workspace_icon_asset(),
                            scale,
                        )))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(root_name.clone()),
                        )
                        .into_any_element(),
                );
            }
            VisibleTreeRow::IndexingPlaceholder => {
                out.push(
                    div()
                        .id("tree-indexing-row")
                        .h(scaled(24.))
                        .w_full()
                        .px(px(14.))
                        .flex()
                        .items_center()
                        .text_size(scaled(12.))
                        .text_color(p.dim)
                        .child("Indexing workspace…")
                        .into_any_element(),
                );
            }
            &VisibleTreeRow::InlineInput { depth, is_dir } => {
                out.push(
                    render_inline_tree_input(
                        wb,
                        depth,
                        is_dir,
                        action_focused,
                        action_error.is_some(),
                        p,
                        cx,
                    )
                    .into_any_element(),
                );
            }
            &VisibleTreeRow::InlineError { depth } => {
                let err_msg = action_error.unwrap_or_default().to_string();
                let tip_msg = err_msg.clone();
                let err_left = 6.0 + (depth as f32) * 14.0 + 16.0;
                out.push(
                    div()
                        .id("tree-inline-error-row")
                        .h(scaled(24.))
                        .w_full()
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .id("tree-inline-error-pill")
                                .flex_1()
                                .min_w_0()
                                .ml(px(err_left))
                                .mr(px(8.))
                                .px(px(6.))
                                .h(scaled(20.))
                                .rounded(px(4.))
                                .bg(rgb(0xF8E6E1))
                                .border_1()
                                .border_color(p.red)
                                .flex()
                                .items_center()
                                .text_size(scaled(11.))
                                .text_color(p.red)
                                .truncate()
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tip_msg.clone()).build(window, cx)
                                })
                                .child(err_msg),
                        )
                        .into_any_element(),
                );
            }
            &VisibleTreeRow::Entry { tree_idx } => {
                let Some(entry) = wb.project_index.tree.get(tree_idx) else {
                    continue;
                };
                let rel = entry.relative_path.clone();
                let rel_right = rel.clone();
                let tip_path = rel.clone();
                let is_dir = entry.is_dir;
                let is_collapsed = is_dir && wb.collapsed_dirs.contains(&rel);
                let is_selected = selected_path == Some(rel.as_str());
                let depth = entry.depth + 1;

                let file_status = (!is_dir)
                    .then(|| wb.git_file_status_map.get(&rel).copied())
                    .flatten();
                let folder_dot = is_dir
                    .then(|| wb.git_dir_status_dots.get(&rel).copied())
                    .flatten();
                let icon_asset = file_icon_asset(
                    &entry.name,
                    entry.extension.as_deref(),
                    is_dir,
                    is_collapsed,
                );
                let avail_px = (sidebar_w - 14.0 * (depth as f32) - 70.0).max(76.0);
                let max_chars = ((avail_px / 7.2).floor() as usize).max(10);
                let (display_name, _) = middle_elide_with_indices(&entry.name, max_chars);

                let name_color = match file_status {
                    Some(FileChangeKind::Modified | FileChangeKind::Renamed) => p.amber,
                    Some(FileChangeKind::Added) => p.green,
                    Some(FileChangeKind::Deleted) => p.red,
                    None => p.text,
                };

                out.push(
                    div()
                        .id(("tree-row", tree_idx))
                        .h(scaled(24.))
                        .w_full()
                        .pl(px(6.))
                        .pr(px(8.))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .text_size(scaled(12.5))
                        .bg(if is_selected {
                            p.accent_soft
                        } else {
                            rgba(0x00000000).into()
                        })
                        .when(!menu_open, |row| {
                            row.tooltip(move |window, cx| {
                                Tooltip::new(tip_path.clone()).build(window, cx)
                            })
                        })
                        .when(is_selected, |row| {
                            row.border_1().border_color(p.accent_border)
                        })
                        .hover(move |s| {
                            if is_selected {
                                s
                            } else {
                                s.bg(p.hover)
                            }
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.dismiss_files_context_menu(cx);
                            if is_dir {
                                this.toggle_dir(&rel, cx);
                            } else {
                                this.open_file_by_rel_path(&rel, window, cx);
                            }
                        }))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                let target = if is_dir {
                                    FilesContextMenuTarget::Dir(rel_right.clone())
                                } else {
                                    FilesContextMenuTarget::File(rel_right.clone())
                                };
                                this.open_files_context_menu(target, event.position, window, cx);
                            }),
                        )
                        // Vertical 14px indent guides
                        .children((0..depth).map(|_| {
                            div()
                                .w(px(14.))
                                .h(scaled(24.))
                                .flex_none()
                                .flex()
                                .items_stretch()
                                .pl(px(8.))
                                .child(div().w(px(1.)).h_full().bg(p.guide))
                        }))
                        // Chevron column (16px)
                        .child(
                            div()
                                .w(px(16.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(is_dir, |slot| {
                                    slot.child(ove_icon(
                                        if is_collapsed {
                                            IconName::ChevronRight
                                        } else {
                                            IconName::ChevronDown
                                        },
                                        12.,
                                        p.dim,
                                    ))
                                }),
                        )
                        .child(
                            div()
                                .mr(px(6.))
                                .flex_none()
                                .child(scaled_color_icon(icon_asset, scale)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(name_color)
                                .truncate()
                                .child(display_name),
                        )
                        .when_some(file_status, |row, st| {
                            let st_color = match st {
                                FileChangeKind::Added => p.green,
                                FileChangeKind::Deleted => p.red,
                                FileChangeKind::Modified | FileChangeKind::Renamed => p.amber,
                            };
                            row.child(
                                div()
                                    .w(px(12.))
                                    .text_size(scaled(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(st_color)
                                    .child(st.short_label()),
                            )
                        })
                        .when_some(folder_dot, |row, dot_kind| {
                            let dot_color = match dot_kind {
                                FileChangeKind::Added => p.green,
                                FileChangeKind::Deleted => p.red,
                                FileChangeKind::Modified | FileChangeKind::Renamed => p.amber,
                            };
                            row.child(
                                div()
                                    .w(px(6.))
                                    .h(scaled(6.))
                                    .mr(px(3.))
                                    .rounded_full()
                                    .flex_none()
                                    .bg(dot_color),
                            )
                        })
                        .into_any_element(),
                );
            }
        }
    }
    out
}

fn git_action_button(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    scale: f32,
    p: OvePalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .h(px(24. * scale))
        .px(px(6.))
        .rounded(px(4.))
        .flex()
        .items_center()
        .text_size(px(11.5 * scale))
        .text_color(if enabled { p.text } else { p.dim })
        .when(enabled, |button| {
            button
                .cursor_pointer()
                .hover(|s| s.bg(p.hover))
                .on_click(on_click)
        })
        .child(label)
}

fn git_action_error(message: String, scale: f32, p: OvePalette) -> impl IntoElement {
    div()
        .id("git-action-error")
        .px(px(8.))
        .py(px(4.))
        .max_h(px(100. * scale))
        .overflow_y_scrollbar()
        .text_size(px(11.5 * scale))
        .text_color(p.red)
        .child(message)
}

fn render_diff_panel(
    wb: &OveWorkbench,
    window: &mut Window,
    diff: &GitDiffSummary,
    p: OvePalette,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
    let scale = wb.sidebar_scale();
    let history_open = wb.git_history_rows.is_some();
    let can_run = !wb.git_busy && diff.is_git_repo;
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .px(px(6.))
                .py(px(3.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(2.))
                .child(git_action_button(
                    "git-pull",
                    "Pull",
                    can_run,
                    scale,
                    p,
                    cx.listener(|this, _, window, cx| {
                        this.start_git_action(GitAction::Pull, window, cx)
                    }),
                ))
                .child(git_action_button(
                    "git-push",
                    "Push",
                    can_run,
                    scale,
                    p,
                    cx.listener(|this, _, window, cx| {
                        this.start_git_action(GitAction::Push, window, cx)
                    }),
                ))
                .child(git_action_button(
                    "git-history",
                    if history_open { "Changes" } else { "History" },
                    can_run,
                    scale,
                    p,
                    cx.listener(|this, _, window, cx| {
                        if this.git_history_rows.take().is_some() {
                            cx.notify();
                        } else {
                            this.start_git_action(GitAction::History, window, cx);
                        }
                    }),
                ))
                .when(wb.git_busy, |bar| {
                    bar.child(
                        div()
                            .text_color(p.dim)
                            .text_size(px(11. * scale))
                            .child("Working…"),
                    )
                }),
        )
        .when_some(wb.git_action_error.clone(), |col, error| {
            col.child(git_action_error(error, scale, p))
        })
        .child(match &wb.git_history_rows {
            Some(commits) => div()
                .id("git-history-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .when(commits.is_empty(), |list| {
                    list.child(
                        div()
                            .px(px(8.))
                            .py(px(6.))
                            .text_color(p.muted)
                            .child("No commits yet."),
                    )
                })
                .children(commits.iter().map(|commit| {
                    div()
                        .px(px(8.))
                        .py(px(4.))
                        .flex()
                        .items_start()
                        .gap(px(7.))
                        .text_size(px(12. * scale))
                        .child(
                            div()
                                .flex_none()
                                .font_family("monospace")
                                .text_color(p.dim)
                                .child(commit.short_id.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(p.text)
                                .child(commit.subject.clone()),
                        )
                }))
                .into_any_element(),
            None => render_git_changes(wb, window, diff, p, cx).into_any_element(),
        })
}

fn render_git_changes(
    wb: &OveWorkbench,
    window: &mut Window,
    diff: &GitDiffSummary,
    p: OvePalette,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
    let scale = wb.sidebar_scale();
    let scaled = |value| px(value * scale);
    let header_title = if diff.is_git_repo {
        let branch_label = diff.branch.as_deref().unwrap_or("HEAD");
        format!("CHANGES · {branch_label}")
    } else {
        "CHANGES".to_string()
    };
    let active_diff_path = wb.active_diff_rel_path();
    let staged_count = diff.files.iter().filter(|f| f.staged).count();
    let has_unstaged = diff.is_git_repo && diff.files.iter().any(|f| f.unstaged);
    let has_staged = diff.is_git_repo && diff.files.iter().any(|f| f.staged);
    let commit_focused = wb.commit_input.read(cx).focus_handle(cx).is_focused(window);
    let commit_has_text = !wb.commit_input.read(cx).value().trim().is_empty();
    let commit_enabled = !wb.git_busy && diff.is_git_repo && staged_count > 0 && commit_has_text;
    let show_branches = wb.show_branch_picker && diff.is_git_repo;
    let create_branch_enabled =
        !wb.git_busy && !wb.git_branch_input.read(cx).value().trim().is_empty();
    let current_branch = diff.branch.clone();
    let branches = diff.branches.clone();

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        // Optional inline branch switcher (toggled from titlebar or status bar branch chip)
        .when(show_branches, |col| {
            col.child(
                div()
                    .mx(px(8.))
                    .mt(px(6.))
                    .mb(px(2.))
                    .py(scaled(4.))
                    .rounded(px(6.))
                    .bg(p.bg)
                    .border_1()
                    .border_color(p.border2)
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .px(px(8.))
                            .pb(px(3.))
                            .text_size(scaled(10.5))
                            .text_color(p.dim)
                            .child("BRANCHES"),
                    )
                    .child(div()
                        .px(px(8.))
                        .mb(px(4.))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(div().flex_1().min_w_0().child(Input::new(&wb.git_branch_input).w_full()))
                        .child(git_action_button("git-create-branch", "Create", create_branch_enabled,
                            scale, p, cx.listener(|this, _, window, cx| this.submit_git_branch(window, cx)))),
                    )
                    .child(div().id("git-branch-list").max_h(scaled(132.)).overflow_y_scrollbar()
                    .children(branches.into_iter().enumerate().map(|(i, br)| {
                        let is_current = current_branch.as_deref() == Some(br.as_str());
                        let br_click = br.clone();
                        div()
                            .id(("branch-opt", i))
                            .h(scaled(22.))
                            .px(px(8.))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(scaled(12.))
                            .text_color(if is_current { p.accent2 } else { p.text })
                            .hover(|s| s.bg(p.hover))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.switch_git_branch(&br_click, window, cx);
                            }))
                            .child(ove_icon(
                                if is_current {
                                    IconName::Check
                                } else {
                                    IconName::GitBranch
                                },
                                12.,
                                if is_current { p.accent2 } else { p.dim },
                            ))
                            .child(div().flex_1().truncate().child(br))
                    }))),
            )
        })
        // Changes header: `CHANGES · <branch>` + `Stage all`
        .child(
            div()
                .h(scaled(26.))
                .px(px(10.))
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .child(
                            div()
                                .text_size(scaled(11.))
                                .text_color(p.muted)
                                .truncate()
                                .child(header_title),
                        )
                        .when(diff.is_git_repo && !diff.files.is_empty(), |row| {
                            row.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .font_family("monospace")
                                    .text_size(scaled(11.))
                                    .child(
                                        div()
                                            .text_color(p.green)
                                            .child(format!("+{}", diff.total_added)),
                                    )
                                    .child(
                                        div()
                                            .text_color(p.red)
                                            .child(format!("−{}", diff.total_removed)),
                                    ),
                            )
                        }),
                )
                .when(!wb.git_busy && (has_unstaged || has_staged), |hdr| {
                    hdr.child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .when(has_unstaged, |row| {
                                row.child(
                                    div()
                                        .id("diff-stage-all")
                                        .cursor_pointer()
                                        .text_size(scaled(11.5))
                                        .text_color(p.accent2)
                                        .hover(|s| s.text_color(p.accent))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.stage_all_changes(cx);
                                        }))
                                        .child("Stage all"),
                                )
                            })
                            .when(has_staged, |row| {
                                row.child(
                                    div()
                                        .id("diff-unstage-all")
                                        .cursor_pointer()
                                        .text_size(scaled(11.5))
                                        .text_color(p.muted)
                                        .hover(|s| s.text_color(p.text))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.unstage_all_changes(cx);
                                        }))
                                        .child("Unstage all"),
                                )
                            }),
                    )
                }),
        )
        // Changed files list (`.gitrow`, 24px each)
        .child(
            div()
                .id("git-diff-list-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .flex()
                .flex_col()
                .when(!diff.is_git_repo, |col| {
                    col.child(
                        div()
                            .px(px(10.))
                            .py(scaled(10.))
                            .text_size(scaled(12.))
                            .text_color(p.muted)
                            .child("This folder is not a Git repository. Open a Git repository to view diffs, stage changes, and commit."),
                    )
                })
                .when(diff.is_git_repo && diff.files.is_empty(), |col| {
                    col.child(
                        div()
                            .px(px(10.))
                            .py(scaled(8.))
                            .text_size(scaled(12.))
                            .text_color(p.dim)
                            .child("Working tree clean."),
                    )
                })
                .children(diff.files.iter().enumerate().map(|(idx, stat)| {
                    let path = stat.path.clone();
                    let added = stat.added;
                    let removed = stat.removed;
                    let is_selected = active_diff_path.as_deref() == Some(path.as_str());
                    let is_staged = stat.staged;
                    let (dir, name) = match path.rsplit_once('/') {
                        Some((d, f)) => (d.to_string(), f.to_string()),
                        None => (String::new(), path.clone()),
                    };
                    let ext = std::path::Path::new(&name)
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|s| s.to_ascii_lowercase());
                    let icon_asset = file_icon_asset(&name, ext.as_deref(), false, false);
                    let col_status = match stat.kind {
                        FileChangeKind::Added => p.green,
                        FileChangeKind::Deleted => p.red,
                        FileChangeKind::Modified | FileChangeKind::Renamed => p.amber,
                    };
                    let path_for_toggle = path.clone();
                    let diff_tooltip = format!("{path} (+{added} −{removed})");
                    let diff_max_chars =
                        (((wb.layout_state.sidebar_width - 125.0).max(72.0)) / 7.2).floor() as usize;
                    let (display_name, _) = middle_elide_with_indices(&name, diff_max_chars.max(10));

                    div()
                        .id(("git-row", idx))
                        .h(scaled(24.))
                        .w_full()
                        .px(px(10.))
                        .overflow_hidden()
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .bg(if is_selected {
                            p.accent_soft
                        } else {
                            rgba(0x00000000).into()
                        })
                        .tooltip(move |window, cx| {
                            Tooltip::new(diff_tooltip.clone()).build(window, cx)
                        })
                        .hover(move |s| {
                            if is_selected {
                                s
                            } else {
                                s.bg(p.hover)
                            }
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_diff_tab(path.clone(), added, removed, window, cx);
                        }))
                        .child(
                            div()
                                .id(("git-cb", idx))
                                .w(px(12.))
                                .h(scaled(12.))
                                .rounded(px(3.))
                                .flex_none()
                                .border_1()
                                .border_color(if is_staged { p.accent } else { p.border2 })
                                .bg(if is_staged { p.accent } else { p.bg })
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_stage_file(&path_for_toggle, is_staged, cx);
                                }))
                                .when(is_staged, |cb| {
                                    cb.child(ove_icon(IconName::Check, 9., rgb(0xFFFFFF).into()))
                                }),
                        )
                        .child(scaled_color_icon(icon_asset, scale))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .child(
                                    div()
                                        .min_w_0()
                                        .when(dir.is_empty(), |el| el.flex_1())
                                        .when(!dir.is_empty(), |el| el.flex_shrink(1.0))
                                        .text_size(scaled(12.5))
                                        .text_color(col_status)
                                        .truncate()
                                        .child(display_name),
                                )
                                .when(!dir.is_empty(), |wrap| {
                                    wrap.child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(scaled(11.5))
                                            .text_color(p.dim)
                                            .truncate()
                                            .child(dir),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .flex_none()
                                .font_family("monospace")
                                .text_size(scaled(11.))
                                .child(div().text_color(p.green).child(format!("+{added}")))
                                .when(removed > 0, |row| {
                                    row.child(div().text_color(p.red).child(format!("−{removed}")))
                                }),
                        )
                        .child(
                            div()
                                .w(px(12.))
                                .flex_none()
                                .text_size(scaled(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(col_status)
                                .child(stat.kind.short_label()),
                        )
                })),
        )
        // Editable Commit box (only rendered inside a Git repository)
        .when(diff.is_git_repo, |col| {
            let disabled_tip = if wb.git_busy {
                "Wait for the Git operation to finish"
            } else if staged_count == 0 {
                "Stage changes before committing"
            } else {
                "Enter a commit message before committing"
            };
            col.child(
                div()
                    .mx(px(8.))
                    .mb(px(8.))
                    .mt(px(6.))
                    .flex_none()
                    .rounded(px(6.))
                    .bg(p.bg)
                    .border_1()
                    .border_color(if commit_focused { p.accent_ring } else { p.border2 })
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(scaled(64.))
                            .px(px(6.))
                            .py(scaled(4.))
                            .child(
                                Textarea::new(&wb.commit_input)
                                    .appearance(false)
                                    .bordered(false)
                                    .h(relative(1.0)),
                            ),
                    )
                    .child(
                        div()
                            .pl(px(9.))
                            .pr(px(6.))
                            .py(scaled(5.))
                            .border_t_1()
                            .border_color(p.border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(scaled(11.5))
                                    .text_color(p.muted)
                                    .child(format!("{staged_count} of {} staged", diff.files.len())),
                            )
                            .child(if commit_enabled {
                                div()
                                    .id("diff-commit-btn")
                                    .h(scaled(22.))
                                    .px(px(10.))
                                    .rounded(px(5.))
                                    .cursor_pointer()
                                    .bg(p.accent)
                                    .hover(|s| s.bg(p.accent2))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .text_size(scaled(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(0xFFFFFF))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.commit_staged_changes(window, cx);
                                    }))
                                    .child(ove_icon(IconName::Check, 12., rgb(0xFFFFFF).into()))
                                    .child("Commit")
                                    .into_any_element()
                            } else {
                                div()
                                    .id("diff-commit-btn-disabled")
                                    .h(scaled(22.))
                                    .px(px(10.))
                                    .rounded(px(5.))
                                    .cursor_default()
                                    .bg(p.hover)
                                    .border_1()
                                    .border_color(p.border)
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .text_size(scaled(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.dim)
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(disabled_tip).build(window, cx)
                                    })
                                    .child(ove_icon(IconName::Check, 12., p.dim))
                                    .child("Commit")
                                    .into_any_element()
                            }),
                    ),
            )
        })
}

fn render_search_panel(
    wb: &OveWorkbench,
    window: &mut Window,
    p: OvePalette,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
    let scale = wb.sidebar_scale();
    let scaled = |value| px(value * scale);
    let focused = wb.search_input.read(cx).focus_handle(cx).is_focused(window);
    let mode = wb.search_mode;
    let intent = wb.search_intent.clone();
    let matches = wb.search_matches.clone();
    let selected_idx = wb.search_selected_idx;
    let search_ms = wb.telemetry.snapshot().last_search_ms;

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        // Search box: height 26px, margin 8 8 4, bg `#FAF9F5`, terracotta focus ring + 2px soft halo
        .child(
            div()
                .mx(px(8.))
                .mt(px(8.))
                .mb(px(4.))
                .h(scaled(26.))
                .px(px(8.))
                .flex_none()
                .rounded(px(6.))
                .bg(p.bg)
                .border_1()
                .border_color(if focused { p.accent_ring } else { p.border2 })
                .when(focused, |box_el| {
                    box_el.shadow(vec![BoxShadow {
                        color: p.accent_soft,
                        offset: point(px(0.), px(0.)),
                        blur_radius: px(0.),
                        spread_radius: px(2.),
                        inset: false,
                    }])
                })
                .flex()
                .items_center()
                .gap(px(6.))
                .child(ove_icon(
                    if mode == SearchMode::Web {
                        IconName::Globe
                    } else {
                        IconName::Search
                    },
                    13.,
                    if mode == SearchMode::Web {
                        p.accent2
                    } else {
                        p.dim
                    },
                ))
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(&wb.search_input)
                            .appearance(false)
                            .bordered(false)
                            .cleanable(true)
                            .text_size(scaled(12.5)),
                    ),
                )
                .child(
                    div()
                        .px(px(4.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(p.border2)
                        .text_size(scaled(10.5))
                        .line_height(scaled(15.))
                        .text_color(p.dim)
                        .child("Ctrl P"),
                ),
        )
        // Compact search mode switcher (`Files` | `Web`)
        .child(
            div()
                .mx(px(8.))
                .mb(px(2.))
                .h(scaled(22.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(search_mode_pill(
                    "search-mode-files",
                    "Files",
                    mode == SearchMode::Files,
                    scale,
                    p,
                    cx.listener(|this, _, window, cx| {
                        this.set_search_mode(SearchMode::Files, window, cx);
                    }),
                ))
                .child(search_mode_pill(
                    "search-mode-web",
                    "Web",
                    mode == SearchMode::Web,
                    scale,
                    p,
                    cx.listener(|this, _, window, cx| {
                        this.set_search_mode(SearchMode::Web, window, cx);
                    }),
                )),
        )
        .child(match mode {
            SearchMode::Web => match wb.web_search_target.clone() {
                WebSearchTarget::DirectUrl { url, display_host } => {
                    let url_click = url.clone();
                    let host_click = display_host.clone();
                    let preview_label = format_url_host_and_path(&url);
                    let tip_url = url.clone();
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .h(scaled(26.))
                                .mt(px(4.))
                                .px(px(10.))
                                .flex()
                                .items_center()
                                .text_size(scaled(11.))
                                .text_color(p.muted)
                                .child("WEB"),
                        )
                        .child(
                            div()
                                .id("search-web-direct-row")
                                .h(scaled(24.))
                                .px(px(12.))
                                .cursor_pointer()
                                .bg(p.accent_soft)
                                .flex()
                                .items_center()
                                .gap(px(7.))
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tip_url.clone()).build(window, cx)
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_web_tab(
                                        url_click.clone(),
                                        host_click.clone(),
                                        window,
                                        cx,
                                    );
                                    this.clear_search_query(window, cx);
                                }))
                                .child(scaled_color_icon("ove-icons/globe.svg", scale))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(scaled(12.5))
                                        .text_color(p.text)
                                        .truncate()
                                        .child(preview_label),
                                )
                                .child(
                                    div()
                                        .text_size(scaled(11.5))
                                        .text_color(p.accent2)
                                        .child("Enter ↵"),
                                ),
                        )
                        .into_any_element()
                }
                WebSearchTarget::SearchQuery { query, url } => {
                    let url_click = url.clone();
                    let title_click = query.clone();
                    let row_label = format_web_search_row_label(&query);
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .h(scaled(26.))
                                .mt(px(4.))
                                .px(px(10.))
                                .flex()
                                .items_center()
                                .text_size(scaled(11.))
                                .text_color(p.muted)
                                .child("WEB SEARCH"),
                        )
                        .child(
                            div()
                                .id("search-web-engine-row")
                                .h(scaled(24.))
                                .px(px(12.))
                                .cursor_pointer()
                                .bg(p.accent_soft)
                                .flex()
                                .items_center()
                                .gap(px(7.))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_web_tab(
                                        url_click.clone(),
                                        title_click.clone(),
                                        window,
                                        cx,
                                    );
                                    this.clear_search_query(window, cx);
                                }))
                                .child(ove_icon(IconName::Search, 13. * scale, p.accent2))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(scaled(12.5))
                                        .text_color(p.text)
                                        .truncate()
                                        .child(row_label),
                                )
                                .child(
                                    div()
                                        .text_size(scaled(11.5))
                                        .text_color(p.accent2)
                                        .child("Enter ↵"),
                                ),
                        )
                        .into_any_element()
                }
                WebSearchTarget::Empty => {
                    render_recent_list(&wb.recent_history, wb.layout_state.sidebar_width, scale, p, cx)
                        .into_any_element()
                }
            },
            SearchMode::Files => match intent {
                SearchIntent::FindFiles { query } => render_fuzzy_matches(
                    &query,
                    &matches,
                    selected_idx,
                    search_ms,
                    wb.project_index.file_paths.len(),
                    wb.layout_state.sidebar_width,
                    scale,
                    p,
                    cx,
                )
                .into_any_element(),
                _ => {
                    render_recent_list(&wb.recent_history, wb.layout_state.sidebar_width, scale, p, cx)
                        .into_any_element()
                }
            },
        })
}

fn search_mode_pill(
    id: &'static str,
    label: &'static str,
    active: bool,
    scale: f32,
    p: OvePalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let scaled = |value| px(value * scale);
    div()
        .id(id)
        .px(px(7.))
        .h(scaled(20.))
        .rounded(px(4.))
        .cursor_pointer()
        .flex()
        .items_center()
        .text_size(scaled(11.))
        .bg(if active {
            p.bg
        } else {
            rgba(0x00000000).into()
        })
        .border_1()
        .border_color(if active {
            p.border2
        } else {
            rgba(0x00000000).into()
        })
        .text_color(if active { p.text } else { p.muted })
        .hover(move |s| if active { s } else { s.bg(p.hover).text_color(p.text) })
        .on_click(on_click)
        .child(label)
}

#[allow(clippy::too_many_arguments)]
fn render_fuzzy_matches(
    query: &str,
    matches: &[SearchMatch],
    selected_idx: usize,
    search_ms: Option<f64>,
    total_files: usize,
    sidebar_width: f32,
    scale: f32,
    p: OvePalette,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
    let scaled = |value| px(value * scale);
    let sidebar_width = sidebar_width / scale;
    let (_, target_line) = parse_file_line_query(query);
    let latency = search_ms
        .map(|ms| format!("{ms:.2} ms"))
        .unwrap_or_else(|| "—".to_string());
    let name_max_chars = (((sidebar_width - 72.0).max(86.0)) / 7.2).floor() as usize;

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .h(scaled(26.))
                .mt(px(4.))
                .px(px(10.))
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .text_size(scaled(11.))
                .child(
                    div()
                        .text_color(p.muted)
                        .child(format!("MATCHES · {}/{total_files}", matches.len())),
                )
                .child(
                    div()
                        .font_family("monospace")
                        .text_color(p.dim)
                        .child(latency),
                ),
        )
        .child(
            div()
                .id("search-matches-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .flex()
                .flex_col()
                .when(matches.is_empty(), |col| {
                    col.child(
                        div()
                            .px(px(12.))
                            .py(scaled(8.))
                            .text_size(scaled(12.))
                            .text_color(p.dim)
                            .child(format!("No files matching \"{query}\"")),
                    )
                })
                .children(matches.iter().enumerate().map(|(idx, m)| {
                    let path = m.path.clone();
                    let (dir, name) = match path.rsplit_once('/') {
                        Some((d, f)) => (d.to_string(), f.to_string()),
                        None => (String::new(), path.clone()),
                    };
                    let basename_char_start = if dir.is_empty() {
                        0
                    } else {
                        dir.chars().count() + 1
                    };
                    let ext = std::path::Path::new(&name)
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|s| s.to_ascii_lowercase());
                    let icon_asset = file_icon_asset(&name, ext.as_deref(), false, false);
                    let is_selected = idx == selected_idx;
                    let tip_path = path.clone();

                    div()
                        .id(("search-hit", idx))
                        .h(scaled(24.))
                        .w_full()
                        .px(px(12.))
                        .overflow_hidden()
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .bg(if is_selected {
                            p.accent_soft
                        } else {
                            rgba(0x00000000).into()
                        })
                        .tooltip(move |window, cx| Tooltip::new(tip_path.clone()).build(window, cx))
                        .hover(move |s| if is_selected { s } else { s.bg(p.hover) })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_file_at_line(&path, target_line, window, cx);
                            this.clear_search_query(window, cx);
                        }))
                        .child(scaled_color_icon(icon_asset, scale))
                        .child(render_highlighted_name(
                            &name,
                            basename_char_start,
                            &m.matched_indices,
                            name_max_chars.max(12),
                            scale,
                            p,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(scaled(11.5))
                                .text_color(p.dim)
                                .truncate()
                                .child(dir),
                        )
                        .when_some(target_line, |row, ln| {
                            row.child(
                                div()
                                    .flex_none()
                                    .font_family("monospace")
                                    .text_size(scaled(11.))
                                    .text_color(p.accent2)
                                    .child(format!(":{ln}")),
                            )
                        })
                })),
        )
}

fn render_highlighted_name(
    name: &str,
    basename_char_start: usize,
    matched_indices: &[usize],
    max_chars: usize,
    scale: f32,
    p: OvePalette,
) -> impl IntoElement {
    let scaled = |value| px(value * scale);
    let (display, char_map) = middle_elide_with_indices(name, max_chars);
    let mut row = div()
        .flex()
        .items_center()
        .text_size(scaled(12.5))
        .min_w_0()
        .flex_shrink(1.0)
        .overflow_hidden();
    for (ch, orig_idx) in display.chars().zip(char_map) {
        let hit = orig_idx.is_some_and(|i| matched_indices.contains(&(basename_char_start + i)));
        row = row.child(
            div()
                .flex_none()
                .text_color(if hit { p.accent2 } else { p.text })
                .when(hit, |el| el.font_weight(FontWeight::SEMIBOLD))
                .child(ch.to_string()),
        );
    }
    row
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RecentSectionsVisibility {
    pub show_section: bool,
    pub show_files: bool,
    pub show_web: bool,
}

pub(crate) fn recent_sections_visibility(recent: &RecentHistory) -> RecentSectionsVisibility {
    let show_files = !recent.files.is_empty();
    let show_web = !recent.webs.is_empty();
    RecentSectionsVisibility {
        show_section: show_files || show_web,
        show_files,
        show_web,
    }
}

fn render_recent_list(
    recent: &RecentHistory,
    sidebar_width: f32,
    scale: f32,
    p: OvePalette,
    cx: &mut Context<OveWorkbench>,
) -> AnyElement {
    let scaled = |value| px(value * scale);
    let sidebar_width = sidebar_width / scale;
    let vis = recent_sections_visibility(recent);
    if !vis.show_section {
        return div().flex_1().min_h_0().into_any_element();
    }

    let name_max_chars = (((sidebar_width - 90.0).max(76.0)) / 7.2).floor() as usize;
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .h(scaled(26.))
                .mt(px(6.))
                .px(px(10.))
                .flex_none()
                .flex()
                .items_center()
                .text_size(scaled(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.muted)
                .child("RECENT"),
        )
        .child(
            div()
                .id("search-recent-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .pb(px(8.))
                .flex()
                .flex_col()
                // Group 1: Files (shown only when recent file entries exist)
                .when(vis.show_files, |col| {
                    col.child(
                        div()
                            .h(scaled(22.))
                            .px(px(10.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .text_size(scaled(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.dim)
                            .child("Files"),
                    )
                    .children(recent.files.iter().enumerate().map(|(idx, rel_path)| {
                        let pth = rel_path.clone();
                        let pth_rm = rel_path.clone();
                        let group_name = SharedString::from(format!("recent-file-{idx}"));
                        let (dir, name) = match rel_path.rsplit_once('/') {
                            Some((d, f)) => (d.to_string(), f.to_string()),
                            None => (String::new(), rel_path.clone()),
                        };
                        let ext = std::path::Path::new(&name)
                            .extension()
                            .and_then(|e| e.to_str())
                            .map(|s| s.to_ascii_lowercase());
                        let icon_asset = file_icon_asset(&name, ext.as_deref(), false, false);
                        let tip_path = rel_path.clone();
                        let (display_name, _) =
                            middle_elide_with_indices(&name, name_max_chars.max(10));

                        div()
                            .id(("recent-file-row", idx))
                            .group(group_name.clone())
                            .h(scaled(24.))
                            .w_full()
                            .pl(px(12.))
                            .pr(px(6.))
                            .overflow_hidden()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .tooltip(move |window, cx| {
                                Tooltip::new(tip_path.clone()).build(window, cx)
                            })
                            .hover(|s| s.bg(p.hover))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_file_by_rel_path(&pth, window, cx);
                            }))
                            .child(scaled_color_icon(icon_asset, scale))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_shrink(1.0)
                                    .text_size(scaled(12.5))
                                    .text_color(p.text)
                                    .truncate()
                                    .child(display_name),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(scaled(11.5))
                                    .text_color(p.dim)
                                    .truncate()
                                    .child(dir),
                            )
                            .child(
                                div()
                                    .id(("recent-file-rm", idx))
                                    .w(px(18.))
                                    .h(scaled(18.))
                                    .flex_none()
                                    .rounded(px(4.))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .opacity(0.0)
                                    .group_hover(group_name, |s| s.opacity(1.0))
                                    .hover(move |s| s.bg(p.border))
                                    .tooltip(|window, cx| {
                                        Tooltip::new("Remove from recent").build(window, cx)
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.remove_recent_file(&pth_rm, cx);
                                    }))
                                    .child(ove_icon(IconName::X, 11., p.dim)),
                            )
                    }))
                })
                // Group 2: Web (shown only when recent web entries exist)
                .when(vis.show_web, |col| {
                    let web_labels = recent.web_display_labels();
                    col.child(
                        div()
                            .h(scaled(22.))
                            .when(vis.show_files, |el| el.mt(px(8.)))
                            .px(px(10.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .text_size(scaled(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.dim)
                            .child("Web"),
                    )
                    .children(
                        recent
                            .webs
                            .iter()
                            .zip(web_labels)
                            .enumerate()
                            .map(|(idx, (entry, label))| {
                                let u = entry.url.clone();
                                let u_rm = entry.url.clone();
                                let open_title = entry
                                    .search_query
                                    .clone()
                                    .or_else(|| entry.title.clone())
                                    .unwrap_or_else(|| label.clone());
                                let is_search = entry.search_query.is_some();
                                let tip_url = entry.url.clone();
                                let group_name = SharedString::from(format!("recent-web-{idx}"));

                                div()
                                    .id(("recent-web-row", idx))
                                    .group(group_name.clone())
                                    .h(scaled(24.))
                                    .w_full()
                                    .pl(px(12.))
                                    .pr(px(6.))
                                    .overflow_hidden()
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(tip_url.clone()).build(window, cx)
                                    })
                                    .hover(|s| s.bg(p.hover))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_web_tab(
                                            u.clone(),
                                            open_title.clone(),
                                            window,
                                            cx,
                                        );
                                    }))
                                    .child(if is_search {
                                        div()
                                            .size(scaled(16.))
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(ove_icon(IconName::Search, 12.5 * scale, p.dim))
                                            .into_any_element()
                                    } else {
                                        scaled_color_icon("ove-icons/globe.svg", scale).into_any_element()
                                    })
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(scaled(12.5))
                                            .text_color(p.text)
                                            .truncate()
                                            .child(label),
                                    )
                                    .child(
                                        div()
                                            .id(("recent-web-rm", idx))
                                            .w(px(18.))
                                            .h(scaled(18.))
                                            .flex_none()
                                            .rounded(px(4.))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .opacity(0.0)
                                            .group_hover(group_name, |s| s.opacity(1.0))
                                            .hover(move |s| s.bg(p.border))
                                            .tooltip(|window, cx| {
                                                Tooltip::new("Remove from recent")
                                                    .build(window, cx)
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.remove_recent_web(&u_rm, cx);
                                            }))
                                            .child(ove_icon(IconName::X, 11., p.dim)),
                                    )
                            })
                            .collect::<Vec<_>>(),
                    )
                }),
        )
        .into_any_element()
}

pub(crate) fn format_web_search_row_label(query: &str) -> String {
    format!("Search \u{201C}{query}\u{201D}")
}

pub(crate) fn compute_context_menu_origin(
    cursor_x: f32,
    cursor_y: f32,
    panel_w: f32,
    panel_h: f32,
    menu_w: f32,
    menu_h: f32,
) -> (f32, f32) {
    const GAP: f32 = 6.0;
    const EDGE_PAD: f32 = 6.0;

    let right_x = cursor_x + GAP;
    let left_px = if right_x + menu_w <= panel_w - EDGE_PAD {
        right_x.max(EDGE_PAD)
    } else {
        (cursor_x - GAP - menu_w).max(EDGE_PAD)
    };

    let down_y = cursor_y + GAP;
    let top_px = if down_y + menu_h <= panel_h - EDGE_PAD {
        down_y.max(4.0)
    } else {
        (cursor_y - GAP - menu_h).max(4.0)
    };

    (left_px, top_px)
}

pub(crate) fn files_context_menu_bounds(
    target: &FilesContextMenuTarget,
    position: Point<Pixels>,
    viewport: Size<Pixels>,
) -> Bounds<Pixels> {
    let item_count = match target {
        FilesContextMenuTarget::Root => 3,
        FilesContextMenuTarget::Dir(_) => 4,
        FilesContextMenuTarget::File(_) => 2,
    };
    let menu_width = 136.0;
    // Rows are 24 px, with 1 px gaps, 4 px vertical padding, and a 1 px border.
    let menu_height = item_count as f32 * 25.0 + 9.0;
    let (left, top) = compute_context_menu_origin(
        f32::from(position.x),
        f32::from(position.y),
        f32::from(viewport.width).max(menu_width + 16.0),
        f32::from(viewport.height).max(menu_height + 16.0),
        menu_width,
        menu_height,
    );
    Bounds::new(point(px(left), px(top)), size(px(menu_width), px(menu_height)))
}

pub(crate) fn render_files_context_menu(
    target: FilesContextMenuTarget,
    bounds: Bounds<Pixels>,
    p: OvePalette,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
    let mut menu = div()
        .id("files-context-menu")
        .absolute()
        .left(bounds.origin.x)
        .top(bounds.origin.y)
        .w(bounds.size.width)
        .h(bounds.size.height)
        .py(px(4.))
        .px(px(4.))
        .rounded(px(6.))
        .bg(p.bg)
        .border_1()
        .border_color(p.border2)
        .shadow(vec![BoxShadow {
            color: rgba(0x1F1D1A1E).into(),
            offset: point(px(0.), px(4.)),
            blur_radius: px(10.),
            spread_radius: px(0.),
            inset: false,
        }])
        .flex()
        .flex_col()
        .gap(px(1.))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_mouse_down(MouseButton::Right, |_, _, cx| {
            cx.stop_propagation();
        });

    match target {
        FilesContextMenuTarget::Root => {
            menu = menu
                .child(
                    ctx_menu_row("ctx-root-new-file", IconName::FilePlus, "New File", p.text, p)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.begin_new_file_in(None, window, cx);
                        })),
                )
                .child(
                    ctx_menu_row(
                        "ctx-root-new-dir",
                        IconName::FolderPlus,
                        "New Folder",
                        p.text,
                        p,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.begin_new_folder_in(None, window, cx);
                    })),
                )
                .child(
                    ctx_menu_row("ctx-root-refresh", IconName::RefreshCw, "Refresh", p.text, p)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dismiss_files_context_menu(cx);
                            this.refresh_workspace_index(cx);
                        })),
                );
        }
        FilesContextMenuTarget::Dir(dir) => {
            let dir_file = dir.clone();
            let dir_sub = dir.clone();
            let dir_ren = dir.clone();
            let dir_del = dir;
            menu = menu
                .child(
                    ctx_menu_row("ctx-dir-new-file", IconName::FilePlus, "New File", p.text, p)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.begin_new_file_in(Some(dir_file.clone()), window, cx);
                        })),
                )
                .child(
                    ctx_menu_row(
                        "ctx-dir-new-dir",
                        IconName::FolderPlus,
                        "New Folder",
                        p.text,
                        p,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.begin_new_folder_in(Some(dir_sub.clone()), window, cx);
                    })),
                )
                .child(
                    ctx_menu_row("ctx-dir-rename", IconName::Pencil, "Rename", p.text, p).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.begin_rename_target(dir_ren.clone(), true, window, cx);
                        }),
                    ),
                )
                .child(
                    ctx_menu_row("ctx-dir-delete", IconName::X, "Delete", p.red, p).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.begin_delete_target(dir_del.clone(), cx);
                        }),
                    ),
                );
        }
        FilesContextMenuTarget::File(file) => {
            let file_ren = file.clone();
            let file_del = file;
            menu = menu
                .child(
                    ctx_menu_row("ctx-file-rename", IconName::Pencil, "Rename", p.text, p)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.begin_rename_target(file_ren.clone(), false, window, cx);
                        })),
                )
                .child(
                    ctx_menu_row("ctx-file-delete", IconName::X, "Delete", p.red, p).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.begin_delete_target(file_del.clone(), cx);
                        }),
                    ),
                );
        }
    }

    deferred(menu).with_priority(1)
}

fn ctx_menu_row(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    color: Hsla,
    p: OvePalette,
) -> Stateful<Div> {
    div()
        .id(id)
        .w_full()
        .h(px(24.))
        .px(px(8.))
        .rounded(px(4.))
        .cursor_pointer()
        .flex()
        .items_center()
        .gap(px(7.))
        .text_size(px(12.))
        .text_color(color)
        .hover(move |s| s.bg(p.hover))
        .child(ove_icon(icon, 12.5, color))
        .child(label)
}

fn render_inline_tree_input(
    wb: &OveWorkbench,
    depth: usize,
    is_dir: bool,
    focused: bool,
    has_err: bool,
    p: OvePalette,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
    let scale = wb.sidebar_scale();
    let scaled = |value| px(value * scale);
    let value = wb.file_action_input.read(cx).value();
    let name = value.trim().rsplit(['/', '\\']).next().unwrap_or_default();
    let collapsed = match &wb.file_action {
        Some(FileTreeAction::Rename { target }) => wb.collapsed_dirs.contains(target),
        _ => true,
    };
    let icon_asset = file_icon_asset(name, None, is_dir, collapsed);

    div()
        .id("tree-inline-input-wrap")
        .h(scaled(24.))
        .w_full()
        .pl(px(6.))
        .pr(px(8.))
        .flex()
        .items_center()
        .capture_action(cx.listener(|this, _: &InputEscape, window, cx| {
            this.cancel_file_tree_action(cx);
            this.focus_files(window, cx);
            cx.stop_propagation();
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _, _, _| {
                this.suppress_blank_create_mouse_up = true;
            }),
        )
        .children((0..depth).map(|_| {
            div()
                .w(px(14.))
                .h(scaled(24.))
                .flex_none()
                .flex()
                .items_stretch()
                .pl(px(8.))
                .child(div().w(px(1.)).h_full().bg(p.guide))
        }))
        .child(div().w(px(16.)).flex_none())
        .child(div().mr(px(6.)).flex_none().child(scaled_color_icon(icon_asset, scale)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h(scaled(22.))
                .px(px(5.))
                .rounded(px(4.))
                .bg(p.bg)
                .border_1()
                .border_color(if has_err {
                    p.red
                } else if focused {
                    p.accent_ring
                } else {
                    p.border2
                })
                .flex()
                .items_center()
                .child(
                    Input::new(&wb.file_action_input)
                        .appearance(false)
                        .bordered(false)
                        .h_full()
                        .w_full()
                        .px_0()
                        .py_0()
                        .line_height(relative(1.2))
                        .text_size(scaled(12.5)),
                ),
        )
}

fn render_delete_confirm_card(
    wb: &OveWorkbench,
    target: &str,
    p: OvePalette,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
    let scale = wb.sidebar_scale();
    let scaled = |value| px(value * scale);
    let dirty_tabs = wb.dirty_tabs_for_delete_target(target);
    let has_dirty = !dirty_tabs.is_empty();
    let target_label = target.to_string();

    div()
        .id("file-delete-confirm-card")
        .mx(px(8.))
        .my(px(5.))
        .px(px(8.))
        .py(scaled(7.))
        .rounded(px(6.))
        .bg(rgb(0xF8EFE0))
        .border_1()
        .border_color(if has_dirty { p.amber } else { p.red })
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .text_size(scaled(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.text)
                .whitespace_normal()
                .child(format!("Delete {target_label}?")),
        )
        .when(has_dirty, |card| {
            card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(scaled(11.))
                            .text_color(p.red)
                            .whitespace_normal()
                            .child("The following files have unsaved changes. Save or discard them before deleting:"),
                    )
                    .children(dirty_tabs.into_iter().map(|(tab_id, rel)| {
                        div()
                            .px(px(6.))
                            .py(scaled(3.))
                            .rounded(px(4.))
                            .bg(p.bg)
                            .border_1()
                            .border_color(p.border)
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                div()
                                    .id(("del-dirty-open", tab_id))
                                    .flex_1()
                                    .min_w_0()
                                    .cursor_pointer()
                                    .text_size(scaled(11.))
                                    .text_color(p.text)
                                    .truncate()
                                    .hover(|s| s.text_color(p.accent2))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.activate_tab(tab_id, window, cx);
                                    }))
                                    .child(rel),
                            )
                            .child(
                                div()
                                    .id(("del-dirty-save", tab_id))
                                    .flex_none()
                                    .px(px(5.))
                                    .py(scaled(1.))
                                    .rounded(px(3.))
                                    .cursor_pointer()
                                    .bg(p.accent_soft)
                                    .text_size(scaled(10.5))
                                    .text_color(p.accent2)
                                    .hover(|s| s.bg(p.hover))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.save_code_tab(tab_id, window, cx);
                                    }))
                                    .child("Save"),
                            )
                            .child(
                                div()
                                    .id(("del-dirty-discard", tab_id))
                                    .flex_none()
                                    .px(px(5.))
                                    .py(scaled(1.))
                                    .rounded(px(3.))
                                    .cursor_pointer()
                                    .bg(p.hover)
                                    .text_size(scaled(10.5))
                                    .text_color(p.muted)
                                    .hover(|s| s.text_color(p.text))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.reload_code_tab_from_disk(tab_id, window, cx);
                                    }))
                                    .child("Discard"),
                            )
                    })),
            )
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(if has_dirty {
                    div()
                        .id("file-del-confirm-disabled")
                        .px(px(8.))
                        .py(scaled(2.))
                        .rounded(px(4.))
                        .cursor_default()
                        .bg(p.hover)
                        .border_1()
                        .border_color(p.border)
                        .text_size(scaled(11.5))
                        .text_color(p.dim)
                        .tooltip(|window, cx| {
                            Tooltip::new("Resolve the unsaved buffers above first").build(window, cx)
                        })
                        .child("Delete")
                        .into_any_element()
                } else {
                    div()
                        .id("file-del-confirm")
                        .px(px(8.))
                        .py(scaled(2.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .bg(p.red)
                        .text_size(scaled(11.5))
                        .text_color(rgb(0xFFFFFF))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.confirm_delete_entry(window, cx);
                        }))
                        .child("Delete")
                        .into_any_element()
                })
                .child(
                    div()
                        .id("file-del-cancel")
                        .px(px(8.))
                        .py(scaled(2.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .bg(p.bg)
                        .border_1()
                        .border_color(p.border2)
                        .text_size(scaled(11.5))
                        .text_color(p.muted)
                        .hover(|s| s.bg(p.hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_file_tree_action(cx);
                        }))
                        .child("Cancel"),
                ),
        )
}

/// Middle-elides long filenames while preserving both the leading prefix and distinguishing
/// trailing numbers/extension (e.g. `very_long_prefix_01.rs` -> `very_lo…ix_01.rs`).
/// Also returns each displayed character's original char index so Search highlighting stays accurate.
pub(crate) fn middle_elide_with_indices(
    name: &str,
    max_chars: usize,
) -> (String, Vec<Option<usize>>) {
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= max_chars || max_chars < 6 {
        let map = (0..chars.len()).map(Some).collect();
        return (name.to_string(), map);
    }

    let budget = max_chars - 1;
    let tail_len = ((budget + 1) / 2).max(5).min(budget.saturating_sub(2));
    let head_len = budget - tail_len;

    let mut out = String::with_capacity(name.len());
    let mut map = Vec::with_capacity(max_chars);
    for (i, &ch) in chars.iter().take(head_len).enumerate() {
        out.push(ch);
        map.push(Some(i));
    }
    out.push('…');
    map.push(None);
    let tail_start = chars.len() - tail_len;
    for (offset, &ch) in chars[tail_start..].iter().enumerate() {
        out.push(ch);
        map.push(Some(tail_start + offset));
    }
    (out, map)
}

#[cfg(test)]
mod tests {
    use super::{
        RecentSectionsVisibility, compute_context_menu_origin, format_web_search_row_label,
        middle_elide_with_indices, recent_sections_visibility,
    };
    use crate::workbench::RecentHistory;

    #[::core::prelude::v1::test]
    fn recent_sections_visibility_hides_empty_groups_and_entire_section() {
        let mut hist = RecentHistory::default();
        assert_eq!(
            recent_sections_visibility(&hist),
            RecentSectionsVisibility {
                show_section: false,
                show_files: false,
                show_web: false,
            }
        );

        hist.record_file("src/main.rs");
        assert_eq!(
            recent_sections_visibility(&hist),
            RecentSectionsVisibility {
                show_section: true,
                show_files: true,
                show_web: false,
            }
        );

        hist.record_web("https://github.com/tokove/ove".into(), None);
        assert_eq!(
            recent_sections_visibility(&hist),
            RecentSectionsVisibility {
                show_section: true,
                show_files: true,
                show_web: true,
            }
        );

        // Removing the last file immediately hides the Files group while keeping Web.
        assert!(hist.remove_file("src/main.rs"));
        assert_eq!(
            recent_sections_visibility(&hist),
            RecentSectionsVisibility {
                show_section: true,
                show_files: false,
                show_web: true,
            }
        );

        // Removing the last web entry immediately hides the entire Recent section.
        assert!(hist.remove_web("https://github.com/tokove/ove"));
        assert_eq!(
            recent_sections_visibility(&hist),
            RecentSectionsVisibility {
                show_section: false,
                show_files: false,
                show_web: false,
            }
        );
    }

    #[::core::prelude::v1::test]
    fn web_search_row_label_omits_search_engine_name() {
        let label = format_web_search_row_label("gpui editor");
        assert_eq!(label, "Search \u{201C}gpui editor\u{201D}");
        assert!(!label.to_lowercase().contains("google"));
    }

    #[::core::prelude::v1::test]
    fn context_menu_prefers_bottom_right_with_gap_and_flips_left_when_tight() {
        // Right-clicking near the right edge of a 240px Files sidebar inside a 1280px window
        // must still open bottom-right of cursor (overlaying the center editor instead of
        // being constrained to the sidebar width).
        let (x, y) = compute_context_menu_origin(220.0, 140.0, 1280.0, 800.0, 136.0, 114.0);
        assert_eq!((x, y), (226.0, 146.0));
        assert!(x + 136.0 > 240.0);

        // Near window right edge (1200 + 6 + 136 = 1342 > 1274) -> flips left of cursor with 6px gap.
        let (x_left, y_down) = compute_context_menu_origin(1200.0, 140.0, 1280.0, 800.0, 136.0, 114.0);
        assert_eq!((x_left, y_down), (1058.0, 146.0));
        assert!(x_left + 136.0 <= 1200.0 - 6.0 + 0.01);

        // Near window bottom edge -> flips above cursor with 6px gap.
        let (x_ok, y_up) = compute_context_menu_origin(220.0, 740.0, 1280.0, 800.0, 136.0, 114.0);
        assert_eq!((x_ok, y_up), (226.0, 620.0));
    }

    #[::core::prelude::v1::test]
    fn middle_elide_keeps_distinguishing_suffix_for_shared_prefixes() {
        let (a, map_a) = middle_elide_with_indices("shared_long_report_filename_01.rs", 18);
        let (b, _) = middle_elide_with_indices("shared_long_report_filename_02.rs", 18);
        assert_ne!(a, b);
        assert!(a.ends_with("_01.rs"), "got {a}");
        assert!(b.ends_with("_02.rs"), "got {b}");
        assert!(a.contains('…'));
        assert_eq!(a.chars().count(), 18);
        assert_eq!(map_a.len(), 18);
        assert_eq!(map_a[0], Some(0));
        assert_eq!(map_a[17], Some(32));

        let (short, _) = middle_elide_with_indices("main.rs", 18);
        assert_eq!(short, "main.rs");
    }
}
