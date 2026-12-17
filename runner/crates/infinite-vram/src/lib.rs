//! Predictive Unified-Memory VRAM Governor & Transient Heap Aliasing Pool.
//!
//! Combines real-time DXGI `used / budget` ratio with fill velocity (`MiB/s`)
//! to proactively shed cold caches and redirect `Placeable` copies to host
//! memory *before* hitting the WDDM paging cliff—while strictly preserving
//! live `View::Placed` world/vehicle descriptors so geometry never vanishes.

use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use infinite_core::render_pass::{AliasPlacement, TransientResourceDesc, pack_transient_aliases};
use infinite_core::{GpuVendor, HardwareProfile, InfiniteConfig, Preset};

/// Predictive VRAM pressure tier (`0 = Green`, `1 = Amber`, `2 = Orange`, `3 = Critical`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum PressureTier {
    Green = 0,
    Amber = 1,
    Orange = 2,
    Critical = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VramAction {
    pub tier: PressureTier,
    pub trim_cold_mips: bool,
    pub allow_card_placement: bool,
    pub emergency_stale_evict: bool,
    pub protect_live_placed_views: bool,
}

/// Tracks VRAM fill velocity and computes predictive residency actions.
#[derive(Debug, Default)]
pub struct VramGovernor {
    last_frame: u64,
    last_used_bytes: u64,
    velocity_mib_per_sec: f64,
    current_tier: u8,
}

impl VramGovernor {
    /// Observes a frame's DXGI `budget` and `used` bytes and returns the
    /// predictive action for this frame.
    pub fn observe(&mut self, frame: u64, budget_bytes: u64, used_bytes: u64, fps_hint: f64) -> VramAction {
        if budget_bytes == 0 {
            return VramAction {
                tier: PressureTier::Green,
                trim_cold_mips: false,
                allow_card_placement: true,
                emergency_stale_evict: false,
                protect_live_placed_views: true,
            };
        }

        if self.last_frame == 0 {
            self.velocity_mib_per_sec = 0.0;
        } else {
            let df = frame.saturating_sub(self.last_frame).max(1) as f64;
            let dt_sec = (df / fps_hint.clamp(10.0, 240.0)).max(0.004);
            let delta_mib = (used_bytes as f64 - self.last_used_bytes as f64) / (1024.0 * 1024.0);
            let inst_vel = (delta_mib / dt_sec).max(0.0);
            self.velocity_mib_per_sec = 0.8 * self.velocity_mib_per_sec + 0.2 * inst_vel;
        }
        self.last_frame = frame;
        self.last_used_bytes = used_bytes;

        let ratio = used_bytes as f64 / budget_bytes as f64;
        let small_card = budget_bytes < infinite_core::SMALL_CARD_BUDGET_BYTES;
        let amber_thresh = if small_card { 0.72 } else { 0.78 };
        let orange_thresh = if small_card { 0.82 } else { 0.86 };
        let crit_thresh = if small_card { 0.90 } else { 0.93 };

        let tier = if ratio >= crit_thresh {
            PressureTier::Critical
        } else if ratio >= orange_thresh || (ratio >= amber_thresh && self.velocity_mib_per_sec > 240.0) {
            PressureTier::Orange
        } else if ratio >= amber_thresh || self.velocity_mib_per_sec > 150.0 {
            PressureTier::Amber
        } else {
            PressureTier::Green
        };
        self.current_tier = tier as u8;

        VramAction {
            tier,
            trim_cold_mips: tier >= PressureTier::Amber,
            allow_card_placement: tier < PressureTier::Orange,
            emergency_stale_evict: tier >= PressureTier::Critical,
            // Always shield live geometry/vehicle descriptors from eviction.
            protect_live_placed_views: true,
        }
    }

    pub fn velocity_mib_s(&self) -> f64 {
        self.velocity_mib_per_sec
    }
}

/// Manages packed VRAM offsets for short-lived frame-graph render targets/UAVs.
#[derive(Debug, Default)]
pub struct TransientAliasPool {
    peak_bytes: u64,
    raw_bytes: u64,
    placements: Vec<AliasPlacement>,
}

impl TransientAliasPool {
    pub fn rebuild(&mut self, descs: &[TransientResourceDesc]) {
        self.raw_bytes = descs.iter().map(|d| d.size_bytes).sum();
        let (peak, placements) = pack_transient_aliases(descs);
        self.peak_bytes = peak;
        self.placements = placements;
    }

    pub fn offset_of(&self, id: u64) -> Option<u64> {
        self.placements.iter().find(|p| p.id == id).map(|p| p.heap_offset)
    }

    pub fn peak_bytes(&self) -> u64 {
        self.peak_bytes
    }

    pub fn saved_bytes(&self) -> u64 {
        self.raw_bytes.saturating_sub(self.peak_bytes)
    }
}

/// Generates an optimal Performance-first [`InfiniteConfig`] tuned to the
/// detected GPU VRAM tier, vendor, and Windows vs VKD3D-Proton runtime.
pub fn recommend_config(profile: &HardwareProfile) -> InfiniteConfig {
    let mut cfg = InfiniteConfig {
        preset: Preset::Performance,
        ..InfiniteConfig::default()
    };
    cfg.enable_ser = infinite_core::rt_policy::ser_enabled(&cfg, profile);
    cfg.enable_fp16_promotion = profile.supports_fp16;
    cfg.enable_vkd3d_fast_path = profile.runtime.is_vkd3d_fast_path();
    cfg.enable_work_graphs = profile.supports_work_graphs && !profile.runtime.is_wine();
    if profile.is_small_vram() {
        // Keep compaction and transient aliasing aggressively on for 6 GB cards.
        cfg.enable_blas_compaction = true;
        cfg.enable_transient_aliasing = true;
        cfg.placed_live_frames = 1800;
    } else if profile.vram_bytes >= 16 * (1u64 << 30) && matches!(profile.vendor, GpuVendor::Nvidia | GpuVendor::Amd) {
        cfg.placed_live_frames = 3600;
    }
    cfg
}

// ---------------------------------------------------------------------------
// Global hooks for `larp-gpu::cardmem`
// ---------------------------------------------------------------------------

static GLOBAL_VRAM: OnceLock<Mutex<VramGovernor>> = OnceLock::new();
static CACHED_TIER: AtomicU8 = AtomicU8::new(0);

fn gov() -> &'static Mutex<VramGovernor> {
    GLOBAL_VRAM.get_or_init(|| Mutex::new(VramGovernor::default()))
}

pub fn observe_frame(frame: u64, budget_bytes: u64, used_bytes: u64, fps_hint: f64) -> VramAction {
    let mut g = gov().lock().unwrap_or_else(|e| e.into_inner());
    let action = g.observe(frame, budget_bytes, used_bytes, fps_hint);
    CACHED_TIER.store(action.tier as u8, Relaxed);
    action
}

pub fn current_pressure_tier() -> u8 {
    CACHED_TIER.load(Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn predictive_governor_escalates_before_oom_and_protects_live_views() {
        let mut g = VramGovernor::default();
        let budget = 6000 << 20; // 6 GB card
        let a0 = g.observe(1, budget, 3500 << 20, 60.0);
        assert_eq!(a0.tier, PressureTier::Green);
        assert!(a0.allow_card_placement);

        let a1 = g.observe(2, budget, 4500 << 20, 60.0);
        assert!(a1.tier >= PressureTier::Amber);
        assert!(a1.trim_cold_mips);

        let a2 = g.observe(3, budget, 5100 << 20, 60.0);
        assert_eq!(a2.tier, PressureTier::Orange);
        assert!(!a2.allow_card_placement);

        let a3 = g.observe(4, budget, 5600 << 20, 60.0);
        assert_eq!(a3.tier, PressureTier::Critical);
        assert!(a3.emergency_stale_evict);
        assert!(a3.protect_live_placed_views);
    }

    #[test]
    fn transient_pool_reports_vram_savings() {
        let mut pool = TransientAliasPool::default();
        pool.rebuild(&[
            TransientResourceDesc { id: 10, size_bytes: 32 << 20, alignment: 65536, first_pass: 0, last_pass: 1 },
            TransientResourceDesc { id: 11, size_bytes: 32 << 20, alignment: 65536, first_pass: 2, last_pass: 3 },
        ]);
        assert_eq!(pool.peak_bytes(), 32 << 20);
        assert_eq!(pool.saved_bytes(), 32 << 20);
        assert_eq!(pool.offset_of(10), pool.offset_of(11));
    }
}
