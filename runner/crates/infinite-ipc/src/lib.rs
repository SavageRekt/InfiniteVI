//! Cross-boundary Windows + Linux/Wine/Proton IPC channel.
//!
//! Because `infinite-launcher` runs natively on Linux while `infinite.exe` runs
//! inside Wine/Proton, Windows named pipes do not cross the guest/host boundary.
//! Using a versioned, sequence-checked binary snapshot (`telemetry.bin`), an
//! atomic control file (`control.json`), and a structured crash/hitch report
//! (`last_report.json`) inside `LARP_DATA_DIR/infinite-ipc/` works identically
//! on native Windows and Linux/Proton with zero network sockets.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

pub const TELEMETRY_MAGIC: [u8; 8] = *b"INFTELEM";
pub const TELEMETRY_VERSION: u32 = 1;
pub const FRAME_RING_LEN: usize = 120;
pub const ACTIVE_SHADER_SLOTS: usize = 8;
/// Total encoded byte size of [`TelemetrySnapshot`].
pub const SNAPSHOT_WIRE_BYTES: usize = 8 + 4 + 4 + 8 + 8 + 8 + (10 * 4) + (4 * 4) + (6 * 4) + (FRAME_RING_LEN * 4) + (ACTIVE_SHADER_SLOTS * 8) + 8;

/// Structured live metrics published by `infinite.exe` and consumed by
/// `infinite-launcher` and external benchmark/QA tooling.
#[derive(Debug, Clone, PartialEq)]
pub struct TelemetrySnapshot {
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
    /// Bit-packed flags: bits 0..2 = vram_pressure (0..3), bits 2..4 = parity_mode (0..2),
    /// bit 4 = vkd3d_fast_path, bit 5 = render_passes_active, bit 6 = ser_active.
    pub state_flags: u32,
    pub pso_pending: u32,
    pub pso_total: u32,
    pub active_replacements: u32,
    pub blas_compacted_mb: u32,
    pub barriers_coalesced: u32,
    pub indirect_merged: u32,
    /// Last 120 frame times in microseconds (oldest -> newest).
    pub frame_ring_us: [u32; FRAME_RING_LEN],
    /// Up to 8 active/heavy shader hashes observed in the current interval.
    pub active_shader_hashes: [u64; ACTIVE_SHADER_SLOTS],
}

impl Default for TelemetrySnapshot {
    fn default() -> Self {
        Self {
            seq: 0,
            timestamp_ms: 0,
            frame_index: 0,
            fps: 0.0,
            frame_ms: 0.0,
            p99_ms: 0.0,
            p999_ms: 0.0,
            max_ms: 0.0,
            cpu_submit_ms: 0.0,
            gpu_wait_ms: 0.0,
            thin_wait_ms: 0.0,
            gpu_busy_pct: 0.0,
            copy_mb_per_frame: 0.0,
            vram_used_mb: 0,
            vram_budget_mb: 0,
            vram_target_mb: 0,
            state_flags: 0,
            pso_pending: 0,
            pso_total: 0,
            active_replacements: 0,
            blas_compacted_mb: 0,
            barriers_coalesced: 0,
            indirect_merged: 0,
            frame_ring_us: [0; FRAME_RING_LEN],
            active_shader_hashes: [0; ACTIVE_SHADER_SLOTS],
        }
    }
}

impl TelemetrySnapshot {
    pub fn pack_flags(
        vram_pressure: u8,
        parity_mode: u8,
        vkd3d_fast_path: bool,
        render_passes: bool,
        ser_active: bool,
    ) -> u32 {
        u32::from(vram_pressure & 0x3)
            | (u32::from(parity_mode & 0x3) << 2)
            | (u32::from(vkd3d_fast_path) << 4)
            | (u32::from(render_passes) << 5)
            | (u32::from(ser_active) << 6)
    }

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

    /// Deterministic little-endian wire encoding with leading and trailing `seq`
    /// sequence numbers for torn-read detection.
    pub fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(SNAPSHOT_WIRE_BYTES);
        buf.extend_from_slice(&TELEMETRY_MAGIC);
        buf.extend_from_slice(&TELEMETRY_VERSION.to_le_bytes());
        buf.extend_from_slice(&(SNAPSHOT_WIRE_BYTES as u32).to_le_bytes());
        buf.extend_from_slice(&self.seq.to_le_bytes());
        buf.extend_from_slice(&self.timestamp_ms.to_le_bytes());
        buf.extend_from_slice(&self.frame_index.to_le_bytes());
        for f in [
            self.fps,
            self.frame_ms,
            self.p99_ms,
            self.p999_ms,
            self.max_ms,
            self.cpu_submit_ms,
            self.gpu_wait_ms,
            self.thin_wait_ms,
            self.gpu_busy_pct,
            self.copy_mb_per_frame,
        ] {
            buf.extend_from_slice(&f.to_bits().to_le_bytes());
        }
        for u in [
            self.vram_used_mb,
            self.vram_budget_mb,
            self.vram_target_mb,
            self.state_flags,
            self.pso_pending,
            self.pso_total,
            self.active_replacements,
            self.blas_compacted_mb,
            self.barriers_coalesced,
            self.indirect_merged,
        ] {
            buf.extend_from_slice(&u.to_le_bytes());
        }
        for us in self.frame_ring_us {
            buf.extend_from_slice(&us.to_le_bytes());
        }
        for h in self.active_shader_hashes {
            buf.extend_from_slice(&h.to_le_bytes());
        }
        // Trailing sequence number confirms atomic/consistent snapshot.
        buf.extend_from_slice(&self.seq.to_le_bytes());
        debug_assert_eq!(buf.len(), SNAPSHOT_WIRE_BYTES);
        buf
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
        let mut active_shader_hashes = [0u64; ACTIVE_SHADER_SLOTS];
        for slot in &mut active_shader_hashes {
            *slot = read_u64(&mut off);
        }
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
            active_shader_hashes,
        })
    }
}

/// Root-cause diagnosis for crashes and >100 ms hitches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitchCause {
    VramThrash,
    PsoCompileStall,
    ThinQueueBacklog,
    GpuTdrOrWait,
    Unknown,
}

impl HitchCause {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::VramThrash => "vram_thrash",
            Self::PsoCompileStall => "pso_compile_stall",
            Self::ThinQueueBacklog => "thin_queue_backlog",
            Self::GpuTdrOrWait => "gpu_tdr_or_wait",
            Self::Unknown => "unknown",
        }
    }

    pub fn remediation(self) -> &'static str {
        match self {
            Self::VramThrash => "Lower texture detail or enable Infinite Predictive VRAM / BLAS Compaction.",
            Self::PsoCompileStall => "Run 'Warm Up Shaders' in Infinite Launcher to pre-build hardware PSO cache.",
            Self::ThinQueueBacklog => "Keep Infinite Closed-Loop Pacing enabled and avoid forcing experimental submit-ahead.",
            Self::GpuTdrOrWait => "Switch to Safe Mode or enable 1:1 Xbox Accuracy Mode to isolate failing shaders.",
            Self::Unknown => "Inspect last_report.json and play.log in Infinite Launcher Crash Doctor.",
        }
    }
}

/// Classifies a hitch or stall directly from live telemetry metrics.
pub fn classify_hitch(snap: &TelemetrySnapshot, spike_ms: f32) -> HitchCause {
    if snap.vram_pressure() >= 2
        || (snap.vram_budget_mb > 0 && snap.vram_used_mb * 100 >= snap.vram_budget_mb * 92)
    {
        HitchCause::VramThrash
    } else if snap.pso_pending >= 4 {
        HitchCause::PsoCompileStall
    } else if snap.thin_wait_ms >= 20.0 || snap.thin_wait_ms >= spike_ms * 0.35 {
        HitchCause::ThinQueueBacklog
    } else if snap.gpu_wait_ms >= 30.0 || snap.gpu_busy_pct >= 98.0 {
        HitchCause::GpuTdrOrWait
    } else {
        HitchCause::Unknown
    }
}

/// Structured crash or severe hitch report persisted to `last_report.json`.
#[derive(Debug, Clone)]
pub struct CrashHitchReport {
    pub timestamp_ms: u64,
    pub kind: String,
    pub cause: HitchCause,
    pub spike_ms: f32,
    pub frame_index: u64,
    pub vram_used_mb: u32,
    pub vram_budget_mb: u32,
    pub pso_pending: u32,
    pub thin_wait_ms: f32,
    pub active_shaders: Vec<String>,
    pub detail: String,
}

impl CrashHitchReport {
    pub fn to_json(&self) -> String {
        let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
        let shaders: Vec<String> = self.active_shaders.iter().map(|h| format!("\"{}\"", esc(h))).collect();
        format!(
            "{{\n  \"timestamp_ms\": {},\n  \"kind\": \"{}\",\n  \"cause\": \"{}\",\n  \"remediation\": \"{}\",\n  \"spike_ms\": {:.2},\n  \"frame_index\": {},\n  \"vram_used_mb\": {},\n  \"vram_budget_mb\": {},\n  \"pso_pending\": {},\n  \"thin_wait_ms\": {:.2},\n  \"active_shaders\": [{}],\n  \"detail\": \"{}\"\n}}\n",
            self.timestamp_ms,
            esc(&self.kind),
            self.cause.as_str(),
            esc(self.cause.remediation()),
            self.spike_ms,
            self.frame_index,
            self.vram_used_mb,
            self.vram_budget_mb,
            self.pso_pending,
            self.thin_wait_ms,
            shaders.join(", "),
            esc(&self.detail),
        )
    }
}

/// Live command sent from `infinite-launcher` to `infinite.exe` via `control.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ControlCommand {
    pub seq: u64,
    pub fps_cap: Option<u32>,
    /// 0 = Performance, 1 = Balanced, 2 = Xbox1To1
    pub parity_mode: Option<u8>,
    pub overlay_mode: Option<u8>,
    pub capture_parity_frame: bool,
    /// Optional single-shader override `"<hash>:translated"` or `"<hash>:replacement"` or `"<hash>:auto"`.
    pub shader_override: Option<String>,
}

impl ControlCommand {
    pub fn to_json(&self) -> String {
        let opt_u32 = |v: Option<u32>| v.map_or_else(|| "null".to_string(), |n| n.to_string());
        let opt_u8 = |v: Option<u8>| v.map_or_else(|| "null".to_string(), |n| n.to_string());
        let opt_str = |v: &Option<String>| {
            v.as_ref()
                .map_or_else(|| "null".to_string(), |s| format!("\"{}\"", s.replace('"', "")))
        };
        format!(
            "{{\n  \"seq\": {},\n  \"fps_cap\": {},\n  \"parity_mode\": {},\n  \"overlay_mode\": {},\n  \"capture_parity_frame\": {},\n  \"shader_override\": {}\n}}\n",
            self.seq,
            opt_u32(self.fps_cap),
            opt_u8(self.parity_mode),
            opt_u8(self.overlay_mode),
            self.capture_parity_frame,
            opt_str(&self.shader_override),
        )
    }

    pub fn parse_json(src: &str) -> Option<Self> {
        let mut cmd = Self::default();
        for line in src.lines() {
            let line = line.trim().trim_end_matches(',');
            let Some((k, v)) = line.split_once(':') else { continue };
            let key = k.trim().trim_matches('"');
            let val = v.trim();
            match key {
                "seq" => cmd.seq = val.parse().ok()?,
                "fps_cap" => cmd.fps_cap = if val == "null" { None } else { val.parse().ok() },
                "parity_mode" => cmd.parity_mode = if val == "null" { None } else { val.parse().ok() },
                "overlay_mode" => cmd.overlay_mode = if val == "null" { None } else { val.parse().ok() },
                "capture_parity_frame" => cmd.capture_parity_frame = val == "true",
                "shader_override" => {
                    cmd.shader_override = if val == "null" {
                        None
                    } else {
                        Some(val.trim_matches('"').to_string())
                    };
                }
                _ => {}
            }
        }
        Some(cmd)
    }
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn atomic_write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, data)?;
    // On Windows/Wine, rename over an open file can briefly fail; fall back to direct overwrite.
    if fs::rename(&tmp, path).is_err() {
        let _ = fs::write(path, data);
        let _ = fs::remove_file(&tmp);
    }
    Ok(())
}

/// Manages the runner-side IPC files in a directory.
pub struct IpcEndpoint {
    dir: PathBuf,
    seq: u64,
    last_cmd_seq: u64,
    frame_ring_us: [u32; FRAME_RING_LEN],
    ring_cursor: usize,
}

impl IpcEndpoint {
    pub fn new(dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&dir);
        Self {
            dir,
            seq: 0,
            last_cmd_seq: 0,
            frame_ring_us: [0; FRAME_RING_LEN],
            ring_cursor: 0,
        }
    }

    pub fn push_frame_us(&mut self, us: u32) {
        self.frame_ring_us[self.ring_cursor] = us;
        self.ring_cursor = (self.ring_cursor + 1) % FRAME_RING_LEN;
    }

    pub fn ordered_ring_us(&self) -> [u32; FRAME_RING_LEN] {
        let mut out = [0u32; FRAME_RING_LEN];
        for i in 0..FRAME_RING_LEN {
            out[i] = self.frame_ring_us[(self.ring_cursor + i) % FRAME_RING_LEN];
        }
        out
    }

    pub fn publish(&mut self, mut snap: TelemetrySnapshot) -> std::io::Result<()> {
        self.seq = self.seq.wrapping_add(1).max(1);
        snap.seq = self.seq;
        snap.timestamp_ms = now_unix_ms();
        snap.frame_ring_us = self.ordered_ring_us();
        let bytes = snap.encode();
        atomic_write(&self.dir.join("telemetry.bin"), &bytes)
    }

    pub fn poll_control(&mut self) -> Option<ControlCommand> {
        let raw = fs::read_to_string(self.dir.join("control.json")).ok()?;
        let cmd = ControlCommand::parse_json(&raw)?;
        if cmd.seq > self.last_cmd_seq {
            self.last_cmd_seq = cmd.seq;
            Some(cmd)
        } else {
            None
        }
    }

    pub fn write_report(&self, report: &CrashHitchReport) -> std::io::Result<()> {
        atomic_write(&self.dir.join("last_report.json"), report.to_json().as_bytes())
    }
}

/// Reads the latest snapshot published by `infinite.exe`.
pub fn read_telemetry(ipc_dir: &Path) -> Option<TelemetrySnapshot> {
    let bytes = fs::read(ipc_dir.join("telemetry.bin")).ok()?;
    TelemetrySnapshot::decode(&bytes)
}

/// Writes a live control command from `infinite-launcher` to `infinite.exe`.
pub fn send_control(ipc_dir: &Path, cmd: &ControlCommand) -> std::io::Result<()> {
    atomic_write(&ipc_dir.join("control.json"), cmd.to_json().as_bytes())
}

// ---------------------------------------------------------------------------
// Global process-wide convenience hooks for `larp-gpu::host`
// ---------------------------------------------------------------------------

static GLOBAL_IPC: OnceLock<Mutex<Option<IpcEndpoint>>> = OnceLock::new();

fn global() -> &'static Mutex<Option<IpcEndpoint>> {
    GLOBAL_IPC.get_or_init(|| {
        let dir = std::env::var("INFINITE_IPC_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var("LARP_DATA_DIR").ok().map(|d| PathBuf::from(d).join("infinite-ipc")));
        Mutex::new(dir.map(IpcEndpoint::new))
    })
}

pub fn init(dir: PathBuf) {
    let mut guard = global().lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(IpcEndpoint::new(dir));
}

pub fn record_frame_time_us(us: u32) {
    if let Ok(mut guard) = global().try_lock()
        && let Some(ep) = guard.as_mut()
    {
        ep.push_frame_us(us);
    }
}

pub fn publish_snapshot(snap: TelemetrySnapshot) {
    if let Ok(mut guard) = global().try_lock()
        && let Some(ep) = guard.as_mut()
    {
        let _ = ep.publish(snap);
    }
}

pub fn poll_control_command() -> Option<ControlCommand> {
    let mut guard = global().try_lock().ok()?;
    guard.as_mut()?.poll_control()
}

pub fn write_crash_or_hitch(report: &CrashHitchReport) {
    if let Ok(guard) = global().lock()
        && let Some(ep) = guard.as_ref()
    {
        let _ = ep.write_report(report);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_wire_round_trip_and_torn_detection() {
        let mut snap = TelemetrySnapshot::default();
        snap.seq = 42;
        snap.frame_index = 9001;
        snap.fps = 119.4;
        snap.frame_ms = 8.37;
        snap.p99_ms = 10.2;
        snap.vram_used_mb = 5120;
        snap.vram_budget_mb = 7800;
        snap.state_flags = TelemetrySnapshot::pack_flags(1, 0, true, true, true);
        snap.frame_ring_us[0] = 8300;
        snap.frame_ring_us[119] = 8400;
        snap.active_shader_hashes[0] = 0x191e_caed_66ee_a3b1;

        let mut encoded = snap.encode();
        let decoded = TelemetrySnapshot::decode(&encoded).expect("valid snapshot");
        assert_eq!(decoded, snap);
        assert_eq!(decoded.vram_pressure(), 1);
        assert!(decoded.vkd3d_fast_path());
        assert!(decoded.render_passes_active());
        assert!(decoded.ser_active());

        // Corrupt trailing sequence -> torn read must be rejected.
        let len = encoded.len();
        encoded[len - 1] ^= 0xFF;
        assert!(TelemetrySnapshot::decode(&encoded).is_none());
    }

    #[test]
    fn endpoint_publish_control_and_hitch_classification() {
        let dir = std::env::temp_dir().join(format!("infinite-ipc-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut ep = IpcEndpoint::new(dir.clone());
        ep.push_frame_us(16_600);
        ep.push_frame_us(8_300);

        let mut snap = TelemetrySnapshot::default();
        snap.fps = 95.0;
        snap.vram_used_mb = 7500;
        snap.vram_budget_mb = 8000;
        snap.state_flags = TelemetrySnapshot::pack_flags(2, 0, true, true, false);
        ep.publish(snap.clone()).unwrap();

        let read_back = read_telemetry(&dir).expect("read telemetry.bin");
        assert_eq!(read_back.fps, 95.0);
        assert_eq!(read_back.frame_ring_us[FRAME_RING_LEN - 1], 8_300);
        assert_eq!(classify_hitch(&read_back, 140.0), HitchCause::VramThrash);

        let cmd = ControlCommand {
            seq: 7,
            fps_cap: Some(60),
            parity_mode: Some(2),
            overlay_mode: Some(2),
            capture_parity_frame: true,
            shader_override: Some("7c649c422f6208e4:translated".into()),
        };
        send_control(&dir, &cmd).unwrap();
        assert_eq!(ep.poll_control(), Some(cmd));
        assert_eq!(ep.poll_control(), None);

        let _ = fs::remove_dir_all(&dir);
    }
}
