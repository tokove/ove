# ove UI Design & Architecture

## 1. Visual Language (Warm-Paper Editorial)

`ove` uses a warm daylight editorial color palette designed for long sessions across code, diffs, web previews, and terminals:

| Token | Hex / Value | Usage |
|---|---|---|
| `--bg` | `#FAF9F5` | Main canvas: code editor, active tab, diff view, terminal panes, search input, commit box |
| `--panel` | `#F3F1EA` | Titlebar (`34px`), left rail (`18%`), tab bar (`32px`), terminal bar (`32px`), browser address pill, status bar (`26px`) |
| `--hover` | `#EAE6DC` | Row / icon-button hover states, inactive pill badges |
| `--sel` | `#E6E1D5` | Secondary active surface |
| `--border` | `#E4DFD4` | 1px structural dividers |
| `--border2` | `#D9D3C6` | Control borders, active segmented button border, pane separators |
| `--guide` | `#E5E0D5` | 1px vertical indentation guides in the `Files` tree |
| `--text` / wordmark | `#2D2A24` / `#1F1D1A` | Primary ink & EB Garamond serif `ove` wordmark (`19px`) |
| `--muted` / `--dim` | `#857F72` / `#ACA698` | Secondary labels, inactive tabs, line numbers, path suffixes |
| `--accent` / `--accent2` | `#D97757` / `#C2603F` | Terracotta focus cues, focused terminal dot, active editor caret, primary actions |
| `--accentSoft` | `rgba(217,119,87,.13)` | Selected tree/git row fill & active `Diff` badge background |
| Diff Added / Removed | `#EAF1E1` / `#F8E6E1` | Dual-gutter line-by-line diff rows (`#DFEAD3` / `#F2D8D1` gutters) |
| Terminal Cursor | `#2D2A24` / `#B8B2A6` | Solid block when focused, 1px hollow outline when unfocused |

## 2. Three-Column Workbench Proportions & Embedded Assets

- **Embedded Assets**: Unmodified upstream `EBGaramond-Regular.otf` (`octaviopardo/EBGaramond12`, `Version 1.002`, SIL OFL 1.1; see [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md)) registered via `cx.text_system().add_fonts(...)`; 52 custom inline SVGs (warm-paper language/config/asset file icons, special folders for `src`, `.github`, `.vscode`, and `node_modules`, web/diff tab icons, and 10×10 `wc-min`/`wc-max`/`wc-close` controls) embedded in `OveAssets`; warm-paper syntax `HighlightTheme` (`#A54E33` keyword, `#8A6418` type, `#3F6A8A` function, `#5C7D3A` string, `#A0612B` number, `#A9A294` italic comment, `#8A5D99` macro, `#F2EFE6` active line).
- **Titlebar (`34px`)**: Embedded `EB Garamond` `ove` wordmark, workspace path pill, branch pill, draggable chrome spacer, Windows `46×34` minimize / maximize / close controls using `10×10` 1px-stroke SVGs. The native Windows folder picker restores a saved maximized window to its normal size when opened.
- **Left Column (`18%` / `259px`, resizable `190–420px`)**: `32px` segmented switcher (`Files` | `Diff [N]` for Git worktrees | `Search`), multi-color file/folder SVGs, `.gitignore`-aware file tree with `14px` vertical guides, Git diff summary & per-file `+/-` list + Commit box, and `Search` input (`Search files` in Files mode, `Search or enter a URL` in Web mode) with soft terracotta focus halo + `Recent` shortcuts. The Files panel can initialize Git. Diff provides the current branch's history and explicit pull and push actions. The branch picker also creates branches.
- **Center Column (`52%`, flexible)**: Single unified `32px` tab bar shared by Code, Web, and Diff tabs. Active tab (`33px`, `-1px` bottom margin) merges seamlessly into `#FAF9F5`. Code tabs use GPUI Kit's `Editor` with warm-paper syntax colors; Web tabs render a `34px` browser navigation bar (`←`, `→`, `↻`, `#F3F1EA` URL pill, `</>`, `↗`) above the lazy-initialized Wry/WebView2 child surface.
- **Right Column (`30%` / `432px`, resizable `260–1080px`)**: `32px` terminal header (`>_ Terminal [count]`, tmux-style split right `Columns2` / split down `Rows2`) over recursive GPUI Kit `v_resizable`/`h_resizable` terminal panes starting with a single terminal by default (`24px` pane headers with focus dot and per-pane split right / split down / `×` close controls, GPU-rendered `alacritty_terminal` grids with isolated wide CJK glyph positioning, ConPTY on Windows).
- **Status Bar (`26px`)**: Sidebar toggle at the far left, Git branch, warning/changed count, error count (`0`), spacer, contextual right-side readout (`host · 200 OK` / `Ln X, Col Y` / `+A −R`), language, `UTF-8`, `LF`, and terminal dock toggle at the far right.

## 3. Modular Workspace Layout

- `crates/ove-core`: Platform-agnostic file index, unified search/URL classifier, Git status & line diff, split tree persistence, unified tab manager, and performance telemetry. On Windows, workspaces opened through a WSL share run Git in the corresponding distribution.
- `crates/ove-terminal`: `alacritty_terminal 0.26` session manager with Windows ConPTY + Win32 Job Object process-tree cleanup (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), atomic wakeup coalescing (~60Hz UI budget), isolated wide CJK cell runs, and VT100/xterm key encoding.
- `crates/ove-web`: Lazy-initialized Wry/WebView2 host (`gpui-webview 0.11` + `lb-wry 0.53`), async Windows initialization via `window.spawn` + `build_as_child_async` (avoiding Win32 `wait_with_pump` GPUI borrow re-entrancy), and automatic native hide + `focus_parent()` on tab switch.
- `crates/ove-app`: GPUI Kit workbench binary (`ove`) combining all modules with the Warm-Paper Editorial interface.
