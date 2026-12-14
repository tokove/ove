use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::Task;

/// Aggregate lifecycle counters for embedded WebView initialization and disposal.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WebLifecycleMetrics {
    pub started: u64,
    pub ready: u64,
    pub failed: u64,
    pub retired_while_initializing: u64,
    pub disposed_ready: u64,
}

/// Resolution returned when an async WebView initialization task finishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitResolution {
    /// Host is still active and app is not closing; mount or apply the init result.
    MountReady,
    /// Host was retired while initializing (or is unknown); dispose any created native WebView.
    DisposeRetired,
    /// Application shutdown is in progress; skip touching GPUI/window state.
    IgnoreClosing,
}

/// Pure state machine tracking host IDs, in-flight initializations, retirement flags, and metrics.
#[derive(Debug)]
pub struct LifecycleTracker {
    next_host_id: u64,
    in_flight: HashMap<u64, Arc<AtomicBool>>,
    closing_app: Arc<AtomicBool>,
    metrics: WebLifecycleMetrics,
}

impl Default for LifecycleTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl LifecycleTracker {
    pub fn new() -> Self {
        Self {
            next_host_id: 1,
            in_flight: HashMap::new(),
            closing_app: Arc::new(AtomicBool::new(false)),
            metrics: WebLifecycleMetrics::default(),
        }
    }

    pub fn allocate_host_id(&mut self) -> u64 {
        let id = self.next_host_id;
        self.next_host_id += 1;
        id
    }

    pub fn begin_in_flight(&mut self, host_id: u64) -> Arc<AtomicBool> {
        let retired = Arc::new(AtomicBool::new(self.is_closing()));
        self.record_in_flight(host_id, Arc::clone(&retired));
        retired
    }

    pub fn record_in_flight(&mut self, host_id: u64, retired: Arc<AtomicBool>) {
        if self.is_closing() {
            retired.store(true, Ordering::Release);
            return;
        }
        if self.in_flight.insert(host_id, retired).is_none() {
            self.metrics.started += 1;
        }
    }

    pub fn resolve_init(&mut self, host_id: u64, succeeded: bool) -> InitResolution {
        let retired = self.in_flight.remove(&host_id);
        if self.is_closing() {
            return InitResolution::IgnoreClosing;
        }
        let Some(retired) = retired else {
            return InitResolution::DisposeRetired;
        };
        let is_retired = retired.load(Ordering::Acquire);
        if !succeeded {
            self.metrics.failed += 1;
        }
        if is_retired {
            return InitResolution::DisposeRetired;
        }
        if succeeded {
            self.metrics.ready += 1;
        }
        InitResolution::MountReady
    }

    pub fn mark_retired(&mut self, host_id: u64, was_ready: bool) {
        if let Some(retired) = self.in_flight.get(&host_id) {
            if !retired.swap(true, Ordering::AcqRel) {
                self.metrics.retired_while_initializing += 1;
            }
            return;
        }
        if was_ready {
            self.metrics.disposed_ready += 1;
        }
    }

    pub fn begin_app_shutdown(&mut self) {
        self.closing_app.store(true, Ordering::Release);
        for (_, retired) in self.in_flight.drain() {
            retired.store(true, Ordering::Release);
        }
    }

    pub fn is_closing(&self) -> bool {
        self.closing_app.load(Ordering::Acquire)
    }

    pub fn closing_app_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.closing_app)
    }

    pub fn in_flight_count(&self) -> usize {
        self.in_flight.len()
    }

    pub fn metrics(&self) -> WebLifecycleMetrics {
        self.metrics
    }
}

/// Workbench-owned coordinator holding async WebView initialization `Task<()>` handles.
///
/// Retiring a tab marks its `retired` flag while keeping its `Task<()>` alive until
/// `resolve_init`, so late COM/WebView2 completions can still run cleanup without
/// leaking or touching destroyed tab state. Application shutdown marks `closing_app`
/// and drops all tracked tasks so no continuation runs after parent window destruction.
pub struct WebLifecycleCoordinator {
    tracker: LifecycleTracker,
    tasks: HashMap<u64, Task<()>>,
}

impl Default for WebLifecycleCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl WebLifecycleCoordinator {
    pub fn new() -> Self {
        Self {
            tracker: LifecycleTracker::new(),
            tasks: HashMap::new(),
        }
    }

    pub fn allocate_host_id(&mut self) -> u64 {
        self.tracker.allocate_host_id()
    }

    /// Registers an in-flight host entry in `LifecycleTracker` and returns its
    /// `retired` flag before `window.spawn` is invoked.
    pub fn prepare_in_flight(&mut self, host_id: u64) -> Arc<AtomicBool> {
        self.tracker.begin_in_flight(host_id)
    }

    /// Stores the spawned `Task<()>` so it stays alive until `resolve_init` even
    /// if the tab is retired mid-flight. Drops `task` cleanly if `closing_app` is set.
    pub fn attach_in_flight_task(&mut self, host_id: u64, task: Task<()>) {
        if self.tracker.is_closing() || !self.tracker.in_flight.contains_key(&host_id) {
            drop(task);
            return;
        }
        self.tasks.insert(host_id, task);
    }

    pub fn register_in_flight(&mut self, host_id: u64, retired: Arc<AtomicBool>, task: Task<()>) {
        if self.tracker.is_closing() {
            retired.store(true, Ordering::Release);
            drop(task);
            return;
        }
        self.tracker.record_in_flight(host_id, retired);
        self.tasks.insert(host_id, task);
    }

    pub fn resolve_init(&mut self, host_id: u64, succeeded: bool) -> InitResolution {
        self.tasks.remove(&host_id);
        self.tracker.resolve_init(host_id, succeeded)
    }

    pub fn retire_host(&mut self, host_id: u64, was_ready: bool) {
        self.tracker.mark_retired(host_id, was_ready);
    }

    pub fn begin_app_shutdown(&mut self) {
        self.tracker.begin_app_shutdown();
        self.tasks.clear();
    }

    pub fn closing_app_flag(&self) -> Arc<AtomicBool> {
        self.tracker.closing_app_flag()
    }

    pub fn in_flight_count(&self) -> usize {
        self.tracker.in_flight_count()
    }

    pub fn metrics(&self) -> WebLifecycleMetrics {
        self.tracker.metrics()
    }
}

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

        assert_eq!(
            tracker.resolve_init(h1, true),
            InitResolution::DisposeRetired
        );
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

        assert_eq!(
            tracker.resolve_init(h1, false),
            InitResolution::DisposeRetired
        );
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
        assert_eq!(
            tracker.resolve_init(h1, true),
            InitResolution::IgnoreClosing
        );
    }

    #[test]
    fn coordinator_pre_spawn_retire_keeps_task_until_resolve_and_shutdown_drops_tasks() {
        let mut coord = WebLifecycleCoordinator::new();
        let h1 = coord.allocate_host_id();
        let r1 = coord.prepare_in_flight(h1);
        coord.attach_in_flight_task(h1, Task::ready(()));
        assert_eq!(coord.in_flight_count(), 1);
        assert_eq!(coord.tasks.len(), 1);

        // Retiring mid-flight keeps task alive until resolve_init.
        coord.retire_host(h1, false);
        assert!(r1.load(Ordering::Acquire));
        assert_eq!(coord.tasks.len(), 1);
        assert_eq!(coord.resolve_init(h1, true), InitResolution::DisposeRetired);
        assert_eq!(coord.tasks.len(), 0);

        // Ready host retirement increments disposed_ready.
        let h2 = coord.allocate_host_id();
        let r2 = Arc::new(AtomicBool::new(false));
        coord.register_in_flight(h2, r2, Task::ready(()));
        assert_eq!(coord.resolve_init(h2, true), InitResolution::MountReady);
        coord.retire_host(h2, true);
        assert_eq!(coord.metrics().disposed_ready, 1);

        // Shutdown drops tasks and refuses late task attachment.
        let h3 = coord.allocate_host_id();
        let r3 = coord.prepare_in_flight(h3);
        coord.attach_in_flight_task(h3, Task::ready(()));
        coord.begin_app_shutdown();
        assert!(r3.load(Ordering::Acquire));
        assert_eq!(coord.tasks.len(), 0);

        let h4 = coord.allocate_host_id();
        let r4 = coord.prepare_in_flight(h4);
        assert!(r4.load(Ordering::Acquire));
        coord.attach_in_flight_task(h4, Task::ready(()));
        assert_eq!(coord.tasks.len(), 0);
        assert_eq!(coord.in_flight_count(), 0);
    }
}
