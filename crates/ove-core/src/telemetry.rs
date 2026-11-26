use std::collections::VecDeque;
use std::time::Instant;

use serde::Serialize;

const SAMPLE_WINDOW: usize = 120;

/// Serializable performance telemetry snapshot used for Windows Release verification.
#[derive(Debug, Clone, Default, Serialize)]
pub struct TelemetrySnapshot {
    pub cold_start_to_window_ms: Option<f64>,
    pub cold_start_to_editable_ms: Option<f64>,
    pub project_index_ms: Option<f64>,
    pub indexed_files: usize,
    pub last_search_ms: Option<f64>,
    pub frame_p50_ms: Option<f64>,
    pub frame_p95_ms: Option<f64>,
    pub terminal_lines_per_sec: u64,
    pub terminal_bytes_per_sec: u64,
    pub terminal_wakeups_coalesced: u64,
}

/// Lightweight ring-buffer telemetry tracker updated from UI and terminal metrics.
#[derive(Debug)]
pub struct TelemetryTracker {
    process_start: Instant,
    cold_start_to_window_ms: Option<f64>,
    cold_start_to_editable_ms: Option<f64>,
    project_index_ms: Option<f64>,
    indexed_files: usize,
    last_search_ms: Option<f64>,
    frame_samples_ms: VecDeque<f64>,
    last_frame_at: Option<Instant>,
    terminal_lines_per_sec: u64,
    terminal_bytes_per_sec: u64,
    terminal_wakeups_coalesced: u64,
}

impl TelemetryTracker {
    pub fn start_now() -> Self {
        Self {
            process_start: Instant::now(),
            cold_start_to_window_ms: None,
            cold_start_to_editable_ms: None,
            project_index_ms: None,
            indexed_files: 0,
            last_search_ms: None,
            frame_samples_ms: VecDeque::with_capacity(SAMPLE_WINDOW),
            last_frame_at: None,
            terminal_lines_per_sec: 0,
            terminal_bytes_per_sec: 0,
            terminal_wakeups_coalesced: 0,
        }
    }

    pub fn mark_window_ready(&mut self) {
        if self.cold_start_to_window_ms.is_none() {
            self.cold_start_to_window_ms = Some(self.elapsed_ms());
        }
    }

    pub fn mark_editable_ready(&mut self) {
        if self.cold_start_to_editable_ms.is_none() {
            self.cold_start_to_editable_ms = Some(self.elapsed_ms());
        }
    }

    pub fn record_project_index(&mut self, duration_ms: f64, file_count: usize) {
        self.project_index_ms = Some(duration_ms);
        self.indexed_files = file_count;
    }

    pub fn record_search_duration(&mut self, duration_ms: f64) {
        self.last_search_ms = Some(duration_ms);
    }

    pub fn record_ui_frame(&mut self) {
        let now = Instant::now();
        if let Some(prev) = self.last_frame_at {
            let dt_ms = now.duration_since(prev).as_secs_f64() * 1000.0;
            // Ignore idle pauses (> 250ms) so p95 reflects active interaction smoothness.
            if dt_ms <= 250.0 {
                if self.frame_samples_ms.len() >= SAMPLE_WINDOW {
                    self.frame_samples_ms.pop_front();
                }
                self.frame_samples_ms.push_back(dt_ms);
            }
        }
        self.last_frame_at = Some(now);
    }

    pub fn update_terminal_throughput(
        &mut self,
        lines_per_sec: u64,
        bytes_per_sec: u64,
        wakeups_coalesced: u64,
    ) {
        self.terminal_lines_per_sec = lines_per_sec;
        self.terminal_bytes_per_sec = bytes_per_sec;
        self.terminal_wakeups_coalesced = wakeups_coalesced;
    }

    pub fn snapshot(&self) -> TelemetrySnapshot {
        let (p50, p95) = percentiles(&self.frame_samples_ms);
        TelemetrySnapshot {
            cold_start_to_window_ms: self.cold_start_to_window_ms,
            cold_start_to_editable_ms: self.cold_start_to_editable_ms,
            project_index_ms: self.project_index_ms,
            indexed_files: self.indexed_files,
            last_search_ms: self.last_search_ms,
            frame_p50_ms: p50,
            frame_p95_ms: p95,
            terminal_lines_per_sec: self.terminal_lines_per_sec,
            terminal_bytes_per_sec: self.terminal_bytes_per_sec,
            terminal_wakeups_coalesced: self.terminal_wakeups_coalesced,
        }
    }

    fn elapsed_ms(&self) -> f64 {
        self.process_start.elapsed().as_secs_f64() * 1000.0
    }
}

fn percentiles(samples: &VecDeque<f64>) -> (Option<f64>, Option<f64>) {
    if samples.is_empty() {
        return (None, None);
    }
    let mut sorted: Vec<f64> = samples.iter().copied().collect();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let p50 = sorted[sorted.len() / 2];
    let p95_idx = ((sorted.len() - 1) as f64 * 0.95).round() as usize;
    let p95 = sorted[p95_idx.min(sorted.len() - 1)];
    (Some(p50), Some(p95))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_startup_and_search_metrics() {
        let mut tracker = TelemetryTracker::start_now();
        tracker.mark_window_ready();
        tracker.mark_editable_ready();
        tracker.record_search_duration(0.42);
        tracker.update_terminal_throughput(12_500, 1_024_000, 480);

        let snap = tracker.snapshot();
        assert!(snap.cold_start_to_window_ms.is_some());
        assert!(snap.cold_start_to_editable_ms.is_some());
        assert_eq!(snap.last_search_ms, Some(0.42));
        assert_eq!(snap.terminal_lines_per_sec, 12_500);
    }
}
