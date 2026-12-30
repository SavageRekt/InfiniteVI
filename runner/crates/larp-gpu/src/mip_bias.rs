//! `LARP_MIP_BIAS`: texture LOD bias adjustment for samplers the title makes
//! (`CreateSampler`, `CreateSamplerX`, and root-signature static samplers).
//! Defaults to `auto-soft` when unset; set `LARP_MIP_BIAS=off` to leave the
//! title's descriptor untouched.
//!
//! - `auto`: NVIDIA's advice for DLSS (Programming Guide 3.5, `DlssMipLevelBias
//!   = log2(render width / display width) - 1.0`), only while an upscaler
//!   (DLSS/FSR/XeSS) is active (else nothing). At 720 to 1080, 1440, 2160:
//!   -1.585, -2.0, -2.585.
//! - `auto-soft`: `log2(ratio)` only (the guide's bound when `auto` flickers;
//!   Intel's XeSS / AMD FSR formula): -0.585, -1.0, -1.585.
//! - a number (`-1.5`, `0.5`): that additive offset.
//!
//! In `auto` and `auto-soft`, the computed negative bias is applied as a
//! target floor (`min(title_bias, target)`) instead of blindly stacking on top
//! of any negative upscaler bias the title already wrote into the descriptor,
//! preventing double-stacked under-filtering/flicker on foliage and thin wires.
//! Explicit numeric offsets remain additive. The result is clamped to the D3D12
//! range.
//! Kept as the title made them: comparison samplers, minimum and maximum
//! reduction samplers, samplers whose LOD range is flat (no mip filter, or
//! `min_lod >= max_lod`), and point samplers (point minification and
//! magnification, not anisotropic).
//!
//! Timing: `auto` and `auto-soft` read the active render/display ratio at the
//! moment `host::make` builds the sampler (`dlss`, `fsr`, and `xess` populate
//! the ratio). Samplers created before the first upscaler reset or dispatch
//! receive offset `0.0` until recreated. One INFO line logs the mode; once,
//! after 30 s or 256 samplers, a second logs the histogram of incoming title
//! biases and changed/kept counts, after which the enabled path is lock-free.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;

/// The environment variable name.
pub(crate) const SWITCH: &str = "LARP_MIP_BIAS";

/// Samplers seen after which the summary is logged (or [`SUMMARY_AFTER`]).
const SUMMARY_SAMPLERS: u64 = 256;
const SUMMARY_AFTER: Duration = Duration::from_secs(30);
/// The most an offset can be (the D3D12 range's size).
const MAX_OFFSET: f32 = 16.0;

/// The scene's width over the display's width while DLSS/FSR is active, as f32
/// bits (`0`: upscaler off or unknown). Updated by `crate::dlss` via [`set_scale`].
static RENDER_RATIO: AtomicU32 = AtomicU32::new(0);
/// Set once the one-time histogram summary has been logged so steady-state
/// sampler creation never touches the stats mutex.
static SUMMARISED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Mode {
    Off,
    Auto,
    AutoSoft,
    Offset(f32),
}

/// The mode a value names; anything unreadable is off.
pub(crate) fn parse(value: &str) -> Mode {
    let value = value.trim();
    if value.eq_ignore_ascii_case("auto") {
        return Mode::Auto;
    }
    if value.eq_ignore_ascii_case("auto-soft") {
        return Mode::AutoSoft;
    }
    match value.parse::<f32>() {
        Ok(v) if v.is_finite() => Mode::Offset(v.clamp(-MAX_OFFSET, MAX_OFFSET)),
        _ => Mode::Off,
    }
}

/// Optional runtime/INI override set via `mip_lod_bias` in `settings.ini` or F10.
/// `0`: follow `LARP_MIP_BIAS` (or default `auto-soft`), `1`: off, `2`: auto, `3`: auto-soft.
static OVERRIDE_MODE: AtomicU32 = AtomicU32::new(0);

/// Sets an override from `settings.ini` (`None`: follow `LARP_MIP_BIAS` / default `auto-soft`).
pub fn ask_mode(choice: Option<u32>) {
    let val = match choice {
        Some(0) => 1, // off
        Some(1) => 2, // auto
        Some(2) => 3, // auto-soft
        _ => 0,       // default -> env or auto-soft
    };
    OVERRIDE_MODE.store(val, Relaxed);
}

/// The mode configured by `settings.ini` / F10 override or `LARP_MIP_BIAS` at startup.
/// Defaults to `auto-soft` (`log2(render/display)`) when unset so upscaled
/// frames stay crisp across NVIDIA, AMD, and Intel without over-sharpening
/// shimmer on foliage or thin wires. Set `LARP_MIP_BIAS=off` to keep the
/// title's native bias untouched.
fn mode() -> Mode {
    match OVERRIDE_MODE.load(Relaxed) {
        1 => return Mode::Off,
        2 => return Mode::Auto,
        3 => return Mode::AutoSoft,
        _ => {}
    }
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| match std::env::var(SWITCH) {
        Ok(v) if !v.trim().is_empty() => parse(&v),
        _ => Mode::AutoSoft,
    })
}

/// Updates the render-to-display width ratio used by `LARP_MIP_BIAS=auto`
/// and `auto-soft`. Pass `Some(render_width / display_width)` while an
/// upscaler is active, or `None` when off.
pub(crate) fn set_scale(ratio: Option<f32>) {
    let bits = ratio.filter(|r| r.is_finite() && *r > 0.0).map_or(0, f32::to_bits);
    RENDER_RATIO.store(bits, Relaxed);
}

fn render_ratio() -> Option<f32> {
    let bits = RENDER_RATIO.load(Relaxed);
    (bits != 0).then(|| f32::from_bits(bits))
}

fn describe(mode: Mode) -> String {
    match mode {
        Mode::Off => "off, the title's own bias".into(),
        Mode::Auto => "auto, log2(render/display) - 1 with upscaler on, else 0".into(),
        Mode::AutoSoft => "auto-soft, log2(render/display) with upscaler on, else 0".into(),
        Mode::Offset(v) => format!("offset {v:+.3}"),
    }
}

/// The offset to add for `mode`, given the scene's width over the display's
/// (`None`: upscaler off). Always finite.
pub(crate) fn offset(mode: Mode, ratio: Option<f32>) -> f32 {
    let log = |ratio: Option<f32>| ratio.filter(|r| r.is_finite() && *r > 0.0).map(f32::log2);
    let v = match mode {
        Mode::Off => 0.0,
        Mode::Auto => log(ratio).map_or(0.0, |l| l - 1.0),
        Mode::AutoSoft => log(ratio).unwrap_or(0.0),
        Mode::Offset(v) => v,
    };
    if v.is_finite() {
        v.clamp(-MAX_OFFSET, MAX_OFFSET)
    } else {
        0.0
    }
}

/// What became of one sampler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Changed,
    /// The offset was 0 or the sum clamped back to the same bias.
    Same,
    Comparison,
    Reduction,
    FlatLod,
    Point,
}

/// Compute the adjusted mip bias for a sampler given its filter/LOD settings.
/// In `Auto` / `AutoSoft`, negative targets act as a floor (`bias.min(target)`)
/// so we do not double-stack on top of an already-biased title sampler.
/// Explicit `Mode::Offset(v)` adds `v` directly.
fn compute_bias(
    filter: i32,
    comparison: D3D12_COMPARISON_FUNC,
    min_lod: f32,
    max_lod: f32,
    incoming_bias: f32,
    mode: Mode,
    offset: f32,
) -> (f32, Verdict) {
    let reduction = (filter >> 7) & 3;
    if reduction == 1 || comparison != D3D12_COMPARISON_FUNC_NEVER {
        return (incoming_bias, Verdict::Comparison);
    }
    if reduction != 0 {
        return (incoming_bias, Verdict::Reduction);
    }
    if min_lod >= max_lod {
        return (incoming_bias, Verdict::FlatLod);
    }
    if filter & 0x40 == 0 && filter & 0x14 == 0 {
        return (incoming_bias, Verdict::Point);
    }
    if offset == 0.0 {
        return (incoming_bias, Verdict::Same);
    }
    let bias = if incoming_bias.is_nan() { 0.0 } else { incoming_bias };
    let target = match mode {
        Mode::Auto | Mode::AutoSoft if offset < 0.0 => bias.min(offset),
        _ => bias + offset,
    };
    let new = target.clamp(D3D12_MIP_LOD_BIAS_MIN, D3D12_MIP_LOD_BIAS_MAX);
    if new == incoming_bias {
        (incoming_bias, Verdict::Same)
    } else {
        (new, Verdict::Changed)
    }
}

/// `desc` with `offset` applied to its bias (additive for explicit offsets,
/// floor for `Auto`/`AutoSoft` negative targets), or as it was when kept.
#[cfg(test)]
fn apply(desc: D3D12_SAMPLER_DESC, offset: f32) -> (D3D12_SAMPLER_DESC, Verdict) {
    apply_with_mode(desc, Mode::Offset(offset), offset)
}

fn apply_with_mode(mut desc: D3D12_SAMPLER_DESC, mode: Mode, offset: f32) -> (D3D12_SAMPLER_DESC, Verdict) {
    let (new_bias, verdict) = compute_bias(
        desc.Filter.0,
        desc.ComparisonFunc,
        desc.MinLOD,
        desc.MaxLOD,
        desc.MipLODBias,
        mode,
        offset,
    );
    if verdict == Verdict::Changed {
        desc.MipLODBias = new_bias;
    }
    (desc, verdict)
}

/// Standard upscaler render-to-display ratios primed deterministically in
/// `pipeline::samplers::prime` so static-sampler pipelines cache across runs.
pub(crate) const STANDARD_RATIOS: [f32; 6] = [1.0, 0.77, 0.6667, 0.58, 0.5, 0.3333];

fn snap_static_ratio(ratio: Option<f32>) -> Option<f32> {
    ratio.map(|r| {
        STANDARD_RATIOS
            .iter()
            .copied()
            .find(|&s| (r - s).abs() <= 0.015)
            .unwrap_or(r)
    })
}

/// Adjust a root-signature static sampler's `MipLODBias` using the same rules
/// and mode guards as dynamic samplers.
pub(crate) fn adjust_static_bias(
    filter: u32,
    comparison: u32,
    min_lod: f32,
    max_lod: f32,
    mip_lod_bias: f32,
) -> f32 {
    adjust_static_bias_for_ratio(
        filter,
        comparison,
        min_lod,
        max_lod,
        mip_lod_bias,
        snap_static_ratio(render_ratio()),
    )
}

/// Adjust a root-signature static sampler's `MipLODBias` for a specific
/// render-to-display ratio (`None`: upscaler off).
pub(crate) fn adjust_static_bias_for_ratio(
    filter: u32,
    comparison: u32,
    min_lod: f32,
    max_lod: f32,
    mip_lod_bias: f32,
    ratio: Option<f32>,
) -> f32 {
    let mode = mode();
    if mode == Mode::Off {
        return mip_lod_bias;
    }
    let (out, _) = compute_bias(
        filter as i32,
        D3D12_COMPARISON_FUNC(comparison as i32),
        min_lod,
        max_lod,
        mip_lod_bias,
        mode,
        offset(mode, ratio),
    );
    out
}

/// Bucket edges of the title's own biases (upper bounds, the last open).
const EDGES: [f32; 6] = [-1.0, -0.5, -0.01, 0.01, 0.5, 1.0];
const LABELS: [&str; 7] = ["<-1", "-1..-0.5", "-0.5..0", "0", "0..0.5", "0.5..1", ">1"];

#[derive(Default)]
struct Stats {
    first: Option<Instant>,
    announced: bool,
    summarised: bool,
    total: u64,
    buckets: [u64; 7],
    changed: u64,
    same: u64,
    kept: [u64; 4],
}

impl Stats {
    fn add(&mut self, own: f32, verdict: Verdict) {
        self.total += 1;
        let own = if own.is_nan() { 0.0 } else { own };
        self.buckets[EDGES.iter().position(|&e| own < e).unwrap_or(EDGES.len())] += 1;
        match verdict {
            Verdict::Changed => self.changed += 1,
            Verdict::Same => self.same += 1,
            Verdict::Comparison => self.kept[0] += 1,
            Verdict::Reduction => self.kept[1] += 1,
            Verdict::FlatLod => self.kept[2] += 1,
            Verdict::Point => self.kept[3] += 1,
        }
    }

    fn summary(&self) -> String {
        let hist = LABELS
            .iter()
            .zip(self.buckets)
            .map(|(l, n)| format!("{l}: {n}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "LARP_MIP_BIAS: {} samplers; the title's own biases {hist}; changed {}, unchanged by the sum {}, kept: comparison {}, min/max {}, flat LOD range {}, point {}",
            self.total, self.changed, self.same, self.kept[0], self.kept[1], self.kept[2], self.kept[3]
        )
    }
}

fn stats() -> &'static Mutex<Stats> {
    static STATS: OnceLock<Mutex<Stats>> = OnceLock::new();
    STATS.get_or_init(Mutex::default)
}

pub(crate) fn adjust_console(words: &[u32; 27]) -> D3D12_SAMPLER_DESC {
    adjust(crate::sampler::console(words))
}

/// The sampler the title made, with the switch's offset on its bias.
pub(crate) fn adjust(desc: D3D12_SAMPLER_DESC) -> D3D12_SAMPLER_DESC {
    let mode = mode();
    if mode == Mode::Off {
        return desc;
    }
    let ratio = render_ratio();
    let (out, verdict) = apply_with_mode(desc, mode, offset(mode, ratio));
    if SUMMARISED.load(Relaxed) {
        return out;
    }
    let mut stats = stats().lock().unwrap_or_else(|e| e.into_inner());
    let first = *stats.first.get_or_insert_with(Instant::now);
    if !stats.announced {
        stats.announced = true;
        tracing::info!(
            "LARP_MIP_BIAS: {}; offset now {:+.3} (render/display {})",
            describe(mode),
            offset(mode, ratio),
            ratio.map_or("n/a, upscaler off".to_string(), |r| format!("{r:.3}"))
        );
    }
    stats.add(desc.MipLODBias, verdict);
    if !stats.summarised && (stats.total >= SUMMARY_SAMPLERS || first.elapsed() >= SUMMARY_AFTER) {
        stats.summarised = true;
        SUMMARISED.store(true, Relaxed);
        tracing::info!("{}", stats.summary());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desc(words: impl FnOnce(&mut [u32; 27])) -> D3D12_SAMPLER_DESC {
        let mut w = [0u32; 27];
        w[1] = 1; // bilinear
        w[2] = 1;
        w[3] = 2; // linear mips
        w[10] = 1000.0f32.to_bits();
        words(&mut w);
        crate::sampler::console(&w)
    }

    #[test]
    fn the_switch_parses() {
        assert_eq!(parse(""), Mode::Off);
        assert_eq!(parse("nonsense"), Mode::Off);
        assert_eq!(parse("NaN"), Mode::Off);
        assert_eq!(parse("inf"), Mode::Off);
        assert_eq!(parse(" auto "), Mode::Auto);
        assert_eq!(parse("AUTO-SOFT"), Mode::AutoSoft);
        assert_eq!(parse("-1.5"), Mode::Offset(-1.5));
        assert_eq!(parse("0.5"), Mode::Offset(0.5));
        assert_eq!(parse("-99"), Mode::Offset(-MAX_OFFSET));
    }

    #[test]
    fn the_offsets_follow_the_guide() {
        let close = |a: f32, b: f32| (a - b).abs() < 1e-3;
        let r = |render: f32, display: f32| Some(render / display);
        assert!(close(offset(Mode::Auto, r(720.0, 1080.0)), -1.585));
        assert!(close(offset(Mode::Auto, r(720.0, 1440.0)), -2.0));
        assert!(close(offset(Mode::Auto, r(720.0, 2160.0)), -2.585));
        assert!(close(offset(Mode::AutoSoft, r(720.0, 1080.0)), -0.585));
        assert!(close(offset(Mode::AutoSoft, r(720.0, 1440.0)), -1.0));
        assert!(close(offset(Mode::AutoSoft, r(720.0, 2160.0)), -1.585));
        // Without upscaler, or an unusable ratio: nothing.
        for ratio in [None, Some(0.0), Some(-1.0), Some(f32::NAN), Some(f32::INFINITY)] {
            assert_eq!(offset(Mode::Auto, ratio), 0.0, "{ratio:?}");
            assert_eq!(offset(Mode::AutoSoft, ratio), 0.0, "{ratio:?}");
        }
        assert_eq!(offset(Mode::Offset(0.5), None), 0.5);
        assert_eq!(offset(Mode::Offset(f32::NAN), None), 0.0);
        assert_eq!(offset(Mode::Off, r(720.0, 1080.0)), 0.0);
    }

    #[test]
    fn auto_modes_floor_instead_of_double_stacking() {
        // Title bias 0.0 -> lowered to target (-1.0)
        let neutral = desc(|w| w[11] = 0.0f32.to_bits());
        assert_eq!(apply_with_mode(neutral, Mode::AutoSoft, -1.0), (desc(|w| w[11] = (-1.0f32).to_bits()), Verdict::Changed));
        // Title bias -0.5 -> floored to -1.0 (not -1.5)
        let partial = desc(|w| w[11] = (-0.5f32).to_bits());
        assert_eq!(apply_with_mode(partial, Mode::AutoSoft, -1.0).0.MipLODBias, -1.0);
        // Title bias -1.5 -> already sharper than -1.0, kept as -1.5
        let sharper = desc(|w| w[11] = (-1.5f32).to_bits());
        assert_eq!(apply_with_mode(sharper, Mode::AutoSoft, -1.0).1, Verdict::Same);
        assert_eq!(apply_with_mode(sharper, Mode::Auto, -2.0).0.MipLODBias, -2.0);
    }

    #[test]
    fn the_offset_adds_to_the_titles_bias_and_clamps() {
        let own = desc(|w| w[11] = (-0.5f32).to_bits());
        let (d, v) = apply(own, -1.5);
        assert_eq!((d.MipLODBias, v), (-2.0, Verdict::Changed));
        // Everything else is as it was.
        let mut back = d;
        back.MipLODBias = own.MipLODBias;
        assert_eq!(format!("{back:?}"), format!("{own:?}"));
        let (d, _) = apply(own, -100.0);
        assert_eq!(d.MipLODBias, D3D12_MIP_LOD_BIAS_MIN);
        let (d, _) = apply(own, 100.0);
        assert_eq!(d.MipLODBias, D3D12_MIP_LOD_BIAS_MAX);
        let (d, v) = apply(own, 0.0);
        assert_eq!((d.MipLODBias, v), (-0.5, Verdict::Same));
        // A bias already at the end the offset pushes towards stays.
        let at_min = desc(|w| w[11] = (-16.0f32).to_bits());
        assert_eq!(apply(at_min, -1.0).1, Verdict::Same);
    }

    #[test]
    fn the_kinds_kept_keep_the_titles_bias() {
        let bias = 0.25f32.to_bits();
        let kept = |d: D3D12_SAMPLER_DESC, why: Verdict| {
            let (out, v) = apply(d, -2.0);
            assert_eq!(v, why);
            assert_eq!(out.MipLODBias, 0.25);
        };
        kept(desc(|w| (w[11], w[16]) = (bias, 4)), Verdict::Comparison);
        kept(desc(|w| (w[11], w[5]) = (bias, 1)), Verdict::Reduction);
        kept(desc(|w| (w[11], w[5]) = (bias, 2)), Verdict::Reduction);
        kept(desc(|w| (w[11], w[3]) = (bias, 0)), Verdict::FlatLod);
        kept(desc(|w| (w[11], w[9], w[10]) = (bias, 3.0f32.to_bits(), 3.0f32.to_bits())), Verdict::FlatLod);
        kept(desc(|w| (w[11], w[1], w[2]) = (bias, 0, 0)), Verdict::Point);
        // Point magnification alone, or anisotropic, are biased.
        assert_eq!(apply(desc(|w| (w[11], w[1], w[2]) = (bias, 0, 1)), -2.0).1, Verdict::Changed);
        assert_eq!(apply(desc(|w| (w[11], w[1], w[2], w[13]) = (bias, 3, 3, 8)), -2.0).1, Verdict::Changed);
    }

    /// Off (the default) hands the description back as it came.
    #[test]
    fn unset_leaves_the_descriptor_alone() {
        if mode() != Mode::Off {
            return; // the environment sets it
        }
        for d in [
            desc(|w| w[11] = (-0.75f32).to_bits()),
            desc(|w| w[16] = 4),
            desc(|w| w[3] = 0),
        ] {
            assert_eq!(format!("{:?}", adjust(d)), format!("{d:?}"));
        }
        assert_eq!(stats().lock().unwrap_or_else(|e| e.into_inner()).total, 0);
    }

    #[test]
    fn the_histogram_buckets_the_titles_biases() {
        let mut s = Stats::default();
        for (own, v) in [
            (-2.0, Verdict::Changed),
            (-1.0, Verdict::Changed),
            (0.0, Verdict::Same),
            (0.0, Verdict::Point),
            (0.4, Verdict::Comparison),
            (7.0, Verdict::Reduction),
            (f32::NAN, Verdict::FlatLod),
        ] {
            s.add(own, v);
        }
        assert_eq!(s.buckets, [1, 1, 0, 3, 1, 0, 1]);
        assert_eq!((s.total, s.changed, s.same, s.kept), (7, 2, 1, [1, 1, 1, 1]));
        assert!(s.summary().contains("7 samplers"));
    }

    #[test]
    fn set_scale_updates_and_clears_render_ratio() {
        set_scale(Some(0.6667));
        assert_eq!(render_ratio(), Some(0.6667));
        set_scale(Some(0.0));
        assert_eq!(render_ratio(), None);
        set_scale(Some(-0.5));
        assert_eq!(render_ratio(), None);
        set_scale(Some(f32::NAN));
        assert_eq!(render_ratio(), None);
        set_scale(Some(0.5));
        assert_eq!(render_ratio(), Some(0.5));
        set_scale(None);
        assert_eq!(render_ratio(), None);
    }
}
