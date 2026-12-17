//! Indestructible Infinite F10 Settings Studio & F9 Telemetry HUD.
//!
//! Renders completely into pure CPU RGBA buffers (`Surface`) with zero GPU
//! draw overhead, so `larp-gpu::overlay` only performs a single `CopyTextureRegion`
//! upload. Because all rendering logic lives in this standalone crate, upstream
//! syncs to `overlay.rs` can never overwrite Infinite's custom UI.

use infinite_ipc::TelemetrySnapshot;

pub mod font;

/// CPU-rasterized RGBA8888 surface ready for D3D12 upload.
#[derive(Debug, Clone)]
pub struct Surface {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Surface {
    pub fn new(width: u32, height: u32, bg: [u8; 4]) -> Self {
        let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
        for px in rgba.chunks_exact_mut(4) {
            px.copy_from_slice(&bg);
        }
        Self { width, height, rgba }
    }

    #[inline]
    pub fn blend_px(&mut self, x: i32, y: i32, col: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let idx = ((y as u32 * self.width + x as u32) * 4) as usize;
        let a = u32::from(col[3]);
        if a == 255 {
            self.rgba[idx..idx + 4].copy_from_slice(&col);
        } else if a > 0 {
            let inv = 255 - a;
            for c in 0..3 {
                self.rgba[idx + c] = ((u32::from(col[c]) * a + u32::from(self.rgba[idx + c]) * inv) / 255) as u8;
            }
            self.rgba[idx + 3] = 255;
        }
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, col: [u8; 4]) {
        for py in y.max(0)..(y + h).min(self.height as i32) {
            for px in x.max(0)..(x + w).min(self.width as i32) {
                self.blend_px(px, py, col);
            }
        }
    }

    pub fn stroke_rect(&mut self, x: i32, y: i32, w: i32, h: i32, col: [u8; 4]) {
        self.fill_rect(x, y, w, 1, col);
        self.fill_rect(x, y + h - 1, w, 1, col);
        self.fill_rect(x, y, 1, h, col);
        self.fill_rect(x + w - 1, y, 1, h, col);
    }

    /// Draws the Infinite linked-ring `∞` emblem inside a circular neon badge.
    pub fn draw_infinite_badge(&mut self, cx: i32, cy: i32, radius: i32) {
        let r2 = (radius * radius) as f32;
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                let d2 = (dx * dx + dy * dy) as f32;
                if d2 <= r2 {
                    let t = ((dx + radius) as f32 / (2.0 * radius as f32)).clamp(0.0, 1.0);
                    let r = (36.0 + t * 124.0) as u8;
                    let g = (196.0 - t * 92.0) as u8;
                    let b = (255.0 - t * 20.0) as u8;
                    self.blend_px(cx + dx, cy + dy, [r, g, b, 240]);
                }
            }
        }
        // Two linked white rings forming the Infinite mark.
        let ring_r = (radius as f32 * 0.34).max(3.0);
        let sep = (radius as f32 * 0.27).max(2.0);
        for &(ox, _) in &[(-sep, 0.0f32), (sep, 0.0f32)] {
            for dy in -radius..=radius {
                for dx in -radius..=radius {
                    let rx = dx as f32 - ox;
                    let ry = dy as f32;
                    let dist = (rx * rx + ry * ry).sqrt();
                    if (dist - ring_r).abs() <= 1.35 {
                        self.blend_px(cx + dx, cy + dy, [250, 252, 255, 255]);
                    }
                }
            }
        }
    }

    pub fn draw_text(&mut self, mut x: i32, y: i32, text: &str, scale: i32, col: [u8; 4]) {
        let step = 6 * scale.max(1);
        for ch in text.chars() {
            let glyph = font::glyph_5x7(ch);
            for (row_idx, &bits) in glyph.iter().enumerate() {
                for col_idx in 0..5 {
                    if (bits & (1 << (4 - col_idx))) != 0 {
                        self.fill_rect(
                            x + (col_idx as i32) * scale,
                            y + (row_idx as i32) * scale,
                            scale,
                            scale,
                            col,
                        );
                    }
                }
            }
            x += step;
        }
    }
}

/// F9 HUD verbosity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudMode {
    Off,
    Compact,
    Full,
}

/// Renders Infinite's F9 Performance Telemetry HUD directly from a [`TelemetrySnapshot`].
pub fn render_perf_hud(snap: &TelemetrySnapshot, mode: HudMode) -> Option<Surface> {
    if mode == HudMode::Off {
        return None;
    }
    let (w, h) = match mode {
        HudMode::Compact => (360, 108),
        HudMode::Full => (440, 224),
        HudMode::Off => unreachable!(),
    };
    let mut s = Surface::new(w, h, [12, 15, 22, 228]);
    s.stroke_rect(0, 0, w as i32, h as i32, [64, 180, 255, 190]);
    s.fill_rect(0, 0, w as i32, 26, [18, 24, 36, 255]);
    s.draw_infinite_badge(15, 13, 9);

    let mode_tag = match snap.parity_mode() {
        2 => "1:1 XBOX",
        1 => "BALANCED",
        _ => "PERF+",
    };
    let title = format!("INFINITE  |  {mode_tag}");
    s.draw_text(30, 8, &title, 1, [230, 242, 255, 255]);

    let fps_line = format!(
        "{:5.1} FPS  ({:4.1} ms)  1%:{:4.1}ms",
        snap.fps, snap.frame_ms, snap.p99_ms
    );
    s.draw_text(12, 34, &fps_line, 1, [110, 245, 175, 255]);

    // Multi-color frametime bar graph (last 120 frames, target 16.67ms = 60fps).
    let gx = 12;
    let gy = 50;
    let gw = (w as i32) - 24;
    let gh = 44;
    s.fill_rect(gx, gy, gw, gh, [8, 10, 16, 255]);
    s.stroke_rect(gx, gy, gw, gh, [40, 52, 74, 255]);
    let bars = snap.frame_ring_us.len().min(gw as usize);
    let bar_w = (gw as usize / bars.max(1)).max(1) as i32;
    for (i, &us) in snap.frame_ring_us[snap.frame_ring_us.len() - bars..].iter().enumerate() {
        let ms = us as f32 / 1000.0;
        let norm = (ms / 33.3).clamp(0.0, 1.0);
        let bh = ((norm * (gh - 4) as f32) as i32).max(1);
        let col = if ms <= 16.9 {
            [68, 232, 162, 255]
        } else if ms <= 25.0 {
            [250, 198, 66, 255]
        } else {
            [248, 86, 102, 255]
        };
        s.fill_rect(gx + 2 + (i as i32) * bar_w, gy + gh - 2 - bh, bar_w.max(1), bh, col);
    }

    if mode == HudMode::Full {
        let row1 = format!(
            "0.1%:{:4.1}ms  MAX:{:5.1}ms  THIN:{:4.1}ms",
            snap.p999_ms, snap.max_ms, snap.thin_wait_ms
        );
        s.draw_text(12, 104, &row1, 1, [205, 218, 238, 255]);

        let row2 = format!(
            "GPU:{:4.0}%  SUB:{:4.1}ms  COPY:{:4.1}MB/f",
            snap.gpu_busy_pct, snap.cpu_submit_ms, snap.copy_mb_per_frame
        );
        s.draw_text(12, 122, &row2, 1, [175, 198, 226, 255]);

        let vram_line = format!(
            "VRAM: {} / {} MB  (P{})  BLAS:-{}MB",
            snap.vram_used_mb,
            snap.vram_budget_mb,
            snap.vram_pressure(),
            snap.blas_compacted_mb
        );
        s.draw_text(12, 140, &vram_line, 1, [130, 210, 255, 255]);

        // VRAM residency progress bar
        let bar_x = 12;
        let bar_y = 156;
        let bar_total = (w as i32) - 24;
        s.fill_rect(bar_x, bar_y, bar_total, 10, [22, 28, 42, 255]);
        let ratio = if snap.vram_budget_mb > 0 {
            (snap.vram_used_mb as f32 / snap.vram_budget_mb as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let fill_col = match snap.vram_pressure() {
            0 => [64, 210, 255, 255],
            1 => [250, 200, 68, 255],
            _ => [248, 86, 102, 255],
        };
        s.fill_rect(bar_x, bar_y, (bar_total as f32 * ratio) as i32, 10, fill_col);

        let feats = format!(
            "VKD3D3.2:{}  RP:{}  SER:{}  PSO:{}",
            if snap.vkd3d_fast_path() { "ON" } else { "NO" },
            if snap.render_passes_active() { "ON" } else { "OFF" },
            if snap.ser_active() { "ON" } else { "OFF" },
            snap.pso_pending,
        );
        s.draw_text(12, 176, &feats, 1, [160, 176, 204, 255]);

        let batch = format!(
            "BARRIERS MERGED:{}  INDIRECT MERGED:{}",
            snap.barriers_coalesced, snap.indirect_merged
        );
        s.draw_text(12, 196, &batch, 1, [145, 224, 185, 255]);
    }

    Some(s)
}

/// One row inside Infinite's F10 Settings Studio.
#[derive(Debug, Clone)]
pub struct StudioRow {
    pub label: String,
    pub value: String,
    pub description: String,
    pub badge: String,
}

/// Category in Infinite's F10 Settings Studio sidebar.
pub const STUDIO_CATEGORIES: [&str; 7] = [
    "DISPLAY",
    "PERFORMANCE",
    "1:1 XBOX",
    "FRAME PACING",
    "VRAM",
    "RAY TRACING",
    "SYSTEM",
];

#[derive(Debug, Clone)]
pub struct StudioView {
    pub active_category: usize,
    pub selected_row: usize,
    pub scroll_offset: usize,
    pub rows: Vec<StudioRow>,
    pub footer_hint: String,
}

/// Renders Infinite's Launcher-styled F10 Settings Studio into an RGBA surface.
pub fn render_studio(view: &StudioView) -> Surface {
    let (w, h) = (760u32, 480u32);
    let mut s = Surface::new(w, h, [11, 14, 21, 240]);
    s.stroke_rect(0, 0, w as i32, h as i32, [68, 184, 255, 210]);

    // Left sidebar
    s.fill_rect(1, 1, 178, h as i32 - 2, [16, 20, 30, 255]);
    s.draw_infinite_badge(36, 36, 18);
    s.draw_text(62, 24, "INFINITE", 2, [240, 247, 255, 255]);
    s.draw_text(62, 44, "ENGINE STUDIO", 1, [120, 186, 245, 255]);

    for (idx, cat) in STUDIO_CATEGORIES.iter().enumerate() {
        let y = 76 + (idx as i32) * 42;
        if idx == view.active_category {
            s.fill_rect(12, y, 154, 32, [34, 86, 145, 255]);
            s.stroke_rect(12, y, 154, 32, [96, 205, 255, 255]);
            s.draw_text(22, y + 12, cat, 1, [245, 250, 255, 255]);
        } else {
            s.draw_text(22, y + 12, cat, 1, [154, 170, 198, 255]);
        }
    }

    // Header
    let cat_title = STUDIO_CATEGORIES.get(view.active_category).copied().unwrap_or("SETTINGS");
    s.draw_text(200, 22, cat_title, 2, [238, 246, 255, 255]);
    s.fill_rect(200, 48, 536, 1, [44, 62, 92, 255]);

    // Visible rows
    let visible = 8usize;
    let start = view.scroll_offset.min(view.rows.len());
    let end = (start + visible).min(view.rows.len());
    for (slot, row_idx) in (start..end).enumerate() {
        let row = &view.rows[row_idx];
        let y = 62 + (slot as i32) * 38;
        let selected = row_idx == view.selected_row;
        if selected {
            s.fill_rect(198, y, 540, 32, [26, 48, 78, 255]);
            s.stroke_rect(198, y, 540, 32, [82, 196, 255, 255]);
        } else {
            s.fill_rect(198, y, 540, 32, [17, 22, 33, 255]);
        }
        s.draw_text(210, y + 12, &row.label, 1, [228, 238, 252, 255]);
        s.draw_text(520, y + 12, &row.value, 1, [110, 245, 180, 255]);
        if !row.badge.is_empty() {
            s.draw_text(650, y + 12, &row.badge, 1, [250, 198, 80, 255]);
        }
    }

    // Description card
    s.fill_rect(198, 380, 540, 62, [15, 20, 30, 255]);
    s.stroke_rect(198, 380, 540, 62, [44, 60, 88, 255]);
    if let Some(row) = view.rows.get(view.selected_row) {
        s.draw_text(210, 394, &row.description, 1, [186, 204, 230, 255]);
    }
    s.draw_text(200, 456, &view.footer_hint, 1, [120, 142, 175, 255]);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_hud_and_studio_deterministically() {
        let mut snap = TelemetrySnapshot::default();
        snap.fps = 112.5;
        snap.frame_ms = 8.9;
        snap.p99_ms = 10.4;
        snap.vram_used_mb = 4800;
        snap.vram_budget_mb = 8000;
        snap.frame_ring_us.fill(9_000);
        let hud = render_perf_hud(&snap, HudMode::Full).expect("full hud");
        assert_eq!(hud.rgba.len(), (hud.width * hud.height * 4) as usize);
        assert!(hud.rgba.iter().any(|&b| b > 100));

        let view = StudioView {
            active_category: 1,
            selected_row: 0,
            scroll_offset: 0,
            rows: vec![StudioRow {
                label: "PRESET".into(),
                value: "PERFORMANCE".into(),
                description: "VERIFIED FAST REPLACEMENTS + ADAPTIVE PACING".into(),
                badge: "LIVE".into(),
            }],
            footer_hint: "F10 CLOSE  |  ARROWS NAVIGATE  |  LEFT/RIGHT CHANGE".into(),
        };
        let studio = render_studio(&view);
        assert_eq!(studio.width, 760);
        assert_eq!(studio.height, 480);
    }
}
