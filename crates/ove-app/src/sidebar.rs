use std::collections::{HashMap, HashSet};

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ove_core::{
    FileChangeKind, FileEntry, GitDiffSummary, SearchIntent, SearchMatch, TextSearchMatch,
    WebSearchTarget, parse_file_line_query,
};

use crate::theme::{OvePalette, file_icon_asset, ove_color_icon, ove_icon};
use crate::workbench::{
    FileTreeAction, FilesContextMenuTarget, LeftTab, OveWorkbench, RecentHistory, SearchMode,
    resolve_workbench_column_widths,
};

pub fn render_left_sidebar(
    wb: &OveWorkbench,
    window: &mut Window,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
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
            if diff.is_git_repo { diff.files.len() } else { 0 },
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
    diff_count: usize,
    p: OvePalette,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
    div()
        .h(px(32.))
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
            p,
            cx.listener(|this, _, _, cx| {
                this.left_tab = LeftTab::Files;
                cx.notify();
            }),
        ))
        .child(seg_button(
            "seg-diff",
            IconName::GitPullRequest,
            "Diff",
            (diff_count > 0).then_some(diff_count),
            active == LeftTab::Diff,
            p,
            cx.listener(|this, _, _, cx| {
                this.left_tab = LeftTab::Diff;
                this.trigger_git_refresh(cx);
                cx.notify();
            }),
        ))
        .child(seg_button(
            "seg-search",
            IconName::Search,
            "Search",
            None,
            active == LeftTab::Search,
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
    p: OvePalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex_1()
        .h(px(24.))
        .rounded(px(5.))
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(5.))
        .text_size(px(12.))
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
                    .text_size(px(10.5))
                    .line_height(px(15.))
                    .bg(if is_on { p.accent_soft } else { p.hover })
                    .text_color(if is_on { p.accent2 } else { p.muted })
                    .child(format!("{count}")),
            )
        })
}

fn render_files_panel(
    wb: &OveWorkbench,
    window: &mut Window,
    p: OvePalette,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
    let active_path = wb.active_code_rel_path();
    let selected_path = wb.selected_tree_path.as_deref().or(active_path.as_deref());
    let root_name = wb.workspace_name();
    let file_action = wb.file_action.clone();
    let action_error = wb.file_action_error.clone();
    let action_focused = wb.file_action_input.read(cx).focus_handle(cx).is_focused(window);
    let context_menu = wb.files_context_menu.clone();
    let root_menu_active = matches!(
        context_menu.as_ref(),
        Some((FilesContextMenuTarget::Root, _))
    );
    let status_map: HashMap<&str, FileChangeKind> = wb
        .git_summary
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.kind))
        .collect();
    let dir_dots = compute_dir_status_dots(&wb.git_summary);

    let visible_entries: Vec<&FileEntry> = wb
        .project_index
        .tree
        .iter()
        .filter(|entry| !has_collapsed_ancestor(&entry.relative_path, &wb.collapsed_dirs))
        .collect();

    let is_root_create = matches!(
        &file_action,
        Some(FileTreeAction::NewFile { parent_dir: None })
            | Some(FileTreeAction::NewFolder { parent_dir: None })
    );
    let confirm_delete_target = match &file_action {
        Some(FileTreeAction::ConfirmDelete { target }) => Some(target.clone()),
        _ => None,
    };

    div()
        .id("files-panel-wrap")
        .relative()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .id("files-tree-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .pt(px(2.))
                .pb(px(8.))
                .flex()
                .flex_col()
                // Root workspace row (`depth = 0`, bold 600, collapsible; CRUD via right-click menu)
                .child(
                    div()
                        .id("tree-root-row")
                        .h(px(24.))
                        .pl(px(6.))
                        .pr(px(8.))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .text_size(px(12.5))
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
                            cx.listener(|this, event: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.open_files_context_menu(
                                    FilesContextMenuTarget::Root,
                                    event.position,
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
                        .child(div().mr(px(6.)).child(ove_color_icon(if wb.root_collapsed {
                            "ove-icons/folder.svg"
                        } else {
                            "ove-icons/folder-open.svg"
                        })))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(root_name),
                        ),
                )
                // Delete confirmation card (always visible at top of tree, with unsaved buffer guard)
                .when_some(confirm_delete_target, |col, target| {
                    col.child(render_delete_confirm_card(wb, &target, p, cx))
                })
                // Inline root-level New File / New Folder input directly below root row
                .when(is_root_create, |col| {
                    let is_dir = matches!(file_action, Some(FileTreeAction::NewFolder { .. }));
                    col.child(render_inline_tree_input(
                        wb,
                        1,
                        is_dir,
                        action_focused,
                        action_error.as_deref(),
                        p,
                    ))
                })
                .when(!wb.root_collapsed && !wb.index_ready && visible_entries.is_empty(), |col| {
                    col.child(
                        div()
                            .px(px(14.))
                            .py(px(8.))
                            .text_size(px(12.))
                            .text_color(p.dim)
                            .child("Indexing workspace…"),
                    )
                })
                .when(!wb.root_collapsed, |col| {
                    let sidebar_w = wb.layout_state.sidebar_width;
                    col.children(visible_entries.into_iter().enumerate().flat_map(|(idx, entry)| {
                        let rel = entry.relative_path.clone();
                        let rel_right = rel.clone();
                        let tip_path = rel.clone();
                        let is_dir = entry.is_dir;
                        let is_collapsed = is_dir && wb.collapsed_dirs.contains(&rel);
                        let is_selected = selected_path == Some(rel.as_str());
                        let depth = entry.depth + 1;

                        let mut rows: Vec<AnyElement> = Vec::with_capacity(2);

                        // In-place rename input replaces the target row while editing
                        if matches!(
                            &file_action,
                            Some(FileTreeAction::Rename { target }) if target == &rel
                        ) {
                            rows.push(
                                render_inline_tree_input(
                                    wb,
                                    depth,
                                    is_dir,
                                    action_focused,
                                    action_error.as_deref(),
                                    p,
                                )
                                .into_any_element(),
                            );
                            return rows;
                        }

                        let file_status =
                            (!is_dir).then(|| status_map.get(rel.as_str()).copied()).flatten();
                        let folder_dot = is_dir.then(|| dir_dots.get(&rel).copied()).flatten();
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

                        rows.push(
                            div()
                                .id(("tree-row", idx))
                                .h(px(22.))
                                .pl(px(6.))
                                .pr(px(8.))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .text_size(px(12.5))
                                .bg(if is_selected {
                                    p.accent_soft
                                } else {
                                    rgba(0x00000000).into()
                                })
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tip_path.clone()).build(window, cx)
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
                                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        let target = if is_dir {
                                            FilesContextMenuTarget::Dir(rel_right.clone())
                                        } else {
                                            FilesContextMenuTarget::File(rel_right.clone())
                                        };
                                        this.open_files_context_menu(target, event.position, cx);
                                    }),
                                )
                                // Vertical 14px indent guides
                                .children((0..depth).map(|_| {
                                    div()
                                        .w(px(14.))
                                        .h(px(22.))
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
                                // Embedded multi-color 14×14 SVG file/folder icon
                                .child(
                                    div()
                                        .mr(px(6.))
                                        .flex_none()
                                        .child(ove_color_icon(icon_asset)),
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
                                        FileChangeKind::Modified | FileChangeKind::Renamed => {
                                            p.amber
                                        }
                                    };
                                    row.child(
                                        div()
                                            .w(px(12.))
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(st_color)
                                            .child(st.short_label()),
                                    )
                                })
                                .when_some(folder_dot, |row, dot_kind| {
                                    let dot_color = match dot_kind {
                                        FileChangeKind::Added => p.green,
                                        FileChangeKind::Deleted => p.red,
                                        FileChangeKind::Modified | FileChangeKind::Renamed => {
                                            p.amber
                                        }
                                    };
                                    row.child(
                                        div()
                                            .w(px(6.))
                                            .h(px(6.))
                                            .mr(px(3.))
                                            .rounded_full()
                                            .flex_none()
                                            .bg(dot_color),
                                    )
                                })
                                .into_any_element(),
                        );

                        // Inline child creation input directly under the target subdirectory
                        let child_create_dir = match &file_action {
                            Some(FileTreeAction::NewFile {
                                parent_dir: Some(dir),
                            }) if dir == &entry.relative_path => Some(false),
                            Some(FileTreeAction::NewFolder {
                                parent_dir: Some(dir),
                            }) if dir == &entry.relative_path => Some(true),
                            _ => None,
                        };
                        if let Some(creating_folder) = child_create_dir {
                            rows.push(
                                render_inline_tree_input(
                                    wb,
                                    depth + 1,
                                    creating_folder,
                                    action_focused,
                                    action_error.as_deref(),
                                    p,
                                )
                                .into_any_element(),
                            );
                        }

                        rows
                    }))
                })
                // Empty tree space below rows: right-clicking opens Root menu (New File / New Folder / Refresh)
                .child(
                    div()
                        .id("tree-empty-space")
                        .flex_1()
                        .min_h(px(48.))
                        .w_full()
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|this, event: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.open_files_context_menu(
                                    FilesContextMenuTarget::Root,
                                    event.position,
                                    cx,
                                );
                            }),
                        ),
                ),
        )
        // Floating Warm-Paper right-click context menu inside Files rail
        .when_some(context_menu, |wrap, (target, pos)| {
            wrap.child(render_files_context_menu(wb, target, pos, window, p, cx))
        })
}

fn render_diff_panel(
    wb: &OveWorkbench,
    window: &mut Window,
    diff: &GitDiffSummary,
    p: OvePalette,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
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
    let commit_enabled = diff.is_git_repo && staged_count > 0 && commit_has_text;
    let show_branches = wb.show_branch_picker && diff.is_git_repo && !diff.branches.is_empty();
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
                    .py(px(4.))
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
                            .text_size(px(10.5))
                            .text_color(p.dim)
                            .child("SWITCH BRANCH"),
                    )
                    .children(branches.into_iter().enumerate().map(|(i, br)| {
                        let is_current = current_branch.as_deref() == Some(br.as_str());
                        let br_click = br.clone();
                        div()
                            .id(("branch-opt", i))
                            .h(px(22.))
                            .px(px(8.))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(12.))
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
                    })),
            )
        })
        // Changes header: `CHANGES · <branch>` + `Stage all`
        .child(
            div()
                .h(px(26.))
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
                                .text_size(px(11.))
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
                                    .text_size(px(11.))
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
                .when(has_unstaged || has_staged, |hdr| {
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
                                        .text_size(px(11.5))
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
                                        .text_size(px(11.5))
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
                            .py(px(10.))
                            .text_size(px(12.))
                            .text_color(p.muted)
                            .child("This folder is not a Git repository. Open a Git repository to view diffs, stage changes, and commit."),
                    )
                })
                .when(diff.is_git_repo && diff.files.is_empty(), |col| {
                    col.child(
                        div()
                            .px(px(10.))
                            .py(px(8.))
                            .text_size(px(12.))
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
                        .h(px(24.))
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
                                .h(px(12.))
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
                        .child(ove_color_icon(icon_asset))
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
                                        .text_size(px(12.5))
                                        .text_color(col_status)
                                        .truncate()
                                        .child(display_name),
                                )
                                .when(!dir.is_empty(), |wrap| {
                                    wrap.child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(px(11.5))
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
                                .text_size(px(11.))
                                .child(div().text_color(p.green).child(format!("+{added}")))
                                .when(removed > 0, |row| {
                                    row.child(div().text_color(p.red).child(format!("−{removed}")))
                                }),
                        )
                        .child(
                            div()
                                .w(px(12.))
                                .flex_none()
                                .text_size(px(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(col_status)
                                .child(stat.kind.short_label()),
                        )
                })),
        )
        // Editable Commit box (only rendered inside a Git repository)
        .when(diff.is_git_repo, |col| {
            let disabled_tip = if staged_count == 0 {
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
                            .h(px(64.))
                            .px(px(6.))
                            .py(px(4.))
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
                            .py(px(5.))
                            .border_t_1()
                            .border_color(p.border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(p.muted)
                                    .child(format!("{staged_count} of {} staged", diff.files.len())),
                            )
                            .child(if commit_enabled {
                                div()
                                    .id("diff-commit-btn")
                                    .h(px(22.))
                                    .px(px(10.))
                                    .rounded(px(5.))
                                    .cursor_pointer()
                                    .bg(p.accent)
                                    .hover(|s| s.bg(p.accent2))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .text_size(px(12.))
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
                                    .h(px(22.))
                                    .px(px(10.))
                                    .rounded(px(5.))
                                    .cursor_default()
                                    .bg(p.hover)
                                    .border_1()
                                    .border_color(p.border)
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .text_size(px(12.))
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
    let focused = wb.search_input.read(cx).focus_handle(cx).is_focused(window);
    let mode = wb.search_mode;
    let intent = wb.search_intent.clone();
    let matches = wb.search_matches.clone();
    let text_matches = wb.text_search_matches.clone();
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
                .h(px(26.))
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
                    if mode == SearchMode::TextInFiles {
                        IconName::FileText
                    } else if mode == SearchMode::Web
                        || matches!(intent, SearchIntent::OpenUrl { .. })
                    {
                        IconName::Globe
                    } else {
                        IconName::Search
                    },
                    13.,
                    if mode == SearchMode::Web
                        || (mode == SearchMode::Files
                            && matches!(intent, SearchIntent::OpenUrl { .. }))
                    {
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
                            .cleanable(true),
                    ),
                )
                .child(
                    div()
                        .px(px(4.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(p.border2)
                        .text_size(px(10.5))
                        .line_height(px(15.))
                        .text_color(p.dim)
                        .child("Ctrl P"),
                ),
        )
        // Compact search mode switcher (`Files` | `Web` | `Text`)
        .child(
            div()
                .mx(px(8.))
                .mb(px(2.))
                .h(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(search_mode_pill(
                    "search-mode-files",
                    "Files",
                    mode == SearchMode::Files,
                    p,
                    cx.listener(|this, _, window, cx| {
                        this.set_search_mode(SearchMode::Files, window, cx);
                    }),
                ))
                .child(search_mode_pill(
                    "search-mode-web",
                    "Web",
                    mode == SearchMode::Web,
                    p,
                    cx.listener(|this, _, window, cx| {
                        this.set_search_mode(SearchMode::Web, window, cx);
                    }),
                ))
                .child(search_mode_pill(
                    "search-mode-text",
                    "Text",
                    mode == SearchMode::TextInFiles,
                    p,
                    cx.listener(|this, _, window, cx| {
                        this.set_search_mode(SearchMode::TextInFiles, window, cx);
                    }),
                )),
        )
        .child(match mode {
            SearchMode::Web => match wb.web_search_target.clone() {
                WebSearchTarget::DirectUrl { url, display_host } => {
                    let url_click = url.clone();
                    let host_click = display_host.clone();
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .h(px(26.))
                                .mt(px(4.))
                                .px(px(10.))
                                .flex()
                                .items_center()
                                .text_size(px(11.))
                                .text_color(p.muted)
                                .child("WEB"),
                        )
                        .child(
                            div()
                                .id("search-web-direct-row")
                                .h(px(24.))
                                .px(px(12.))
                                .cursor_pointer()
                                .bg(p.accent_soft)
                                .flex()
                                .items_center()
                                .gap(px(7.))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_web_tab(
                                        url_click.clone(),
                                        host_click.clone(),
                                        window,
                                        cx,
                                    );
                                    this.clear_search_query(window, cx);
                                }))
                                .child(ove_color_icon("ove-icons/globe.svg"))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(12.5))
                                        .text_color(p.text)
                                        .truncate()
                                        .child(display_host),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.accent2)
                                        .child("Enter ↵"),
                                ),
                        )
                        .into_any_element()
                }
                WebSearchTarget::SearchQuery {
                    query,
                    url,
                    engine_name,
                } => {
                    let url_click = url.clone();
                    let title_click = format!("{query} — {engine_name}");
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .h(px(26.))
                                .mt(px(4.))
                                .px(px(10.))
                                .flex()
                                .items_center()
                                .text_size(px(11.))
                                .text_color(p.muted)
                                .child("WEB SEARCH"),
                        )
                        .child(
                            div()
                                .id("search-web-engine-row")
                                .h(px(24.))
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
                                .child(ove_icon(IconName::Search, 13., p.accent2))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(12.5))
                                        .text_color(p.text)
                                        .truncate()
                                        .child(format!("Search {engine_name} for \"{query}\"")),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.accent2)
                                        .child("Enter ↵"),
                                ),
                        )
                        .into_any_element()
                }
                WebSearchTarget::Empty => {
                    render_recent_list(&wb.recent_history, wb.layout_state.sidebar_width, p, cx)
                        .into_any_element()
                }
            },
            SearchMode::TextInFiles => match intent {
                SearchIntent::FindFiles { query } => {
                    render_text_matches(&query, &text_matches, selected_idx, search_ms, p, cx)
                        .into_any_element()
                }
                _ => render_recent_list(&wb.recent_history, wb.layout_state.sidebar_width, p, cx)
                    .into_any_element(),
            },
            SearchMode::Files => match intent {
                SearchIntent::OpenUrl {
                    normalized,
                    display_host,
                    ..
                } => {
                    let url_click = normalized.clone();
                    let host_click = display_host.clone();
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .h(px(26.))
                                .mt(px(4.))
                                .px(px(10.))
                                .flex()
                                .items_center()
                                .text_size(px(11.))
                                .text_color(p.muted)
                                .child("WEB"),
                        )
                        .child(
                            div()
                                .id("search-open-url-row")
                                .h(px(24.))
                                .px(px(12.))
                                .cursor_pointer()
                                .bg(p.accent_soft)
                                .flex()
                                .items_center()
                                .gap(px(7.))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_web_tab(
                                        url_click.clone(),
                                        host_click.clone(),
                                        window,
                                        cx,
                                    );
                                    this.clear_search_query(window, cx);
                                }))
                                .child(ove_color_icon("ove-icons/globe.svg"))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(12.5))
                                        .text_color(p.text)
                                        .truncate()
                                        .child(display_host),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.accent2)
                                        .child("Enter ↵"),
                                ),
                        )
                        .into_any_element()
                }
                SearchIntent::FindFiles { query } => render_fuzzy_matches(
                    &query,
                    &matches,
                    selected_idx,
                    search_ms,
                    wb.project_index.file_paths.len(),
                    wb.layout_state.sidebar_width,
                    p,
                    cx,
                )
                .into_any_element(),
                SearchIntent::Empty => {
                    render_recent_list(&wb.recent_history, wb.layout_state.sidebar_width, p, cx)
                        .into_any_element()
                }
            },
        })
}

fn search_mode_pill(
    id: &'static str,
    label: &'static str,
    active: bool,
    p: OvePalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px(px(7.))
        .h(px(20.))
        .rounded(px(4.))
        .cursor_pointer()
        .flex()
        .items_center()
        .text_size(px(11.))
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
    p: OvePalette,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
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
                .h(px(26.))
                .mt(px(4.))
                .px(px(10.))
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(11.))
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
                            .py(px(8.))
                            .text_size(px(12.))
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
                        .h(px(24.))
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
                        .child(ove_color_icon(icon_asset))
                        .child(render_highlighted_name(
                            &name,
                            basename_char_start,
                            &m.matched_indices,
                            name_max_chars.max(12),
                            p,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(11.5))
                                .text_color(p.dim)
                                .truncate()
                                .child(dir),
                        )
                        .when_some(target_line, |row, ln| {
                            row.child(
                                div()
                                    .flex_none()
                                    .font_family("monospace")
                                    .text_size(px(11.))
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
    p: OvePalette,
) -> impl IntoElement {
    let (display, char_map) = middle_elide_with_indices(name, max_chars);
    let mut row = div()
        .flex()
        .items_center()
        .text_size(px(12.5))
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

fn render_text_matches(
    query: &str,
    matches: &[TextSearchMatch],
    selected_idx: usize,
    search_ms: Option<f64>,
    p: OvePalette,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
    let latency = search_ms
        .map(|ms| format!("{ms:.2} ms"))
        .unwrap_or_else(|| "—".to_string());

    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .h(px(26.))
                .mt(px(4.))
                .px(px(10.))
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(11.))
                .child(
                    div()
                        .text_color(p.muted)
                        .child(format!("TEXT HITS · {}", matches.len())),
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
                .id("search-text-matches-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .flex()
                .flex_col()
                .when(matches.is_empty(), |col| {
                    col.child(
                        div()
                            .px(px(12.))
                            .py(px(8.))
                            .text_size(px(12.))
                            .text_color(p.dim)
                            .child(format!("No text matching \"{query}\"")),
                    )
                })
                .children(matches.iter().enumerate().map(|(idx, hit)| {
                    let path = hit.path.clone();
                    let line_num = hit.line_number;
                    let name = path.rsplit('/').next().unwrap_or(&path).to_string();
                    let ext = std::path::Path::new(&name)
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|s| s.to_ascii_lowercase());
                    let icon_asset = file_icon_asset(&name, ext.as_deref(), false, false);
                    let is_selected = idx == selected_idx;

                    div()
                        .id(("text-hit", idx))
                        .px(px(10.))
                        .py(px(4.))
                        .cursor_pointer()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .bg(if is_selected {
                            p.accent_soft
                        } else {
                            rgba(0x00000000).into()
                        })
                        .hover(move |s| if is_selected { s } else { s.bg(p.hover) })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_file_at_line(&path, Some(line_num), window, cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .child(ove_color_icon(icon_asset))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(12.))
                                        .text_color(p.text)
                                        .truncate()
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .font_family("monospace")
                                        .text_size(px(11.))
                                        .text_color(p.accent2)
                                        .child(format!(":{line_num}")),
                                ),
                        )
                        .child(
                            div()
                                .pl(px(19.))
                                .font_family("monospace")
                                .text_size(px(11.))
                                .text_color(p.muted)
                                .truncate()
                                .child(hit.line_text.clone()),
                        )
                })),
        )
}

fn render_recent_list(
    recent: &RecentHistory,
    sidebar_width: f32,
    p: OvePalette,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
    let name_max_chars = (((sidebar_width - 90.0).max(76.0)) / 7.2).floor() as usize;
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .h(px(26.))
                .mt(px(6.))
                .px(px(10.))
                .flex_none()
                .flex()
                .items_center()
                .text_size(px(11.))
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
                // Group 1: Files
                .child(
                    div()
                        .h(px(22.))
                        .px(px(10.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.dim)
                        .child("Files"),
                )
                .when(recent.files.is_empty(), |col| {
                    col.child(
                        div()
                            .px(px(12.))
                            .py(px(4.))
                            .text_size(px(11.5))
                            .text_color(p.dim)
                            .child("No recent files"),
                    )
                })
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
                        .h(px(24.))
                        .w_full()
                        .pl(px(12.))
                        .pr(px(6.))
                        .overflow_hidden()
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .tooltip(move |window, cx| Tooltip::new(tip_path.clone()).build(window, cx))
                        .hover(|s| s.bg(p.hover))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_file_by_rel_path(&pth, window, cx);
                        }))
                        .child(ove_color_icon(icon_asset))
                        .child(
                            div()
                                .min_w_0()
                                .flex_shrink(1.0)
                                .text_size(px(12.5))
                                .text_color(p.text)
                                .truncate()
                                .child(display_name),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(11.5))
                                .text_color(p.dim)
                                .truncate()
                                .child(dir),
                        )
                        .child(
                            div()
                                .id(("recent-file-rm", idx))
                                .w(px(18.))
                                .h(px(18.))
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
                // Group 2: Web
                .child(
                    div()
                        .h(px(22.))
                        .mt(px(8.))
                        .px(px(10.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.dim)
                        .child("Web"),
                )
                .when(recent.webs.is_empty(), |col| {
                    col.child(
                        div()
                            .px(px(12.))
                            .py(px(4.))
                            .text_size(px(11.5))
                            .text_color(p.dim)
                            .child("No recent pages"),
                    )
                })
                .children(recent.webs.iter().enumerate().map(|(idx, entry)| {
                    let u = entry.url.clone();
                    let u_rm = entry.url.clone();
                    let h = entry.display_host.clone();
                    let tip_url = entry.url.clone();
                    let group_name = SharedString::from(format!("recent-web-{idx}"));

                    div()
                        .id(("recent-web-row", idx))
                        .group(group_name.clone())
                        .h(px(24.))
                        .w_full()
                        .pl(px(12.))
                        .pr(px(6.))
                        .overflow_hidden()
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .tooltip(move |window, cx| Tooltip::new(tip_url.clone()).build(window, cx))
                        .hover(|s| s.bg(p.hover))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_web_tab(u.clone(), h.clone(), window, cx);
                        }))
                        .child(ove_color_icon("ove-icons/globe.svg"))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.5))
                                .text_color(p.text)
                                .truncate()
                                .child(entry.display_host.clone()),
                        )
                        .child(
                            div()
                                .id(("recent-web-rm", idx))
                                .w(px(18.))
                                .h(px(18.))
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
                                    this.remove_recent_web(&u_rm, cx);
                                }))
                                .child(ove_icon(IconName::X, 11., p.dim)),
                        )
                })),
        )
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

fn render_files_context_menu(
    wb: &OveWorkbench,
    target: FilesContextMenuTarget,
    pos: Point<Pixels>,
    window: &Window,
    p: OvePalette,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
    let item_count = match &target {
        FilesContextMenuTarget::Root => 3,
        FilesContextMenuTarget::Dir(_) => 4,
        FilesContextMenuTarget::File(_) => 2,
    };
    let menu_w = 136.0_f32;
    let menu_h = (item_count as f32) * 26.0 + 10.0;
    let viewport = window.viewport_size();
    let (effective_sidebar_w, _, _) = resolve_workbench_column_widths(
        f32::from(viewport.width),
        wb.show_sidebar,
        wb.layout_state.sidebar_width,
        wb.show_terminals,
        wb.layout_state.terminal_dock_width,
    );
    let panel_w = effective_sidebar_w.max(190.0);
    let panel_h = (f32::from(viewport.height) - 34.0 - 32.0 - 26.0).max(120.0);
    let (left_px, top_px) = compute_context_menu_origin(
        f32::from(pos.x),
        f32::from(pos.y) - 66.0,
        panel_w,
        panel_h,
        menu_w,
        menu_h,
    );

    let mut menu = div()
        .id("files-context-menu")
        .absolute()
        .left(px(left_px))
        .top(px(top_px))
        .w(px(menu_w))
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
                            this.begin_rename_target(dir_ren.clone(), window, cx);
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
                            this.begin_rename_target(file_ren.clone(), window, cx);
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

    menu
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
    error: Option<&str>,
    p: OvePalette,
) -> impl IntoElement {
    let icon_asset = if is_dir {
        "ove-icons/folder.svg"
    } else {
        "ove-icons/file.svg"
    };
    let has_err = error.is_some();
    let error_text = error.map(ToString::to_string);

    div()
        .id("tree-inline-input-wrap")
        .w_full()
        .flex()
        .flex_col()
        .child(
            div()
                .h(px(24.))
                .pl(px(6.))
                .pr(px(8.))
                .flex()
                .items_center()
                .children((0..depth).map(|_| {
                    div()
                        .w(px(14.))
                        .h(px(24.))
                        .flex_none()
                        .flex()
                        .items_stretch()
                        .pl(px(8.))
                        .child(div().w(px(1.)).h_full().bg(p.guide))
                }))
                .child(div().w(px(16.)).flex_none())
                .child(div().mr(px(6.)).flex_none().child(ove_color_icon(icon_asset)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(22.))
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
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&wb.file_action_input).appearance(false).bordered(false)),
                        ),
                ),
        )
        .when_some(error_text, |col, msg| {
            let err_left = 6.0 + (depth as f32) * 14.0 + 16.0;
            col.child(
                div()
                    .ml(px(err_left))
                    .mr(px(8.))
                    .mt(px(2.))
                    .mb(px(3.))
                    .px(px(6.))
                    .py(px(3.))
                    .rounded(px(4.))
                    .bg(rgb(0xF8E6E1))
                    .border_1()
                    .border_color(p.red)
                    .text_size(px(11.))
                    .text_color(p.red)
                    .whitespace_normal()
                    .child(msg),
            )
        })
}

fn render_delete_confirm_card(
    wb: &OveWorkbench,
    target: &str,
    p: OvePalette,
    cx: &mut Context<OveWorkbench>,
) -> impl IntoElement {
    let dirty_tabs = wb.dirty_tabs_for_delete_target(target);
    let has_dirty = !dirty_tabs.is_empty();
    let target_label = target.to_string();

    div()
        .id("file-delete-confirm-card")
        .mx(px(8.))
        .my(px(5.))
        .px(px(8.))
        .py(px(7.))
        .rounded(px(6.))
        .bg(rgb(0xF8EFE0))
        .border_1()
        .border_color(if has_dirty { p.amber } else { p.red })
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(11.5))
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
                            .text_size(px(11.))
                            .text_color(p.red)
                            .whitespace_normal()
                            .child("The following files have unsaved changes. Save or discard them before deleting:"),
                    )
                    .children(dirty_tabs.into_iter().map(|(tab_id, rel)| {
                        div()
                            .px(px(6.))
                            .py(px(3.))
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
                                    .text_size(px(11.))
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
                                    .py(px(1.))
                                    .rounded(px(3.))
                                    .cursor_pointer()
                                    .bg(p.accent_soft)
                                    .text_size(px(10.5))
                                    .text_color(p.accent2)
                                    .hover(|s| s.bg(p.hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.save_code_tab(tab_id, cx);
                                    }))
                                    .child("Save"),
                            )
                            .child(
                                div()
                                    .id(("del-dirty-discard", tab_id))
                                    .flex_none()
                                    .px(px(5.))
                                    .py(px(1.))
                                    .rounded(px(3.))
                                    .cursor_pointer()
                                    .bg(p.hover)
                                    .text_size(px(10.5))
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
                        .py(px(2.))
                        .rounded(px(4.))
                        .cursor_default()
                        .bg(p.hover)
                        .border_1()
                        .border_color(p.border)
                        .text_size(px(11.5))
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
                        .py(px(2.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .bg(p.red)
                        .text_size(px(11.5))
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
                        .py(px(2.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .bg(p.bg)
                        .border_1()
                        .border_color(p.border2)
                        .text_size(px(11.5))
                        .text_color(p.muted)
                        .hover(|s| s.bg(p.hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_file_tree_action(cx);
                        }))
                        .child("Cancel"),
                ),
        )
}

fn has_collapsed_ancestor(rel_path: &str, collapsed: &HashSet<String>) -> bool {
    let mut current = rel_path;
    while let Some((parent, _)) = current.rsplit_once('/') {
        if collapsed.contains(parent) {
            return true;
        }
        current = parent;
    }
    false
}

fn compute_dir_status_dots(diff: &GitDiffSummary) -> HashMap<String, FileChangeKind> {
    let mut map = HashMap::new();
    for stat in &diff.files {
        let mut cur = stat.path.as_str();
        while let Some((parent, _)) = cur.rsplit_once('/') {
            map.entry(parent.to_string()).or_insert(stat.kind);
            cur = parent;
        }
    }
    map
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
    use super::{compute_context_menu_origin, middle_elide_with_indices};

    #[::core::prelude::v1::test]
    fn context_menu_prefers_bottom_right_with_gap_and_flips_left_when_tight() {
        // Plenty of room on right and bottom -> opens at cursor + 6px gap.
        let (x, y) = compute_context_menu_origin(40.0, 80.0, 260.0, 500.0, 136.0, 114.0);
        assert_eq!((x, y), (46.0, 86.0));

        // Near right edge (180 + 6 + 136 = 322 > 254) -> flips left of cursor with 6px gap.
        let (x_left, y_down) = compute_context_menu_origin(180.0, 80.0, 260.0, 500.0, 136.0, 114.0);
        assert_eq!((x_left, y_down), (38.0, 86.0));
        assert!(x_left + 136.0 <= 180.0 - 6.0 + 0.01);

        // Near bottom edge -> flips above cursor with 6px gap.
        let (x_ok, y_up) = compute_context_menu_origin(40.0, 440.0, 260.0, 500.0, 136.0, 114.0);
        assert_eq!((x_ok, y_up), (46.0, 320.0));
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
