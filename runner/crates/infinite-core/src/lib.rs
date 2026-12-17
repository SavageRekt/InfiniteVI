//! Infinite Core: centralized configuration, hardware & VKD3D-Proton 3.2+
//! fast-path detection, D3D12 performance policies (Render Passes, COPY-queue
//! DMA routing, RT compaction/in-place/SER, barrier coalescing, indirect draw
//! batching, FP16 DXIL promotion), and Infinite's custom guardrails.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

pub mod batching;
pub mod fp16;
pub mod render_pass;
pub mod rt_policy;
pub mod vkd3d;

/// Primary runner executable & NVIDIA DRS profile name.
pub const RUNNER_EXE_NAME: &str = "infinite.exe";
pub const NV_PROFILE_NAME: &str = "infinite";
/// NVIDIA Driver Shader Cache Max Size (10 GiB in MiB) for `0x0019_BB68`.
pub const NV_DXCACHE_TARGET_MIB: u32 = 10_240;
/// Default frames a live `View::Placed` descriptor stays shielded from eviction.
pub const DEFAULT_PLACED_LIVE_FRAMES: u64 = 1800;
/// Small-card VRAM threshold (<6.5 GiB) triggering Infinite's 70% placement cap.
pub const SMALL_CARD_BUDGET_BYTES: u64 = 6500 << 20;
/// Minimum pager floor on small cards (1600 MiB).
pub const SMALL_CARD_PAGER_FLOOR: u64 = 1600 << 20;
/// VKD3D-Proton 3.2+ / `VK_EXT_descriptor_heap` safe descriptor heap ceiling.
pub const DESCRIPTOR_HEAP_SPEC_LIMIT: u32 = 1_000_000;
/// Native Windows NVIDIA view descriptor heap ceiling.
pub const NATIVE_NV_DESCRIPTOR_HEAP_LIMIT: u32 = 2_097_152;

/// Global optimization preset. Defaults to [`Preset::Performance`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    /// Performance-first default: fast verified replacements, closed-loop
    /// pacing, COPY-queue DMA, BLAS compaction, barrier coalescing, FP16.
    Performance,
    /// Conservative middle ground.
    Balanced,
    /// Opt-in 1:1 Xbox Series X fidelity mode (translated console shaders
    /// preferred unless a replacement is verified visually identical).
    Xbox1To1,
}

impl Preset {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "xbox" | "xbox1to1" | "1:1" | "accuracy" | "fidelity" => Self::Xbox1To1,
            "balanced" => Self::Balanced,
            _ => Self::Performance,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Performance => "performance",
            Self::Balanced => "balanced",
            Self::Xbox1To1 => "xbox1to1",
        }
    }
}

/// GPU vendor IDs (PCI SIG).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Unknown(u32),
}

impl GpuVendor {
    pub fn from_pci_id(vendor_id: u32) -> Self {
        match vendor_id {
            0x10DE => Self::Nvidia,
            0x1002 => Self::Amd,
            0x8086 => Self::Intel,
            other => Self::Unknown(other),
        }
    }
}

/// Host runtime environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostRuntime {
    NativeWindows,
    WineLegacy,
    Vkd3dProton32Plus { major: u32, minor: u32 },
}

impl HostRuntime {
    pub fn is_wine(self) -> bool {
        !matches!(self, Self::NativeWindows)
    }

    pub fn is_vkd3d_fast_path(self) -> bool {
        matches!(self, Self::Vkd3dProton32Plus { .. })
    }
}

/// Hardware & driver feature profile detected at startup.
#[derive(Debug, Clone)]
pub struct HardwareProfile {
    pub vendor: GpuVendor,
    pub adapter_name: String,
    pub vram_bytes: u64,
    pub logical_cpus: u32,
    pub runtime: HostRuntime,
    pub rebar_supported: bool,
    pub render_pass_tier: u32,
    pub supports_fp16: bool,
    pub supports_ser: bool,
    pub supports_work_graphs: bool,
}

impl Default for HardwareProfile {
    fn default() -> Self {
        Self {
            vendor: GpuVendor::Unknown(0),
            adapter_name: String::from("Unknown GPU"),
            vram_bytes: 8 * (1 << 30),
            logical_cpus: std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(8),
            runtime: HostRuntime::NativeWindows,
            rebar_supported: false,
            render_pass_tier: 0,
            supports_fp16: true,
            supports_ser: false,
            supports_work_graphs: false,
        }
    }
}

impl HardwareProfile {
    /// Whether this adapter benefits from Infinite's small-VRAM (<6.5 GiB) protections.
    pub fn is_small_vram(&self) -> bool {
        self.vram_bytes < SMALL_CARD_BUDGET_BYTES
    }

    /// Optimal view descriptor heap limit respecting `VK_EXT_descriptor_heap` (1,000,000)
    /// on VKD3D-Proton 3.2+ and AMD cards while preserving 2M slots on native Windows NVIDIA.
    pub fn view_descriptor_heap_limit(&self) -> u32 {
        if self.runtime.is_vkd3d_fast_path() || matches!(self.vendor, GpuVendor::Amd | GpuVendor::Intel) {
            DESCRIPTOR_HEAP_SPEC_LIMIT
        } else {
            NATIVE_NV_DESCRIPTOR_HEAP_LIMIT
        }
    }

    /// On VKD3D-Proton 3.2+, the rewritten `dxil-spirv` structurizer handles multi-exit
    /// loops natively; bypass the legacy Wine `single_return` DXIL slow-path.
    pub fn bypass_single_return_dxil(&self) -> bool {
        match self.runtime {
            HostRuntime::NativeWindows => true,
            HostRuntime::Vkd3dProton32Plus { .. } => true,
            HostRuntime::WineLegacy => false,
        }
    }

    /// Align `WRITE_BACK` allocations with coherent host-visible memory on VKD3D-Proton 3.2+.
    pub fn prefer_coherent_writeback(&self) -> bool {
        self.runtime.is_vkd3d_fast_path()
    }
}

/// Top-level Infinite engine configuration (`infinite.toml` + env overrides).
#[derive(Debug, Clone)]
pub struct InfiniteConfig {
    pub preset: Preset,
    pub enable_render_passes: bool,
    pub enable_transient_aliasing: bool,
    pub enable_copy_queue_dma: bool,
    pub enable_blas_compaction: bool,
    pub enable_rt_in_place_update: bool,
    pub enable_ser: bool,
    pub enable_barrier_coalescing: bool,
    pub enable_indirect_batching: bool,
    pub enable_work_graphs: bool,
    pub enable_fp16_promotion: bool,
    pub enable_async_pso_prewarm: bool,
    pub enable_vkd3d_fast_path: bool,
    pub placed_live_frames: u64,
    pub dlss_reactive: bool,
    pub ipc_dir: Option<PathBuf>,
}

impl Default for InfiniteConfig {
    fn default() -> Self {
        Self {
            preset: Preset::Performance,
            enable_render_passes: true,
            enable_transient_aliasing: true,
            enable_copy_queue_dma: true,
            enable_blas_compaction: true,
            enable_rt_in_place_update: true,
            enable_ser: true,
            enable_barrier_coalescing: true,
            enable_indirect_batching: true,
            enable_work_graphs: true,
            enable_fp16_promotion: true,
            enable_async_pso_prewarm: true,
            enable_vkd3d_fast_path: true,
            placed_live_frames: DEFAULT_PLACED_LIVE_FRAMES,
            dlss_reactive: false,
            ipc_dir: None,
        }
    }
}

impl InfiniteConfig {
    /// Parses a minimal flat key=value `infinite.toml` string (comments `#` ignored).
    pub fn parse_toml(src: &str) -> Self {
        let mut cfg = Self::default();
        let mut map = HashMap::new();
        for raw_line in src.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() || line.starts_with('[') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                map.insert(k.trim().to_ascii_lowercase(), v.trim().trim_matches('"').to_string());
            }
        }
        if let Some(v) = map.get("preset") {
            cfg.preset = Preset::parse(v);
        }
        let get_bool = |key: &str, default: bool| -> bool {
            map.get(key)
                .map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes"))
                .unwrap_or(default)
        };
        cfg.enable_render_passes = get_bool("render_passes", cfg.enable_render_passes);
        cfg.enable_transient_aliasing = get_bool("transient_aliasing", cfg.enable_transient_aliasing);
        cfg.enable_copy_queue_dma = get_bool("copy_queue_dma", cfg.enable_copy_queue_dma);
        cfg.enable_blas_compaction = get_bool("blas_compaction", cfg.enable_blas_compaction);
        cfg.enable_rt_in_place_update = get_bool("rt_in_place_update", cfg.enable_rt_in_place_update);
        cfg.enable_ser = get_bool("ser", cfg.enable_ser);
        cfg.enable_barrier_coalescing = get_bool("barrier_coalescing", cfg.enable_barrier_coalescing);
        cfg.enable_indirect_batching = get_bool("indirect_batching", cfg.enable_indirect_batching);
        cfg.enable_work_graphs = get_bool("work_graphs", cfg.enable_work_graphs);
        cfg.enable_fp16_promotion = get_bool("fp16_promotion", cfg.enable_fp16_promotion);
        cfg.enable_async_pso_prewarm = get_bool("async_pso_prewarm", cfg.enable_async_pso_prewarm);
        cfg.enable_vkd3d_fast_path = get_bool("vkd3d_fast_path", cfg.enable_vkd3d_fast_path);
        cfg.dlss_reactive = get_bool("dlss_reactive", cfg.dlss_reactive);
        if let Some(v) = map.get("placed_live_frames").and_then(|s| s.parse::<u64>().ok()) {
            cfg.placed_live_frames = v;
        }
        cfg.apply_env_overrides();
        cfg
    }

    /// Loads `infinite.toml` from `dir` if present, then applies `INFINITE_*` / `LARP_*` env overrides.
    pub fn load_from_dir(dir: Option<&Path>) -> Self {
        let mut cfg = dir
            .and_then(|d| std::fs::read_to_string(d.join("infinite.toml")).ok())
            .map(|s| Self::parse_toml(&s))
            .unwrap_or_else(|| {
                let mut c = Self::default();
                c.apply_env_overrides();
                c
            });
        if cfg.ipc_dir.is_none() {
            cfg.ipc_dir = dir.map(|d| d.join("infinite-ipc"));
        }
        cfg
    }

    /// Serializes to clean `infinite.toml`.
    pub fn to_toml(&self) -> String {
        format!(
            "# Infinite Engine Configuration\n\
             preset = \"{}\"\n\
             render_passes = {}\n\
             transient_aliasing = {}\n\
             copy_queue_dma = {}\n\
             blas_compaction = {}\n\
             rt_in_place_update = {}\n\
             ser = {}\n\
             barrier_coalescing = {}\n\
             indirect_batching = {}\n\
             work_graphs = {}\n\
             fp16_promotion = {}\n\
             async_pso_prewarm = {}\n\
             vkd3d_fast_path = {}\n\
             placed_live_frames = {}\n\
             dlss_reactive = {}\n",
            self.preset.as_str(),
            self.enable_render_passes,
            self.enable_transient_aliasing,
            self.enable_copy_queue_dma,
            self.enable_blas_compaction,
            self.enable_rt_in_place_update,
            self.enable_ser,
            self.enable_barrier_coalescing,
            self.enable_indirect_batching,
            self.enable_work_graphs,
            self.enable_fp16_promotion,
            self.enable_async_pso_prewarm,
            self.enable_vkd3d_fast_path,
            self.placed_live_frames,
            self.dlss_reactive,
        )
    }

    fn apply_env_overrides(&mut self) {
        let env_bool = |name: &str, cur: bool| -> bool {
            match std::env::var(name).ok().as_deref().map(str::trim) {
                Some("1" | "true" | "TRUE" | "on" | "ON") => true,
                Some("0" | "false" | "FALSE" | "off" | "OFF") => false,
                _ => cur,
            }
        };
        if let Ok(v) = std::env::var("INFINITE_PRESET") {
            self.preset = Preset::parse(&v);
        }
        self.enable_render_passes = env_bool("INFINITE_RENDER_PASSES", self.enable_render_passes);
        self.enable_transient_aliasing = env_bool("INFINITE_TRANSIENT_ALIAS", self.enable_transient_aliasing);
        self.enable_copy_queue_dma = env_bool("INFINITE_COPY_QUEUE_DMA", self.enable_copy_queue_dma);
        self.enable_blas_compaction = env_bool("INFINITE_BLAS_COMPACTION", self.enable_blas_compaction);
        self.enable_rt_in_place_update = env_bool("INFINITE_RT_IN_PLACE", self.enable_rt_in_place_update);
        self.enable_ser = env_bool("INFINITE_SER", self.enable_ser);
        self.enable_barrier_coalescing = env_bool("INFINITE_BARRIER_COALESCE", self.enable_barrier_coalescing);
        self.enable_indirect_batching = env_bool("INFINITE_INDIRECT_BATCH", self.enable_indirect_batching);
        self.enable_work_graphs = env_bool("INFINITE_WORK_GRAPHS", self.enable_work_graphs);
        self.enable_fp16_promotion = env_bool("INFINITE_FP16_PROMO", self.enable_fp16_promotion);
        self.enable_async_pso_prewarm = env_bool("INFINITE_ASYNC_PSO", self.enable_async_pso_prewarm);
        self.enable_vkd3d_fast_path = env_bool("INFINITE_VKD3D_FAST_PATH", self.enable_vkd3d_fast_path);
        self.dlss_reactive = env_bool("LARP_DLSS_REACTIVE", self.dlss_reactive);
        if let Ok(p) = std::env::var("INFINITE_IPC_DIR") {
            let trimmed = p.trim();
            if !trimmed.is_empty() {
                self.ipc_dir = Some(PathBuf::from(trimmed));
            }
        }
    }
}

static GLOBAL_CONFIG: OnceLock<RwLock<InfiniteConfig>> = OnceLock::new();
static GLOBAL_PROFILE: OnceLock<RwLock<HardwareProfile>> = OnceLock::new();

pub fn config() -> InfiniteConfig {
    GLOBAL_CONFIG
        .get_or_init(|| {
            let dir = std::env::var("LARP_DATA_DIR").ok().map(PathBuf::from);
            RwLock::new(InfiniteConfig::load_from_dir(dir.as_deref()))
        })
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

pub fn set_config(cfg: InfiniteConfig) {
    let lock = GLOBAL_CONFIG.get_or_init(|| RwLock::new(cfg.clone()));
    *lock.write().unwrap_or_else(|e| e.into_inner()) = cfg;
}

pub fn profile() -> HardwareProfile {
    GLOBAL_PROFILE
        .get_or_init(|| RwLock::new(HardwareProfile::default()))
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

pub fn register_profile(profile: HardwareProfile) {
    tracing::info!(
        vendor = ?profile.vendor,
        adapter = %profile.adapter_name,
        vram_mb = profile.vram_bytes >> 20,
        runtime = ?profile.runtime,
        vkd3d_fast_path = profile.runtime.is_vkd3d_fast_path(),
        heap_limit = profile.view_descriptor_heap_limit(),
        render_pass_tier = profile.render_pass_tier,
        fp16 = profile.supports_fp16,
        ser = profile.supports_ser,
        work_graphs = profile.supports_work_graphs,
        "infinite-core: registered hardware profile"
    );
    let lock = GLOBAL_PROFILE.get_or_init(|| RwLock::new(profile.clone()));
    *lock.write().unwrap_or_else(|e| e.into_inner()) = profile;
}

// ---------------------------------------------------------------------------
// Migrated Infinite guardrails (centralized so upstream syncs stay 1-line hooks)
// ---------------------------------------------------------------------------

/// Infinite's placement cap numerator over 10: 70% on tight 6 GB cards (<6.5 GiB),
/// 80% on larger cards.
pub fn placement_cap_numerator(budget_bytes: u64) -> u64 {
    if budget_bytes < SMALL_CARD_BUDGET_BYTES { 7 } else { 8 }
}

/// Infinite's small-card pager floor (1600 MiB minimum) and 62% tier-1 floor.
pub fn pager_small_card_floor(third: u64) -> u64 {
    third.max(SMALL_CARD_PAGER_FLOOR)
}

pub fn pager_tier1_floor(c0: u64, uniform: u64) -> u64 {
    let floor_62 = ((u128::from(c0) * 62 / 100) as u64) & !0xFFFF;
    uniform.max(floor_62).min(c0)
}

/// Infinite's `exact_dlaa` odd-window snap: 1 px on standard 8px-aligned modes
/// and 1680x1050, 16 px tile snap on odd windowed sizes (e.g. 2560x1412).
pub fn dlss_grid_unit(width: i32, height: i32, is_dlss: bool, scale: f32, default_grid: i32) -> i32 {
    let exact_dlaa = is_dlss
        && (scale - 1.0).abs() < 1e-6
        && ((width % 8 == 0 && height % 8 == 0) || matches!((width, height), (1680, 1050)));
    if exact_dlaa { 1 } else { default_grid }
}

/// Returns whether Infinite allows forwarding the title's reactive bias mask to DLSS.
pub fn dlss_reactive_enabled() -> bool {
    if let Ok(v) = std::env::var("LARP_DLSS_REACTIVE") {
        return !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no");
    }
    config().dlss_reactive
}

/// Live `View::Placed` descriptor eviction protection window in frames.
pub fn placed_live_frames() -> u64 {
    config().placed_live_frames
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_card_cap_and_pager_floors() {
        assert_eq!(placement_cap_numerator(6000 << 20), 7);
        assert_eq!(placement_cap_numerator(8192 << 20), 8);
        assert_eq!(pager_small_card_floor(1000 << 20), SMALL_CARD_PAGER_FLOOR);
        assert_eq!(pager_small_card_floor(2400 << 20), 2400 << 20);
        let c0 = 4096 << 20;
        let t1 = pager_tier1_floor(c0, 2000 << 20);
        assert!(t1 >= ((c0 * 62 / 100) & !0xFFFF));
    }

    #[test]
    fn exact_dlaa_handles_odd_windows() {
        assert_eq!(dlss_grid_unit(2560, 1440, true, 1.0, 16), 1);
        assert_eq!(dlss_grid_unit(1680, 1050, true, 1.0, 16), 1);
        assert_eq!(dlss_grid_unit(2560, 1412, true, 1.0, 16), 16);
        assert_eq!(dlss_grid_unit(2560, 1440, true, 0.67, 16), 16);
        assert_eq!(dlss_grid_unit(2560, 1440, false, 1.0, 16), 16);
    }

    #[test]
    fn toml_round_trip() {
        let mut cfg = InfiniteConfig::default();
        cfg.preset = Preset::Xbox1To1;
        cfg.enable_ser = false;
        cfg.placed_live_frames = 2400;
        let parsed = InfiniteConfig::parse_toml(&cfg.to_toml());
        assert_eq!(parsed.preset, Preset::Xbox1To1);
        assert!(!parsed.enable_ser);
        assert_eq!(parsed.placed_live_frames, 2400);
    }

    #[test]
    fn vkd3d_fast_path_clamps_heap_and_bypasses_single_return() {
        let p = HardwareProfile {
            vendor: GpuVendor::Nvidia,
            runtime: HostRuntime::Vkd3dProton32Plus { major: 3, minor: 2 },
            ..Default::default()
        };
        assert_eq!(p.view_descriptor_heap_limit(), DESCRIPTOR_HEAP_SPEC_LIMIT);
        assert!(p.bypass_single_return_dxil());
        assert!(p.prefer_coherent_writeback());

        let legacy = HardwareProfile {
            vendor: GpuVendor::Nvidia,
            runtime: HostRuntime::WineLegacy,
            ..Default::default()
        };
        assert!(!legacy.bypass_single_return_dxil());
        assert!(!legacy.prefer_coherent_writeback());
    }
}
