# Codex-Style Web Tabs Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver Codex-style embedded web tabs in `ove` with workbench-owned async WebView2 lifecycle teardown, native `ICoreWebView2` event sync (including SPA navigation), epoch-guarded instant code-editor focus handoff, and a concurrent local Windows Release verification harness.

**Architecture:** `ove-web` decouples in-flight async WebView2 initialization (`build_as_child_async`) and retirement into a workbench-owned `WebLifecycleCoordinator` separate from per-tab `WebSurfaceHost` views, attaches native `ICoreWebView2` COM event handlers that write to a dirty-flagged snapshot (never borrowing GPUI `App` inside COM callbacks), and exposes explicit `dispose()` teardown. `ove-app` polls dirty snapshots on its 16ms `window.spawn` tick to sync editable address bars and tab titles, guards post-mount code-editor refocus with a monotonic `focus_epoch`, and pairs with a concurrent multi-route verification server in `scripts/verify-prototype.ps1`.

**Tech Stack:** Rust (MSRV `1.92`), GPUI Kit (`gpui-webview 0.11`), `lb-wry 0.53`, `webview2-com 0.38`, `windows-core 0.61`, PowerShell / .NET `TcpListener`.

**Spec:** `docs/superpowers/specs/2026-11-26-codex-web-tabs-design.md`

## Global Constraints

- Keep Rust workspace MSRV `1.92`, MIT license, and warm-paper `ove` visual language untouched.
- Use only crates already present in `Cargo.lock` (specifically `webview2-com 0.38.2` and `windows-core 0.61.2` under Windows target deps of `ove-web`); after updating `Cargo.lock` offline, all workspace builds and tests must pass with `--locked --offline` and zero warnings.
- Never invoke `webview2_com::wait_with_pump` on the GPUI UI thread; never borrow GPUI `App`/`Window` inside COM callbacks.
- Never claim "zero leak" before real Windows Release verification; leave empirical leak confirmation to the Windows Release run.
- Pause for user review before `git push`.

## Review Focus

1. **Closing a web tab while WebView2 is still initializing (`Pending`) and immediately reopening `localhost:3000`**: Old init task must remain owned by `WebLifecycleCoordinator`, detect `retired == true` upon resolution, dispose the newly built `raw_webview` + `web_context`, and never interfere with the fresh tab's `host_id` or UI focus. (Pinned in Task 1 unit test `retiring_in_flight_init_disposes_late_success_without_touching_new_host`.)
2. **Closing a web tab whose async initialization subsequently fails (`Err`)**: Late failure for a retired `host_id` must remove the coordinator entry cleanly without panicking or mutating active tabs. (Pinned in Task 1 unit test `retiring_in_flight_init_cleans_up_late_failure`.)
3. **Exiting `ove` while one tab is `Ready` and another is `Pending` (initializing)**: `shutdown_all` must mark `closing_app = true`, dispose all `Ready` hosts synchronously before parent window destruction, and prevent any late continuation from calling `cx.update`. (Pinned in Task 1 unit test `shutdown_all_marks_closing_and_disposes_all_hosts`.)
4. **SPA client-side URL/title/history update while the user is actively typing in the address bar**: `SourceChanged` / `HistoryChanged` / `DocumentTitleChanged` updates must mark `nav_dirty`, update `WebTab` metadata and Back/Forward state, and must **not** overwrite the editable address bar while the address input is focused. (Pinned in Task 2 unit test `nav_state_tracks_spa_source_history_loading_and_dirty_flag` and Task 3 unit test `sync_skips_address_bar_overwrite_while_focused`.)
5. **Switching Web -> Code and clicking a Terminal pane before the next GPUI frame arrives**: Advancing `focus_epoch` on the terminal click must cancel the pending post-mount `editor.focus` check so keyboard focus stays in the terminal. (Pinned in Task 3 unit test `focus_epoch_guard_respects_subsequent_click_before_deferred_refocus`.)

---

## File Structure

- Create: `crates/ove-web/src/lifecycle.rs` — Pure, testable `WebLifecycleState` + GPUI-integrated `WebLifecycleCoordinator` managing `host_id` allocation, `in_flight` `Task<()>` ownership, `retired` flags, `closing_app`, and lifecycle counters.
- Create: `crates/ove-web/src/platform/windows_events.rs` — Windows-only `ICoreWebView2` native event subscription (`SourceChanged`, `HistoryChanged`, `NavigationStarting`, `NavigationCompleted`, `DocumentTitleChanged`), `EventRegistrationToken` storage & unregistration, and native `GoBack`/`GoForward`/`Stop`/`Reload` helpers.
- Modify: `crates/ove-web/Cargo.toml` — Add Windows-only `webview2-com = "0.38"` and `windows-core = "0.61"` (both already pinned in `Cargo.lock`).
- Modify: `crates/ove-web/src/lib.rs` — Export `WebLifecycleCoordinator`, `WebLifecycleMetrics`, `WebNavSnapshot`, `WebSurfaceHost`.
- Modify: `crates/ove-web/src/host.rs` — Remove `_init_task` from `WebSurfaceHost`; store `host_id`, `nav_dirty: Arc<AtomicBool>`, `NativeBackend::Disposed`; accept `WebLifecycleCoordinator` for async init & retirement; integrate `windows_events` on Windows and clean fallback on non-Windows.
- Modify: `crates/ove-app/src/workbench.rs` — Own `WebLifecycleCoordinator`; add monotonic `focus_epoch: u64` + `FocusGuard` logic; switch `start_coalesced_sync_loop` to `window.spawn` so `on_sync_tick` syncs dirty web tab URL/title/loading state into `web_url_inputs` (skipping focused address bars); call `coordinator.retire_host` on `close_tab` and `coordinator.shutdown_all` on `shutdown_all_and_persist`.
- Modify: `crates/ove-app/src/center_stage.rs` — Reflect `is_loading` / `init_error` cleanly in the warm-paper address bar, keep Back/Forward bound to native availability, and keep Reload capable of retrying `Failed` tabs.
- Modify: `scripts/verify-prototype.ps1` — Replace single-threaded `HttpListener` with concurrent .NET `TcpListener` + thread-pool server serving `/`, `/page2`, `/spa`, and concurrent 8-second `/slow`.

---

### Task 1: Workbench-Owned `WebLifecycleCoordinator` (`crates/ove-web/src/lifecycle.rs`)

**Files:**
- Create: `crates/ove-web/src/lifecycle.rs`
- Modify: `crates/ove-web/src/lib.rs`

**Interfaces:**
- Consumes: `gpui_kit::Task`
- Produces:
  - `pub struct WebLifecycleMetrics { pub started: u64, pub ready: u64, pub failed: u64, pub retired_while_initializing: u64, pub disposed_ready: u64 }`
  - `pub enum InitResolution { MountReady, DisposeRetired, IgnoreClosing }`
  - `pub struct WebLifecycleCoordinator` with:
    - `pub fn new() -> Self`
    - `pub fn allocate_host_id(&mut self) -> u64`
    - `pub fn register_in_flight(&mut self, host_id: u64, retired: Arc<AtomicBool>, task: Task<()>)`
    - `pub fn resolve_init(&mut self, host_id: u64, succeeded: bool) -> InitResolution`
    - `pub fn retire_host(&mut self, host_id: u64, was_ready: bool)`
    - `pub fn begin_app_shutdown(&mut self)`
    - `pub fn closing_app_flag(&self) -> Arc<AtomicBool>`
    - `pub fn in_flight_count(&self) -> usize`
    - `pub fn metrics(&self) -> WebLifecycleMetrics`

- [ ] **Step 1: Write failing lifecycle state-machine unit tests in `crates/ove-web/src/lifecycle.rs`**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retiring_in_flight_init_disposes_late_success_without_touching_new_host() {
        let mut tracker = LifecycleTracker::new();
        let h1 = tracker.allocate_host_id();
        let retired1 = tracker.begin_in_flight(h1);
        assert_eq!(tracker.in_flight_count(), 1);

        // User closes tab 1 while WebView2 is still initializing, then immediately opens tab 2.
        tracker.mark_retired(h1, false);
        assert!(retired1.load(Ordering::Acquire));
        assert_eq!(tracker.in_flight_count(), 1);

        let h2 = tracker.allocate_host_id();
        let _retired2 = tracker.begin_in_flight(h2);
        assert_eq!(tracker.in_flight_count(), 2);

        assert_eq!(tracker.resolve_init(h1, true), InitResolution::DisposeRetired);
        assert_eq!(tracker.resolve_init(h2, true), InitResolution::MountReady);
        assert_eq!(tracker.in_flight_count(), 0);
        let m = tracker.metrics();
        assert_eq!(m.started, 2);
        assert_eq!(m.ready, 1);
        assert_eq!(m.retired_while_initializing, 1);
    }

    #[test]
    fn retiring_in_flight_init_cleans_up_late_failure() {
        let mut tracker = LifecycleTracker::new();
        let h1 = tracker.allocate_host_id();
        let _retired = tracker.begin_in_flight(h1);
        tracker.mark_retired(h1, false);

        assert_eq!(tracker.resolve_init(h1, false), InitResolution::DisposeRetired);
        assert_eq!(tracker.in_flight_count(), 0);
        assert_eq!(tracker.metrics().failed, 1);
    }

    #[test]
    fn shutdown_all_marks_closing_and_disposes_all_hosts() {
        let mut tracker = LifecycleTracker::new();
        let h1 = tracker.allocate_host_id();
        let r1 = tracker.begin_in_flight(h1);
        let h2 = tracker.allocate_host_id();
        let _r2 = tracker.begin_in_flight(h2);
        assert_eq!(tracker.resolve_init(h2, true), InitResolution::MountReady);

        tracker.begin_app_shutdown();
        assert!(tracker.closing_app_flag().load(Ordering::Acquire));
        assert!(r1.load(Ordering::Acquire));
        assert_eq!(tracker.in_flight_count(), 0);
        assert_eq!(tracker.resolve_init(h1, true), InitResolution::IgnoreClosing);
    }
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `/home/zzh/.cargo/bin/cargo test --locked -p ove-web --offline`  
Expected: FAIL (`LifecycleTracker` / `WebLifecycleCoordinator` not yet implemented).

- [ ] **Step 3: Implement `LifecycleTracker` and `WebLifecycleCoordinator` in `crates/ove-web/src/lifecycle.rs` and export from `crates/ove-web/src/lib.rs`**

`WebLifecycleCoordinator` wraps `LifecycleTracker` plus `tasks: HashMap<u64, Task<()>>`. `retire_host` sets the entry's `retired` flag to `true` while keeping the `Task<()>` alive in `tasks` until `resolve_init` removes it; `begin_app_shutdown` sets `closing_app = true`, sets all `retired` flags to `true`, and clears `tasks` so no continuation executes after parent window destruction.

- [ ] **Step 4: Run test to verify it passes**

Run: `/home/zzh/.cargo/bin/cargo test --locked -p ove-web --offline`  
Expected: PASS (3/3 tests in `ove-web`).

---

### Task 2: Native `ICoreWebView2` Event Bridge & `WebSurfaceHost` Refactor (`crates/ove-web`)

**Files:**
- Modify: `crates/ove-web/Cargo.toml`
- Create: `crates/ove-web/src/platform/windows_events.rs`
- Modify: `crates/ove-web/src/platform/mod.rs`
- Modify: `crates/ove-web/src/host.rs`

**Interfaces:**
- Consumes: `WebLifecycleCoordinator`, `InitResolution` from Task 1; `webview2-com 0.38`, `windows-core 0.61` on Windows.
- Produces:
  - `WebNavSnapshot` extended with `pub is_loading: bool`
  - `WebSurfaceHost::new(host_id: u64, initial_url: String) -> Self`
  - `WebSurfaceHost::host_id(&self) -> u64`
  - `WebSurfaceHost::take_nav_dirty(&self) -> bool`
  - `WebSurfaceHost::start_init(&mut self, coordinator: Entity<WebLifecycleCoordinator>, window: &mut Window, cx: &mut Context<Self>)`
  - `WebSurfaceHost::dispose(&mut self, cx: &mut Context<Self>) -> bool` (returns `true` if `Ready` backend was disposed)
  - `WebSurfaceHost::retry_if_failed(&mut self, coordinator: Entity<WebLifecycleCoordinator>, window: &mut Window, cx: &mut Context<Self>)`
  - Pure helper `NavStateMutator` (used by both COM callbacks and unit tests) updating `WebNavSnapshot` + `nav_dirty: AtomicBool`.

- [ ] **Step 1: Write failing unit tests in `crates/ove-web/src/host.rs` for SPA navigation, loading state, dirty flag, and idempotent dispose**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nav_state_tracks_spa_source_history_loading_and_dirty_flag() {
        let state = SharedNavState::new("http://localhost:3000/".to_string());
        assert!(!state.take_dirty());

        state.on_navigation_starting();
        assert!(state.take_dirty());
        assert!(state.snapshot().is_loading);

        // Full load completes, then SPA pushState fires SourceChanged + HistoryChanged + Title without reload.
        state.on_navigation_completed();
        assert!(!state.snapshot().is_loading);

        state.on_source_changed("http://localhost:3000/spa/step-2".to_string());
        state.on_history_changed(true, false);
        state.on_title_changed("Step 2".to_string());

        assert!(state.take_dirty());
        assert!(!state.take_dirty());
        let snap = state.snapshot();
        assert_eq!(snap.current_url, "http://localhost:3000/spa/step-2");
        assert_eq!(snap.document_title.as_deref(), Some("Step 2"));
        assert!(snap.can_go_back);
        assert!(!snap.can_go_forward);
        assert!(!snap.is_loading);
    }
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `/home/zzh/.cargo/bin/cargo test -p ove-web --offline`  
Expected: FAIL (`SharedNavState` not yet implemented).

- [ ] **Step 3: Add `webview2-com = "0.38"` and `windows-core = "0.61"` to Windows target deps in `crates/ove-web/Cargo.toml` and update `Cargo.lock` offline**

Run: `/home/zzh/.cargo/bin/cargo check -p ove-web --offline` (updates `Cargo.lock` with existing cached versions only; inspect `git diff Cargo.lock` to verify zero new crate downloads/versions).

- [ ] **Step 4: Implement `crates/ove-web/src/platform/windows_events.rs` and refactor `crates/ove-web/src/host.rs`**

Key details:
- `windows_events::NativeEventSubscriptions::attach(&raw_webview, shared_nav)` subscribes `NavigationStarting`, `NavigationCompleted`, `SourceChanged`, `HistoryChanged`, `DocumentTitleChanged` via `ICoreWebView2::add_*` (never borrowing GPUI `App`), and stores the 5 `i64` tokens.
- `NativeEventSubscriptions::detach(&raw_webview)` calls all 5 `remove_*` methods before teardown.
- `windows_events::stop(&raw_webview)`, `go_back(&raw_webview)`, `go_forward(&raw_webview)`, `reload(&raw_webview)` invoke native `ICoreWebView2` methods directly.
- `WebSurfaceHost::start_init` spawns `window.spawn` and registers the `Task<()>` inside `coordinator: Entity<WebLifecycleCoordinator>` (owned by `OveWorkbench`, never by `WebSurfaceHost`). When `build_as_child_async` resolves, the task checks `closing_app` first (dropping `raw_webview` + `web_context` immediately without touching `cx.update` if the window is closing), otherwise calls `coordinator.update(cx, |c, _| c.resolve_init(host_id, built.is_ok()))`:
  - `MountReady`: builds `WebView::new`, attaches `NativeEventSubscriptions`, syncs any pending URL change, applies `show()`/`hide()` without stealing focus.
  - `DisposeRetired`: calls `windows_events::stop(&raw_webview)` and drops `raw_webview` + `web_context` immediately without touching UI.
  - `IgnoreClosing`: drops `raw_webview` + `web_context` without calling `cx.update`.
- `WebSurfaceHost::dispose` detaches COM tokens, calls `Stop()`, `focus_parent()`, `view.hide()`, and replaces `backend` with `NativeBackend::Disposed`.

- [ ] **Step 5: Run tests to verify `ove-web` passes locked offline**

Run: `/home/zzh/.cargo/bin/cargo test --locked -p ove-web --offline`  
Expected: PASS (4/4 tests in `ove-web`, 0 warnings).

---

### Task 3: Workbench Coordinator Integration, `focus_epoch` Guard & Address Bar Sync (`crates/ove-app`)

**Files:**
- Modify: `crates/ove-app/src/workbench.rs`
- Modify: `crates/ove-app/src/center_stage.rs`

**Interfaces:**
- Consumes: `WebLifecycleCoordinator`, `WebSurfaceHost::{new, host_id, take_nav_dirty, start_init, dispose, retry_if_failed}` from Task 2.
- Produces:
  - `should_refocus_editor(current_epoch, expected_epoch, active_tab_id, target_tab_id, focus_zone) -> bool`
  - `should_sync_address_bar(input_focused: bool, current_input: &str, nav_url: &str) -> bool`
  - `OveWorkbench` owning `web_lifecycle: Entity<WebLifecycleCoordinator>`, `focus_epoch: u64`, and `window.spawn`-driven 16ms `on_sync_tick(tick_count, window, cx)`.

- [ ] **Step 1: Write failing unit tests in `crates/ove-app/src/workbench.rs` for `focus_epoch` guard and address-bar focus protection**

```rust
#[cfg(test)]
mod web_focus_tests {
    use super::{FocusZone, should_refocus_editor, should_sync_address_bar};

    #[::core::prelude::v1::test]
    fn focus_epoch_guard_respects_subsequent_click_before_deferred_refocus() {
        assert!(should_refocus_editor(5, 5, Some(2), 2, FocusZone::Editor));
        // User clicked a terminal pane before next frame arrived -> epoch advanced & zone changed.
        assert!(!should_refocus_editor(6, 5, Some(2), 2, FocusZone::Terminal(1)));
        // User clicked another code tab before next frame arrived -> tab id & epoch changed.
        assert!(!should_refocus_editor(6, 5, Some(3), 2, FocusZone::Editor));
    }

    #[::core::prelude::v1::test]
    fn sync_skips_address_bar_overwrite_while_focused() {
        assert!(!should_sync_address_bar(true, "http://local", "http://localhost:3000/spa"));
        assert!(should_sync_address_bar(false, "http://localhost:3000/", "http://localhost:3000/spa"));
        assert!(!should_sync_address_bar(false, "http://localhost:3000/spa", "http://localhost:3000/spa"));
    }
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `/home/zzh/.cargo/bin/cargo test --locked -p ove-app --offline`  
Expected: FAIL (`should_refocus_editor` / `should_sync_address_bar` not defined).

- [ ] **Step 3: Wire `WebLifecycleCoordinator`, `focus_epoch`, `window.spawn` sync loop, and loading/navigation UI**

In `crates/ove-app/src/workbench.rs`:
- Own `web_lifecycle: Entity<WebLifecycleCoordinator>` on `OveWorkbench` (outliving individual `WebSurfaceHost` tabs).
- Increment `self.focus_epoch += 1` on every focus transition (`activate_tab`, `open_file_by_rel_path`, `open_web_tab`, `open_diff_tab`, `focus_search`, `TerminalPaneEvent::Focused`, `on_editor_focused`, address bar `InputEvent::Focus`, `split_terminal_pane`, `close_terminal_pane`).
- When activating/opening a Code tab: release WebView2 native focus + hide webview + call `editor.focus(window, cx)` synchronously + schedule one `window.defer` check guarded by `should_refocus_editor(...)`.
- In `open_web_tab`: allocate `host_id` from `web_lifecycle`, create `WebSurfaceHost::new(host_id, url)`, subscribe address bar `InputEvent::Focus` (to bump `focus_epoch` & set `FocusZone::AddressBar` / release WebView2 native focus!) and `InputEvent::PressEnter`, and start async init via `web_lifecycle` right away on the current window.
- In `close_tab`: call `host.update(cx, |h, cx| h.dispose(cx))` and `self.web_lifecycle.retire_host(host_id, was_ready)`.
- In `shutdown_all_and_persist`: dispose every `web_hosts` entry first, then call `self.web_lifecycle.begin_app_shutdown()`.
- Convert `start_coalesced_sync_loop` to `window.spawn` so `on_sync_tick(tick, window, cx)` polls `host.take_nav_dirty()` for each web tab, updates `WebTab.url`, `TabItem.title`, and updates `web_url_inputs[tab_id]` whenever `should_sync_address_bar(...)` is true.
- In `center_stage.rs`: show `"Loading…"` (amber dot) when `snap.is_loading`, `"Error"` (red dot) when `snap.init_error.is_some()`, `"200 · WebView2"` (green dot) when ready & idle; wire Reload to call `web_reload(tab_id, window, cx)` (which also retries `Failed` init).

- [ ] **Step 4: Run full locked workspace check, build & tests**

Run:
```bash
/home/zzh/.cargo/bin/cargo check --locked --workspace --offline
/home/zzh/.cargo/bin/cargo build --locked --bin ove --offline
/home/zzh/.cargo/bin/cargo test --locked --workspace --offline
```
Expected: 0 warnings, all tests PASS (`ove-app` 3/3, `ove-core` 10/10, `ove-terminal` 3/3, `ove-web` 4/4 = **20/20**).

---

### Task 4: Concurrent Local Verification Server (`scripts/verify-prototype.ps1`) & Docs Sync

**Files:**
- Modify: `scripts/verify-prototype.ps1`
- Modify: `docs/windows-verification.md`

**Interfaces:**
- Consumes: `ove.exe` binary at `dist\ove-windows-x86_64\ove.exe` (or `-ExePath` / `target\release\ove.exe`).
- Produces: Concurrent multi-route local HTTP server on `127.0.0.1:$Port` serving `/`, `/page2`, `/spa` (plus `/spa/*` history routes), and `/slow` (8-second delayed response running on its own thread-pool task without blocking concurrent requests).

- [ ] **Step 1: Upgrade `scripts/verify-prototype.ps1` to a concurrent .NET `TcpListener` + `Task::Run` / `RunspacePool` server**

Routes:
- `/`: form `<input id="probe">`, click counter, links to `/page2`, `/spa`, `/slow`, and `~2400px` scrollable section with numbered markers to verify scroll position preservation.
- `/page2`: standard page reload target with link back to `/`.
- `/spa` (and `/spa/*`): interactive buttons calling `history.pushState({}, "", "/spa/view-a")` / `"/spa/view-b"` / `"#section-3"` + `document.title = ...` without reloading the page.
- `/slow`: sleeps 8 seconds asynchronously inside an independent worker thread before responding, while `/` and `/page2` continue answering in `<10ms` concurrently.

- [ ] **Step 2: Update `docs/windows-verification.md` checklist with both "close while loading" scenarios (Pending WebView2 init vs `/slow` network request), SPA address-bar sync, and focus-respect test**

- [ ] **Step 3: Syntax-check PowerShell script & re-run full locked workspace tests**

Run: `/home/zzh/.cargo/bin/cargo test --locked --workspace --offline`  
Expected: 20/20 PASS, 0 warnings.

- [ ] **Step 4: Commit locally and pause for user review before pushing to GitHub CI (`windows-release`)**

After user approves review and push, download the CI-built `ove-windows-x86_64` Release `ove.exe` and execute real Windows 11 desktop verification of every scenario in Section 4 of the spec.
