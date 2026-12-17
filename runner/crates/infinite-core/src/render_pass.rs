//! D3D12 Render Pass (`ID3D12GraphicsCommandList4::BeginRenderPass`) access
//! classification and transient placed-resource aliasing planner.
//!
//! Eliminates redundant clear/resolve bandwidth on G-buffer, shadow, and
//! post-process passes and lets non-overlapping transient render targets/UAVs
//! alias the same physical VRAM heap slice.

/// Beginning access mode matching `D3D12_RENDER_PASS_BEGINNING_ACCESS_TYPE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum BeginAccess {
    Discard = 0,
    Preserve = 1,
    Clear = 2,
    NoAccess = 3,
}

/// Ending access mode matching `D3D12_RENDER_PASS_ENDING_ACCESS_TYPE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum EndAccess {
    Discard = 0,
    Preserve = 1,
    Resolve = 2,
    NoAccess = 3,
}

/// High-level render pass category inferred from pass metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassKind {
    GBuffer,
    ShadowDepth,
    Lighting,
    PostProcess,
    Generic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderPassPlan {
    pub color_begin: BeginAccess,
    pub color_end: EndAccess,
    pub depth_begin: BeginAccess,
    pub depth_end: EndAccess,
    pub allow_uav_writes: bool,
}

/// Selects optimal `BeginRenderPass` / `EndRenderPass` flags for a pass kind.
pub fn plan_render_pass(kind: PassKind, has_prior_content: bool, depth_read_later: bool) -> RenderPassPlan {
    match kind {
        PassKind::GBuffer => RenderPassPlan {
            color_begin: BeginAccess::Discard,
            color_end: EndAccess::Preserve,
            depth_begin: if has_prior_content { BeginAccess::Preserve } else { BeginAccess::Clear },
            depth_end: EndAccess::Preserve,
            allow_uav_writes: false,
        },
        PassKind::ShadowDepth => RenderPassPlan {
            color_begin: BeginAccess::NoAccess,
            color_end: EndAccess::NoAccess,
            depth_begin: BeginAccess::Clear,
            depth_end: EndAccess::Preserve,
            allow_uav_writes: false,
        },
        PassKind::Lighting => RenderPassPlan {
            color_begin: if has_prior_content { BeginAccess::Preserve } else { BeginAccess::Discard },
            color_end: EndAccess::Preserve,
            depth_begin: BeginAccess::Preserve,
            depth_end: if depth_read_later { EndAccess::Preserve } else { EndAccess::Discard },
            allow_uav_writes: true,
        },
        PassKind::PostProcess => RenderPassPlan {
            color_begin: BeginAccess::Discard,
            color_end: EndAccess::Preserve,
            depth_begin: BeginAccess::NoAccess,
            depth_end: EndAccess::NoAccess,
            allow_uav_writes: false,
        },
        PassKind::Generic => RenderPassPlan {
            color_begin: if has_prior_content { BeginAccess::Preserve } else { BeginAccess::Discard },
            color_end: EndAccess::Preserve,
            depth_begin: if has_prior_content { BeginAccess::Preserve } else { BeginAccess::Discard },
            depth_end: if depth_read_later { EndAccess::Preserve } else { EndAccess::Discard },
            allow_uav_writes: true,
        },
    }
}

/// Lifetime interval of a short-lived transient resource within a frame graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransientResourceDesc {
    pub id: u64,
    pub size_bytes: u64,
    pub alignment: u64,
    pub first_pass: u32,
    pub last_pass: u32,
}

/// Assigned offset inside a shared transient aliasing heap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AliasPlacement {
    pub id: u64,
    pub heap_offset: u64,
    pub size_bytes: u64,
}

/// Greedy interval-graph VRAM aliasing packer for frame-graph transient targets.
/// Non-overlapping passes safely reuse the same heap offsets (with D3D12 aliasing barriers).
pub fn pack_transient_aliases(resources: &[TransientResourceDesc]) -> (u64, Vec<AliasPlacement>) {
    let mut order: Vec<TransientResourceDesc> = resources.to_vec();
    // Largest resources first minimizes fragmentation.
    order.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes).then_with(|| a.first_pass.cmp(&b.first_pass)));

    struct Active {
        offset: u64,
        end: u64,
        first_pass: u32,
        last_pass: u32,
    }

    let mut placed: Vec<Active> = Vec::with_capacity(order.len());
    let mut out: Vec<AliasPlacement> = Vec::with_capacity(order.len());
    let mut peak_bytes: u64 = 0;

    for r in order {
        let align = r.alignment.max(65536);
        let mut candidate: u64 = 0;
        loop {
            candidate = (candidate + align - 1) & !(align - 1);
            let cand_end = candidate.saturating_add(r.size_bytes);
            // Check conflict against any active resource whose pass lifetime overlaps.
            let mut conflict_end = None;
            for a in &placed {
                let passes_overlap = r.first_pass <= a.last_pass && a.first_pass <= r.last_pass;
                let bytes_overlap = candidate < a.end && a.offset < cand_end;
                if passes_overlap && bytes_overlap {
                    conflict_end = Some(conflict_end.map_or(a.end, |m: u64| m.max(a.end)));
                }
            }
            match conflict_end {
                Some(next) => candidate = next,
                None => {
                    placed.push(Active {
                        offset: candidate,
                        end: cand_end,
                        first_pass: r.first_pass,
                        last_pass: r.last_pass,
                    });
                    peak_bytes = peak_bytes.max(cand_end);
                    out.push(AliasPlacement {
                        id: r.id,
                        heap_offset: candidate,
                        size_bytes: r.size_bytes,
                    });
                    break;
                }
            }
        }
    }

    (peak_bytes, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_overlapping_transients_alias_same_vram() {
        let resources = [
            TransientResourceDesc { id: 1, size_bytes: 16 << 20, alignment: 65536, first_pass: 0, last_pass: 2 },
            TransientResourceDesc { id: 2, size_bytes: 16 << 20, alignment: 65536, first_pass: 3, last_pass: 5 },
            TransientResourceDesc { id: 3, size_bytes: 8 << 20, alignment: 65536, first_pass: 1, last_pass: 4 },
        ];
        let (peak, placements) = pack_transient_aliases(&resources);
        // 16 MiB (pass 0..2) aliases with 16 MiB (pass 3..5), while 8 MiB (pass 1..4) sits above -> 24 MiB total instead of 40 MiB!
        assert_eq!(peak, 24 << 20);
        let p1 = placements.iter().find(|p| p.id == 1).unwrap();
        let p2 = placements.iter().find(|p| p.id == 2).unwrap();
        assert_eq!(p1.heap_offset, p2.heap_offset);
    }

    #[test]
    fn shadow_pass_uses_no_color_access() {
        let plan = plan_render_pass(PassKind::ShadowDepth, false, true);
        assert_eq!(plan.color_begin, BeginAccess::NoAccess);
        assert_eq!(plan.color_end, EndAccess::NoAccess);
        assert_eq!(plan.depth_begin, BeginAccess::Clear);
    }
}
