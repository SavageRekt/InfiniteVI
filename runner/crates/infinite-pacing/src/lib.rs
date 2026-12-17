//! Closed-loop frame pacing governor, VBlank background budget gate, and
//! dedicated hardware `COPY` queue DMA pipelining scheduler.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// Minimum and maximum adaptive spin-wait tail before VBlank deadlines.
pub const MIN_SPIN_US: u64 = 300;
pub const DEFAULT_SPIN_US: u64 = 1200;
pub const MAX_SPIN_US: u64 = 2400;

/// Rolling percentile window (up to 600 frames = ~10s at 60 FPS).
const WINDOW_LEN: usize = 600;

/// Closed-loop frame-time & timer-overshoot governor.
#[derive(Debug)]
pub struct PacingGovernor {
    target_us: u64,
    ewma_frame_us: f64,
    ewma_overshoot_us: f64,
    overshoot_var_us: f64,
    spin_margin_us: u64,
    samples_us: VecDeque<u32>,
    background_allowed: bool,
}

impl Default for PacingGovernor {
    fn default() -> Self {
        Self::new(Duration::from_micros(16_667))
    }
}

impl PacingGovernor {
    pub fn new(target: Duration) -> Self {
        let target_us = target.as_micros().max(1_000) as u64;
        Self {
            target_us,
            ewma_frame_us: target_us as f64,
            ewma_overshoot_us: 450.0,
            overshoot_var_us: 150.0,
            spin_margin_us: DEFAULT_SPIN_US,
            samples_us: VecDeque::with_capacity(WINDOW_LEN),
            background_allowed: true,
        }
    }

    pub fn set_target_fps(&mut self, fps: Option<u32>) {
        self.target_us = match fps.filter(|&f| f > 0) {
            Some(f) => 1_000_000u64 / u64::from(f),
            None => 16_667,
        };
    }

    /// Feeds an observed OS `sleep()` wake overshoot into the closed-loop
    /// controller so the spin tail automatically tightens on tickless Linux
    /// kernels and widens slightly on jittery Windows timers.
    pub fn record_sleep_wake(&mut self, requested: Duration, actual: Duration) {
        let overshoot_us = actual.saturating_sub(requested).as_micros() as f64;
        let alpha = 0.12;
        let diff = overshoot_us - self.ewma_overshoot_us;
        self.ewma_overshoot_us += alpha * diff;
        self.overshoot_var_us = (1.0 - alpha) * self.overshoot_var_us + alpha * diff.abs();
        // Margin = mean overshoot + 2.2 * mean-absolute-deviation + 150us safety cushion.
        let desired = (self.ewma_overshoot_us + 2.2 * self.overshoot_var_us + 150.0) as u64;
        self.spin_margin_us = desired.clamp(MIN_SPIN_US, MAX_SPIN_US);
    }

    /// Current adaptive spin tail before the frame deadline.
    pub fn spin_margin(&self) -> Duration {
        Duration::from_micros(self.spin_margin_us)
    }

    /// Records a completed frame duration and updates the VBlank background budget gate.
    /// Returns `Some(spike_ms)` when the frame crossed Infinite's hitch threshold.
    pub fn record_frame(&mut self, frame_us: u32) -> Option<f32> {
        let alpha = 0.10;
        if self.samples_us.is_empty() {
            self.ewma_frame_us = f64::from(frame_us);
        } else {
            self.ewma_frame_us = (1.0 - alpha) * self.ewma_frame_us + alpha * f64::from(frame_us);
        }
        if self.samples_us.len() == WINDOW_LEN {
            self.samples_us.pop_front();
        }
        self.samples_us.push_back(frame_us);

        // VBlank Budget Gate: throttle non-critical background mip compaction / PSO prewarm
        // whenever recent or current frame work exceeds 85% of target VBlank.
        let budget_limit = (self.target_us as f64) * 0.85;
        self.background_allowed = f64::from(frame_us) < budget_limit && self.ewma_frame_us < budget_limit;

        let hitch_threshold_us = (self.target_us * 3).max(50_000);
        if u64::from(frame_us) >= hitch_threshold_us {
            Some(frame_us as f32 / 1000.0)
        } else {
            None
        }
    }

    pub fn allow_background_work(&self) -> bool {
        self.background_allowed
    }

    /// Computes `(p99_ms, p999_ms, max_ms)` across the rolling frame window.
    pub fn percentiles_ms(&self) -> (f32, f32, f32) {
        if self.samples_us.is_empty() {
            return (0.0, 0.0, 0.0);
        }
        let mut sorted: Vec<u32> = self.samples_us.iter().copied().collect();
        sorted.sort_unstable();
        let n = sorted.len();
        let p99 = sorted[((n - 1) * 99) / 100] as f32 / 1000.0;
        let p999 = sorted[((n - 1) * 999) / 1000] as f32 / 1000.0;
        let max_ms = sorted[n - 1] as f32 / 1000.0;
        (p99, p999, max_ms)
    }
}

/// Transfer workload classes for hardware `D3D12_COMMAND_LIST_TYPE_COPY` pipelining.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferKind {
    StreamedMip,
    DetileStaging,
    ShadowBuffer,
    CriticalInline,
}

/// Target D3D12 command queue selected by [`CopyQueueRouter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueTarget {
    /// Dedicated asynchronous DMA `COPY` queue with non-blocking fence handoff.
    CopyDma,
    /// Inline on the active `DIRECT` queue (tiny or frame-immediate barriers).
    DirectInline,
}

/// Decides whether a GPU upload should be routed onto the hardware `COPY` queue
/// so PCIe transfers overlap 100% with `DIRECT` and `COMPUTE` execution.
pub fn route_transfer(kind: TransferKind, bytes: u64, copy_queue_enabled: bool) -> QueueTarget {
    if !copy_queue_enabled {
        return QueueTarget::DirectInline;
    }
    match kind {
        TransferKind::StreamedMip | TransferKind::DetileStaging => {
            if bytes >= 4096 {
                QueueTarget::CopyDma
            } else {
                QueueTarget::DirectInline
            }
        }
        TransferKind::ShadowBuffer => {
            if bytes >= 32 * 1024 {
                QueueTarget::CopyDma
            } else {
                QueueTarget::DirectInline
            }
        }
        TransferKind::CriticalInline => QueueTarget::DirectInline,
    }
}

/// Tracks non-blocking fence handoffs between `COPY` -> `DIRECT`/`COMPUTE`.
#[derive(Debug, Default)]
pub struct CopyQueueStats {
    bytes_pipelined: AtomicU64,
    handoffs: AtomicU64,
}

impl CopyQueueStats {
    pub fn record_dma(&self, bytes: u64) {
        self.bytes_pipelined.fetch_add(bytes, Relaxed);
        self.handoffs.fetch_add(1, Relaxed);
    }

    pub fn take_mb_pipelined(&self) -> f32 {
        let bytes = self.bytes_pipelined.swap(0, Relaxed);
        bytes as f32 / (1024.0 * 1024.0)
    }

    pub fn total_handoffs(&self) -> u64 {
        self.handoffs.load(Relaxed)
    }
}

// ---------------------------------------------------------------------------
// Global fast-path accessors for `larp-gpu::frame` and background workers
// ---------------------------------------------------------------------------

static GLOBAL_GOV: OnceLock<Mutex<PacingGovernor>> = OnceLock::new();
static SPIN_CACHE_US: AtomicU32 = AtomicU32::new(DEFAULT_SPIN_US as u32);
static BG_ALLOWED: AtomicBool = AtomicBool::new(true);
static COPY_STATS: CopyQueueStats = CopyQueueStats {
    bytes_pipelined: AtomicU64::new(0),
    handoffs: AtomicU64::new(0),
};

fn gov() -> &'static Mutex<PacingGovernor> {
    GLOBAL_GOV.get_or_init(|| Mutex::new(PacingGovernor::default()))
}

pub fn spin_margin() -> Duration {
    Duration::from_micros(u64::from(SPIN_CACHE_US.load(Relaxed)))
}

pub fn allow_background_work() -> bool {
    BG_ALLOWED.load(Relaxed)
}

pub fn set_target_fps(fps: Option<u32>) {
    if let Ok(mut g) = gov().lock() {
        g.set_target_fps(fps);
    }
}

pub fn record_sleep_wake(requested: Duration, actual: Duration) {
    if let Ok(mut g) = gov().try_lock() {
        g.record_sleep_wake(requested, actual);
        SPIN_CACHE_US.store(g.spin_margin_us as u32, Relaxed);
    }
}

pub fn record_frame_us(frame_us: u32) -> Option<f32> {
    let mut g = gov().lock().unwrap_or_else(|e| e.into_inner());
    let hitch = g.record_frame(frame_us);
    BG_ALLOWED.store(g.allow_background_work(), Relaxed);
    hitch
}

pub fn percentiles_ms() -> (f32, f32, f32) {
    let g = gov().lock().unwrap_or_else(|e| e.into_inner());
    g.percentiles_ms()
}

pub fn copy_stats() -> &'static CopyQueueStats {
    &COPY_STATS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn governor_adapts_spin_margin_and_gates_background_work() {
        let mut g = PacingGovernor::new(Duration::from_micros(16_667));
        // Simulate tickless Linux kernel with tiny 80us wake overshoot.
        for _ in 0..40 {
            g.record_sleep_wake(Duration::from_millis(5), Duration::from_micros(5_080));
        }
        assert!(g.spin_margin() < Duration::from_micros(600));

        // Frame well within budget allows background work.
        assert!(g.record_frame(10_000).is_none());
        assert!(g.allow_background_work());

        // Heavy frame >85% of 16.67ms closes background budget gate.
        let _ = g.record_frame(15_500);
        assert!(!g.allow_background_work());

        // Severe 120ms spike triggers hitch alert.
        let hitch = g.record_frame(120_000);
        assert_eq!(hitch, Some(120.0));
        let (p99, _, max_ms) = g.percentiles_ms();
        assert!(max_ms >= 120.0 && p99 >= 15.0);
    }

    #[test]
    fn copy_queue_routes_large_streaming_uploads_to_dma() {
        assert_eq!(route_transfer(TransferKind::StreamedMip, 65536, true), QueueTarget::CopyDma);
        assert_eq!(route_transfer(TransferKind::ShadowBuffer, 128 * 1024, true), QueueTarget::CopyDma);
        assert_eq!(route_transfer(TransferKind::CriticalInline, 256 * 1024, true), QueueTarget::DirectInline);
        assert_eq!(route_transfer(TransferKind::StreamedMip, 65536, false), QueueTarget::DirectInline);
    }
}
