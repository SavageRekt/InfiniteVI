//! GPU-driven batching, enhanced barrier coalescing, and multi-draw indirect
//! merge helpers.
//!
//! Coalesces consecutive per-resource UAV and `COPY <-> RESOURCE` barriers into
//! single batched submissions to eliminate pipeline flushes, and merges adjacent
//! `ExecuteIndirect` calls sharing `(pso_id, root_sig_id, arg_stride)`.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

static BARRIERS_SAVED_SECOND: AtomicU64 = AtomicU64::new(0);
static INDIRECT_MERGED_SECOND: AtomicU64 = AtomicU64::new(0);

/// Abstract enhanced barrier descriptor for coalescing before D3D12 emission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingBarrier {
    pub resource_id: u64,
    pub sync_before: u32,
    pub sync_after: u32,
    pub access_before: u32,
    pub access_after: u32,
    pub layout_before: u32,
    pub layout_after: u32,
    pub is_uav_only: bool,
}

/// Accumulates pending barriers and merges redundant back-to-back barriers on the
/// same resource (or collapses duplicate UAV barriers) before issuing a single
/// `ID3D12GraphicsCommandList7::Barrier` call.
#[derive(Debug, Default)]
pub struct BarrierCoalescer {
    pending: Vec<PendingBarrier>,
    merged_count: u64,
}

impl BarrierCoalescer {
    pub fn with_capacity(cap: usize) -> Self {
        Self { pending: Vec::with_capacity(cap), merged_count: 0 }
    }

    pub fn push(&mut self, b: PendingBarrier) {
        if let Some(existing) = self.pending.iter_mut().rev().find(|e| e.resource_id == b.resource_id) {
            // Merge redundant UAV barrier or chain compatible transitions into one barrier.
            if existing.is_uav_only && b.is_uav_only {
                existing.sync_before |= b.sync_before;
                existing.sync_after |= b.sync_after;
                existing.access_before |= b.access_before;
                existing.access_after |= b.access_after;
                self.merged_count += 1;
                return;
            }
            if existing.layout_after == b.layout_before {
                existing.sync_after |= b.sync_after;
                existing.access_after |= b.access_after;
                existing.layout_after = b.layout_after;
                self.merged_count += 1;
                return;
            }
        }
        self.pending.push(b);
    }

    pub fn drain(&mut self) -> Vec<PendingBarrier> {
        if self.merged_count > 0 {
            BARRIERS_SAVED_SECOND.fetch_add(self.merged_count, Relaxed);
            self.merged_count = 0;
        }
        std::mem::take(&mut self.pending)
    }

    pub fn len(&self) -> usize {
        self.pending.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}

/// One indirect draw/dispatch record eligible for multi-draw indirect merging.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndirectCall {
    pub pso_id: u64,
    pub root_sig_id: u64,
    pub arg_buffer_id: u64,
    pub arg_offset_bytes: u64,
    pub arg_stride_bytes: u32,
    pub max_count: u32,
    pub has_count_buffer: bool,
}

/// Coalesces adjacent `ExecuteIndirect` records sharing identical PSO, root signature,
/// argument buffer, stride, and contiguous byte offsets into a single multi-draw call.
pub fn coalesce_indirect_calls(calls: &[IndirectCall]) -> Vec<IndirectCall> {
    let mut out: Vec<IndirectCall> = Vec::with_capacity(calls.len());
    let mut saved: u64 = 0;
    for &c in calls {
        if let Some(prev) = out.last_mut()
            && !prev.has_count_buffer
            && !c.has_count_buffer
            && prev.pso_id == c.pso_id
            && prev.root_sig_id == c.root_sig_id
            && prev.arg_buffer_id == c.arg_buffer_id
            && prev.arg_stride_bytes == c.arg_stride_bytes
            && prev.arg_offset_bytes + u64::from(prev.max_count) * u64::from(prev.arg_stride_bytes)
                == c.arg_offset_bytes
        {
            prev.max_count = prev.max_count.saturating_add(c.max_count);
            saved += 1;
            continue;
        }
        out.push(c);
    }
    if saved > 0 {
        INDIRECT_MERGED_SECOND.fetch_add(saved, Relaxed);
    }
    out
}

pub fn record_barriers_coalesced(saved: u64) {
    if saved > 0 {
        BARRIERS_SAVED_SECOND.fetch_add(saved, Relaxed);
    }
}

pub fn record_indirect_merged(saved: u64) {
    if saved > 0 {
        INDIRECT_MERGED_SECOND.fetch_add(saved, Relaxed);
    }
}

pub fn take_telemetry_counts() -> (u32, u32) {
    let b = BARRIERS_SAVED_SECOND.swap(0, Relaxed).min(u64::from(u32::MAX)) as u32;
    let i = INDIRECT_MERGED_SECOND.swap(0, Relaxed).min(u64::from(u32::MAX)) as u32;
    (b, i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_duplicate_uav_and_chained_transitions() {
        let mut c = BarrierCoalescer::with_capacity(8);
        c.push(PendingBarrier {
            resource_id: 42,
            sync_before: 1,
            sync_after: 2,
            access_before: 4,
            access_after: 4,
            layout_before: 1,
            layout_after: 1,
            is_uav_only: true,
        });
        c.push(PendingBarrier {
            resource_id: 42,
            sync_before: 1,
            sync_after: 8,
            access_before: 4,
            access_after: 4,
            layout_before: 1,
            layout_after: 1,
            is_uav_only: true,
        });
        assert_eq!(c.len(), 1);
        let out = c.drain();
        assert_eq!(out[0].sync_after, 10);
    }

    #[test]
    fn merges_contiguous_indirect_draws() {
        let calls = [
            IndirectCall { pso_id: 7, root_sig_id: 3, arg_buffer_id: 9, arg_offset_bytes: 0, arg_stride_bytes: 20, max_count: 1, has_count_buffer: false },
            IndirectCall { pso_id: 7, root_sig_id: 3, arg_buffer_id: 9, arg_offset_bytes: 20, arg_stride_bytes: 20, max_count: 2, has_count_buffer: false },
            IndirectCall { pso_id: 8, root_sig_id: 3, arg_buffer_id: 9, arg_offset_bytes: 60, arg_stride_bytes: 20, max_count: 1, has_count_buffer: false },
        ];
        let merged = coalesce_indirect_calls(&calls);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].max_count, 3);
    }
}
