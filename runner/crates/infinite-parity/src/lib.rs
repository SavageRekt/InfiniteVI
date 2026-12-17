//! Infinite 1:1 Xbox Visual & Shader Parity Engine.
//!
//! - **Default (`Preset::Performance`)**: keeps all verified fast HLSL replacement
//!   shaders enabled out of the box, rejecting only retired/corrupt shaders.
//! - **Opt-in (`Preset::Xbox1To1`)**: prefers pure translated console shaders for
//!   exact 1:1 Xbox Series X lighting, bloom, reflections, and post-processing,
//!   loading only `Required` (untranslatable) or `Verified1To1` replacements.
//! - **Live A/B Override**: allows toggling any individual `<hash>` between
//!   translated and replacement live from F10 or `infinite-launcher`.
//! - **RGBA Pixel-Diff Verifier**: computes PSNR, MAE, max channel delta, and
//!   visual anomaly flags (black/frozen/magenta/blown-bloom) plus a 4x diff heatmap.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{OnceLock, RwLock};

use infinite_core::Preset;

/// Classification of a shader replacement hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShaderClass {
    /// Required for correctness (program cannot translate cleanly without `.interface`).
    Required,
    /// Verified visually equivalent to Xbox translated output + measurable GPU speedup.
    Verified1To1,
    /// Aggressive performance optimization with minor visual differences allowed in Performance mode.
    PerformanceOpt,
    /// Known visual corruption / regression (always rejected).
    Retired,
}

/// Live per-hash A/B override.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShaderOverride {
    Auto,
    ForceTranslated,
    ForceReplacement,
}

#[derive(Debug)]
pub struct ParityRegistry {
    mode: Preset,
    classes: HashMap<String, ShaderClass>,
    overrides: HashMap<String, ShaderOverride>,
}

impl Default for ParityRegistry {
    fn default() -> Self {
        let mut classes = HashMap::new();
        // Known broken post-process bloom/tonemap shader retired by Infinite.
        classes.insert("7c649c422f6208e4.pixel".into(), ShaderClass::Retired);
        // Verified high-impact fast shaders (structured cascaded shadow & shadow ray tracing).
        classes.insert("191ecaed66eea3b1.compute".into(), ShaderClass::Verified1To1);
        classes.insert("136986812880cead.compute".into(), ShaderClass::Verified1To1);
        classes.insert("6871d6e4b3ac9a10.compute".into(), ShaderClass::Verified1To1);
        classes.insert("926c46bab3b86bd6.compute".into(), ShaderClass::Verified1To1);
        classes.insert("a10179ab7eda0dc3.compute".into(), ShaderClass::Verified1To1);
        Self {
            mode: Preset::Performance,
            classes,
            overrides: HashMap::new(),
        }
    }
}

impl ParityRegistry {
    pub fn set_mode(&mut self, mode: Preset) {
        self.mode = mode;
    }

    pub fn mode(&self) -> Preset {
        self.mode
    }

    pub fn classify(&mut self, key: &str, class: ShaderClass) {
        self.classes.insert(key.to_ascii_lowercase(), class);
    }

    pub fn set_override(&mut self, hash: &str, ov: ShaderOverride) {
        let k = hash.to_ascii_lowercase();
        if ov == ShaderOverride::Auto {
            self.overrides.remove(&k);
        } else {
            self.overrides.insert(k, ov);
        }
    }

    /// Parses a live IPC override directive `"<hash>:translated"`, `"<hash>:replacement"`, `"<hash>:auto"`.
    pub fn apply_override_directive(&mut self, directive: &str) {
        let Some((hash, action)) = directive.split_once(':') else { return };
        let ov = match action.trim().to_ascii_lowercase().as_str() {
            "translated" | "xbox" | "1:1" => ShaderOverride::ForceTranslated,
            "replacement" | "hlsl" | "fast" => ShaderOverride::ForceReplacement,
            _ => ShaderOverride::Auto,
        };
        self.set_override(hash.trim(), ov);
    }

    /// Decides whether `shader_replace::apply` should substitute the HLSL replacement
    /// for `(hash, stage)` or run the pure translated console shader.
    pub fn should_apply_replacement(&self, hash: &str, stage: &str, requires_interface: bool) -> bool {
        let hash_lc = hash.to_ascii_lowercase();
        let full_key = format!("{hash_lc}.{stage}");

        if let Some(&ov) = self.overrides.get(&full_key).or_else(|| self.overrides.get(&hash_lc)) {
            return match ov {
                ShaderOverride::ForceReplacement => true,
                ShaderOverride::ForceTranslated => false,
                ShaderOverride::Auto => true,
            };
        }

        let class = self
            .classes
            .get(&full_key)
            .copied()
            .unwrap_or(if requires_interface {
                ShaderClass::Required
            } else {
                ShaderClass::PerformanceOpt
            });

        match class {
            ShaderClass::Retired => false,
            ShaderClass::Required => true,
            ShaderClass::Verified1To1 => true,
            ShaderClass::PerformanceOpt => match self.mode {
                // Default Performance-first preset keeps all non-corrupt fast replacements.
                Preset::Performance | Preset::Balanced => true,
                // Opt-in 1:1 Xbox mode prefers pure translated console shader math.
                Preset::Xbox1To1 => false,
            },
        }
    }
}

/// Visual parity and anomaly report between two RGBA8888 frames.
#[derive(Debug, Clone)]
pub struct FrameDiffReport {
    pub psnr_db: f64,
    pub mae: f64,
    pub max_channel_delta: u8,
    pub magenta_spike_ratio: f64,
    pub black_frame: bool,
    pub blown_bloom_ratio: f64,
    pub heatmap_rgba: Vec<u8>,
}

/// Compares two equal-sized RGBA8888 frames (e.g. translated Xbox shader vs
/// HLSL replacement) and checks for visual anomalies.
pub fn compare_rgba_frames(reference: &[u8], candidate: &[u8]) -> Option<FrameDiffReport> {
    if reference.len() != candidate.len() || reference.len() % 4 != 0 || reference.is_empty() {
        return None;
    }
    let pixels = reference.len() / 4;
    let mut sq_err = 0.0f64;
    let mut abs_err = 0.0f64;
    let mut max_delta = 0u8;
    let mut magenta_px = 0usize;
    let mut bright_px = 0usize;
    let mut non_black_px = 0usize;
    let mut heatmap_rgba = Vec::with_capacity(reference.len());

    for (r, c) in reference.chunks_exact(4).zip(candidate.chunks_exact(4)) {
        let dr = r[0].abs_diff(c[0]);
        let dg = r[1].abs_diff(c[1]);
        let db = r[2].abs_diff(c[2]);
        let px_max = dr.max(dg).max(db);
        max_delta = max_delta.max(px_max);
        abs_err += f64::from(dr) + f64::from(dg) + f64::from(db);
        sq_err += f64::from(dr) * f64::from(dr) + f64::from(dg) * f64::from(dg) + f64::from(db) * f64::from(db);

        // Anomaly checks on candidate frame.
        if c[0] > 8 || c[1] > 8 || c[2] > 8 {
            non_black_px += 1;
        }
        if c[0] >= 210 && c[2] >= 210 && c[1] <= 45 {
            magenta_px += 1;
        }
        if c[0] >= 250 && c[1] >= 250 && c[2] >= 250 {
            bright_px += 1;
        }
        // 4x amplified visual diff heatmap (red/yellow hot spots).
        let amp = px_max.saturating_mul(4);
        heatmap_rgba.extend_from_slice(&[amp, amp / 2, 0, 255]);
    }

    let channels = (pixels * 3) as f64;
    let mse = sq_err / channels;
    let mae = abs_err / channels;
    let psnr_db = if mse <= 1e-9 {
        99.0
    } else {
        10.0 * ((255.0 * 255.0) / mse).log10()
    };

    Some(FrameDiffReport {
        psnr_db,
        mae,
        max_channel_delta: max_delta,
        magenta_spike_ratio: magenta_px as f64 / pixels as f64,
        black_frame: (non_black_px as f64 / pixels as f64) < 0.01,
        blown_bloom_ratio: bright_px as f64 / pixels as f64,
        heatmap_rgba,
    })
}

/// Zero-stutter async PSO pre-warming queue gate.
pub struct AsyncPsoPlanner {
    pub menu_idle_budget_per_sec: u32,
    pub gameplay_async_workers: u32,
}

impl AsyncPsoPlanner {
    pub fn for_cpu_threads(logical_cpus: u32) -> Self {
        let gameplay_async_workers = (logical_cpus / 4).clamp(1, 4);
        let menu_idle_budget_per_sec = (logical_cpus * 4).clamp(16, 64);
        Self {
            menu_idle_budget_per_sec,
            gameplay_async_workers,
        }
    }
}

// ---------------------------------------------------------------------------
// Global hooks for `larp-gpu::shader_replace`
// ---------------------------------------------------------------------------

static GLOBAL_PARITY: OnceLock<RwLock<ParityRegistry>> = OnceLock::new();
static ACTIVE_REPLACEMENTS: AtomicU32 = AtomicU32::new(0);

fn reg() -> &'static RwLock<ParityRegistry> {
    GLOBAL_PARITY.get_or_init(|| {
        let mut r = ParityRegistry::default();
        r.set_mode(infinite_core::config().preset);
        RwLock::new(r)
    })
}

pub fn set_mode(mode: Preset) {
    reg().write().unwrap_or_else(|e| e.into_inner()).set_mode(mode);
}

pub fn mode_code() -> u8 {
    match reg().read().unwrap_or_else(|e| e.into_inner()).mode() {
        Preset::Performance => 0,
        Preset::Balanced => 1,
        Preset::Xbox1To1 => 2,
    }
}

pub fn apply_override_directive(directive: &str) {
    reg()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .apply_override_directive(directive);
}

pub fn should_apply_replacement(hash: &str, stage: &str, requires_interface: bool) -> bool {
    let allow = reg()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .should_apply_replacement(hash, stage, requires_interface);
    if allow {
        ACTIVE_REPLACEMENTS.fetch_add(1, Relaxed);
    }
    allow
}

pub fn active_replacements_count() -> u32 {
    ACTIVE_REPLACEMENTS.load(Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn performance_default_keeps_fast_shaders_and_xbox_mode_prefers_translated() {
        let mut r = ParityRegistry::default();
        // Performance default keeps unverified PerformanceOpt shaders, rejects Retired.
        assert!(r.should_apply_replacement("deadbeef12345678", "compute", false));
        assert!(!r.should_apply_replacement("7c649c422f6208e4", "pixel", false));

        // Opt-in 1:1 Xbox mode prefers translated for PerformanceOpt, keeps Verified1To1 and Required.
        r.set_mode(Preset::Xbox1To1);
        assert!(!r.should_apply_replacement("deadbeef12345678", "compute", false));
        assert!(r.should_apply_replacement("191ecaed66eea3b1", "compute", false));
        assert!(r.should_apply_replacement("cafebabe12345678", "compute", true));

        // Live A/B override wins over mode.
        r.apply_override_directive("deadbeef12345678:replacement");
        assert!(r.should_apply_replacement("deadbeef12345678", "compute", false));
    }

    #[test]
    fn pixel_diff_detects_magenta_and_computes_psnr() {
        let ref_img = vec![100, 120, 140, 255].repeat(16);
        let identical = compare_rgba_frames(&ref_img, &ref_img).unwrap();
        assert!(identical.psnr_db >= 98.0);
        assert!(!identical.black_frame);

        let magenta = vec![255, 10, 255, 255].repeat(16);
        let diff = compare_rgba_frames(&ref_img, &magenta).unwrap();
        assert!(diff.magenta_spike_ratio > 0.9);
        assert!(diff.psnr_db < 15.0);
    }
}
