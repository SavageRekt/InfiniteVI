//! Native FP16 (`min16float`) DXIL promotion safety rules.
//!
//! Promotes safe non-position/non-depth color, volumetric, lighting, and post-FX
//! arithmetic to native 16-bit float to reduce VGPR register pressure and lift
//! GPU wave occupancy—while strictly preserving FP32 precision for positions,
//! depth, world coordinates, ray origins/tMin/tMax, and shadow depth bias.

/// Semantic classification of a shader stage/program for FP16 eligibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShaderDomain {
    VolumetricFroxel,
    DeferredLighting,
    PostProcessColor,
    GeometryPosition,
    ShadowDepth,
    RayTracingTraversal,
    Unknown,
}

/// Arithmetic op category inside a DXIL basic block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MathRole {
    ColorBlend,
    NormalOrRoughness,
    FogDensity,
    PositionOrDepth,
    RayOriginOrT,
    TextureCoord,
    MatrixInverse,
}

/// Returns true if a DXIL value with `role` inside `domain` can safely be narrowed
/// to native FP16 (`half`) without visible precision loss or depth/Z-fighting.
pub fn can_promote_to_fp16(domain: ShaderDomain, role: MathRole, gpu_supports_fp16: bool) -> bool {
    if !gpu_supports_fp16 {
        return false;
    }
    let domain_safe = matches!(
        domain,
        ShaderDomain::VolumetricFroxel | ShaderDomain::DeferredLighting | ShaderDomain::PostProcessColor
    );
    let role_safe = matches!(
        role,
        MathRole::ColorBlend | MathRole::NormalOrRoughness | MathRole::FogDensity
    );
    domain_safe && role_safe
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_promotes_position_depth_or_ray_origin() {
        assert!(can_promote_to_fp16(ShaderDomain::VolumetricFroxel, MathRole::FogDensity, true));
        assert!(can_promote_to_fp16(ShaderDomain::DeferredLighting, MathRole::ColorBlend, true));
        assert!(!can_promote_to_fp16(ShaderDomain::DeferredLighting, MathRole::PositionOrDepth, true));
        assert!(!can_promote_to_fp16(ShaderDomain::RayTracingTraversal, MathRole::RayOriginOrT, true));
        assert!(!can_promote_to_fp16(ShaderDomain::VolumetricFroxel, MathRole::FogDensity, false));
    }
}
