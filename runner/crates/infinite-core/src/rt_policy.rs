//! Next-gen Ray Tracing acceleration structure policies:
//! - Static BLAS compaction (`ALLOW_COMPACTION` + `CopyRaytracingAccelerationStructure`)
//! - Dynamic BLAS/TLAS in-place updates (`PERFORM_UPDATE`)
//! - Auto-detected Shader Execution Reordering (SER) eligibility on RTX 40/50+.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::{GpuVendor, HardwareProfile, InfiniteConfig};

/// D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS bits.
pub const FLAG_ALLOW_UPDATE: u32 = 0x1;
pub const FLAG_ALLOW_COMPACTION: u32 = 0x2;
pub const FLAG_PREFER_FAST_TRACE: u32 = 0x4;
pub const FLAG_PREFER_FAST_BUILD: u32 = 0x8;
pub const FLAG_PERFORM_UPDATE: u32 = 0x20;

/// Minimum BLAS size (64 KiB) worth scheduling a post-build compaction copy for.
pub const COMPACTION_MIN_BYTES: u64 = 64 * 1024;

/// Running counters for telemetry (`infinite-ipc`).
static COMPACTED_BYTES_SAVED: AtomicU64 = AtomicU64::new(0);
static IN_PLACE_UPDATES: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlasBuildDecision {
    pub flags: u32,
    pub request_compaction_query: bool,
    pub use_in_place_update: bool,
}

/// Computes optimal DXR build flags for a BLAS given its dynamism, topology stability,
/// and Infinite's active config/hardware profile.
pub fn decide_blas_build(
    cfg: &InfiniteConfig,
    is_static: bool,
    existing_built: bool,
    topology_unchanged: bool,
    estimated_bytes: u64,
) -> BlasBuildDecision {
    if is_static {
        let compact = cfg.enable_blas_compaction && estimated_bytes >= COMPACTION_MIN_BYTES;
        let mut flags = FLAG_PREFER_FAST_TRACE;
        if compact {
            flags |= FLAG_ALLOW_COMPACTION;
        }
        BlasBuildDecision {
            flags,
            request_compaction_query: compact,
            use_in_place_update: false,
        }
    } else {
        let in_place = cfg.enable_rt_in_place_update && existing_built && topology_unchanged;
        let mut flags = FLAG_PREFER_FAST_BUILD | FLAG_ALLOW_UPDATE;
        if in_place {
            flags |= FLAG_PERFORM_UPDATE;
        }
        BlasBuildDecision {
            flags,
            request_compaction_query: false,
            use_in_place_update: in_place,
        }
    }
}

/// Records real VRAM bytes reclaimed by `CopyRaytracingAccelerationStructure(..., COMPACT)`.
pub fn record_compaction_savings(original_bytes: u64, compacted_bytes: u64) {
    if original_bytes > compacted_bytes {
        COMPACTED_BYTES_SAVED.fetch_add(original_bytes - compacted_bytes, Relaxed);
    }
}

pub fn record_in_place_update() {
    IN_PLACE_UPDATES.fetch_add(1, Relaxed);
}

pub fn compacted_mb_saved() -> u32 {
    (COMPACTED_BYTES_SAVED.load(Relaxed) >> 20) as u32
}

pub fn in_place_updates_total() -> u64 {
    IN_PLACE_UPDATES.load(Relaxed)
}

/// Returns true when Shader Execution Reordering (SER) should be enabled for
/// divergent RT shadow / reflection shaders (RTX 40/50 Ada/Blackwell with driver support).
pub fn ser_enabled(cfg: &InfiniteConfig, profile: &HardwareProfile) -> bool {
    if !cfg.enable_ser || !profile.supports_ser {
        return false;
    }
    matches!(profile.vendor, GpuVendor::Nvidia) && !profile.runtime.is_wine()
}

/// Heuristic adapter-name check for NVIDIA Ada (RTX 40) and Blackwell (RTX 50) GPUs.
pub fn adapter_supports_ser_heuristic(vendor: GpuVendor, adapter_name: &str) -> bool {
    if vendor != GpuVendor::Nvidia {
        return false;
    }
    let u = adapter_name.to_ascii_uppercase();
    u.contains("RTX 40") || u.contains("RTX 50") || u.contains("RTX PRO") || u.contains("ADA") || u.contains("BLACKWELL")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_blas_requests_compaction_and_dynamic_uses_in_place() {
        let cfg = InfiniteConfig::default();
        let st = decide_blas_build(&cfg, true, false, false, 2 << 20);
        assert!(st.request_compaction_query);
        assert_ne!(st.flags & FLAG_ALLOW_COMPACTION, 0);
        assert_ne!(st.flags & FLAG_PREFER_FAST_TRACE, 0);

        let dyn_up = decide_blas_build(&cfg, false, true, true, 512 << 10);
        assert!(dyn_up.use_in_place_update);
        assert_ne!(dyn_up.flags & FLAG_PERFORM_UPDATE, 0);
    }

    #[test]
    fn ser_heuristic_matches_ada_and_blackwell() {
        assert!(adapter_supports_ser_heuristic(GpuVendor::Nvidia, "NVIDIA GeForce RTX 4090"));
        assert!(adapter_supports_ser_heuristic(GpuVendor::Nvidia, "NVIDIA GeForce RTX 5080"));
        assert!(!adapter_supports_ser_heuristic(GpuVendor::Nvidia, "NVIDIA GeForce RTX 3080"));
        assert!(!adapter_supports_ser_heuristic(GpuVendor::Amd, "AMD Radeon RX 7900 XTX"));
    }
}
