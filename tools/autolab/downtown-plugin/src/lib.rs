//! Native Menyoo DX12 SDK v6 plugin for Infinite Autolab.
//!
//! Waits strictly for `autolab_trigger.txt` written by `autopilot.py` AFTER the
//! 3D open world finishes loading (preventing premature loading-screen teleports
//! from being overwritten by save-load spawn placement). Once triggered, teleports
//! to Downtown Vice City (-669.54, 472.70, 5.50), verifies the player REMAINS
//! within 120m of Downtown for 120 consecutive frames (~2s), spawns a Bravado '19
//! Buffalo (0x006fb8715d528cae) with warp-inside, and logs live XYZ telemetry.

use std::ffi::{c_char, CString};
use std::mem::size_of;
use std::path::Path;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::Mutex;

const MENYOO_API_VERSION: u32 = 6;
const V1_SIZE: usize = size_of::<u32>() * 2 + size_of::<usize>() * 14;
const V2_SIZE: usize = size_of::<u32>() * 2 + size_of::<usize>() * 24;
const V4_SIZE: usize = size_of::<u32>() * 2 + size_of::<usize>() * 30;

// Trigger file written by autopilot.py strictly AFTER 3D world load completes.
const TRIGGER_PATH: &str =
    r"Z:\home\lemniscate\Projects\InfiniteVI\tools\autolab\mods\active\menyooStuff\autolab_trigger.txt";

// Verified street-level Downtown Vice City plaza coordinate from MenyooDX12.dll
const DOWNTOWN_X: f32 = -669.54;
const DOWNTOWN_Y: f32 = 472.70;
const DOWNTOWN_Z: f32 = 5.50;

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
    TeleportingAndHolding,
    SpawningVehicle,
    ActiveDowntown,
}

struct State {
    phase: Phase,
    sustained_downtown_ticks: u32,
    phase_ticks: u32,
    tp_attempts: u32,
    tick_counter: u64,
    last_pos: [f32; 3],
    has_pos: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    phase: Phase::WaitingForTrigger,
    sustained_downtown_ticks: 0,
    phase_ticks: 0,
    tp_attempts: 0,
    tick_counter: 0,
    last_pos: [0.0; 3],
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

fn issue_downtown_teleport(api: &MenyooPluginApi, attempt: u32, cur_pos: [f32; 3]) -> bool {
    if has_v4(api) {
        for feat in ["god_mode", "never_wanted", "vehicle_invincible"] {
            if let Ok(k) = CString::new(feat) {
                let _ = (api.set_trainer_feature)(k.as_ptr(), true);
            }
        }
    }
    if has_v2(api) {
        let _ = (api.set_weather)(0, false);
        let _ = (api.set_time)(12, 0, 0);
    }
    let ok = (api.teleport_player)(DOWNTOWN_X, DOWNTOWN_Y, DOWNTOWN_Z);
    api_log(
        api,
        &format!(
            "AUTOLAB_TELEPORT_ISSUED attempt={} ok={} from=({:.2}, {:.2}, {:.2}) target=({:.2}, {:.2}, {:.2})",
            attempt, ok, cur_pos[0], cur_pos[1], cur_pos[2], DOWNTOWN_X, DOWNTOWN_Y, DOWNTOWN_Z
        ),
    );
    api_notify(
        api,
        "Infinite Autolab",
        "Downtown Vice City",
        "Teleporting to Downtown (-669.54, 472.70, 5.50)",
    );
    ok
}

extern "C" fn on_manual_tp(_ud: usize) {
    let ptr = API_PTR.load(Ordering::Acquire);
    if ptr.is_null() {
        return;
    }
    let api = unsafe { &*ptr };
    let mut pos = [0.0f32; 3];
    let _ = (api.get_player_pos)(pos.as_mut_ptr());
    let _ = issue_downtown_teleport(api, 99, pos);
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
                name: c"Infinite Autolab Downtown".as_ptr(),
                version: c"1.1.0".as_ptr(),
                author: c"InfiniteVI".as_ptr(),
                description: c"Post-load Downtown Vice City teleport + Buffalo spawner for 4K benchmarks".as_ptr(),
            };
        }
    }

    let api_ref = unsafe { &*api };
    let sub = (api_ref.register_submenu)(
        c"Infinite Autolab".as_ptr(),
        c"Automated Downtown Vice City benchmark helper".as_ptr(),
    );
    if sub != 0 {
        let _ = (api_ref.add_action)(
            sub,
            c"Teleport Downtown Now".as_ptr(),
            c"Teleport immediately to Downtown Vice City (-669.54, 472.70, 5.50)".as_ptr(),
            on_manual_tp,
            0,
        );
    }

    api_log(
        api_ref,
        &format!(
            "AUTOLAB_PLUGIN_INIT v1.1.0 api_version={} struct_size={} waiting_for_trigger={}",
            api_ref.api_version, api_ref.struct_size, TRIGGER_PATH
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
            // Poll trigger file every 20 ticks (~3x/sec) ONLY after world load completes.
            if st.tick_counter % 20 == 0 && valid_pos && Path::new(TRIGGER_PATH).exists() {
                api_log(
                    api,
                    &format!(
                        "AUTOLAB_TRIGGER_SEEN ped=0x{:x} pre_pos=({:.2}, {:.2}, {:.2})",
                        ped, pos[0], pos[1], pos[2]
                    ),
                );
                st.tp_attempts = 1;
                let _ = issue_downtown_teleport(api, st.tp_attempts, pos);
                st.phase = Phase::TeleportingAndHolding;
                st.phase_ticks = 0;
                st.sustained_downtown_ticks = 0;
            }
        }
        Phase::TeleportingAndHolding => {
            st.phase_ticks = st.phase_ticks.saturating_add(1);
            if valid_pos {
                let d = dist2d(pos, DOWNTOWN_X, DOWNTOWN_Y);
                if d < 120.0 {
                    st.sustained_downtown_ticks = st.sustained_downtown_ticks.saturating_add(1);
                    // Require player to STAY in Downtown for 120 consecutive frames (~2s) so save/camera snap-back cannot fool verification!
                    if st.sustained_downtown_ticks >= 120 {
                        api_log(
                            api,
                            &format!(
                                "AUTOLAB_CONFIRMED_DOWNTOWN pos=({:.2}, {:.2}, {:.2}) dist={:.1}m attempts={} sustained_ticks={}",
                                pos[0], pos[1], pos[2], d, st.tp_attempts, st.sustained_downtown_ticks
                            ),
                        );
                        st.phase = Phase::SpawningVehicle;
                        st.phase_ticks = 0;
                    }
                } else {
                    st.sustained_downtown_ticks = 0;
                    if st.phase_ticks >= 120 && st.tp_attempts < 8 {
                        st.tp_attempts += 1;
                        api_log(
                            api,
                            &format!(
                                "AUTOLAB_TELEPORT_RETRY attempt={} cur_pos=({:.2}, {:.2}, {:.2}) dist={:.1}m",
                                st.tp_attempts, pos[0], pos[1], pos[2], d
                            ),
                        );
                        let _ = issue_downtown_teleport(api, st.tp_attempts, pos);
                        st.phase_ticks = 0;
                    }
                }
            }
        }
        Phase::SpawningVehicle => {
            st.phase_ticks = st.phase_ticks.saturating_add(1);
            if st.phase_ticks == 60 {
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
                    "Downtown Ready",
                    "Verified Downtown Vice City + Buffalo spawned",
                );
                st.phase = Phase::ActiveDowntown;
                st.phase_ticks = 0;
            }
        }
        Phase::ActiveDowntown => {
            if st.tick_counter % 120 == 0 && valid_pos {
                let cur_veh = (api.current_vehicle)();
                let d = dist2d(pos, DOWNTOWN_X, DOWNTOWN_Y);
                api_log(
                    api,
                    &format!(
                        "AUTOLAB_POS pos=({:.2}, {:.2}, {:.2}) dist_from_downtown={:.1}m veh=0x{:x}",
                        pos[0], pos[1], pos[2], d, cur_veh
                    ),
                );
            }
        }
    }

    // Crisp on-screen badge on LG OLED Workspace 5 showing live Downtown verification + XYZ.
    if has_v2(api) && st.has_pos {
        let label = match st.phase {
            Phase::WaitingForTrigger => "AUTOLAB: WAITING FOR WORLD LOAD",
            Phase::TeleportingAndHolding => "AUTOLAB: TELEPORTING -> DOWNTOWN",
            Phase::SpawningVehicle => "AUTOLAB: DOWNTOWN VERIFIED (SPAWNING CAR)",
            Phase::ActiveDowntown => "AUTOLAB: DOWNTOWN VICE CITY LIVE",
        };
        let badge = format!(
            "{} | X={:.1} Y={:.1} Z={:.1}",
            label, st.last_pos[0], st.last_pos[1], st.last_pos[2]
        );
        if let Ok(c) = CString::new(badge) {
            (api.draw_overlay_rect)(24, 24, 680, 36, 0x0A1220D8);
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
