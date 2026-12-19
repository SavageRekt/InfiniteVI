//! Live cross-boundary IPC client for `infinite.exe` (`infinite-ipc`).
//!
//! Reads the lock-free seqlock binary snapshot `telemetry.bin`, parses
//! `last_report.json` (Crash & Hitch Doctor), and atomically writes
//! `control.json` for live runner adjustments on both Windows and Linux/Proton.

use std::fs;
use std::path::{Path, PathBuf};

pub const TELEMETRY_MAGIC: [u8; 8] = *b"INFTELEM";
pub const TELEMETRY_VERSION: u32 = 1;
pub const FRAME_RING_LEN: usize = 120;
pub const ACTIVE_SHADER_SLOTS: usize = 8;
pub const SNAPSHOT_WIRE_BYTES: usize = 8 + 4 + 4 + 8 + 8 + 8 + (10 * 4) + (4 * 4) + (6 * 4) + (FRAME_RING_LEN * 4) + (ACTIVE_SHADER_SLOTS * 8) + 8;

#[derive(Debug, Clone)]
pub struct LiveTelemetry {
    pub seq: u64,
    pub timestamp_ms: u64,
    pub frame_index: u64,
    pub fps: f32,
    pub frame_ms: f32,
    pub p99_ms: f32,
    pub p999_ms: f32,
    pub max_ms: f32,
    pub cpu_submit_ms: f32,
    pub gpu_wait_ms: f32,
    pub thin_wait_ms: f32,
    pub gpu_busy_pct: f32,
    pub copy_mb_per_frame: f32,
    pub vram_used_mb: u32,
    pub vram_budget_mb: u32,
    pub vram_target_mb: u32,
    pub state_flags: u32,
    pub pso_pending: u32,
    pub pso_total: u32,
    pub active_replacements: u32,
    pub blas_compacted_mb: u32,
    pub barriers_coalesced: u32,
    pub indirect_merged: u32,
    pub frame_ring_us: [u32; FRAME_RING_LEN],
}

impl LiveTelemetry {
    pub fn vram_pressure(&self) -> u8 {
        (self.state_flags & 0x3) as u8
    }

    pub fn parity_mode(&self) -> u8 {
        ((self.state_flags >> 2) & 0x3) as u8
    }

    pub fn vkd3d_fast_path(&self) -> bool {
        (self.state_flags & (1 << 4)) != 0
    }

    pub fn render_passes_active(&self) -> bool {
        (self.state_flags & (1 << 5)) != 0
    }

    pub fn ser_active(&self) -> bool {
        (self.state_flags & (1 << 6)) != 0
    }

    /// Returns true if this snapshot was written within `max_age_ms` of wall-clock now.
    pub fn is_fresh(&self, max_age_ms: u64) -> bool {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        now_ms.saturating_sub(self.timestamp_ms) <= max_age_ms
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != SNAPSHOT_WIRE_BYTES || bytes[..8] != TELEMETRY_MAGIC {
            return None;
        }
        let mut off = 8;
        let read_u32 = |off: &mut usize| -> u32 {
            let v = u32::from_le_bytes(bytes[*off..*off + 4].try_into().unwrap());
            *off += 4;
            v
        };
        let read_u64 = |off: &mut usize| -> u64 {
            let v = u64::from_le_bytes(bytes[*off..*off + 8].try_into().unwrap());
            *off += 8;
            v
        };
        let read_f32 = |off: &mut usize| -> f32 { f32::from_bits(read_u32(off)) };

        let version = read_u32(&mut off);
        let declared_len = read_u32(&mut off) as usize;
        if version != TELEMETRY_VERSION || declared_len != SNAPSHOT_WIRE_BYTES {
            return None;
        }
        let seq = read_u64(&mut off);
        let timestamp_ms = read_u64(&mut off);
        let frame_index = read_u64(&mut off);
        let fps = read_f32(&mut off);
        let frame_ms = read_f32(&mut off);
        let p99_ms = read_f32(&mut off);
        let p999_ms = read_f32(&mut off);
        let max_ms = read_f32(&mut off);
        let cpu_submit_ms = read_f32(&mut off);
        let gpu_wait_ms = read_f32(&mut off);
        let thin_wait_ms = read_f32(&mut off);
        let gpu_busy_pct = read_f32(&mut off);
        let copy_mb_per_frame = read_f32(&mut off);
        let vram_used_mb = read_u32(&mut off);
        let vram_budget_mb = read_u32(&mut off);
        let vram_target_mb = read_u32(&mut off);
        let state_flags = read_u32(&mut off);
        let pso_pending = read_u32(&mut off);
        let pso_total = read_u32(&mut off);
        let active_replacements = read_u32(&mut off);
        let blas_compacted_mb = read_u32(&mut off);
        let barriers_coalesced = read_u32(&mut off);
        let indirect_merged = read_u32(&mut off);
        let mut frame_ring_us = [0u32; FRAME_RING_LEN];
        for slot in &mut frame_ring_us {
            *slot = read_u32(&mut off);
        }
        off += ACTIVE_SHADER_SLOTS * 8;
        let seq_tail = read_u64(&mut off);
        if seq != seq_tail {
            return None;
        }
        Some(Self {
            seq,
            timestamp_ms,
            frame_index,
            fps,
            frame_ms,
            p99_ms,
            p999_ms,
            max_ms,
            cpu_submit_ms,
            gpu_wait_ms,
            thin_wait_ms,
            gpu_busy_pct,
            copy_mb_per_frame,
            vram_used_mb,
            vram_budget_mb,
            vram_target_mb,
            state_flags,
            pso_pending,
            pso_total,
            active_replacements,
            blas_compacted_mb,
            barriers_coalesced,
            indirect_merged,
            frame_ring_us,
        })
    }
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct CrashDoctorReport {
    pub timestamp_ms: u64,
    pub kind: String,
    pub cause: String,
    pub remediation: String,
    pub spike_ms: f32,
    pub frame_index: u64,
    pub vram_used_mb: u32,
    pub vram_budget_mb: u32,
    pub pso_pending: u32,
    pub detail: String,
}

#[derive(Debug, Clone, Default)]
pub struct LiveControl {
    pub seq: u64,
    pub fps_cap: Option<u32>,
    pub parity_mode: Option<u8>,
    pub overlay_mode: Option<u8>,
    pub capture_parity_frame: bool,
    pub shader_override: Option<String>,
}

pub fn ipc_dir_from_data(data_dir: &Path) -> PathBuf {
    data_dir.join("infinite-ipc")
}

pub fn read_live_telemetry(data_dir: &Path) -> Option<LiveTelemetry> {
    let bytes = fs::read(ipc_dir_from_data(data_dir).join("telemetry.bin")).ok()?;
    LiveTelemetry::decode(&bytes)
}

pub fn read_crash_report(data_dir: &Path) -> Option<CrashDoctorReport> {
    let raw = fs::read_to_string(ipc_dir_from_data(data_dir).join("last_report.json")).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn write_live_control(data_dir: &Path, cmd: &LiveControl) -> std::io::Result<()> {
    let dir = ipc_dir_from_data(data_dir);
    fs::create_dir_all(&dir)?;
    let opt_u32 = |v: Option<u32>| v.map_or_else(|| "null".to_string(), |n| n.to_string());
    let opt_u8 = |v: Option<u8>| v.map_or_else(|| "null".to_string(), |n| n.to_string());
    let opt_str = |v: &Option<String>| {
        v.as_ref()
            .map_or_else(|| "null".to_string(), |s| format!("\"{}\"", s.replace('"', "")))
    };
    let json = format!(
        "{{\n  \"seq\": {},\n  \"fps_cap\": {},\n  \"parity_mode\": {},\n  \"overlay_mode\": {},\n  \"capture_parity_frame\": {},\n  \"shader_override\": {}\n}}\n",
        cmd.seq,
        opt_u32(cmd.fps_cap),
        opt_u8(cmd.parity_mode),
        opt_u8(cmd.overlay_mode),
        cmd.capture_parity_frame,
        opt_str(&cmd.shader_override),
    );
    let path = dir.join("control.json");
    let tmp = dir.join("control.tmp");
    fs::write(&tmp, json.as_bytes())?;
    if fs::rename(&tmp, &path).is_err() {
        fs::write(&path, json.as_bytes())?;
        let _ = fs::remove_file(&tmp);
    }
    Ok(())
}

/// Resolves the preferred runner executable (`infinite.exe` first, `larp.exe` fallback).
pub fn resolve_runner_exe(bin_dir: &Path) -> PathBuf {
    let infinite = bin_dir.join("infinite.exe");
    if infinite.is_file() {
        infinite
    } else {
        bin_dir.join("larp.exe")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_infinite_exe_with_larp_fallback() {
        let dir = std::env::temp_dir().join(format!("inf-launcher-exe-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(resolve_runner_exe(&dir), dir.join("larp.exe"));
        fs::write(dir.join("infinite.exe"), b"MZ").unwrap();
        assert_eq!(resolve_runner_exe(&dir), dir.join("infinite.exe"));
        let _ = fs::remove_dir_all(&dir);
    }
}
