# Windows Release Build & Technical Verification Guide

## 0. 开源发布验收清单（Release Acceptance Checklist）

| 编号 | 验收项 | 状态 | 说明与验证依据 |
|---|---|---|---|
| ① | **MSRV 与锁定依赖一致** | `[x]` 已完成 | 审计 `Cargo.lock` 全部 938 个依赖包：`notify-types 2.3.1` 要求 `1.91`（跨平台/Windows），`oo7 0.6.0` 要求 `1.92`（Linux）。根 `Cargo.toml` 已统一声明 `rust-version = "1.92"`，同步更新 `README.md`、`CONTRIBUTING.md` 与 CI。 |
| ② | **非 ASCII / 中文文件名 Git Diff** | `[x]` 已完成 | `crates/ove-core/src/git.rs` 统一使用 `git -c core.quotepath=false` 与 `status --porcelain=v1 -z -uall` / `diff HEAD --numstat -z`（NUL 分隔解析），避免八进制转义；已补真实 Git 仓库回归测试（强制 `core.quotepath=true`，覆盖 `中文.txt` 修改 + `HEAD` 读取、`待删除.txt` 删除、`子目录/新 文件.txt` 新增、`原名.txt -> 新名.txt` 重命名）。 |
| ③ | **内嵌字体来源核实与第三方许可声明** | `[x]` 已完成 | `crates/ove-app/assets/EBGaramond-Regular.otf` 已替换为上游无修改原版（`octaviopardo/EBGaramond12` `fonts/otf/EBGaramond-Regular.otf`，commit `106a4a6d377987459ae5e68673a4570f13b957fb`，`Version 1.002`，`316,832` 字节，SHA-256 `8d618a6bc6e1f4444e1990c39770a62ccbc29394e57afcc58acd530c16489275`，SIL OFL 1.1）。已补齐根目录 [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md) 与 [licenses/](../licenses/)（`EB-Garamond-OFL-1.1.txt`、`LICENSE-LUCIDE.txt`、`LICENSE-APACHE-2.0.txt`、`LICENSE-MPL-2.0.txt`），并在 CI 与 `build-release.ps1` 中校验/随包打包。 |
| ④-a | **CI 自动化流水线** | `[x]` 已完成 | 新增 [.github/workflows/ci.yml](../.github/workflows/ci.yml)：`linux-check-and-test`（`ubuntu-latest` 锁定检查与测试）+ `windows-release`（`windows-latest` 锁定 Release 构建、Release 模式下全工作区单元/Git/ConPTY 测试、以及随 `ove.exe` 打包 `LICENSE` / `THIRD_PARTY_NOTICES.md` / `licenses/` 的 artifact）。 |
| ④-b | **Windows 11 Release 实机验收** | `[ ]` 待实测 | 在 Windows 11 实机运行 CI 产物（`ove-windows-x86_64`）或本机构建的 `ove.exe`，完成 WebView2 嵌入/焦点、ConPTY + Job Object 清理、双终端持续输出压力与真实 Git 仓库验证，并回填第 5 节实测表。 |

## 1. Prerequisites on Windows 11

To compile and run the native Windows Release binary (`x86_64-pc-windows-msvc`):

1. **Git for Windows** (`git.exe` in `PATH`)
2. **Visual Studio 2022 Build Tools** with **Desktop development with C++** + **Windows 10/11 SDK**
3. **Rust `1.92+` (`x86_64-pc-windows-msvc`)** via `rustup`
4. **Microsoft Edge WebView2 Runtime** (pre-installed on Windows 11; verified `157.0.4341.60` on this host)

If the Windows host does not yet have MSVC + Rust installed, run (optionally placing caches on `D:` to protect `C:`):

```powershell
.\scripts\setup-windows.ps1 -CacheDrive D
```

## 2. Build Windows Release Binary & Verify Redistribution Notices

From PowerShell on Windows (inside the `ove` repository root):

```powershell
.\scripts\build-release.ps1
```

Or manually:

```powershell
cargo build --locked --release --bin ove
cargo test --locked --release --workspace
```

Output executable: `target\release\ove.exe` (or `$env:CARGO_TARGET_DIR\release\ove.exe`).

When packaging or redistributing a Windows Release bundle, include the following files alongside `ove.exe` (automatically staged by `.github/workflows/ci.yml` and checked by `scripts\build-release.ps1`):

- `ove.exe`
- `LICENSE`
- `THIRD_PARTY_NOTICES.md`
- `licenses\` (`EB-Garamond-OFL-1.1.txt`, `LICENSE-LUCIDE.txt`, `LICENSE-APACHE-2.0.txt`, `LICENSE-MPL-2.0.txt`)

## 3. Run the First Technical Verification Prototype

Run the helper script, which starts a concurrent local HTTP server at `http://localhost:3000/` (serving `/`, `/page2`, `/spa`, and non-blocking 8s `/slow`) and launches `ove.exe` with telemetry logging enabled:

```powershell
.\scripts\verify-prototype.ps1 -RepoPath "D:\path\to\your\git-repo"
```

To keep the concurrent test server running while restarting `ove.exe` multiple times, pass `-ServerOnly`:

```powershell
.\scripts\verify-prototype.ps1 -ServerOnly
```

Or launch directly:

```powershell
.\target\release\ove.exe "D:\path\to\your\git-repo" --dump-telemetry ".\bench-results\ove-telemetry.json"
```

## 4. Technical Verification Checklist (`AGENTS.md`)

1. **Cold Start to Editable**
   - Launch `ove.exe` directly on a real Git repository.
   - Confirm window opens directly into an editable code tab while indexing and Git status finish in the background.
   - Record `Cold XXms` from the status bar (and `cold_start_to_editable_ms` in `bench-results\ove-telemetry.json`).
2. **Unified Search (`Search files or enter a URL`)**
   - Press `Ctrl+P` (or click `Search`). Confirm input starts empty with placeholder `Search files or enter a URL`.
   - Type a filename/path (e.g. `workbench.rs`): confirm instant matches and record `MATCHES` latency (`ms`).
   - Type `localhost:3000` and press `Enter`: confirm WebView2 lazily initializes on first Web tab open in the shared center tab bar without crashing and renders the local test page.
3. **Codex-Style Web Tabs: Non-Blocking Load, Focus Respect, SPA Sync & Close-While-Loading**
   - **Non-blocking loading**: Open `localhost:3000/slow` (8s concurrent delay). While it loads (`Loading…`), switch to a Code tab and verify typing and scrolling stay responsive.
   - **Immediate typing + DOM/scroll state preservation**: On `localhost:3000/`, type into `<input id="probe">`, increment the click counter, and scroll midway down (note the floating `Scroll Y` and `Request #`). Switch to a Code tab: confirm WebView2 hides cleanly (no z-order bleed) and the very first keystroke types directly into the editor without an extra click. Switch back to the Web tab: confirm input value, click count, `Request #`, and scroll offset remain intact without reloading.
   - **Respect subsequent clicks**: Switch from Web → Code and immediately click a Terminal pane (or Search/address bar): confirm keyboard focus stays where you clicked and the editor does not steal focus back.
   - **Browser controls & SPA navigation**: Edit the address bar and press `Enter`; navigate to `/page2` (full reload) and `/spa` (click `pushState`, `replaceState`, `#hash` buttons). Confirm the address bar, tab title, loading indicator, and `← Back` / `→ Forward` / `↻ Reload` track WebView2 native events accurately (without reloading `/spa`), and typing in a focused address bar is never overwritten by page navigation events.
   - **Close while loading, then reopen (both kinds)**:
     - **Kind A (Component startup / `Pending`)**: Enter `localhost:3000` and immediately close the web tab while `"Initializing WebView2…"` / `Starting…` is still shown, then immediately reopen `localhost:3000` → confirm no crash and clean render.
     - **Kind B (Network request in flight / `/slow`)**: Open `localhost:3000/slow`, close the tab before the 8s response arrives, then immediately open `localhost:3000/` → confirm `/` loads immediately (concurrent server not blocked) and behaves normally.
   - **Empirical cleanup check**: After repeated open/close cycles (including Kind A & Kind B) and exiting `ove.exe`, inspect Task Manager / `Get-Process msedgewebview2` to verify WebView2 processes and child surfaces clean up cleanly (only confirm "zero leak" after this real Windows Release check).
4. **Split Terminals (ConPTY, tmux-style Horizontal & Vertical), Focus, CJK, Resize & `Ctrl+C`**
   - Confirm startup opens with a single PowerShell/ConPTY terminal on the right, and no extra black Windows Console window appears when double-clicking `ove.exe`.
   - Test mixed Chinese + English terminal output (`echo "中文abc测试123"`): verify crisp non-overlapping alignment and accurate cursor positioning.
   - Use the terminal header or per-pane split buttons (or `Ctrl+Shift+D` / `Ctrl+\` for left-right split, `Ctrl+Shift+E` / `Ctrl+Shift+\` for top-bottom split) to open a second terminal side-by-side or stacked; drag dividers to confirm PTY rows/cols resize cleanly (`$Host.UI.RawUI.WindowSize`).
   - Verify ANSI colors (`ls` / `cargo test`), fullscreen TUI (e.g. `vim` / `htop` / `codex`), and `Ctrl+C` interrupting a running command.
   - Run a continuous output loop in two split terminals simultaneously:
     ```powershell
     for ($i=1; $i -le 100000; $i++) { Write-Host "line $i payload=0123456789abcdef" }
     ```
   - While **both terminals continuously stream output**, type rapidly in the center Code editor, scroll the file up/down, and switch between Code and Web tabs. Record `Frame p95` and subjective responsiveness.
5. **Pane & App Shutdown Cleanup**
   - Close one terminal pane (`×`): verify its shell process exits in Task Manager (`Get-Process pwsh,powershell`).
   - Quit `ove`: verify zero orphaned shell processes remain, then reopen `ove` to verify split layout restoration with fresh shells.
6. **Git Diff Workflow Check (including Non-ASCII / Chinese Filenames)**
   - Modify a tracked file (and a UTF-8 non-ASCII filename such as `中文.txt`) from either terminal (`Add-Content README.md "test"; Add-Content 中文.txt "新增一行"`).
   - Confirm left `Diff` badge and per-file `+N −M` counts refresh automatically with unescaped filenames (`中文.txt`, not `\344\270\255...`); click the file to inspect the line-by-line diff against `HEAD` in the center.
   - Modify an open file with unsaved edits from the terminal: confirm `ove` preserves the unsaved editor buffer and displays the disk-conflict comparison banner.

## 5. Windows Release Runtime Measurements

| Metric (Windows 11, Real Git Repo) | ove (Windows Release) | Notes |
|---|---:|---|
| Cold start -> first editable input (ms) | _Pending Windows run_ | Read `cold_start_to_editable_ms` |
| File search latency (`Search` keystroke -> results, ms) | _Pending Windows run_ | Read `last_search_ms` |
| Typing & scrolling responsiveness (Frame p95, ms) | _Pending Windows run_ | Read `frame_p95_ms` |
| Dual-terminal continuous output while typing/scrolling/switching tabs | _Pending Windows run_ | Record `p95` + visual stutter check |
| Web tab switch + focus handoff (`WebView2 <-> Editor <-> Terminal`) | _Pending Windows run_ | Check zero bleed, immediate typing, and click respect |
| Close-while-loading (`Pending` & `/slow`) + reopen + WebView2 cleanup | _Pending Windows run_ | Verify no crash, instant `/` reopen, and empirical process/resource cleanup |

## 6. Current Verification Status & Known Open Items

- **Verified on WSL2 Linux (`rustc 1.97.1`, locked offline)**:
  - Workspace compilation & binary build (`cargo check --locked --workspace --offline`, `cargo build --locked --bin ove --offline`)
  - Full workspace unit & integration tests (`cargo test --locked --workspace --offline`, 23/23 passed):
    - `ove-core` (10/10): search/URL classification, fuzzy ranking, file tree index, line diff, real Git repo non-ASCII (`中文.txt` modify + `HEAD` read / delete / untracked subdir+space / rename with `core.quotepath=true`), single-default & nested tmux split layout JSON persistence, unified tabs + external disk-conflict detection, telemetry tracker
    - `ove-terminal` (3/3): key encoding, wide CJK + ASCII cell-run isolation (no overlap), and real PTY integration test (`alacritty_terminal 0.26` spawning real shell & capturing grid output)
    - `ove-web` (6/6): `WebLifecycleCoordinator` state machine (late init success after close, late init failure after close, app shutdown teardown, host retirement), `SharedNavState` SPA `SourceChanged` / `HistoryChanged` / `DocumentTitleChanged` / loading dirty-flag tracking
    - `ove-app` (4/4): `HighlightTheme` JSON deserialization, embedded unmodified upstream `EBGaramond-Regular.otf` (`OTTO`, `316,832` bytes), 15 custom SVGs, `focus_epoch` deferred refocus guard, focused address-bar sync protection, web tab title derivation
- **Not Yet Executed on Windows 11**:
  - Native Windows `x86_64-pc-windows-msvc` Release binary build (`ove.exe`) via GitHub Actions `.github/workflows/ci.yml` (`windows-release`) or local MSVC toolchain
  - Real Windows 11 WebView2 child HWND runtime focus/resize/SPA-events/back-forward/z-order verification
  - Real Windows 11 Kind A (`Pending` startup) & Kind B (`/slow` request) close-reopen and empirical WebView2 process/resource zero-leak confirmation
  - Real Windows ConPTY + Win32 Job Object orphan-process cleanup & dual-terminal sustained-output stress verification (fill Section 5 table after running on Windows)
