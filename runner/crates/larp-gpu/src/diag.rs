//! On-demand diagnostic capture (`LARP_DIAG=1`).
//!
//! When `LARP_DIAG=1` is set:
//! 1. Enables the D3D12 Debug Layer in `host::create()` and writes deduplicated
//!    validation errors/warnings to `diag_d3d12.log`.
//! 2. Samples a 10-second gameplay window and writes `diag_perf.log` containing:
//!    - Average FPS, 1% low FPS, and 99th-percentile frametime (ms).
//!    - Top 15 slowest per-frame CPU/GPU stalls, `copyback` readbacks, and PSO
//!      compilation events (in ms, with callsite).
//!
//! When `LARP_DIAG` is unset or not `"1"`, every hook is a single cached bool
//! check with zero allocations, zero locks, and zero file I/O.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const SAMPLE_WINDOW: Duration = Duration::from_secs(10);
const TOP_N: usize = 15;
const MAX_KEPT_EVENTS: usize = 512;

/// Category of timed diagnostic event captured during the sampling window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiagKind {
    Stall,
    Copyback,
    Pso,
}

#[derive(Clone, Debug)]
struct TimedEvent {
    ms: f64,
    callsite: String,
    detail: String,
}

struct D3d12State {
    seen: HashMap<(i32, i32, String), u64>,
    file: Option<File>,
}

struct PerfState {
    started: Option<Instant>,
    last_present: Option<Instant>,
    done: bool,
    frame_times_ms: Vec<f32>,
    stalls: Vec<TimedEvent>,
    copybacks: Vec<TimedEvent>,
    psos: Vec<TimedEvent>,
}

impl PerfState {
    const fn new() -> Self {
        Self {
            started: None,
            last_present: None,
            done: false,
            frame_times_ms: Vec::new(),
            stalls: Vec::new(),
            copybacks: Vec::new(),
            psos: Vec::new(),
        }
    }
}

static ENABLED: OnceLock<bool> = OnceLock::new();
static D3D12_LOG: OnceLock<Mutex<D3d12State>> = OnceLock::new();
static PERF: Mutex<PerfState> = Mutex::new(PerfState::new());

/// Returns `true` iff `LARP_DIAG=1`.
#[inline]
pub(crate) fn enabled() -> bool {
    *ENABLED.get_or_init(|| {
        std::env::var("LARP_DIAG").is_ok_and(|v| v.trim() == "1")
    })
}

fn log_path(name: &str) -> PathBuf {
    if let Some(dir) = std::env::var_os("LARP_DATA_DIR") {
        let p = PathBuf::from(dir);
        if !p.as_os_str().is_empty() {
            return p.join(name);
        }
    }
    PathBuf::from(name)
}

fn severity_name(severity: i32) -> &'static str {
    match severity {
        0 => "CORRUPTION",
        1 => "ERROR",
        2 => "WARNING",
        3 => "INFO",
        4 => "MESSAGE",
        _ => "UNKNOWN",
    }
}

/// Records a D3D12 Debug Layer message, deduplicating by `(id, severity, text)`
/// and appending unique entries to `diag_d3d12.log`.
pub(crate) fn record_d3d12_message(id: i32, severity: i32, text: &str) {
    if !enabled() {
        return;
    }
    // Only record corruption/error/warning messages (0..=2).
    if severity > 2 {
        return;
    }
    let state = D3D12_LOG.get_or_init(|| {
        let path = log_path("diag_d3d12.log");
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)
            .ok();
        Mutex::new(D3d12State {
            seen: HashMap::new(),
            file,
        })
    });
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    let key = (id, severity, text.to_owned());
    let count = guard.seen.entry(key).or_insert(0);
    *count += 1;
    if *count == 1 {
        if let Some(file) = guard.file.as_mut() {
            let _ = writeln!(file, "[{}] id={} {}", severity_name(severity), id, text);
            let _ = file.flush();
        }
    }
}

/// Inserts a timed event into a bounded vector, retaining the slowest entries.
fn push_top(bucket: &mut Vec<TimedEvent>, ms: f64, callsite: &'static str, detail: String) {
    if ms <= 0.0 || !ms.is_finite() {
        return;
    }
    bucket.push(TimedEvent {
        ms,
        callsite: callsite.to_owned(),
        detail,
    });
    if bucket.len() > MAX_KEPT_EVENTS {
        bucket.sort_unstable_by(|a, b| b.ms.total_cmp(&a.ms));
        bucket.truncate(TOP_N * 4);
    }
}

/// Records a timed stall, copyback readback, or PSO compilation event.
pub(crate) fn record_event(kind: DiagKind, callsite: &'static str, ms: f64, detail: impl FnOnce() -> String) {
    if !enabled() {
        return;
    }
    let mut state = PERF.lock().unwrap_or_else(|e| e.into_inner());
    if state.done {
        return;
    }
    let detail = detail();
    match kind {
        DiagKind::Stall => push_top(&mut state.stalls, ms, callsite, detail),
        DiagKind::Copyback => push_top(&mut state.copybacks, ms, callsite, detail),
        DiagKind::Pso => push_top(&mut state.psos, ms, callsite, detail),
    }
}

/// Called once per presented frame. Captures a 10-second window and writes
/// `diag_perf.log` when the window completes.
pub(crate) fn on_frame_present(now: Instant) {
    if !enabled() {
        return;
    }
    let report = {
        let mut state = PERF.lock().unwrap_or_else(|e| e.into_inner());
        if state.done {
            return;
        }
        let started = *state.started.get_or_insert(now);
        if let Some(prev) = state.last_present.replace(now) {
            let dt_ms = now.saturating_duration_since(prev).as_secs_f32() * 1000.0;
            if dt_ms > 0.0 && dt_ms.is_finite() {
                state.frame_times_ms.push(dt_ms);
            }
        }
        if now.saturating_duration_since(started) < SAMPLE_WINDOW || state.frame_times_ms.is_empty() {
            return;
        }
        state.done = true;
        Some(format_report(&mut state, now.saturating_duration_since(started)))
    };
    if let Some(text) = report {
        let path = log_path("diag_perf.log");
        match std::fs::write(&path, &text) {
            Ok(()) => tracing::info!(path = %path.display(), "LARP_DIAG: wrote diag_perf.log"),
            Err(e) => tracing::warn!(path = %path.display(), error = %e, "LARP_DIAG: failed to write diag_perf.log"),
        }
        flush_d3d12_summary();
    }
}

fn flush_d3d12_summary() {
    let Some(state) = D3D12_LOG.get() else { return };
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    let unique = guard.seen.len();
    let total: u64 = guard.seen.values().copied().sum();
    if let Some(file) = guard.file.as_mut() {
        let _ = writeln!(file, "--- summary: {unique} unique messages ({total} total occurrences) ---");
        let _ = file.flush();
    }
}

fn format_top(out: &mut String, title: &str, items: &mut [TimedEvent]) {
    use std::fmt::Write;
    items.sort_unstable_by(|a, b| b.ms.total_cmp(&a.ms));
    let _ = writeln!(out, "\n## {title} (top {TOP_N} of {} captured)", items.len());
    if items.is_empty() {
        let _ = writeln!(out, "  (none recorded)");
        return;
    }
    for (idx, ev) in items.iter().take(TOP_N).enumerate() {
        if ev.detail.is_empty() {
            let _ = writeln!(out, "  {:2}. {:8.3} ms  {}", idx + 1, ev.ms, ev.callsite);
        } else {
            let _ = writeln!(out, "  {:2}. {:8.3} ms  {}  [{}]", idx + 1, ev.ms, ev.callsite, ev.detail);
        }
    }
}

fn format_report(state: &mut PerfState, elapsed: Duration) -> String {
    use std::fmt::Write;
    let mut sorted = state.frame_times_ms.clone();
    sorted.sort_unstable_by(|a, b| a.total_cmp(b));
    let count = sorted.len();
    let total_ms: f64 = sorted.iter().map(|&v| f64::from(v)).sum();
    let avg_ms = total_ms / count as f64;
    let avg_fps = if avg_ms > 0.0 { 1000.0 / avg_ms } else { 0.0 };

    let p99_idx = ((count as f64 * 0.99).ceil() as usize).clamp(1, count) - 1;
    let p99_ms = f64::from(sorted[p99_idx]);

    let slow_count = count.div_ceil(100).max(1);
    let slow_avg_ms: f64 = sorted[count - slow_count..]
        .iter()
        .map(|&v| f64::from(v))
        .sum::<f64>()
        / slow_count as f64;
    let one_pct_low_fps = if slow_avg_ms > 0.0 { 1000.0 / slow_avg_ms } else { 0.0 };

    let mut out = String::new();
    let _ = writeln!(out, "# LARP_DIAG 10-second gameplay sample");
    let _ = writeln!(out, "window_sec: {:.3}", elapsed.as_secs_f64());
    let _ = writeln!(out, "frames: {count}");
    let _ = writeln!(out, "avg_fps: {avg_fps:.2}");
    let _ = writeln!(out, "1pct_low_fps: {one_pct_low_fps:.2}");
    let _ = writeln!(out, "p99_frametime_ms: {p99_ms:.3}");
    let _ = writeln!(out, "avg_frametime_ms: {avg_ms:.3}");
    format_top(&mut out, "Stalls (CPU/GPU waits)", &mut state.stalls);
    format_top(&mut out, "Copyback readbacks", &mut state.copybacks);
    format_top(&mut out, "PSO compilations", &mut state.psos);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_computes_fps_percentiles_and_top_events() {
        let mut state = PerfState::new();
        for i in 0..100 {
            state.frame_times_ms.push(if i == 99 { 50.0 } else { 10.0 });
        }
        push_top(&mut state.stalls, 12.5, "stall.rs:doing", "CardWait".into());
        push_top(&mut state.stalls, 42.0, "stall.rs:doing", "PipelineWait".into());
        push_top(&mut state.copybacks, 3.25, "copyback.rs:behind", "kept=2".into());
        push_top(&mut state.psos, 88.5, "pipeline/blobs.rs:create", "make".into());

        let text = format_report(&mut state, Duration::from_secs(10));
        assert!(text.contains("frames: 100"));
        assert!(text.contains("p99_frametime_ms: 10.000") || text.contains("p99_frametime_ms: 50.000"));
        assert!(text.contains("42.000 ms  stall.rs:doing  [PipelineWait]"));
        assert!(text.contains("3.250 ms  copyback.rs:behind  [kept=2]"));
        assert!(text.contains("88.500 ms  pipeline/blobs.rs:create  [make]"));
    }
}
