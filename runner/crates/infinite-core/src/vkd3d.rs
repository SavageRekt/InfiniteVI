//! Modern Linux / VKD3D-Proton 3.2+ runtime detection and fast-path helpers.
//!
//! VKD3D-Proton 3.2+ ships `VK_EXT_descriptor_heap` and the rewritten
//! `dxil-spirv` CFG structurizer. Detecting it allows Infinite to:
//! - bypass legacy Wine `single_return` DXIL rewrites,
//! - clamp view descriptor heaps to 1,000,000 slots (avoiding `VK_ERROR_DEVICE_LOST`),
//! - prefer coherent `WRITE_BACK` memory paths.

use crate::HostRuntime;

/// Parses a `major.minor` semantic version prefix from strings like
/// `"3.2"`, `"v3.2-14-gabc"`, `"vkd3d-proton-3.3.1"`.
pub fn parse_vkd3d_version(raw: &str) -> Option<(u32, u32)> {
    for token in raw.split(|c: char| !c.is_ascii_digit() && c != '.') {
        let mut parts = token.split('.').filter(|p| !p.is_empty());
        let (Some(maj_s), Some(min_s)) = (parts.next(), parts.next()) else {
            continue;
        };
        if let (Ok(major), Ok(minor)) = (maj_s.parse::<u32>(), min_s.parse::<u32>())
            && (1..100).contains(&major)
        {
            return Some((major, minor));
        }
    }
    None
}

/// Detects the host runtime (Native Windows vs Wine Legacy vs VKD3D-Proton 3.2+).
pub fn detect_runtime(on_wine: bool) -> HostRuntime {
    if !on_wine {
        return HostRuntime::NativeWindows;
    }
    // Explicit override for benchmarking / testing.
    if let Ok(v) = std::env::var("INFINITE_VKD3D_FAST_PATH") {
        match v.trim().to_ascii_lowercase().as_str() {
            "0" | "off" | "false" => return HostRuntime::WineLegacy,
            "1" | "on" | "true" => return HostRuntime::Vkd3dProton32Plus { major: 3, minor: 2 },
            _ => {}
        }
    }
    for var in ["VKD3D_PROTON_VERSION", "INFINITE_VKD3D_VERSION", "VKD3D_VERSION"] {
        if let Ok(raw) = std::env::var(var)
            && let Some((major, minor)) = parse_vkd3d_version(&raw)
        {
            if (major, minor) >= (3, 2) {
                return HostRuntime::Vkd3dProton32Plus { major, minor };
            } else {
                return HostRuntime::WineLegacy;
            }
        }
    }
    // `VKD3D_CONFIG` containing `descriptor_heap` or Proton 10 / GE-Proton10+ indicates modern VKD3D.
    if std::env::var("VKD3D_CONFIG")
        .ok()
        .is_some_and(|c| c.to_ascii_lowercase().contains("descriptor_heap"))
    {
        return HostRuntime::Vkd3dProton32Plus { major: 3, minor: 2 };
    }
    if let Ok(compat) = std::env::var("STEAM_COMPAT_TOOL_PATHS")
        && (compat.contains("GE-Proton10") || compat.contains("Proton - Experimental") || compat.contains("Proton 10"))
    {
        return HostRuntime::Vkd3dProton32Plus { major: 3, minor: 2 };
    }
    HostRuntime::WineLegacy
}

/// Returns true if a `WRITE_BACK` CPU-accessible heap should be aligned to 64 KiB
/// coherent chunks for zero-flush host-visible Vulkan mappings.
pub fn coherent_writeback_alignment(runtime: HostRuntime) -> u64 {
    if runtime.is_vkd3d_fast_path() {
        64 * 1024
    } else {
        4096
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vkd3d_versions() {
        assert_eq!(parse_vkd3d_version("3.2"), Some((3, 2)));
        assert_eq!(parse_vkd3d_version("vkd3d-proton-3.2.1-git"), Some((3, 2)));
        assert_eq!(parse_vkd3d_version("v2.14.1"), Some((2, 14)));
        assert_eq!(parse_vkd3d_version("unknown"), None);
    }

    #[test]
    fn coherent_alignment_differs_on_fast_path() {
        assert_eq!(
            coherent_writeback_alignment(HostRuntime::Vkd3dProton32Plus { major: 3, minor: 2 }),
            65536
        );
        assert_eq!(coherent_writeback_alignment(HostRuntime::WineLegacy), 4096);
    }
}
