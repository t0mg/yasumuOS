//! Device-agnostic RetroArch input profile discovery and deterministic config generation.
//!
//! Instead of enabling RetroArch's runtime `input_autodetect_enable = "true"` (which can
//! fail to match or leak unwanted hotkey/menu bindings from third-party autoconfig files),
//! this module inspects the live Linux joystick, stock `retroarch.cfg`, and installed
//! RetroArch autoconfig profiles ahead of launch, extracts ONLY RetroPad gameplay controls
//! plus the device's physical MENU button, and emits explicit `input_player1_*` and
//! `input_exit_emulator_*` bindings while keeping all forbidden hotkeys locked to `"nul"`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// A single RetroArch gamepad binding: either a digital button/hat (`_btn`) or an analog axis (`_axis`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetroBind {
    Btn(String),
    Axis(String),
}

/// Metadata read from `/sys/class/input/js<N>/device/` for the primary built-in handheld controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveJoystickInfo {
    pub index: usize,
    pub name: String,
    pub vendor_id: Option<u16>,
    pub product_id: Option<u16>,
}

/// Resolved Player 1 RetroPad and exit-button mapping for the active handheld.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInputProfile {
    pub source: String,
    pub input_driver: String,
    pub joypad_driver: String,
    pub joypad_index: String,
    pub a: Option<RetroBind>,
    pub b: Option<RetroBind>,
    pub x: Option<RetroBind>,
    pub y: Option<RetroBind>,
    pub l: Option<RetroBind>,
    pub r: Option<RetroBind>,
    pub l2: Option<RetroBind>,
    pub r2: Option<RetroBind>,
    pub l3: Option<RetroBind>,
    pub r3: Option<RetroBind>,
    pub select: Option<RetroBind>,
    pub start: Option<RetroBind>,
    pub up: Option<RetroBind>,
    pub down: Option<RetroBind>,
    pub left: Option<RetroBind>,
    pub right: Option<RetroBind>,
    pub l_x_plus: Option<RetroBind>,
    pub l_x_minus: Option<RetroBind>,
    pub l_y_plus: Option<RetroBind>,
    pub l_y_minus: Option<RetroBind>,
    pub r_x_plus: Option<RetroBind>,
    pub r_x_minus: Option<RetroBind>,
    pub r_y_plus: Option<RetroBind>,
    pub r_y_minus: Option<RetroBind>,
    /// Physical MENU / GUIDE / Hotkey-Enable button used for double-tap clean exit.
    pub menu: Option<RetroBind>,
}

impl DeviceInputProfile {
    /// Guaranteed fallback matching MustardOS `muOS-Keys` on Anbernic H700 handhelds
    /// (RG35XXSP, RG35XX Plus/H/Pro, RG40XX H/V, RG34XX/SP, RG CubeXX).
    pub fn muos_keys_h700() -> Self {
        Self {
            source: "fallback:muOS-Keys-H700".to_string(),
            input_driver: "udev".to_string(),
            joypad_driver: "udev".to_string(),
            joypad_index: "0".to_string(),
            a: Some(RetroBind::Btn("0".into())),
            b: Some(RetroBind::Btn("1".into())),
            x: Some(RetroBind::Btn("2".into())),
            y: Some(RetroBind::Btn("3".into())),
            l: Some(RetroBind::Btn("4".into())),
            r: Some(RetroBind::Btn("5".into())),
            l2: Some(RetroBind::Btn("6".into())),
            r2: Some(RetroBind::Btn("7".into())),
            l3: None,
            r3: None,
            select: Some(RetroBind::Btn("8".into())),
            start: Some(RetroBind::Btn("9".into())),
            up: Some(RetroBind::Btn("h0up".into())),
            down: Some(RetroBind::Btn("h0down".into())),
            left: Some(RetroBind::Btn("h0left".into())),
            right: Some(RetroBind::Btn("h0right".into())),
            l_x_plus: Some(RetroBind::Axis("+0".into())),
            l_x_minus: Some(RetroBind::Axis("-0".into())),
            l_y_plus: Some(RetroBind::Axis("+1".into())),
            l_y_minus: Some(RetroBind::Axis("-1".into())),
            r_x_plus: Some(RetroBind::Axis("+2".into())),
            r_x_minus: Some(RetroBind::Axis("-2".into())),
            r_y_plus: Some(RetroBind::Axis("+3".into())),
            r_y_minus: Some(RetroBind::Axis("-3".into())),
            menu: Some(RetroBind::Btn("10".into())),
        }
    }

    /// Returns true if the profile contains enough core RetroPad inputs to play games reliably.
    pub fn is_playable(&self) -> bool {
        self.a.is_some()
            && self.b.is_some()
            && self.start.is_some()
            && self.up.is_some()
            && self.down.is_some()
            && self.left.is_some()
            && self.right.is_some()
    }

    /// Emits deterministic RetroArch `.cfg` lines overriding `input_player1_*`,
    /// `input_exit_emulator_*` (or `Start+Select` quit combo if no MENU button exists),
    /// and optional `L2` (Rewind) / `R2` (Fast Forward) speed hotkeys for classic 2D systems.
    ///
    /// Always explicitly nulls the alternate suffix (`_btn` vs `_axis`) so no stale binding
    /// from `retroarch-override.cfg` or stock `retroarch.cfg` can collide.
    pub fn emit_retroarch_cfg(&self, enable_trigger_speed_hotkeys: bool) -> String {
        self.emit_retroarch_cfg_with_menu_mode(enable_trigger_speed_hotkeys, false)
    }

    /// Same as `emit_retroarch_cfg`, optionally delegating double-tap MENU exit to the daemon
    /// (emitting `input_exit_emulator_btn = "nul"` and `quit_press_twice = "false"` once with zero
    /// duplicate keys so RetroArch never pushes its built-in quit prompt over our OSD).
    pub fn emit_retroarch_cfg_with_menu_mode(
        &self,
        enable_trigger_speed_hotkeys: bool,
        daemon_handles_menu_exit: bool,
    ) -> String {
        let mut out = String::new();
        out.push_str(&format!("# yasumuOS resolved input profile: {}\n", self.source));
        out.push_str(&format!("input_driver = \"{}\"\n", self.input_driver));
        out.push_str(&format!("input_joypad_driver = \"{}\"\n", self.joypad_driver));
        out.push_str("input_autodetect_enable = \"false\"\n");
        out.push_str(&format!("input_player1_joypad_index = \"{}\"\n", self.joypad_index));

        let emit_p1 = |out: &mut String, name: &str, bind: &Option<RetroBind>| {
            emit_bind_pair(
                out,
                &format!("input_player1_{}_btn", name),
                &format!("input_player1_{}_axis", name),
                bind.as_ref(),
            );
        };

        emit_p1(&mut out, "a", &self.a);
        emit_p1(&mut out, "b", &self.b);
        emit_p1(&mut out, "x", &self.x);
        emit_p1(&mut out, "y", &self.y);
        emit_p1(&mut out, "l", &self.l);
        emit_p1(&mut out, "r", &self.r);
        emit_p1(&mut out, "l3", &self.l3);
        emit_p1(&mut out, "r3", &self.r3);
        emit_p1(&mut out, "select", &self.select);
        emit_p1(&mut out, "start", &self.start);
        emit_p1(&mut out, "up", &self.up);
        emit_p1(&mut out, "down", &self.down);
        emit_p1(&mut out, "left", &self.left);
        emit_p1(&mut out, "right", &self.right);
        emit_p1(&mut out, "l_x_plus", &self.l_x_plus);
        emit_p1(&mut out, "l_x_minus", &self.l_x_minus);
        emit_p1(&mut out, "l_y_plus", &self.l_y_plus);
        emit_p1(&mut out, "l_y_minus", &self.l_y_minus);
        emit_p1(&mut out, "r_x_plus", &self.r_x_plus);
        emit_p1(&mut out, "r_x_minus", &self.r_x_minus);
        emit_p1(&mut out, "r_y_plus", &self.r_y_plus);
        emit_p1(&mut out, "r_y_minus", &self.r_y_minus);

        // L2 / R2: either bound as normal triggers, or reassigned to Rewind (L2) & Fast Forward (R2)
        if enable_trigger_speed_hotkeys {
            emit_p1(&mut out, "l2", &None);
            emit_p1(&mut out, "r2", &None);
            emit_bind_pair(
                &mut out,
                "input_hold_fast_forward_btn",
                "input_hold_fast_forward_axis",
                self.r2.as_ref(),
            );
            if self.l2.is_some() {
                out.push_str("rewind_enable = \"true\"\n");
                out.push_str("rewind_granularity = \"2\"\n");
                emit_bind_pair(
                    &mut out,
                    "input_rewind_btn",
                    "input_rewind_axis",
                    self.l2.as_ref(),
                );
            } else {
                out.push_str("rewind_enable = \"false\"\n");
                emit_bind_pair(&mut out, "input_rewind_btn", "input_rewind_axis", None);
            }
        } else {
            emit_p1(&mut out, "l2", &self.l2);
            emit_p1(&mut out, "r2", &self.r2);
            out.push_str("rewind_enable = \"false\"\n");
            emit_bind_pair(
                &mut out,
                "input_hold_fast_forward_btn",
                "input_hold_fast_forward_axis",
                None,
            );
            emit_bind_pair(&mut out, "input_rewind_btn", "input_rewind_axis", None);
        }

        // Clean exit binding:
        // - If the daemon watches evdev MENU (`daemon_handles_menu_exit`), unbind RetroArch's
        //   exit key cleanly (single definition, no duplicate keys) so tap #1 shows remaining time
        //   via UDP `SHOW_MSG` and tap #2 exits cleanly via UDP `QUIT`.
        // - Otherwise prefer RetroArch's native double-tap MENU (preserving MENU + VOL+/- brightness),
        //   falling back to Start+Select (4) if the handheld has no MENU key.
        if daemon_handles_menu_exit && self.menu.is_some() {
            out.push_str("input_exit_emulator = \"nul\"\n");
            emit_bind_pair(
                &mut out,
                "input_exit_emulator_btn",
                "input_exit_emulator_axis",
                None,
            );
            out.push_str("quit_press_twice = \"false\"\n");
            out.push_str("input_quit_gamepad_combo = \"0\"\n");
        } else if let Some(ref menu_bind) = self.menu {
            emit_bind_pair(
                &mut out,
                "input_exit_emulator_btn",
                "input_exit_emulator_axis",
                Some(menu_bind),
            );
            out.push_str("quit_press_twice = \"true\"\n");
            out.push_str("input_quit_gamepad_combo = \"0\"\n");
        } else {
            emit_bind_pair(
                &mut out,
                "input_exit_emulator_btn",
                "input_exit_emulator_axis",
                None,
            );
            out.push_str("quit_press_twice = \"false\"\n");
            out.push_str("input_quit_gamepad_combo = \"4\"\n");
        }

        out
    }
}

fn emit_bind_pair(out: &mut String, btn_key: &str, axis_key: &str, bind: Option<&RetroBind>) {
    match bind {
        Some(RetroBind::Btn(v)) => {
            out.push_str(&format!("{} = \"{}\"\n", btn_key, v));
            out.push_str(&format!("{} = \"nul\"\n", axis_key));
        }
        Some(RetroBind::Axis(v)) => {
            out.push_str(&format!("{} = \"nul\"\n", btn_key));
            out.push_str(&format!("{} = \"{}\"\n", axis_key, v));
        }
        None => {
            out.push_str(&format!("{} = \"nul\"\n", btn_key));
            out.push_str(&format!("{} = \"nul\"\n", axis_key));
        }
    }
}

/// Parses `key = "value"` pairs from a RetroArch `.cfg` file.
pub fn parse_cfg_map(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            let key = k.trim().to_string();
            let val = v.trim().trim_matches('"').trim().to_string();
            if !key.is_empty() {
                map.insert(key, val);
            }
        }
    }
    map
}

fn extract_include_paths(raw: &str, base_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut includes = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("#include") else {
            continue;
        };
        if !rest.starts_with(char::is_whitespace) {
            continue;
        }
        let raw_path = rest.trim().trim_matches('"').trim_matches('\'').trim();
        if raw_path.is_empty() {
            continue;
        }
        let pb = PathBuf::from(raw_path);
        let resolved = if pb.is_absolute() {
            pb
        } else if let Some(dir) = base_dir {
            dir.join(pb)
        } else {
            pb
        };
        includes.push(resolved);
    }
    includes
}

/// Parses a RetroArch `.cfg` string while expanding `#include "..."` directives (up to 4 levels deep).
/// Parent keys override included keys, matching RetroArch's config precedence.
pub fn parse_cfg_map_with_includes(
    raw: &str,
    base_dir: Option<&Path>,
) -> HashMap<String, String> {
    parse_cfg_map_with_includes_depth(raw, base_dir, 0)
}

fn parse_cfg_map_with_includes_depth(
    raw: &str,
    base_dir: Option<&Path>,
    depth: u8,
) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if depth < 4 {
        for inc_path in extract_include_paths(raw, base_dir) {
            if let Ok(inc_raw) = fs::read_to_string(&inc_path) {
                let inc_map =
                    parse_cfg_map_with_includes_depth(&inc_raw, inc_path.parent(), depth + 1);
                map.extend(inc_map);
            }
        }
    }
    map.extend(parse_cfg_map(raw));
    map
}

fn non_nul(val: Option<&String>) -> Option<String> {
    let v = val?.trim();
    if v.is_empty() || v.eq_ignore_ascii_case("nul") || v.eq_ignore_ascii_case("null") {
        None
    } else {
        Some(v.to_string())
    }
}

fn read_bind(map: &HashMap<String, String>, prefix: &str, ctrl: &str) -> Option<RetroBind> {
    let btn_key = format!("{}{}_btn", prefix, ctrl);
    if let Some(v) = non_nul(map.get(&btn_key)) {
        return Some(RetroBind::Btn(v));
    }
    let axis_key = format!("{}{}_axis", prefix, ctrl);
    if let Some(v) = non_nul(map.get(&axis_key)) {
        return Some(RetroBind::Axis(v));
    }
    None
}

fn read_menu_bind(map: &HashMap<String, String>) -> Option<RetroBind> {
    for key_base in [
        "input_enable_hotkey",
        "input_menu_toggle",
        "input_guide",
        "input_exit_emulator",
    ] {
        if let Some(v) = non_nul(map.get(&format!("{}_btn", key_base))) {
            return Some(RetroBind::Btn(v));
        }
        if let Some(v) = non_nul(map.get(&format!("{}_axis", key_base))) {
            return Some(RetroBind::Axis(v));
        }
    }
    None
}

/// Parses a `DeviceInputProfile` from either a RetroArch autoconfig file (`input_a_btn = ...`)
/// or a standard `retroarch.cfg` file (`input_player1_a_btn = ...`).
pub fn parse_profile_from_cfg(raw: &str, source: &str, joypad_index: &str) -> DeviceInputProfile {
    let map = parse_cfg_map(raw);
    parse_profile_from_map(&map, source, joypad_index)
}

fn parse_profile_from_map(
    map: &HashMap<String, String>,
    source: &str,
    joypad_index: &str,
) -> DeviceInputProfile {
    let prefix = if non_nul(map.get("input_player1_a_btn")).is_some()
        || non_nul(map.get("input_player1_b_btn")).is_some()
        || non_nul(map.get("input_player1_start_btn")).is_some()
    {
        "input_player1_"
    } else {
        "input_"
    };

    let input_driver = non_nul(map.get("input_driver")).unwrap_or_else(|| "udev".to_string());
    let joypad_driver = non_nul(map.get("input_joypad_driver"))
        .or_else(|| {
            // Autoconfig files use `input_driver` to name the joypad backend ("udev" / "sdl2")
            if matches!(input_driver.as_str(), "udev" | "sdl2" | "linuxraw" | "hid") {
                Some(input_driver.clone())
            } else {
                None
            }
        })
        .unwrap_or_else(|| "udev".to_string());

    DeviceInputProfile {
        source: source.to_string(),
        input_driver: if input_driver == "sdl2" {
            "sdl2".to_string()
        } else {
            "udev".to_string()
        },
        joypad_driver,
        joypad_index: non_nul(map.get("input_player1_joypad_index"))
            .unwrap_or_else(|| joypad_index.to_string()),
        a: read_bind(map, prefix, "a"),
        b: read_bind(map, prefix, "b"),
        x: read_bind(map, prefix, "x"),
        y: read_bind(map, prefix, "y"),
        l: read_bind(map, prefix, "l"),
        r: read_bind(map, prefix, "r"),
        l2: read_bind(map, prefix, "l2"),
        r2: read_bind(map, prefix, "r2"),
        l3: read_bind(map, prefix, "l3"),
        r3: read_bind(map, prefix, "r3"),
        select: read_bind(map, prefix, "select"),
        start: read_bind(map, prefix, "start"),
        up: read_bind(map, prefix, "up"),
        down: read_bind(map, prefix, "down"),
        left: read_bind(map, prefix, "left"),
        right: read_bind(map, prefix, "right"),
        l_x_plus: read_bind(map, prefix, "l_x_plus"),
        l_x_minus: read_bind(map, prefix, "l_x_minus"),
        l_y_plus: read_bind(map, prefix, "l_y_plus"),
        l_y_minus: read_bind(map, prefix, "l_y_minus"),
        r_x_plus: read_bind(map, prefix, "r_x_plus"),
        r_x_minus: read_bind(map, prefix, "r_x_minus"),
        r_y_plus: read_bind(map, prefix, "r_y_plus"),
        r_y_minus: read_bind(map, prefix, "r_y_minus"),
        menu: read_menu_bind(map),
    }
}

fn parse_hex_or_dec_u16(raw: &str) -> Option<u16> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u16::from_str_radix(hex, 16).ok()
    } else {
        trimmed.parse::<u16>().ok()
    }
}

fn is_internal_or_non_gamepad_name(name: &str) -> bool {
    let low = name.trim().to_ascii_lowercase();
    low.is_empty()
        || low == "muos-input-source"
        || low.contains("input-source")
        || low.contains("axp2202-pek")
        || low.contains("power")
        || low.contains("gpio-keys")
}

fn read_muos_preferred_pad_name() -> Option<String> {
    fs::read_to_string("/opt/muos/device/config/sdl/name")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Checks Linux sysfs `capabilities/key` bitmap for any `BTN_JOYSTICK` (`0x120`) or
/// `BTN_GAMEPAD` (`0x130..=0x13f`) button bits.
fn event_has_gamepad_caps(dev_dir: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(dev_dir.join("capabilities/key")) else {
        return false;
    };
    let words: Vec<usize> = raw
        .split_whitespace()
        .rev()
        .filter_map(|tok| usize::from_str_radix(tok, 16).ok())
        .collect();
    let word_bits = usize::BITS as usize;
    for bit in 0x120usize..=0x13fusize {
        let word_idx = bit / word_bits;
        let bit_idx = bit % word_bits;
        if let Some(&w) = words.get(word_idx) {
            if ((w >> bit_idx) & 1) != 0 {
                return true;
            }
        }
    }
    false
}

fn read_live_input_entry(dev_dir: &Path, index: usize) -> Option<LiveJoystickInfo> {
    let name = fs::read_to_string(dev_dir.join("name")).ok()?;
    let trimmed = name.trim();
    if is_internal_or_non_gamepad_name(trimmed) {
        return None;
    }
    let vendor_id = fs::read_to_string(dev_dir.join("id/vendor"))
        .ok()
        .and_then(|s| u16::from_str_radix(s.trim(), 16).ok());
    let product_id = fs::read_to_string(dev_dir.join("id/product"))
        .ok()
        .and_then(|s| u16::from_str_radix(s.trim(), 16).ok());
    Some(LiveJoystickInfo {
        index,
        name: trimmed.to_string(),
        vendor_id,
        product_id,
    })
}

fn find_named_joystick(
    candidates: &[LiveJoystickInfo],
    preferred_name: Option<&str>,
) -> Option<LiveJoystickInfo> {
    if let Some(pref) = preferred_name {
        if let Some(found) = candidates
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(pref))
        {
            return Some(found.clone());
        }
    }
    candidates
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case("muOS-Keys"))
        .cloned()
}

/// Reads the active handheld gamepad's name and VID/PID from `/sys/class/input/js*`,
/// falling back to `/sys/class/input/event*` on kernels where `joydev` does not expose `js*`
/// nodes. Skips internal raw sources like `muOS-Input-Source` and prioritizes muOS's
/// configured `/opt/muos/device/config/sdl/name` (e.g., `muOS-Keys`).
pub fn detect_live_joystick() -> Option<LiveJoystickInfo> {
    let preferred = read_muos_preferred_pad_name();
    detect_live_joystick_in(Path::new("/sys/class/input"), preferred.as_deref())
}

fn detect_live_joystick_in(
    sys_input_dir: &Path,
    preferred_name: Option<&str>,
) -> Option<LiveJoystickInfo> {
    let mut js_candidates = Vec::new();
    for idx in 0..16usize {
        let dev_dir = sys_input_dir.join(format!("js{}", idx)).join("device");
        if let Some(info) = read_live_input_entry(&dev_dir, idx) {
            js_candidates.push(info);
        }
    }

    if let Some(found) = find_named_joystick(&js_candidates, preferred_name) {
        return Some(found);
    }

    // Also inspect `/sys/class/input/event*` in case `muOS-Keys` (or another evdev gamepad)
    // is not exposed as a `/sys/class/input/js*` node on this kernel.
    let mut event_indices: Vec<usize> = fs::read_dir(sys_input_dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let s = name.to_str()?;
            s.strip_prefix("event")?.parse::<usize>().ok()
        })
        .collect();
    event_indices.sort_unstable();

    let mut ev_candidates = Vec::new();
    for idx in event_indices {
        let dev_dir = sys_input_dir.join(format!("event{}", idx)).join("device");
        let Some(info) = read_live_input_entry(&dev_dir, idx) else {
            continue;
        };
        let is_known_pad = preferred_name
            .map(|p| info.name.eq_ignore_ascii_case(p))
            .unwrap_or(false)
            || info.name.eq_ignore_ascii_case("muOS-Keys");
        if is_known_pad || event_has_gamepad_caps(&dev_dir) {
            ev_candidates.push(info);
        }
    }

    if let Some(found) = find_named_joystick(&ev_candidates, preferred_name) {
        return Some(found);
    }
    js_candidates
        .into_iter()
        .next()
        .or_else(|| ev_candidates.into_iter().next())
}

fn find_device_retroarch_cfg() -> Option<PathBuf> {
    if let Ok(env_path) = std::env::var("YASUMU_DEVICE_RETROARCH_CFG") {
        let pb = PathBuf::from(env_path.trim());
        if pb.is_file() {
            return Some(pb);
        }
    }
    for candidate in [
        "/opt/muos/device/control/retroarch.device.cfg",
        "/opt/muos/device/control/retroarch/retroarch.cfg",
    ] {
        let pb = PathBuf::from(candidate);
        if pb.is_file() {
            return Some(pb);
        }
    }
    None
}

fn find_stock_retroarch_cfg() -> Option<PathBuf> {
    if let Ok(env_path) = std::env::var("YASUMU_BASE_RETROARCH_CFG") {
        let pb = PathBuf::from(env_path.trim());
        if pb.is_file() {
            return Some(pb);
        }
    }
    for candidate in [
        "/opt/muos/share/info/config/retroarch.cfg",
        "/run/muos/storage/info/config/retroarch.cfg",
        "/mnt/mmc/MUOS/info/config/retroarch.cfg",
        "/root/.config/retroarch/retroarch.cfg",
        "/opt/muos/device/control/retroarch.device.cfg",
        "/opt/muos/device/control/retroarch/retroarch.cfg",
    ] {
        let pb = PathBuf::from(candidate);
        if pb.is_file() {
            return Some(pb);
        }
    }
    None
}

fn collect_autoconfig_dirs(base_cfg_map: Option<&HashMap<String, String>>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(map) = base_cfg_map {
        if let Some(raw_dir) = non_nul(map.get("joypad_autoconfig_dir")) {
            let expanded = if let Some(rest) = raw_dir.strip_prefix("~/") {
                PathBuf::from("/root").join(rest)
            } else {
                PathBuf::from(raw_dir)
            };
            if expanded.is_dir() {
                dirs.push(expanded);
            }
        }
    }
    for candidate in [
        "/opt/muos/device/control/retroarch/autoconfig",
        "/opt/muos/share/info/config/autoconfig",
        "/opt/muos/share/emulator/retroarch/autoconfig",
        "/run/muos/storage/retroarch/autoconfig",
        "/mnt/mmc/MUOS/retroarch/autoconfig",
        "/usr/share/libretro/autoconfig",
    ] {
        let pb = PathBuf::from(candidate);
        if pb.is_dir() && !dirs.contains(&pb) {
            dirs.push(pb);
        }
    }
    dirs
}

/// Searches `autoconfig_dirs` for the highest-scoring RetroArch `.cfg` matching `live_joy`.
pub fn match_autoconfig_profile(
    autoconfig_dirs: &[PathBuf],
    live_joy: &LiveJoystickInfo,
    preferred_driver: &str,
) -> Option<DeviceInputProfile> {
    let mut best: Option<(u32, DeviceInputProfile)> = None;
    let target_name = live_joy.name.trim().to_ascii_lowercase();

    for root in autoconfig_dirs {
        if !root.is_dir() {
            continue;
        }
        for entry in walkdir::WalkDir::new(root)
            .follow_links(true)
            .max_depth(3)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let is_cfg = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("cfg"))
                .unwrap_or(false);
            if !is_cfg {
                continue;
            }
            let Ok(raw) = fs::read_to_string(path) else {
                continue;
            };
            let map = parse_cfg_map(&raw);
            let Some(dev_name) = non_nul(map.get("input_device")) else {
                continue;
            };
            let dev_low = dev_name.to_ascii_lowercase();
            let vid = non_nul(map.get("input_vendor_id")).and_then(|v| parse_hex_or_dec_u16(&v));
            let pid = non_nul(map.get("input_product_id")).and_then(|v| parse_hex_or_dec_u16(&v));

            let name_exact = dev_low == target_name;
            // Placeholder VID/PIDs (0x0000 or 0x0001) are shared by unrelated virtual/GPIO pads
            // (e.g. `muOS-Input-Source` vs `Deeplay-keys`), so never match purely on them.
            let vid_pid_meaningful = matches!(
                (vid, pid, live_joy.vendor_id, live_joy.product_id),
                (Some(a), Some(b), Some(c), Some(d)) if a > 1 && b > 1 && c > 1 && d > 1
            );
            let vid_pid_exact = vid_pid_meaningful
                && vid == live_joy.vendor_id
                && pid == live_joy.product_id;

            if !name_exact && !vid_pid_exact {
                continue;
            }
            // Reject conflicting meaningful VID/PID even if names match
            if let (Some(a), Some(c)) = (vid, live_joy.vendor_id) {
                if a > 1 && c > 1 && a != c {
                    continue;
                }
            }
            if let (Some(b), Some(d)) = (pid, live_joy.product_id) {
                if b > 1 && d > 1 && b != d {
                    continue;
                }
            }

            let file_driver = non_nul(map.get("input_driver")).unwrap_or_default();
            let dir_driver = path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("");
            let driver_matches = file_driver.eq_ignore_ascii_case(preferred_driver)
                || (file_driver.is_empty() && dir_driver.eq_ignore_ascii_case(preferred_driver));

            // Never apply button indices from a different backend (e.g., sdl2 indices under udev)
            if !driver_matches {
                continue;
            }

            let mut score = 0u32;
            if name_exact {
                score += 100;
            }
            if vid_pid_exact {
                score += 80;
            }
            if read_menu_bind(&map).is_some() {
                score += 10;
            }

            let source = format!("autoconfig:{}", path.display());
            // RetroArch assigns its own Pad #0 (independent of `/dev/input/jsN` minor number)
            let profile = parse_profile_from_cfg(&raw, &source, "0");
            if !profile.is_playable() {
                continue;
            }

            if best.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
                best = Some((score, profile));
            }
        }
    }

    best.map(|(_, p)| p)
}

/// Resolves the best `DeviceInputProfile` for the current handheld using:
/// 1. Explicit override file (`YASUMU_DEVICE_INPUT_CFG` or `/opt/yasumu/device-input.cfg`)
/// 2. Live Linux joystick matched against RetroArch `autoconfig` profiles
/// 3. MustardOS device input config (`/opt/muos/device/control/retroarch.device.cfg` or `#include`)
/// 4. Stock `retroarch.cfg` Player 1 bindings
/// 5. Built-in `muOS-Keys` H700 fallback
pub fn resolve_device_input_profile() -> DeviceInputProfile {
    let explicit_override = std::env::var("YASUMU_DEVICE_INPUT_CFG")
        .ok()
        .map(|s| PathBuf::from(s.trim()))
        .filter(|p| p.is_file())
        .or_else(|| {
            let p = PathBuf::from("/opt/yasumu/device-input.cfg");
            p.is_file().then_some(p)
        });

    let device_cfg_path = find_device_retroarch_cfg();
    let base_cfg_path = find_stock_retroarch_cfg();
    let base_cfg_raw = base_cfg_path
        .as_deref()
        .and_then(|p| fs::read_to_string(p).ok());
    let base_cfg_map = base_cfg_raw
        .as_deref()
        .map(|raw| parse_cfg_map_with_includes(raw, base_cfg_path.as_deref().and_then(Path::parent)));
    let autoconfig_dirs = collect_autoconfig_dirs(base_cfg_map.as_ref());
    let live_joy = detect_live_joystick();

    resolve_device_input_profile_with_device_cfg(
        explicit_override.as_deref(),
        live_joy.as_ref(),
        &autoconfig_dirs,
        device_cfg_path.as_deref(),
        base_cfg_path.as_deref(),
        base_cfg_raw.as_deref(),
    )
}

pub fn resolve_device_input_profile_with(
    explicit_override: Option<&Path>,
    live_joy: Option<&LiveJoystickInfo>,
    autoconfig_dirs: &[PathBuf],
    base_cfg_path: Option<&Path>,
    base_cfg_raw: Option<&str>,
) -> DeviceInputProfile {
    resolve_device_input_profile_with_device_cfg(
        explicit_override,
        live_joy,
        autoconfig_dirs,
        None,
        base_cfg_path,
        base_cfg_raw,
    )
}

pub fn resolve_device_input_profile_with_device_cfg(
    explicit_override: Option<&Path>,
    live_joy: Option<&LiveJoystickInfo>,
    autoconfig_dirs: &[PathBuf],
    device_cfg_path: Option<&Path>,
    base_cfg_path: Option<&Path>,
    base_cfg_raw: Option<&str>,
) -> DeviceInputProfile {
    // 1. Explicit override file
    if let Some(ov_path) = explicit_override {
        if let Ok(raw) = fs::read_to_string(ov_path) {
            let profile = parse_profile_from_cfg(
                &raw,
                &format!("override:{}", ov_path.display()),
                "0",
            );
            if profile.is_playable() {
                return profile;
            }
        }
    }

    // Resolve device-specific cfg either from explicit path or via `#include` in `retroarch.cfg`
    let included_device_cfg = if device_cfg_path.is_none() {
        base_cfg_raw.and_then(|raw| {
            extract_include_paths(raw, base_cfg_path.and_then(Path::parent))
                .into_iter()
                .find(|p| {
                    p.is_file()
                        && p.file_name()
                            .and_then(|n| n.to_str())
                            .map(|n| n.to_ascii_lowercase().contains("device"))
                            .unwrap_or(false)
                })
        })
    } else {
        None
    };
    let effective_device_cfg_path = device_cfg_path.or(included_device_cfg.as_deref());
    let device_cfg_map = effective_device_cfg_path
        .and_then(|p| fs::read_to_string(p).ok().map(|raw| (p, raw)))
        .map(|(p, raw)| (p, parse_cfg_map_with_includes(&raw, p.parent())));

    let base_map = base_cfg_raw
        .map(|raw| parse_cfg_map_with_includes(raw, base_cfg_path.and_then(Path::parent)));
    let preferred_driver = device_cfg_map
        .as_ref()
        .and_then(|(_, m)| non_nul(m.get("input_joypad_driver")))
        .or_else(|| {
            base_map
                .as_ref()
                .and_then(|m| non_nul(m.get("input_joypad_driver")))
        })
        .unwrap_or_else(|| "udev".to_string());
    let base_menu_bind = device_cfg_map
        .as_ref()
        .and_then(|(_, m)| read_menu_bind(m))
        .or_else(|| base_map.as_ref().and_then(read_menu_bind));
    let is_muos_keys = live_joy
        .map(|j| j.name.eq_ignore_ascii_case("muOS-Keys"))
        .unwrap_or(false);

    // 2. Live joystick matched against installed RetroArch autoconfig profiles
    if let Some(joy) = live_joy {
        if let Some(mut matched) = match_autoconfig_profile(autoconfig_dirs, joy, &preferred_driver)
        {
            if matched.menu.is_none() {
                matched.menu = base_menu_bind.clone().or_else(|| {
                    if is_muos_keys && matched.joypad_driver == "udev" {
                        Some(RetroBind::Btn("10".into()))
                    } else {
                        None
                    }
                });
            }
            return matched;
        }
    }

    // 3. MustardOS device-specific input config (`/opt/muos/device/control/retroarch.device.cfg`).
    //    Authoritative for the active handheld's built-in controls even on a fresh install before
    //    `CONFIGURE_RETROARCH` has generated `autoconfig/udev/muOS-Keys.cfg`.
    if let Some((dev_path, ref dev_map)) = device_cfg_map {
        let profile = parse_profile_from_map(
            dev_map,
            &format!("device_cfg:{}", dev_path.display()),
            "0",
        );
        if profile.is_playable() {
            return profile;
        }
    }

    // 4. Stock device retroarch.cfg Player 1 bindings
    //    (skip stale/boilerplate retroarch.cfg binds if autodetect is enabled for `muOS-Keys`)
    let base_autodetect_on = base_map
        .as_ref()
        .and_then(|m| non_nul(m.get("input_autodetect_enable")))
        .map(|v| v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    if let (Some(path), Some(ref map)) = (base_cfg_path, base_map) {
        if !(is_muos_keys && base_autodetect_on) {
            let profile = parse_profile_from_map(
                map,
                &format!("retroarch_cfg:{}", path.display()),
                "0",
            );
            if profile.is_playable() {
                return profile;
            }
        }
    }

    // 5. Built-in MustardOS muOS-Keys (Anbernic H700) fallback
    let mut fallback = DeviceInputProfile::muos_keys_h700();
    if let Some(menu) = base_menu_bind {
        fallback.menu = Some(menu);
    }
    fallback
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_trimui_smart_pro_autoconfig_with_axis_triggers_and_speed_hotkeys() {
        let tmp = tempdir().unwrap();
        let udev_dir = tmp.path().join("autoconfig/udev");
        fs::create_dir_all(&udev_dir).unwrap();

        // Realistic TrimUI Smart Pro udev autoconfig (swapped A/B indices + axis L2/R2 + btn 12 menu)
        let tsp_cfg = r#"
input_driver = "udev"
input_device = "TRIMUI Smart Pro"
input_vendor_id = "1118"
input_product_id = "654"
input_a_btn = "1"
input_b_btn = "0"
input_x_btn = "3"
input_y_btn = "2"
input_l_btn = "4"
input_r_btn = "5"
input_l2_axis = "+2"
input_r2_axis = "+5"
input_select_btn = "6"
input_start_btn = "7"
input_up_btn = "h0up"
input_down_btn = "h0down"
input_left_btn = "h0left"
input_right_btn = "h0right"
input_l_x_plus_axis = "+0"
input_l_x_minus_axis = "-0"
input_l_y_plus_axis = "+1"
input_l_y_minus_axis = "-1"
input_r_x_plus_axis = "+3"
input_r_x_minus_axis = "-3"
input_r_y_plus_axis = "+4"
input_r_y_minus_axis = "-4"
input_menu_toggle_btn = "8"
input_save_state_btn = "9"
"#;
        fs::write(udev_dir.join("TRIMUI Smart Pro.cfg"), tsp_cfg).unwrap();

        let live = LiveJoystickInfo {
            index: 0,
            name: "TRIMUI Smart Pro".to_string(),
            vendor_id: Some(1118),
            product_id: Some(654),
        };

        let profile = resolve_device_input_profile_with(
            None,
            Some(&live),
            &[tmp.path().join("autoconfig")],
            None,
            None,
        );

        assert!(profile.source.contains("TRIMUI Smart Pro.cfg"));
        assert_eq!(profile.a, Some(RetroBind::Btn("1".into())));
        assert_eq!(profile.b, Some(RetroBind::Btn("0".into())));
        assert_eq!(profile.l2, Some(RetroBind::Axis("+2".into())));
        assert_eq!(profile.r2, Some(RetroBind::Axis("+5".into())));
        assert_eq!(profile.menu, Some(RetroBind::Btn("8".into())));

        // Classic 2D system: L2 axis -> rewind_axis, R2 axis -> hold_fast_forward_axis; save_state NEVER emitted
        let cfg_gba = profile.emit_retroarch_cfg(true);
        assert!(cfg_gba.contains("input_player1_a_btn = \"1\""));
        assert!(cfg_gba.contains("input_player1_b_btn = \"0\""));
        assert!(cfg_gba.contains("input_player1_l2_btn = \"nul\""));
        assert!(cfg_gba.contains("input_player1_l2_axis = \"nul\""));
        assert!(cfg_gba.contains("input_rewind_btn = \"nul\""));
        assert!(cfg_gba.contains("input_rewind_axis = \"+2\""));
        assert!(cfg_gba.contains("input_hold_fast_forward_btn = \"nul\""));
        assert!(cfg_gba.contains("input_hold_fast_forward_axis = \"+5\""));
        assert!(cfg_gba.contains("input_exit_emulator_btn = \"8\""));
        assert!(cfg_gba.contains("quit_press_twice = \"true\""));
        assert!(!cfg_gba.contains("input_save_state"));

        // PS1/N64: preserves L2/R2 axes as normal triggers and disables rewind/fast-forward
        let cfg_ps1 = profile.emit_retroarch_cfg(false);
        assert!(cfg_ps1.contains("input_player1_l2_btn = \"nul\""));
        assert!(cfg_ps1.contains("input_player1_l2_axis = \"+2\""));
        assert!(cfg_ps1.contains("input_player1_r2_axis = \"+5\""));
        assert!(cfg_ps1.contains("rewind_enable = \"false\""));
        assert!(cfg_ps1.contains("input_hold_fast_forward_axis = \"nul\""));
    }

    #[test]
    fn test_missing_menu_button_falls_back_to_start_select_quit_combo() {
        let raw = r#"
input_player1_a_btn = "0"
input_player1_b_btn = "1"
input_player1_start_btn = "9"
input_player1_select_btn = "8"
input_player1_up_btn = "h0up"
input_player1_down_btn = "h0down"
input_player1_left_btn = "h0left"
input_player1_right_btn = "h0right"
"#;
        let tmp = tempdir().unwrap();
        let cfg_path = tmp.path().join("retroarch.cfg");
        fs::write(&cfg_path, raw).unwrap();

        let profile = resolve_device_input_profile_with(
            None,
            None,
            &[],
            Some(&cfg_path),
            Some(raw),
        );
        assert!(profile.menu.is_none());
        let emitted = profile.emit_retroarch_cfg(false);
        assert!(emitted.contains("input_exit_emulator_btn = \"nul\""));
        assert!(emitted.contains("input_quit_gamepad_combo = \"4\""));
    }

    #[test]
    fn test_explicit_override_takes_precedence_over_autoconfig_and_fallback() {
        let tmp = tempdir().unwrap();
        let ov_path = tmp.path().join("device-input.cfg");
        fs::write(
            &ov_path,
            r#"
input_player1_a_btn = "5"
input_player1_b_btn = "4"
input_player1_start_btn = "11"
input_player1_up_btn = "13"
input_player1_down_btn = "14"
input_player1_left_btn = "15"
input_player1_right_btn = "16"
input_menu_toggle_btn = "12"
"#,
        )
        .unwrap();

        let profile = resolve_device_input_profile_with(Some(&ov_path), None, &[], None, None);
        assert!(profile.source.starts_with("override:"));
        assert_eq!(profile.a, Some(RetroBind::Btn("5".into())));
        assert_eq!(profile.up, Some(RetroBind::Btn("13".into())));
        assert_eq!(profile.menu, Some(RetroBind::Btn("12".into())));
    }

    #[test]
    fn test_fallback_matches_muos_keys_h700_defaults() {
        let profile = resolve_device_input_profile_with(None, None, &[], None, None);
        assert_eq!(profile, DeviceInputProfile::muos_keys_h700());
        let cfg = profile.emit_retroarch_cfg(true);
        assert!(cfg.contains("input_player1_a_btn = \"0\""));
        assert!(cfg.contains("input_hold_fast_forward_btn = \"7\""));
        assert!(cfg.contains("input_rewind_btn = \"6\""));
        assert!(cfg.contains("input_exit_emulator_btn = \"10\""));
    }

    #[test]
    fn test_rg35xxsp_skips_muos_input_source_and_never_matches_deeplay_vid_1_pid_1() {
        let tmp = tempdir().unwrap();

        // Reproduce exact RG35XXSP /sys/class/input layout from launcher.log:
        //   js0 = "muOS-Input-Source" (vid=0001, pid=0001)
        //   js1 = "muOS-Keys"         (vid=756d, pid=0709)
        let sys_in = tmp.path().join("sys_input");
        fs::create_dir_all(sys_in.join("js0/device/id")).unwrap();
        fs::write(sys_in.join("js0/device/name"), "muOS-Input-Source\n").unwrap();
        fs::write(sys_in.join("js0/device/id/vendor"), "0001\n").unwrap();
        fs::write(sys_in.join("js0/device/id/product"), "0001\n").unwrap();

        fs::create_dir_all(sys_in.join("js1/device/id")).unwrap();
        fs::write(sys_in.join("js1/device/name"), "muOS-Keys\n").unwrap();
        fs::write(sys_in.join("js1/device/id/vendor"), "756d\n").unwrap();
        fs::write(sys_in.join("js1/device/id/product"), "0709\n").unwrap();

        let live = detect_live_joystick_in(&sys_in, Some("muOS-Keys")).unwrap();
        assert_eq!(live.name, "muOS-Keys");
        assert_eq!(live.index, 1);

        // Create Deeplay-keys.cfg (vid=1, pid=1) and an sdl2 profile that must NOT match under udev
        let udev_dir = tmp.path().join("autoconfig/udev");
        let sdl2_dir = tmp.path().join("autoconfig/sdl2");
        fs::create_dir_all(&udev_dir).unwrap();
        fs::create_dir_all(&sdl2_dir).unwrap();

        fs::write(
            udev_dir.join("Deeplay-keys.cfg"),
            r#"
input_driver = "udev"
input_device = "Deeplay-keys"
input_vendor_id = "1"
input_product_id = "1"
input_a_btn = "0"
input_b_btn = "1"
input_select_btn = "6"
input_start_btn = "7"
input_l2_btn = "10"
input_r2_btn = "11"
input_up_btn = "h0up"
input_down_btn = "h0down"
input_left_btn = "h0left"
input_right_btn = "h0right"
"#,
        )
        .unwrap();

        fs::write(
            sdl2_dir.join("muOS-Keys.cfg"),
            r#"
input_driver = "sdl2"
input_device = "muOS-Keys"
input_a_btn = "2"
input_b_btn = "3"
input_start_btn = "11"
input_up_btn = "h0up"
input_down_btn = "h0down"
input_left_btn = "h0left"
input_right_btn = "h0right"
"#,
        )
        .unwrap();

        // Even if a bogus vid=1/pid=1 joystick were passed directly, Deeplay-keys.cfg must NOT match
        let bogus_src = LiveJoystickInfo {
            index: 0,
            name: "muOS-Input-Source".to_string(),
            vendor_id: Some(1),
            product_id: Some(1),
        };
        assert!(match_autoconfig_profile(&[tmp.path().join("autoconfig")], &bogus_src, "udev").is_none());

        // Resolving with live `muOS-Keys` ignores both Deeplay-keys.cfg and sdl2/muOS-Keys.cfg,
        // keeps joypad_index = "0", and produces exact H700 muOS-Keys udev controls
        let profile = resolve_device_input_profile_with(
            None,
            Some(&live),
            &[tmp.path().join("autoconfig")],
            None,
            None,
        );
        assert_eq!(profile.joypad_index, "0");
        assert_eq!(profile.joypad_driver, "udev");
        assert_eq!(profile.select, Some(RetroBind::Btn("8".into())));
        assert_eq!(profile.start, Some(RetroBind::Btn("9".into())));
        assert_eq!(profile.l2, Some(RetroBind::Btn("6".into())));
        assert_eq!(profile.r2, Some(RetroBind::Btn("7".into())));
        assert_eq!(profile.menu, Some(RetroBind::Btn("10".into())));
    }

    #[test]
    fn test_trimui_brick_pro_fresh_install_resolves_device_cfg_via_include_and_direct() {
        let tmp = tempdir().unwrap();
        let dev_cfg = tmp.path().join("retroarch.device.cfg");
        fs::write(
            &dev_cfg,
            r#"
input_driver = "udev"
input_joypad_driver = "udev"
input_enable_hotkey = "nul"
input_enable_hotkey_btn = "10"
input_player1_a_btn = "1"
input_player1_b_btn = "0"
input_player1_x_btn = "2"
input_player1_y_btn = "3"
input_player1_l_btn = "4"
input_player1_r_btn = "5"
input_player1_l2_btn = "6"
input_player1_r2_btn = "7"
input_player1_l3_btn = "11"
input_player1_r3_btn = "12"
input_player1_select_btn = "8"
input_player1_start_btn = "9"
input_player1_up_btn = "h0up"
input_player1_down_btn = "h0down"
input_player1_left_btn = "h0left"
input_player1_right_btn = "h0right"
input_player1_l_x_plus_axis = "+0"
input_player1_l_x_minus_axis = "-0"
input_player1_l_y_plus_axis = "+1"
input_player1_l_y_minus_axis = "-1"
"#,
        )
        .unwrap();

        let base_cfg = tmp.path().join("retroarch.cfg");
        let base_raw = format!(
            "input_autodetect_enable = \"true\"\n#include \"{}\"\n",
            dev_cfg.display()
        );
        fs::write(&base_cfg, &base_raw).unwrap();

        let live = LiveJoystickInfo {
            index: 0,
            name: "muOS-Keys".to_string(),
            vendor_id: Some(0x756d),
            product_id: Some(0x0003),
        };

        // Even with input_autodetect_enable="true" and no generated muOS-Keys.cfg yet,
        // `#include ".../retroarch.device.cfg"` yields Brick Pro's A=1, B=0 controls.
        let via_include = resolve_device_input_profile_with(
            None,
            Some(&live),
            &[],
            Some(&base_cfg),
            Some(&base_raw),
        );
        assert!(via_include.source.starts_with("device_cfg:"));
        assert_eq!(via_include.a, Some(RetroBind::Btn("1".into())));
        assert_eq!(via_include.b, Some(RetroBind::Btn("0".into())));
        assert_eq!(via_include.l3, Some(RetroBind::Btn("11".into())));
        assert_eq!(via_include.r3, Some(RetroBind::Btn("12".into())));
        assert_eq!(via_include.menu, Some(RetroBind::Btn("10".into())));

        // Also works directly via explicit device_cfg_path even if live_joy is None
        let via_direct = resolve_device_input_profile_with_device_cfg(
            None,
            None,
            &[],
            Some(&dev_cfg),
            None,
            None,
        );
        assert_eq!(via_direct.a, Some(RetroBind::Btn("1".into())));
        assert_eq!(via_direct.b, Some(RetroBind::Btn("0".into())));
        assert_eq!(via_direct.menu, Some(RetroBind::Btn("10".into())));
    }

    #[test]
    fn test_trimui_brick_autoconfig_inherits_menu_btn_12_from_device_cfg() {
        let tmp = tempdir().unwrap();
        let dev_cfg = tmp.path().join("retroarch.device.cfg");
        fs::write(
            &dev_cfg,
            r#"
input_driver = "udev"
input_joypad_driver = "udev"
input_enable_hotkey_btn = "12"
input_player1_a_btn = "3"
input_player1_b_btn = "2"
input_player1_x_btn = "4"
input_player1_y_btn = "5"
input_player1_l_btn = "6"
input_player1_r_btn = "7"
input_player1_l2_btn = "8"
input_player1_r2_btn = "9"
input_player1_select_btn = "10"
input_player1_start_btn = "11"
input_player1_up_btn = "h0up"
input_player1_down_btn = "h0down"
input_player1_left_btn = "h0left"
input_player1_right_btn = "h0right"
"#,
        )
        .unwrap();

        let udev_dir = tmp.path().join("autoconfig/udev");
        fs::create_dir_all(&udev_dir).unwrap();
        // Matches the exact format generated by muOS CONFIGURE_RETROARCH (omits hotkey btn)
        fs::write(
            udev_dir.join("muOS-Keys.cfg"),
            r#"
input_driver = "udev"
input_joypad_driver = "udev"
input_device = "muOS-Keys"
input_vendor_id = "30061"
input_product_id = "3"
input_a_btn = "3"
input_b_btn = "2"
input_x_btn = "4"
input_y_btn = "5"
input_l_btn = "6"
input_r_btn = "7"
input_l2_btn = "8"
input_r2_btn = "9"
input_select_btn = "10"
input_start_btn = "11"
input_up_btn = "h0up"
input_down_btn = "h0down"
input_left_btn = "h0left"
input_right_btn = "h0right"
"#,
        )
        .unwrap();

        let live = LiveJoystickInfo {
            index: 2,
            name: "muOS-Keys".to_string(),
            vendor_id: Some(0x756d),
            product_id: Some(0x0003),
        };

        let profile = resolve_device_input_profile_with_device_cfg(
            None,
            Some(&live),
            &[tmp.path().join("autoconfig")],
            Some(&dev_cfg),
            None,
            None,
        );
        assert!(profile.source.starts_with("autoconfig:"));
        assert_eq!(profile.a, Some(RetroBind::Btn("3".into())));
        assert_eq!(profile.b, Some(RetroBind::Btn("2".into())));
        assert_eq!(profile.select, Some(RetroBind::Btn("10".into())));
        assert_eq!(profile.menu, Some(RetroBind::Btn("12".into())));
    }

    #[test]
    fn test_detect_live_joystick_falls_back_to_evdev_event_nodes() {
        let tmp = tempdir().unwrap();
        let sys_in = tmp.path().join("sys_input");

        // No js* nodes exist; only event0 (power key), event1 (muOS-Input-Source), event2 (muOS-Keys)
        fs::create_dir_all(sys_in.join("event0/device/id")).unwrap();
        fs::write(sys_in.join("event0/device/name"), "axp2202-pek\n").unwrap();

        fs::create_dir_all(sys_in.join("event1/device/id")).unwrap();
        fs::write(sys_in.join("event1/device/name"), "muOS-Input-Source\n").unwrap();
        fs::write(sys_in.join("event1/device/id/vendor"), "0001\n").unwrap();
        fs::write(sys_in.join("event1/device/id/product"), "0001\n").unwrap();

        fs::create_dir_all(sys_in.join("event2/device/id")).unwrap();
        fs::write(sys_in.join("event2/device/name"), "muOS-Keys\n").unwrap();
        fs::write(sys_in.join("event2/device/id/vendor"), "756d\n").unwrap();
        fs::write(sys_in.join("event2/device/id/product"), "0003\n").unwrap();

        let live = detect_live_joystick_in(&sys_in, Some("muOS-Keys")).unwrap();
        assert_eq!(live.name, "muOS-Keys");
        assert_eq!(live.index, 2);
        assert_eq!(live.vendor_id, Some(0x756d));
        assert_eq!(live.product_id, Some(0x0003));
    }
}
