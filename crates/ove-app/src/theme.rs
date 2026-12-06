use std::borrow::Cow;
use std::sync::Arc;

use gpui_kit::assets::{Assets, IconName, icon_assets};
use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::*;

/// Unmodified upstream EB Garamond Regular OpenType font (`Version 1.002`)
/// sourced from `https://github.com/octaviopardo/EBGaramond12`
/// (`fonts/otf/EBGaramond-Regular.otf`, commit `106a4a6d377987459ae5e68673a4570f13b957fb`),
/// licensed under SIL OFL 1.1 (`licenses/EB-Garamond-OFL-1.1.txt`).
const EB_GARAMOND_OTF: &[u8] = include_bytes!("../assets/EBGaramond-Regular.otf");

/// Embedded custom SVG assets (file/folder icons and 10×10 Windows window controls).
const CUSTOM_SVGS: &[(&str, &[u8])] = &[
    (
        "ove-icons/folder.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#9A9385" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/></svg>"##,
    ),
    (
        "ove-icons/folder-open.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#9A9385" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2"/></svg>"##,
    ),
    (
        "ove-icons/rs.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M13.98 7.53 L15.39 7.65 L15.39 8.35 L13.98 8.47 L13.70 9.86 L14.96 10.50 L14.69 11.15 L13.35 10.72 L12.56 11.90 L13.48 12.98 L12.98 13.48 L11.90 12.56 L10.72 13.35 L11.15 14.69 L10.50 14.96 L9.86 13.70 L8.47 13.98 L8.35 15.39 L7.65 15.39 L7.53 13.98 L6.14 13.70 L5.50 14.96 L4.85 14.69 L5.28 13.35 L4.10 12.56 L3.02 13.48 L2.52 12.98 L3.44 11.90 L2.65 10.72 L1.31 11.15 L1.04 10.50 L2.30 9.86 L2.02 8.47 L0.61 8.35 L0.61 7.65 L2.02 7.53 L2.30 6.14 L1.04 5.50 L1.31 4.85 L2.65 5.28 L3.44 4.10 L2.52 3.02 L3.02 2.52 L4.10 3.44 L5.28 2.65 L4.85 1.31 L5.50 1.04 L6.14 2.30 L7.53 2.02 L7.65 0.61 L8.35 0.61 L8.47 2.02 L9.86 2.30 L10.50 1.04 L11.15 1.31 L10.72 2.65 L11.90 3.44 L12.98 2.52 L13.48 3.02 L12.56 4.10 L13.35 5.28 L14.69 4.85 L14.96 5.50 L13.70 6.14Z" fill="#C8613A"/><circle cx="8" cy="8" r="4.7" fill="#FAF9F5"/><path d="M5.9 10.8V5.3h2.3a1.5 1.5 0 0 1 0 3H5.9M8.1 8.3l2.2 2.5" fill="none" stroke="#C8613A" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
    ),
    (
        "ove-icons/toml.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M4.5 2H2.5v12h2M11.5 2h2v12h-2" fill="none" stroke="#9C7A55" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/><path d="M5.5 5.2h5M8 5.2v6" fill="none" stroke="#9C7A55" stroke-width="1.5" stroke-linecap="round"/></svg>"##,
    ),
    (
        "ove-icons/md.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><rect x="1" y="3.5" width="14" height="9" rx="1.6" fill="none" stroke="#557A99" stroke-width="1.2"/><path d="M3.6 10.2V5.8l1.7 2.1L7 5.8v4.4M10.8 5.8v4.2M9.2 8.6l1.6 1.6 1.6-1.6" fill="none" stroke="#557A99" stroke-width="1.15" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
    ),
    (
        "ove-icons/lock.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><rect x="3" y="7" width="10" height="7.5" rx="1.5" fill="#A39C8D"/><path d="M5.2 7V5a2.8 2.8 0 0 1 5.6 0v2" fill="none" stroke="#A39C8D" stroke-width="1.4"/><circle cx="8" cy="10.6" r="1.1" fill="#FAF9F5"/></svg>"##,
    ),
    (
        "ove-icons/git.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M8 1 15 8 8 15 1 8Z" fill="#E0583A"/><path d="M6.2 4.6v6.4M6.2 6.5 9.8 8.6" fill="none" stroke="#ffffff" stroke-width="1.1" stroke-linecap="round"/><circle cx="6.2" cy="4.8" r="1.05" fill="#ffffff"/><circle cx="6.2" cy="10.9" r="1.05" fill="#ffffff"/><circle cx="9.9" cy="8.7" r="1.05" fill="#ffffff"/></svg>"##,
    ),
    (
        "ove-icons/img.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><rect x="1.5" y="2.5" width="13" height="11" rx="1.8" fill="none" stroke="#9A72B5" stroke-width="1.2"/><circle cx="5.6" cy="6.2" r="1.3" fill="#9A72B5"/><path d="M2.2 12.4 6.4 8.6l2.4 2.1 2-1.7 3.4 3" fill="none" stroke="#9A72B5" stroke-width="1.2" stroke-linejoin="round"/></svg>"##,
    ),
    (
        "ove-icons/ghf.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M1.5 3.5a1 1 0 0 1 1-1h3.4l1.4 1.5h6.2a1 1 0 0 1 1 1v8a1 1 0 0 1-1 1H2.5a1 1 0 0 1-1-1z" fill="none" stroke="#9A9385" stroke-width="1.2"/><path d="M9.8 13.4v-1.3c0-.5.2-.8.4-1-1.3-.1-2.4-.6-2.4-2.3 0-.5.2-.9.5-1.2-.1-.2-.2-.7 0-1.3 0 0 .4-.1 1.3.5a4.3 4.3 0 0 1 2.3 0c.9-.6 1.3-.5 1.3-.5.2.6.1 1.1 0 1.3.3.3.5.7.5 1.2 0 1.7-1.1 2.2-2.4 2.3.3.2.4.6.4 1.1v1.2" fill="#FAF9F5" stroke="#6E675B" stroke-width="0.9" stroke-linejoin="round"/></svg>"##,
    ),
    (
        "ove-icons/globe.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#7A8C9A" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20M2 12h20"/></svg>"##,
    ),
    (
        "ove-icons/diffi.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#B47A22" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3v14M5 10h14M5 21h14"/></svg>"##,
    ),
    (
        "ove-icons/file.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#857F72" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/></svg>"##,
    ),
    (
        "ove-icons/wc-min.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10" fill="none" stroke="currentColor" stroke-width="1"><path d="M0 5.5h10"/></svg>"##,
    ),
    (
        "ove-icons/wc-max.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10" fill="none" stroke="currentColor" stroke-width="1"><rect x="0.5" y="0.5" width="9" height="9" rx="1.2"/></svg>"##,
    ),
    (
        "ove-icons/wc-close.svg",
        br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10" fill="none" stroke="currentColor" stroke-width="1"><path d="M0.5 0.5l9 9M9.5 0.5l-9 9"/></svg>"##,
    ),
];

icon_assets!(
    OveExtraIcons,
    [
        ArrowLeft,
        ArrowRight,
        Bug,
        Check,
        ChevronDown,
        ChevronRight,
        ChevronUp,
        CircleX,
        Code,
        Columns2,
        Copy,
        Diff,
        Ellipsis,
        ExternalLink,
        FilePlus,
        FileText,
        Folder,
        FolderOpen,
        FolderPlus,
        GitBranch,
        GitPullRequest,
        Globe,
        Info,
        Menu,
        PanelLeft,
        Pencil,
        Play,
        Plus,
        RefreshCw,
        RotateCw,
        Rows2,
        Search,
        Square,
        Terminal,
        TriangleAlert,
        X,
        ZoomIn,
        ZoomOut,
    ]
);

/// Asset source combining `ove`'s embedded multi-color SVGs, Lucide UI chrome icons,
/// and GPUI Kit's internal component icons.
pub struct OveAssets;

impl AssetSource for OveAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = CUSTOM_SVGS.iter().find(|(k, _)| *k == path) {
            return Ok(Some(Cow::Borrowed(*bytes)));
        }
        if let Some(data) = OveExtraIcons.load(path)? {
            return Ok(Some(data));
        }
        Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut items: Vec<SharedString> = CUSTOM_SVGS
            .iter()
            .filter(|(k, _)| k.starts_with(path))
            .map(|(k, _)| SharedString::from(*k))
            .collect();
        items.extend(OveExtraIcons.list(path)?);
        items.extend(Assets.list(path)?);
        Ok(items)
    }
}

/// Warm-paper editorial color palette for `ove`.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
pub struct OvePalette {
    pub bg: Hsla,            // --bg: #FAF9F5
    pub panel: Hsla,         // --panel: #F3F1EA
    pub hover: Hsla,         // --hover: #EAE6DC
    pub sel: Hsla,           // --sel: #E6E1D5
    pub border: Hsla,        // --border: #E4DFD4
    pub border2: Hsla,       // --border2: #D9D3C6
    pub guide: Hsla,         // --guide: #E5E0D5
    pub text: Hsla,          // --text: #2D2A24
    pub wordmark: Hsla,      // #1F1D1A
    pub muted: Hsla,         // --muted: #857F72
    pub dim: Hsla,           // --dim: #ACA698
    pub accent: Hsla,        // --accent: #D97757
    pub accent2: Hsla,       // --accent2: #C2603F
    pub accent_soft: Hsla,   // --accentSoft: rgba(217,119,87,.13)
    pub accent_border: Hsla, // rgba(217,119,87,.38)
    pub accent_ring: Hsla,   // rgba(217,119,87,.55)
    pub green: Hsla,         // --green: #557F3E
    pub amber: Hsla,         // --amber: #B47A22
    pub red: Hsla,           // --red: #B9493A
    pub blue: Hsla,          // --blue: #4A6E8F
    pub violet: Hsla,        // --violet: #8A5D99
    pub untracked: Hsla,     // #4E8A6E
    pub close_red: Hsla,     // #C42B1C
    pub ok_dot: Hsla,        // #7FA36A

    // Diff view tokens
    pub diff_add_bg: Hsla,     // #EAF1E1
    pub diff_add_gutter: Hsla, // #DFEAD3
    pub diff_del_bg: Hsla,     // #F8E6E1
    pub diff_del_gutter: Hsla, // #F2D8D1
    pub diff_hunk_bg: Hsla,    // #F1EEE6

    // Terminal tokens
    pub term_text: Hsla,          // #4A463F
    pub term_cursor_solid: Hsla,  // #2D2A24
    pub term_cursor_hollow: Hsla, // #B8B2A6
}

impl OvePalette {
    pub fn warm_paper() -> Self {
        Self {
            bg: rgb(0xFAF9F5).into(),
            panel: rgb(0xF3F1EA).into(),
            hover: rgb(0xEAE6DC).into(),
            sel: rgb(0xE6E1D5).into(),
            border: rgb(0xE4DFD4).into(),
            border2: rgb(0xD9D3C6).into(),
            guide: rgb(0xE5E0D5).into(),
            text: rgb(0x2D2A24).into(),
            wordmark: rgb(0x1F1D1A).into(),
            muted: rgb(0x615C51).into(),
            dim: rgb(0x706A5E).into(),
            accent: rgb(0xD97757).into(),
            accent2: rgb(0xAF4F30).into(),
            accent_soft: rgba(0xD9775721).into(),
            accent_border: rgba(0xD9775761).into(),
            accent_ring: rgba(0xD977578C).into(),
            green: rgb(0x456F2E).into(),
            amber: rgb(0x8E5B10).into(),
            red: rgb(0xB9493A).into(),
            blue: rgb(0x4A6E8F).into(),
            violet: rgb(0x7B508A).into(),
            untracked: rgb(0x3D755A).into(),
            close_red: rgb(0xC42B1C).into(),
            ok_dot: rgb(0x7FA36A).into(),

            diff_add_bg: rgb(0xEAF1E1).into(),
            diff_add_gutter: rgb(0xDFEAD3).into(),
            diff_del_bg: rgb(0xF8E6E1).into(),
            diff_del_gutter: rgb(0xF2D8D1).into(),
            diff_hunk_bg: rgb(0xF1EEE6).into(),

            term_text: rgb(0x4A463F).into(),
            term_cursor_solid: rgb(0x2D2A24).into(),
            term_cursor_hollow: rgb(0xB8B2A6).into(),
        }
    }
}

/// Registers the embedded unmodified upstream EB Garamond OpenType font (SIL OFL 1.1).
pub fn register_ove_fonts(cx: &mut App) {
    if let Err(err) = cx
        .text_system()
        .add_fonts(vec![Cow::Borrowed(EB_GARAMOND_OTF)])
    {
        log::warn!("failed to register embedded EB Garamond font: {err:#}");
    }
}

/// Renders a crisp monochrome Lucide UI icon.
pub fn ove_icon(name: IconName, size_px: f32, color: Hsla) -> Svg {
    svg()
        .path(name.path())
        .flex_none()
        .w(px(size_px))
        .h(px(size_px))
        .text_color(color)
}

/// Renders a monochrome custom SVG from `OveAssets` (used for exact 10×10 Windows controls).
pub fn ove_custom_svg(asset_path: &'static str, size_px: f32, color: Hsla) -> Svg {
    svg()
        .path(asset_path)
        .flex_none()
        .w(px(size_px))
        .h(px(size_px))
        .text_color(color)
}

/// Renders an embedded multi-color 14×14 SVG file/tab icon (`rs`, `toml`, `md`,
/// `lock`, `git`, `img`, `ghf`, `folder`, `folder-open`, `globe`, `diffi`).
pub fn ove_color_icon(asset_path: &'static str) -> Img {
    img(asset_path).flex_none().w(px(14.)).h(px(14.))
}

/// Maps a file or folder name to its embedded SVG icon asset path.
pub fn file_icon_asset(name: &str, ext: Option<&str>, is_dir: bool, collapsed: bool) -> &'static str {
    if is_dir {
        return if name == ".github" {
            "ove-icons/ghf.svg"
        } else if collapsed {
            "ove-icons/folder.svg"
        } else {
            "ove-icons/folder-open.svg"
        };
    }
    if name == ".gitignore" || name == ".gitattributes" {
        return "ove-icons/git.svg";
    }
    if name.ends_with(".lock") {
        return "ove-icons/lock.svg";
    }
    match ext {
        Some("rs") => "ove-icons/rs.svg",
        Some("toml" | "yaml" | "yml" | "json") => "ove-icons/toml.svg",
        Some("md" | "markdown" | "mdx") => "ove-icons/md.svg",
        Some("png" | "jpg" | "jpeg" | "svg" | "ico" | "webp" | "gif") => "ove-icons/img.svg",
        _ => "ove-icons/file.svg",
    }
}

/// Warm-paper syntax highlight theme for GPUI Kit's `Editor`.
const OVE_HIGHLIGHT_THEME_JSON: &str = r##"{
  "name": "ove Warm Paper",
  "appearance": "light",
  "style": {
    "editor.foreground": "#2D2A24",
    "editor.background": "#FAF9F5",
    "editor.gutter.background": "#FAF9F5",
    "editor.active_line.background": "#F2EFE6",
    "editor.line_number": "#756F62",
    "editor.active_line_number": "#2D2A24",
    "editor.invisible": "#C2BBB0",
    "conflict": "#B9493A",
    "created": "#456F2E",
    "deleted": "#B9493A",
    "hidden": "#706A5E",
    "hint": "#7B508A",
    "modified": "#8E5B10",
    "predictive": "#706A5E",
    "warning": "#8E5B10",
    "syntax": {
      "attribute": { "color": "#7B508A" },
      "boolean": { "color": "#A54E33" },
      "comment": { "color": "#716B5E", "font_style": "italic" },
      "comment.doc": { "color": "#716B5E", "font_style": "italic" },
      "constant": { "color": "#945420" },
      "constructor": { "color": "#825C12" },
      "embedded": { "color": "#2D2A24" },
      "emphasis": { "font_style": "italic" },
      "emphasis.strong": { "font_weight": 700 },
      "enum": { "color": "#825C12" },
      "function": { "color": "#375E7C" },
      "hint": { "color": "#615C51" },
      "keyword": { "color": "#A54E33" },
      "label": { "color": "#7B508A" },
      "link_text": { "color": "#375E7C" },
      "link_uri": { "color": "#3D6182" },
      "number": { "color": "#945420" },
      "operator": { "color": "#615B4E" },
      "predictive": { "color": "#706A5E" },
      "preproc": { "color": "#7B508A" },
      "primary": { "color": "#2D2A24" },
      "property": { "color": "#5C564B" },
      "punctuation": { "color": "#615B4E" },
      "punctuation.bracket": { "color": "#615B4E" },
      "punctuation.delimiter": { "color": "#615B4E" },
      "punctuation.list_marker": { "color": "#A54E33" },
      "punctuation.special": { "color": "#7B508A" },
      "string": { "color": "#456F2E" },
      "string.escape": { "color": "#945420" },
      "string.regex": { "color": "#456F2E" },
      "string.special": { "color": "#456F2E" },
      "string.special.symbol": { "color": "#7B508A" },
      "tag": { "color": "#A54E33" },
      "tag.doctype": { "color": "#615C51" },
      "text.code.span": { "color": "#375E7C" },
      "text.literal": { "color": "#456F2E" },
      "title": { "color": "#1F1D1A", "font_weight": 600 },
      "type": { "color": "#825C12" },
      "variable": { "color": "#2D2A24" }
    }
  }
}"##;

pub fn build_ove_highlight_theme() -> HighlightTheme {
    serde_json::from_str(OVE_HIGHLIGHT_THEME_JSON)
        .expect("OVE_HIGHLIGHT_THEME_JSON must deserialize into HighlightTheme")
}

/// Synchronizes GPUI Kit's global `Theme` and syntax `HighlightTheme` to `ove`'s warm-paper palette.
pub fn apply_ove_theme(cx: &mut App) {
    Theme::change(ThemeMode::Light, None, cx);
    let p = OvePalette::warm_paper();
    let highlight = Arc::new(build_ove_highlight_theme());

    Theme::update(cx, |theme| {
        theme.font_size = px(12.5);
        theme.mono_font_size = px(12.5);
        theme.highlight_theme = highlight;
        #[cfg(target_os = "windows")]
        {
            theme.font_family = "Segoe UI Variable Text".into();
            theme.mono_font_family = "Cascadia Code".into();
        }
        #[cfg(not(target_os = "windows"))]
        {
            theme.mono_font_family = "monospace".into();
        }

        let c = &mut theme.colors;
        c.background = p.bg;
        c.foreground = p.text;
        c.border = p.border;
        c.input = p.border2;
        c.ring = p.accent_ring;
        c.caret = p.accent;
        c.selection = p.accent_soft;
        c.muted = p.panel;
        c.muted_foreground = p.muted;
        c.accent = p.hover;
        c.accent_foreground = p.text;
        c.primary = p.accent;
        c.primary_hover = p.accent2;
        c.primary_active = p.accent2;
        c.primary_foreground = rgb(0xFFFFFF).into();
        c.secondary = p.panel;
        c.secondary_hover = p.hover;
        c.secondary_active = p.sel;
        c.secondary_foreground = p.text;
        c.sidebar = p.panel;
        c.sidebar_foreground = p.text;
        c.sidebar_border = p.border;
        c.sidebar_accent = p.hover;
        c.sidebar_accent_foreground = p.text;
        c.tab_bar = p.panel;
        c.tab = p.panel;
        c.tab_foreground = p.muted;
        c.tab_active = p.bg;
        c.tab_active_foreground = p.text;
        c.title_bar = p.panel;
        c.title_bar_border = p.border;
        c.status_bar = p.panel;
        c.status_bar_border = p.border;
        c.popover = p.bg;
        c.popover_foreground = p.text;
        c.list = p.panel;
        c.list_hover = p.hover;
        c.list_active = p.accent_soft;
        c.list_active_border = p.accent_border;
        c.scrollbar = rgba(0x00000000).into();
        c.scrollbar_thumb = rgba(0xACA69855).into();
        c.scrollbar_thumb_hover = rgba(0x857F7288).into();
        c.danger = p.red;
        c.success = p.green;
        c.warning = p.amber;
        c.info = p.blue;
        c.drag_border = p.accent;
    });
    Theme::sync_base(cx);
}

#[cfg(test)]
mod tests {
    use super::{CUSTOM_SVGS, EB_GARAMOND_OTF, build_ove_highlight_theme};

    #[::core::prelude::v1::test]
    fn parses_ove_highlight_theme_and_embeds_eb_garamond() {
        let theme = build_ove_highlight_theme();
        assert_eq!(theme.name, "ove Warm Paper");
        assert!(theme.style.editor_background.is_some());
        assert!(theme.style.editor_active_line.is_some());
        assert!(theme.style.syntax.keyword.is_some());
        assert_eq!(&EB_GARAMOND_OTF[..4], b"OTTO");
        assert_eq!(EB_GARAMOND_OTF.len(), 316_832);
        assert_eq!(CUSTOM_SVGS.len(), 15);
    }

    fn relative_luminance(hex: u32) -> f64 {
        let lin = |ch: u32| {
            let c = f64::from(ch & 0xFF) / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(hex >> 16) + 0.7152 * lin(hex >> 8) + 0.0722 * lin(hex)
    }

    fn contrast_ratio(fg: u32, bg: u32) -> f64 {
        let l1 = relative_luminance(fg);
        let l2 = relative_luminance(bg);
        (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
    }

    #[::core::prelude::v1::test]
    fn warm_paper_text_and_comment_tokens_meet_wcag_aa_contrast() {
        const BG: u32 = 0xFAF9F5;
        const PANEL: u32 = 0xF3F1EA;
        // Comment, line number, dim, muted, and semantic accents all meet >= 4.5:1 on bg/panel.
        assert!(contrast_ratio(0x716B5E, BG) >= 4.5);
        assert!(contrast_ratio(0x756F62, BG) >= 4.5);
        assert!(contrast_ratio(0x706A5E, BG) >= 4.5);
        assert!(contrast_ratio(0x706A5E, PANEL) >= 4.5);
        assert!(contrast_ratio(0x615C51, PANEL) >= 4.5);
        assert!(contrast_ratio(0xAF4F30, PANEL) >= 4.5);
        assert!(contrast_ratio(0x456F2E, PANEL) >= 4.5);
        assert!(contrast_ratio(0x8E5B10, PANEL) >= 4.5);
    }
}
