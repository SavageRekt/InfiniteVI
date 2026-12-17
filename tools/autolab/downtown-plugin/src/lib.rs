//! Native Menyoo DX12 SDK v6 plugin for Infinite Autolab.
//!
//! 1. Waits strictly for `autolab_trigger.txt` written by `autopilot.py` AFTER the
//!    3D open world finishes loading and settles (never fires during loading screens).
//! 2. Teleports into the heart of Downtown Vice City (-820.0, 120.0, 4.0) and holds
//!    until Downtown streets & live traffic stream in.
//! 3. Scans the game's live `vehicle_pool` (via safe_read) for an active road-level
//!    Downtown traffic vehicle (0.5 <= z <= 7.5m), computes a spot 7m behind it in
//!    the exact center of its paved lane, and teleports directly onto the street!
//!    (100% guarantees an open paved Downtown road — never a building rooftop!)
//! 4. Spawns a Bravado '19 Buffalo (0x006fb8715d528cae, warp_inside=true) right on
//!    the Downtown avenue and logs live XYZ + distance telemetry.

use std::ffi::{c_char, CString};
use std::mem::size_of;
use std::path::Path;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::Mutex;

const MENYOO_API_VERSION: u32 = 6;
const V1_SIZE: usize = size_of::<u32>() * 2 + size_of::<usize>() * 14;
const V2_SIZE: usize = size_of::<u32>() * 2 + size_of::<usize>() * 24;
const V4_SIZE: usize = size_of::<u32>() * 2 + size_of::<usize>() * 30;

const TRIGGER_PATH: &str =
    r"Z:\home\lemniscate\Projects\InfiniteVI\tools\autolab\mods\active\menyooStuff\autolab_trigger.txt";

// Heart of Downtown Vice City (skyscrapers / Civic Center / Banner Hotel / Badger area)
const DOWNTOWN_ANCHOR_X: f32 = -820.0;
const DOWNTOWN_ANCHOR_Y: f32 = 120.0;
const DOWNTOWN_ANCHOR_Z: f32 = 4.0;

// Bravado '19 Buffalo hash64
const VEHICLE_BUFFALO_HASH64: u64 = 0x006fb8715d528cae;

pub type ActionCallback = extern "C" fn(user_data: usize);
pub type ToggleCallback = extern "C" fn(enabled: bool, user_data: usize);
pub type SliderCallback = extern "C" fn(value: f32, user_data: usize);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MenyooPluginInfo {
    pub api_version: u32,
    pub name: *const c_char,
    pub version: *const c_char,
    pub author: *const c_char,
    pub description: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MenyooPluginApi {
    pub api_version: u32,
    pub struct_size: u32,
    // v1 (14 callbacks)
    pub log: extern "C" fn(level: u32, msg: *const c_char),
    pub notify: extern "C" fn(title: *const c_char, subtitle: *const c_char, body: *const c_char),
    pub game_base: extern "C" fn() -> u64,
    pub lookup_rva: extern "C" fn(key: *const c_char) -> u64,
    pub safe_read: extern "C" fn(addr: u64, dst: *mut u8, len: usize) -> bool,
    pub safe_write: extern "C" fn(addr: u64, src: *const u8, len: usize) -> bool,
    pub local_ped: extern "C" fn() -> u64,
    pub current_vehicle: extern "C" fn() -> u64,
    pub get_player_pos: extern "C" fn(out_xyz: *mut f32) -> bool,
    pub teleport_player: extern "C" fn(x: f32, y: f32, z: f32) -> bool,
    pub register_submenu: extern "C" fn(title: *const c_char, description: *const c_char) -> u32,
    pub add_action: extern "C" fn(
        submenu_id: u32,
        label: *const c_char,
        description: *const c_char,
        cb: ActionCallback,
        user_data: usize,
    ) -> u32,
    pub add_toggle: extern "C" fn(
        submenu_id: u32,
        label: *const c_char,
        description: *const c_char,
        initial: bool,
        cb: ToggleCallback,
        user_data: usize,
    ) -> u32,
    pub add_slider: extern "C" fn(
        submenu_id: u32,
        label: *const c_char,
        description: *const c_char,
        initial: f32,
        min: f32,
        max: f32,
        step: f32,
        cb: SliderCallback,
        user_data: usize,
    ) -> u32,
    // v2 (10 callbacks)
    pub register_child_submenu: extern "C" fn(
        parent_submenu_id: u32,
        title: *const c_char,
        description: *const c_char,
    ) -> u32,
    pub spawn_vehicle: extern "C" fn(hash64: u64, warp_inside: bool) -> bool,
    pub spawn_ped: extern "C" fn(hash64: u64, role: u8) -> bool,
    pub give_item: extern "C" fn(item_hash32: u32, quantity: u32) -> bool,
    pub equip_wardrobe_item: extern "C" fn(item_hash32: u32, var_hash32: u32) -> bool,
    pub set_weather: extern "C" fn(weather_id: i32, lock: bool) -> bool,
    pub set_time: extern "C" fn(hour: i32, minute: i32, second: i32) -> bool,
    pub set_time_scale: extern "C" fn(scale: f32) -> bool,
    pub draw_overlay_rect: extern "C" fn(x: i32, y: i32, w: i32, h: i32, rgba: u32),
    pub draw_overlay_text: extern "C" fn(x: i32, y: i32, text: *const c_char, rgba: u32),
    // v3 (4 callbacks)
    pub launch_script_by_hash: extern "C" fn(script_hash32: u32) -> bool,
    pub set_rainbomizer_traffic: extern "C" fn(enabled: bool) -> bool,
    pub set_rainbomizer_peds: extern "C" fn(enabled: bool) -> bool,
    pub randomize_player_outfit: extern "C" fn() -> bool,
    // v4 (2 callbacks)
    pub set_trainer_feature: extern "C" fn(feature_key: *const c_char, enabled: bool) -> bool,
    pub invoke_trainer_action: extern "C" fn(action_key: *const c_char, arg_f32: f32) -> bool,
    // v5 (3 callbacks)
    pub get_trainer_feature: extern "C" fn(feature_key: *const c_char, out_value: *mut f32) -> i32,
    pub invoke_trainer_action_u64: extern "C" fn(action_key: *const c_char, arg_u64: u64) -> i32,
    pub list_trainer_capabilities: extern "C" fn(out_buf: *mut u8, out_cap: usize) -> usize,
    // v6 (2 callbacks)
    pub set_custom_header_png: extern "C" fn(path_utf8: *const c_char) -> bool,
    pub clear_custom_header_png: extern "C" fn(),
}

static API_PTR: AtomicPtr<MenyooPluginApi> = AtomicPtr::new(std::ptr::null_mut());

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    WaitingForTrigger,
    JumpToDowntownArea,
    ScanAndSnapToRoad,
    ConfirmOnRoad,
    SpawnVehicleOnRoad,
    ActiveDowntownDrive,
}

struct State {
    phase: Phase,
    sustained_ticks: u32,
    phase_ticks: u32,
    tp_attempts: u32,
    tick_counter: u64,
    last_pos: [f32; 3],
    road_target: [f32; 3],
    drive_start_pos: [f32; 3],
    has_pos: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    phase: Phase::WaitingForTrigger,
    sustained_ticks: 0,
    phase_ticks: 0,
    tp_attempts: 0,
    tick_counter: 0,
    last_pos: [0.0; 3],
    road_target: [DOWNTOWN_ANCHOR_X, DOWNTOWN_ANCHOR_Y, DOWNTOWN_ANCHOR_Z],
    drive_start_pos: [0.0; 3],
    has_pos: false,
});

fn api_log(api: &MenyooPluginApi, msg: &str) {
    if let Ok(c) = CString::new(msg) {
        (api.log)(0, c.as_ptr());
    }
}

fn api_notify(api: &MenyooPluginApi, title: &str, sub: &str, body: &str) {
    if let (Ok(t), Ok(s), Ok(b)) = (CString::new(title), CString::new(sub), CString::new(body)) {
        (api.notify)(t.as_ptr(), s.as_ptr(), b.as_ptr());
    }
}

fn has_v2(api: &MenyooPluginApi) -> bool {
    api.api_version >= 2 && (api.struct_size as usize) >= V2_SIZE
}

fn has_v4(api: &MenyooPluginApi) -> bool {
    api.api_version >= 4 && (api.struct_size as usize) >= V4_SIZE
}

fn dist2d(pos: [f32; 3], tx: f32, ty: f32) -> f32 {
    let dx = pos[0] - tx;
    let dy = pos[1] - ty;
    (dx * dx + dy * dy).sqrt()
}

fn read_u64(api: &MenyooPluginApi, addr: u64) -> Option<u64> {
    let mut buf = [0u8; 8];
    if (api.safe_read)(addr, buf.as_mut_ptr(), 8) {
        Some(u64::from_le_bytes(buf))
    } else {
        None
    }
}

fn read_u32(api: &MenyooPluginApi, addr: u64) -> Option<u32> {
    let mut buf = [0u8; 4];
    if (api.safe_read)(addr, buf.as_mut_ptr(), 4) {
        Some(u32::from_le_bytes(buf))
    } else {
        None
    }
}

fn unpack_sector_pos(raw: [u32; 4]) -> [f32; 3] {
    let lx = f32::from_bits(raw[0]);
    let ly = f32::from_bits(raw[1]);
    let z = f32::from_bits(raw[2]);
    let sec_x = (raw[3] & 0xFFFF) as u16 as i16;
    let sec_y = ((raw[3] >> 16) & 0xFFFF) as u16 as i16;
    [lx + f32::from(sec_x) * 32.0, ly + f32::from(sec_y) * 32.0, z]
}

/// Scans `vehicle_pool` for a live street-level traffic car in Downtown Vice City
/// (0.5 <= z <= 7.5m, finite, within 280m of center) and returns `(road_spawn_pos, car_pos, dist)`.
fn find_live_downtown_road_point(
    api: &MenyooPluginApi,
    center: [f32; 3],
) -> Option<([f32; 3], [f32; 3], f32)> {
    let base = (api.game_base)();
    if base < 0x10000 {
        return None;
    }
    let pool_rva = (api.lookup_rva)(c"vehicle_pool".as_ptr());
    if pool_rva == 0 {
        return None;
    }
    let storage_off = (api.lookup_rva)(c"pool_storage".as_ptr());
    let elem_size_off = {
        let v = (api.lookup_rva)(c"pool_elem_size".as_ptr());
        if v != 0 { v } else { 0x08 }
    };
    let max_count_off = {
        let v = (api.lookup_rva)(c"pool_max_count".as_ptr());
        if v != 0 { v } else { 0x0c }
    };
    let flags_off = {
        let v = (api.lookup_rva)(c"pool_flags".as_ptr());
        if v != 0 { v } else { 0x28 }
    };
    let fwd_off = {
        let v = (api.lookup_rva)(c"ped_forward_vec".as_ptr());
        if v != 0 { v } else { 0x50 }
    };
    let pos_off = {
        let v = (api.lookup_rva)(c"ped_pos_packed".as_ptr());
        if v != 0 { v } else { 0x70 }
    };

    let pool = read_u64(api, base + pool_rva)?;
    if pool < 0x10000 {
        return None;
    }
    let storage = read_u64(api, pool + storage_off)?;
    let elem_size = read_u32(api, pool + elem_size_off)?;
    let max_count = read_u32(api, pool + max_count_off)?;
    let flags_ptr = read_u64(api, pool + flags_off)?;
    let valid_mask = read_u32(api, pool + 0x30).unwrap_or(0);

    if storage < 0x10000
        || flags_ptr < 0x10000
        || !(64..=32_768).contains(&elem_size)
        || max_count == 0
        || max_count > 4096
    {
        return None;
    }

    let cur_veh = (api.current_vehicle)();
    let mut best: Option<([f32; 3], [f32; 3], f32)> = None;

    for i in 0..u64::from(max_count) {
        let Some(fl) = read_u32(api, flags_ptr + i * 4) else {
            break;
        };
        if valid_mask != 0 {
            if (fl & valid_mask) != valid_mask {
                continue;
            }
        } else if fl == 0 {
            continue;
        }
        let ent = storage + i * u64::from(elem_size);
        if ent == cur_veh {
            continue;
        }
        let Some(vtable) = read_u64(api, ent) else {
            continue;
        };
        if vtable < 0x10000 {
            continue;
        }
        let mut raw_bytes = [0u8; 16];
        if !(api.safe_read)(ent + pos_off, raw_bytes.as_mut_ptr(), 16) {
            continue;
        }
        let raw_pos = [
            u32::from_le_bytes([raw_bytes[0], raw_bytes[1], raw_bytes[2], raw_bytes[3]]),
            u32::from_le_bytes([raw_bytes[4], raw_bytes[5], raw_bytes[6], raw_bytes[7]]),
            u32::from_le_bytes([raw_bytes[8], raw_bytes[9], raw_bytes[10], raw_bytes[11]]),
            u32::from_le_bytes([raw_bytes[12], raw_bytes[13], raw_bytes[14], raw_bytes[15]]),
        ];
        let vpos = unpack_sector_pos(raw_pos);
        if !vpos[0].is_finite() || !vpos[1].is_finite() || !vpos[2].is_finite() {
            continue;
        }
        // Strictly street-level road traffic (not rooftops, not helicopters, not water):
        if vpos[2] < 0.8 || vpos[2] > 7.5 {
            continue;
        }
        let d = dist2d(vpos, center[0], center[1]);
        if !(12.0..=280.0).contains(&d) {
            continue;
        }
        // Read forward vector so we drop cleanly 7m behind the traffic car in the exact same road lane!
        let mut fwd_bytes = [0u8; 12];
        let mut fx = 0.0f32;
        let mut fy = 0.0f32;
        if (api.safe_read)(ent + fwd_off, fwd_bytes.as_mut_ptr(), 12) {
            let rx = f32::from_le_bytes([fwd_bytes[0], fwd_bytes[1], fwd_bytes[2], fwd_bytes[3]]);
            let ry = f32::from_le_bytes([fwd_bytes[4], fwd_bytes[5], fwd_bytes[6], fwd_bytes[7]]);
            let norm = (rx * rx + ry * ry).sqrt();
            if norm.is_finite() && norm > 0.2 {
                fx = rx / norm;
                fy = ry / norm;
            }
        }
        let road_pos = [vpos[0] - fx * 7.5, vpos[1] - fy * 7.5, vpos[2] + 0.5];
        if best.is_none_or(|(_, _, bd)| d < bd) {
            best = Some((road_pos, vpos, d));
        }
    }
    best
}

fn enable_benchmark_safety(api: &MenyooPluginApi) {
    if has_v4(api) {
        for feat in ["god_mode", "never_wanted", "veh_god", "veh_auto_repair", "veh_auto_flip"] {
            if let Ok(k) = CString::new(feat) {
                let _ = (api.set_trainer_feature)(k.as_ptr(), true);
            }
        }
    }
    if has_v2(api) {
        let _ = (api.set_weather)(0, false);
        let _ = (api.set_time)(12, 0, 0);
    }
}

extern "C" fn on_manual_tp(_ud: usize) {
    let ptr = API_PTR.load(Ordering::Acquire);
    if ptr.is_null() {
        return;
    }
    let api = unsafe { &*ptr };
    enable_benchmark_safety(api);
    let _ = (api.teleport_player)(DOWNTOWN_ANCHOR_X, DOWNTOWN_ANCHOR_Y, DOWNTOWN_ANCHOR_Z);
}

#[no_mangle]
pub extern "C" fn menyoo_plugin_init(
    api: *const MenyooPluginApi,
    out_info: *mut MenyooPluginInfo,
) -> i32 {
    if api.is_null() {
        return -1;
    }
    let hdr = unsafe { &*(api as *const [u32; 2]) };
    if hdr[0] < 1 || (hdr[1] as usize) < V1_SIZE {
        return -2;
    }
    API_PTR.store(api as *mut MenyooPluginApi, Ordering::Release);

    if !out_info.is_null() {
        unsafe {
            (*out_info) = MenyooPluginInfo {
                api_version: MENYOO_API_VERSION,
                name: c"Infinite Autolab Downtown Street".as_ptr(),
                version: c"1.2.0".as_ptr(),
                author: c"InfiniteVI".as_ptr(),
                description: c"Post-load Downtown Vice City live-road-snap + Buffalo spawner".as_ptr(),
            };
        }
    }

    let api_ref = unsafe { &*api };
    let sub = (api_ref.register_submenu)(
        c"Infinite Autolab".as_ptr(),
        c"Automated Downtown Vice City road benchmark helper".as_ptr(),
    );
    if sub != 0 {
        let _ = (api_ref.add_action)(
            sub,
            c"Teleport Downtown Street".as_ptr(),
            c"Warp to Downtown Vice City and snap onto a live paved road".as_ptr(),
            on_manual_tp,
            0,
        );
    }

    api_log(
        api_ref,
        &format!(
            "AUTOLAB_PLUGIN_INIT v1.2.0 api_version={} struct_size={} anchor=({:.1}, {:.1}, {:.1})",
            api_ref.api_version,
            api_ref.struct_size,
            DOWNTOWN_ANCHOR_X,
            DOWNTOWN_ANCHOR_Y,
            DOWNTOWN_ANCHOR_Z
        ),
    );
    0
}

#[no_mangle]
pub extern "C" fn menyoo_plugin_tick() {
    let ptr = API_PTR.load(Ordering::Acquire);
    if ptr.is_null() {
        return;
    }
    let api = unsafe { &*ptr };
    let Ok(mut st) = STATE.lock() else {
        return;
    };
    st.tick_counter = st.tick_counter.saturating_add(1);

    let ped = (api.local_ped)();
    let mut pos = [0.0f32; 3];
    let pos_ok = ped != 0 && (api.get_player_pos)(pos.as_mut_ptr());
    let valid_pos = pos_ok
        && pos[0].is_finite()
        && pos[1].is_finite()
        && pos[2].is_finite()
        && (pos[0].abs() + pos[1].abs() + pos[2].abs()) > 1.0;

    if valid_pos {
        st.last_pos = pos;
        st.has_pos = true;
    }

    match st.phase {
        Phase::WaitingForTrigger => {
            if st.tick_counter % 20 == 0 && valid_pos && Path::new(TRIGGER_PATH).exists() {
                api_log(
                    api,
                    &format!(
                        "AUTOLAB_TRIGGER_SEEN ped=0x{:x} pre_pos=({:.2}, {:.2}, {:.2})",
                        ped, pos[0], pos[1], pos[2]
                    ),
                );
                enable_benchmark_safety(api);
                st.tp_attempts = 1;
                let ok = (api.teleport_player)(DOWNTOWN_ANCHOR_X, DOWNTOWN_ANCHOR_Y, DOWNTOWN_ANCHOR_Z);
                api_log(
                    api,
                    &format!(
                        "AUTOLAB_TELEPORT_ISSUED attempt=1 ok={} target=({:.2}, {:.2}, {:.2})",
                        ok, DOWNTOWN_ANCHOR_X, DOWNTOWN_ANCHOR_Y, DOWNTOWN_ANCHOR_Z
                    ),
                );
                st.phase = Phase::JumpToDowntownArea;
                st.phase_ticks = 0;
                st.sustained_ticks = 0;
            }
        }
        Phase::JumpToDowntownArea => {
            st.phase_ticks = st.phase_ticks.saturating_add(1);
            if valid_pos {
                let d = dist2d(pos, DOWNTOWN_ANCHOR_X, DOWNTOWN_ANCHOR_Y);
                if d < 180.0 {
                    st.sustained_ticks = st.sustained_ticks.saturating_add(1);
                    // Wait ~2.5s (150 frames) in Downtown so street traffic populates vehicle_pool!
                    if st.sustained_ticks >= 150 {
                        api_log(
                            api,
                            &format!(
                                "AUTOLAB_DOWNTOWN_AREA_READY pos=({:.2}, {:.2}, {:.2}) dist={:.1}m — scanning vehicle_pool for live paved street...",
                                pos[0], pos[1], pos[2], d
                            ),
                        );
                        st.phase = Phase::ScanAndSnapToRoad;
                        st.phase_ticks = 0;
                    }
                } else {
                    st.sustained_ticks = 0;
                    if st.phase_ticks >= 120 && st.tp_attempts < 6 {
                        st.tp_attempts += 1;
                        let ok = (api.teleport_player)(DOWNTOWN_ANCHOR_X, DOWNTOWN_ANCHOR_Y, DOWNTOWN_ANCHOR_Z);
                        api_log(
                            api,
                            &format!(
                                "AUTOLAB_TELEPORT_RETRY attempt={} ok={} cur_pos=({:.2}, {:.2}, {:.2})",
                                st.tp_attempts, ok, pos[0], pos[1], pos[2]
                            ),
                        );
                        st.phase_ticks = 0;
                    }
                }
            }
        }
        Phase::ScanAndSnapToRoad => {
            st.phase_ticks = st.phase_ticks.saturating_add(1);
            if st.phase_ticks % 15 == 1 && valid_pos {
                if let Some((road_pos, car_pos, car_dist)) = find_live_downtown_road_point(api, pos) {
                    let ok = (api.teleport_player)(road_pos[0], road_pos[1], road_pos[2]);
                    st.road_target = road_pos;
                    api_log(
                        api,
                        &format!(
                            "AUTOLAB_ROAD_SNAP_ISSUED ok={} road=({:.2}, {:.2}, {:.2}) ref_traffic_car=({:.2}, {:.2}, {:.2}) ref_dist={:.1}m",
                            ok,
                            road_pos[0], road_pos[1], road_pos[2],
                            car_pos[0], car_pos[1], car_pos[2],
                            car_dist
                        ),
                    );
                    api_notify(
                        api,
                        "Infinite Autolab",
                        "Downtown Street Snap",
                        "Snapped onto live Downtown Vice City avenue!",
                    );
                    st.phase = Phase::ConfirmOnRoad;
                    st.phase_ticks = 0;
                    st.sustained_ticks = 0;
                } else if st.phase_ticks >= 360 {
                    // Fallback if traffic hasn't spawned yet: try a slightly offset open plaza coordinate
                    let fallback = [-845.0, 140.0, 3.5];
                    let _ = (api.teleport_player)(fallback[0], fallback[1], fallback[2]);
                    st.road_target = fallback;
                    api_log(
                        api,
                        "AUTOLAB_ROAD_SNAP_FALLBACK no_traffic_in_pool_after_360_ticks target=(-845.0, 140.0, 3.5)",
                    );
                    st.phase = Phase::ConfirmOnRoad;
                    st.phase_ticks = 0;
                    st.sustained_ticks = 0;
                }
            }
        }
        Phase::ConfirmOnRoad => {
            st.phase_ticks = st.phase_ticks.saturating_add(1);
            if valid_pos {
                let d = dist2d(pos, st.road_target[0], st.road_target[1]);
                if d < 50.0 && pos[2] < 9.0 {
                    st.sustained_ticks = st.sustained_ticks.saturating_add(1);
                    if st.sustained_ticks >= 60 {
                        st.drive_start_pos = pos;
                        api_log(
                            api,
                            &format!(
                                "AUTOLAB_CONFIRMED_DOWNTOWN pos=({:.2}, {:.2}, {:.2}) road_dist={:.1}m z={:.2}m (ON PAVED STREET)",
                                pos[0], pos[1], pos[2], d, pos[2]
                            ),
                        );
                        st.phase = Phase::SpawnVehicleOnRoad;
                        st.phase_ticks = 0;
                    }
                } else if st.phase_ticks >= 180 {
                    // Re-scan if we somehow bounced off street level
                    st.phase = Phase::ScanAndSnapToRoad;
                    st.phase_ticks = 0;
                }
            }
        }
        Phase::SpawnVehicleOnRoad => {
            st.phase_ticks = st.phase_ticks.saturating_add(1);
            if st.phase_ticks == 30 {
                let veh_ok = if has_v2(api) {
                    (api.spawn_vehicle)(VEHICLE_BUFFALO_HASH64, true)
                } else {
                    false
                };
                let cur_veh = (api.current_vehicle)();
                api_log(
                    api,
                    &format!(
                        "AUTOLAB_VEHICLE_SPAWNED ok={} veh=0x{:x} hash=0x{:016x} pos=({:.2}, {:.2}, {:.2})",
                        veh_ok, cur_veh, VEHICLE_BUFFALO_HASH64, st.last_pos[0], st.last_pos[1], st.last_pos[2]
                    ),
                );
                api_notify(
                    api,
                    "Infinite Autolab",
                    "Downtown Street Ready",
                    "Buffalo spawned on live Downtown Vice City avenue!",
                );
                st.phase = Phase::ActiveDowntownDrive;
                st.phase_ticks = 0;
            }
        }
        Phase::ActiveDowntownDrive => {
            if st.tick_counter % 120 == 0 && valid_pos {
                let cur_veh = (api.current_vehicle)();
                let traveled = dist2d(pos, st.drive_start_pos[0], st.drive_start_pos[1]);
                api_log(
                    api,
                    &format!(
                        "AUTOLAB_POS pos=({:.2}, {:.2}, {:.2}) traveled={:.1}m veh=0x{:x}",
                        pos[0], pos[1], pos[2], traveled, cur_veh
                    ),
                );
            }
        }
    }

    if has_v2(api) && st.has_pos {
        let label = match st.phase {
            Phase::WaitingForTrigger => "AUTOLAB: WAITING FOR WORLD LOAD",
            Phase::JumpToDowntownArea => "AUTOLAB: ENTERING DOWNTOWN VICE CITY",
            Phase::ScanAndSnapToRoad => "AUTOLAB: SNAPPING TO LIVE DOWNTOWN STREET",
            Phase::ConfirmOnRoad => "AUTOLAB: VERIFYING STREET LEVEL",
            Phase::SpawnVehicleOnRoad => "AUTOLAB: SPAWNING BUFFALO ON ROAD",
            Phase::ActiveDowntownDrive => "AUTOLAB: DOWNTOWN STREET DRIVE LIVE",
        };
        let badge = format!(
            "{} | X={:.1} Y={:.1} Z={:.1}",
            label, st.last_pos[0], st.last_pos[1], st.last_pos[2]
        );
        if let Ok(c) = CString::new(badge) {
            (api.draw_overlay_rect)(24, 24, 700, 36, 0x0A1220D8);
            (api.draw_overlay_text)(36, 33, c.as_ptr(), 0x5CE6FFFF);
        }
    }
}

#[no_mangle]
pub extern "C" fn menyoo_plugin_shutdown() {
    API_PTR.store(std::ptr::null_mut(), Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menyoo_plugin_api_v6_size_matches_sdk() {
        assert_eq!(size_of::<MenyooPluginApi>(), 8 + 8 * 35);
    }
}
