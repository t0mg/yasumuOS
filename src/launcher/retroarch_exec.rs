use super::input_profile::{
    detect_live_joystick, resolve_device_input_profile, DeviceInputProfile,
};
use crate::i18n::Language;
use crate::ipc::{send_ipc_request, DaemonStatus, IpcRequest, IpcResponse};
use crate::roms::DiscoveredGame;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

fn find_retroarch_binary() -> String {
    if let Ok(env_bin) = std::env::var("QUOS_RETROARCH_BIN") {
        if !env_bin.trim().is_empty() {
            return env_bin;
        }
    }
    let candidates = [
        "/usr/bin/retroarch",
        "/opt/muos/share/emulator/retroarch/retroarch",
        "/opt/muos/bin/retroarch",
    ];
    for c in candidates {
        if Path::new(c).is_file() {
            return c.to_string();
        }
    }
    "retroarch".to_string()
}

fn find_libretro_core(core_so: &str) -> PathBuf {
    if Path::new(core_so).is_file() {
        return PathBuf::from(core_so);
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(env_dir) = std::env::var("QUOS_CORES_DIR") {
        if !env_dir.trim().is_empty() {
            dirs.push(PathBuf::from(env_dir));
        }
    }
    dirs.extend([
        PathBuf::from("/opt/muos/share/core"),
        PathBuf::from("/run/muos/storage/core"),
        PathBuf::from("/mnt/mmc/MUOS/core"),
        PathBuf::from("/mnt/union/MUOS/core"),
        PathBuf::from("/usr/lib/libretro"),
    ]);

    for dir in &dirs {
        let direct = dir.join(core_so);
        if direct.is_file() {
            return direct;
        }
    }
    PathBuf::from("/opt/muos/share/core").join(core_so)
}

fn find_retroarch_ttf_font() -> Option<PathBuf> {
    let direct = [
        "/opt/muos/share/emulator/retroarch/assets/ozone/bold.ttf",
        "/opt/muos/share/emulator/retroarch/assets/ozone/regular.ttf",
        "/opt/muos/share/emulator/retroarch/assets/xmb/monochrome/font.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/DejaVuSans-Bold.ttf",
    ];
    for p in direct {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    for root in [
        "/opt/muos/share/emulator/retroarch/assets",
        "/usr/share/fonts",
        "/opt/muos/share/theme",
    ] {
        if !Path::new(root).is_dir() {
            continue;
        }
        for entry in walkdir::WalkDir::new(root)
            .max_depth(4)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            if entry.path().is_file() {
                if let Some(ext) = entry.path().extension().and_then(|e| e.to_str()) {
                    if ext.eq_ignore_ascii_case("ttf") || ext.eq_ignore_ascii_case("otf") {
                        return Some(entry.path().to_path_buf());
                    }
                }
            }
        }
    }
    None
}

fn cached_retroarch_ttf_font() -> Option<&'static Path> {
    static FONT_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    FONT_PATH.get_or_init(find_retroarch_ttf_font).as_deref()
}

/// Returns true for classic consoles that do not use L2/R2 shoulder triggers in gameplay,
/// allowing R2 (hold) for Fast Forward and L2 (hold) for Rewind without conflicting with games.
fn supports_trigger_speed_hotkeys(system_badge: &str) -> bool {
    matches!(
        system_badge,
        "GB" | "GBC" | "GBA" | "NES" | "SNES" | "MD" | "SEGA" | "PCE" | "PICO8"
    )
}

fn build_dynamic_retroarch_cfg(
    system_badge: &str,
    lang: Language,
    font_path: Option<&Path>,
    screen_height: u32,
    input_profile: &DeviceInputProfile,
) -> String {
    // 27px on narrower 10:9 GB/GBC viewports, 30px on full-width systems (GBA, SNES, NES, MD, PS1, etc.)
    // so localized RetroArch OSD messages (e.g. French "Appuyez à nouveau pour quitter") fit comfortably.
    let base_font_size: f32 = match system_badge {
        "GB" | "GBC" => 27.0,
        _ => 30.0,
    };
    let scale = (screen_height as f32 / 480.0).clamp(0.75, 3.0);
    let osd_font_size = format!("{:.6}", base_font_size * scale);
    let mut dynamic_cfg = format!(
        "user_language = \"{}\"\nvideo_font_size = \"{}\"\n",
        lang.retroarch_user_language_id(),
        osd_font_size
    );
    if let Some(font_path) = font_path {
        dynamic_cfg.push_str(&format!("video_font_path = \"{}\"\n", font_path.display()));
    }

    // Prefer muOS's unified /run/muos/storage/save/{state,file} symlinks when available
    // (supports SD2 / union storage across all muOS devices)
    if Path::new("/run/muos/storage/save/state").is_dir() {
        dynamic_cfg.push_str("savestate_directory = \"/run/muos/storage/save/state\"\n");
    }
    if Path::new("/run/muos/storage/save/file").is_dir() {
        dynamic_cfg.push_str("savefile_directory = \"/run/muos/storage/save/file\"\n");
    }

    dynamic_cfg.push_str(&input_profile.emit_retroarch_cfg(supports_trigger_speed_hotkeys(
        system_badge,
    )));
    dynamic_cfg
}

pub(super) fn execute_retroarch_game(
    socket_path: &Path,
    game: &DiscoveredGame,
    lang: Language,
    screen_height: u32,
) -> Option<DaemonStatus> {
    let retroarch_bin = find_retroarch_binary();
    let core_path = find_libretro_core(&game.core_so);
    let override_cfg = std::env::var("YASUMU_RETROARCH_CFG")
        .or_else(|_| std::env::var("QUOS_RETROARCH_CFG"))
        .unwrap_or_else(|_| "/opt/yasumu/retroarch-override.cfg".to_string());

    let input_profile = resolve_device_input_profile();
    if let Some(joy) = detect_live_joystick() {
        eprintln!(
            "[yasumu-launcher] live joystick: js{} name={:?} vid={:?} pid={:?}",
            joy.index, joy.name, joy.vendor_id, joy.product_id
        );
    }
    eprintln!(
        "[yasumu-launcher] RetroArch input profile: source={} driver={}/{} menu={:?} l2={:?} r2={:?}",
        input_profile.source,
        input_profile.input_driver,
        input_profile.joypad_driver,
        input_profile.menu,
        input_profile.l2,
        input_profile.r2
    );

    // Write dynamic RetroArch user_language + OSD font + resolved device controls & L2/R2 speed hotkeys
    let lang_cfg_path = "/tmp/yasumu-lang.cfg";
    let font_path = cached_retroarch_ttf_font();
    if let Some(fp) = font_path {
        eprintln!("[yasumu-launcher] RetroArch OSD font: {}", fp.display());
    }
    let dynamic_cfg = build_dynamic_retroarch_cfg(
        &game.system_badge,
        lang,
        font_path,
        screen_height,
        &input_profile,
    );
    let _ = fs::write(lang_cfg_path, dynamic_cfg);

    let mut cmd = Command::new(&retroarch_bin);
    if Path::new(&override_cfg).is_file() {
        cmd.arg("--appendconfig")
            .arg(format!("{}|{}", override_cfg, lang_cfg_path));
    } else {
        cmd.arg("--appendconfig").arg(lang_cfg_path);
    }
    cmd.arg("-L").arg(&core_path).arg(&game.rom_path);

    eprintln!(
        "[yasumu-launcher] spawning RetroArch: bin={} core={} (exists={}) rom={}",
        retroarch_bin,
        core_path.display(),
        core_path.is_file(),
        game.rom_path
    );

    match cmd.spawn() {
        Ok(mut child) => {
            let pid = child.id();
            let _ = send_ipc_request(socket_path, &IpcRequest::NotifyGamePid { pid: Some(pid) });
            match child.wait() {
                Ok(status) => eprintln!("[yasumu-launcher] RetroArch exited with {}", status),
                Err(e) => eprintln!("[yasumu-launcher] RetroArch wait error: {}", e),
            }
            match send_ipc_request(socket_path, &IpcRequest::NotifyGamePid { pid: None }) {
                Ok(IpcResponse::Ok { status }) | Ok(IpcResponse::Status { status }) => Some(status),
                _ => None,
            }
        }
        Err(e) => {
            eprintln!(
                "[yasumu-launcher] failed to spawn RetroArch ({}): {}",
                retroarch_bin, e
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dynamic_retroarch_cfg_enables_l2_r2_speed_hotkeys_for_classic_systems() {
        let profile = DeviceInputProfile::muos_keys_h700();
        for sys in ["GB", "GBC", "GBA", "NES", "SNES", "MD", "SEGA", "PCE", "PICO8"] {
            let cfg = build_dynamic_retroarch_cfg(sys, Language::En, None, 480, &profile);
            assert!(cfg.contains("input_hold_fast_forward_btn = \"7\""), "{}", sys);
            assert!(cfg.contains("input_rewind_btn = \"6\""), "{}", sys);
            assert!(cfg.contains("rewind_enable = \"true\""), "{}", sys);
            assert!(cfg.contains("input_player1_l2_btn = \"nul\""), "{}", sys);
            assert!(cfg.contains("input_player1_r2_btn = \"nul\""), "{}", sys);
        }
    }

    #[test]
    fn test_dynamic_retroarch_cfg_preserves_l2_r2_for_ps1_n64_nds() {
        let profile = DeviceInputProfile::muos_keys_h700();
        for sys in ["PS1", "N64", "NDS", "RETRO"] {
            let cfg = build_dynamic_retroarch_cfg(sys, Language::En, None, 480, &profile);
            assert!(cfg.contains("input_hold_fast_forward_btn = \"nul\""), "{}", sys);
            assert!(cfg.contains("input_rewind_btn = \"nul\""), "{}", sys);
            assert!(cfg.contains("input_player1_l2_btn = \"6\""), "{}", sys);
            assert!(cfg.contains("input_player1_r2_btn = \"7\""), "{}", sys);
            assert!(cfg.contains("rewind_enable = \"false\""), "{}", sys);
        }
    }

    #[test]
    fn test_dynamic_retroarch_cfg_scales_osd_font_with_resolution() {
        let profile = DeviceInputProfile::muos_keys_h700();
        let cfg_480 = build_dynamic_retroarch_cfg("GBA", Language::En, None, 480, &profile);
        assert!(cfg_480.contains("video_font_size = \"30.000000\""));

        let cfg_720 = build_dynamic_retroarch_cfg("GBA", Language::En, None, 720, &profile);
        assert!(cfg_720.contains("video_font_size = \"45.000000\""));

        let cfg_768 = build_dynamic_retroarch_cfg("SNES", Language::En, None, 768, &profile);
        assert!(cfg_768.contains("video_font_size = \"48.000000\""));

        let cfg_480_snes = build_dynamic_retroarch_cfg("SNES", Language::Fr, None, 480, &profile);
        assert!(cfg_480_snes.contains("video_font_size = \"30.000000\""));

        let cfg_1080 = build_dynamic_retroarch_cfg("GBA", Language::En, None, 1080, &profile);
        assert!(cfg_1080.contains("video_font_size = \"67.500000\""));
    }
}
