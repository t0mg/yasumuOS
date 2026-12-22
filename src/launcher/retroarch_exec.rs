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

const MUOS_RETROARCH_LAUNCH_WRAPPER: &str = r#"[ -f /opt/muos/script/var/func.sh ] && . /opt/muos/script/var/func.sh
[ -f /opt/muos/script/var/retro.sh ] && . /opt/muos/script/var/retro.sh
[ -z "${HOME:-}" ] && HOME=/root && export HOME
mkdir -p "$HOME/.config" 2>/dev/null || true
if command -v SETUP_SDL_ENVIRONMENT >/dev/null 2>&1; then
    SETUP_SDL_ENVIRONMENT skip_blitter >/dev/null || true
fi
if command -v CONFIGURE_RETROARCH >/dev/null 2>&1; then
    CONFIGURE_RETROARCH >/dev/null || true
fi
exec "$@"
"#;

fn has_muos_retroarch_env_scripts() -> bool {
    let custom_bin = std::env::var("QUOS_RETROARCH_BIN")
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    if custom_bin {
        return false;
    }
    Path::new("/opt/muos/script/var/retro.sh").is_file()
        || Path::new("/opt/muos/script/var/func.sh").is_file()
}

fn build_retroarch_args(
    override_cfg: &str,
    lang_cfg_path: &str,
    core_path: &Path,
    rom_path: &str,
) -> Vec<String> {
    let mut args = vec!["-f".to_string()];
    if Path::new(override_cfg).is_file() {
        args.push("--appendconfig".to_string());
        args.push(format!("{}|{}", override_cfg, lang_cfg_path));
    } else {
        args.push("--appendconfig".to_string());
        args.push(lang_cfg_path.to_string());
    }
    args.push("-L".to_string());
    args.push(core_path.to_string_lossy().into_owned());
    args.push(rom_path.to_string());
    args
}

fn build_retroarch_command(
    retroarch_bin: &str,
    ra_args: &[String],
    use_muos_env: bool,
) -> Command {
    if use_muos_env {
        // Run muOS's `SETUP_SDL_ENVIRONMENT skip_blitter` + `CONFIGURE_RETROARCH` (matching
        // `script/launch/lr-general.sh`) before `exec`ing RetroArch so the child keeps the exact
        // same PID for playtime tracking and clean exit signaling.
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c")
            .arg(MUOS_RETROARCH_LAUNCH_WRAPPER)
            .arg("yasumu-retroarch")
            .arg(retroarch_bin)
            .args(ra_args);
        cmd
    } else {
        let mut cmd = Command::new(retroarch_bin);
        cmd.args(ra_args);
        cmd
    }
}

fn build_dynamic_retroarch_cfg(
    system_badge: &str,
    lang: Language,
    font_path: Option<&Path>,
    screen_width: u32,
    screen_height: u32,
    input_profile: &DeviceInputProfile,
    daemon_handles_menu_exit: bool,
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

    // Explicitly enforce fullscreen + native panel resolution + Core Provided aspect ratio
    // (`aspect_ratio_index = "22"` = ASPECT_RATIO_CORE) so high-DPI & widescreen panels
    // (e.g. 1280x720 TrimUI Smart Pro, 1024x768 Brick) fill the display properly while
    // pillar-boxing 4:3/3:2/10:9 classics instead of stretching them to 16:9.
    dynamic_cfg.push_str(&format!(
        "video_fullscreen = \"true\"\n\
         video_fullscreen_x = \"{w}\"\n\
         video_fullscreen_y = \"{h}\"\n\
         video_window_auto_width_max = \"{w}\"\n\
         video_window_auto_height_max = \"{h}\"\n\
         aspect_ratio_index = \"22\"\n",
        w = screen_width,
        h = screen_height
    ));

    // Prefer muOS's unified /run/muos/storage/save/{state,file} symlinks and match stock muOS's
    // per-core save sorting (`<save_dir>/<Core Name>/<ROM>.*`) so save states & SRAM files are
    // seamlessly shared between yasumuOS and stock muOS RetroArch.
    if Path::new("/run/muos/storage/save/state").is_dir() {
        dynamic_cfg.push_str("savestate_directory = \"/run/muos/storage/save/state\"\n");
    }
    if Path::new("/run/muos/storage/save/file").is_dir() {
        dynamic_cfg.push_str("savefile_directory = \"/run/muos/storage/save/file\"\n");
    }
    dynamic_cfg.push_str(
        "sort_savestates_enable = \"true\"\n\
         sort_savefiles_enable = \"true\"\n\
         sort_savestates_by_content_enable = \"false\"\n\
         sort_savefiles_by_content_enable = \"false\"\n\
         savestates_in_content_dir = \"false\"\n\
         savefiles_in_content_dir = \"false\"\n",
    );

    dynamic_cfg.push_str(&input_profile.emit_retroarch_cfg_with_menu_mode(
        supports_trigger_speed_hotkeys(system_badge),
        daemon_handles_menu_exit,
    ));
    dynamic_cfg
}

pub(super) fn execute_retroarch_game(
    socket_path: &Path,
    game: &DiscoveredGame,
    lang: Language,
    screen_width: u32,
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
            "[yasumu-launcher] live joystick: idx={} name={:?} vid={:?} pid={:?}",
            joy.index, joy.name, joy.vendor_id, joy.product_id
        );
    }
    let daemon_handles_menu_exit =
        input_profile.menu.is_some() && crate::daemon::evdev_menu_button_available();
    eprintln!(
        "[yasumu-launcher] RetroArch input profile: source={} driver={}/{} menu={:?} daemon_menu={} l2={:?} r2={:?}",
        input_profile.source,
        input_profile.input_driver,
        input_profile.joypad_driver,
        input_profile.menu,
        daemon_handles_menu_exit,
        input_profile.l2,
        input_profile.r2
    );

    // Write dynamic RetroArch user_language + OSD font + native fullscreen + resolved device controls
    let lang_cfg_path = "/tmp/yasumu-lang.cfg";
    let font_path = cached_retroarch_ttf_font();
    if let Some(fp) = font_path {
        eprintln!("[yasumu-launcher] RetroArch OSD font: {}", fp.display());
    }
    let dynamic_cfg = build_dynamic_retroarch_cfg(
        &game.system_badge,
        lang,
        font_path,
        screen_width,
        screen_height,
        &input_profile,
        daemon_handles_menu_exit,
    );
    let _ = fs::write(lang_cfg_path, dynamic_cfg);

    let ra_args = build_retroarch_args(&override_cfg, lang_cfg_path, &core_path, &game.rom_path);
    let use_muos_env = has_muos_retroarch_env_scripts();
    let mut cmd = build_retroarch_command(&retroarch_bin, &ra_args, use_muos_env);

    eprintln!(
        "[yasumu-launcher] spawning RetroArch: bin={} muos_env={} screen={}x{} core={} (exists={}) rom={}",
        retroarch_bin,
        use_muos_env,
        screen_width,
        screen_height,
        core_path.display(),
        core_path.is_file(),
        game.rom_path
    );

    match cmd.spawn() {
        Ok(mut child) => {
            let pid = child.id();
            let _ = send_ipc_request(socket_path, &IpcRequest::NotifyGamePid { pid: Some(pid) });
            let exit_t = std::time::Instant::now();
            match child.wait() {
                Ok(status) => eprintln!(
                    "[yasumu-launcher] RetroArch exited with {} (ran {}ms)",
                    status,
                    exit_t.elapsed().as_millis()
                ),
                Err(e) => eprintln!("[yasumu-launcher] RetroArch wait error: {}", e),
            }
            let notify_t = std::time::Instant::now();
            let resp = match send_ipc_request(socket_path, &IpcRequest::NotifyGamePid { pid: None })
            {
                Ok(IpcResponse::Ok { status }) | Ok(IpcResponse::Status { status }) => Some(status),
                _ => None,
            };
            eprintln!(
                "[yasumu-launcher] post-exit NotifyGamePid took {}ms",
                notify_t.elapsed().as_millis()
            );
            resp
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
            let cfg = build_dynamic_retroarch_cfg(sys, Language::En, None, 640, 480, &profile, false);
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
            let cfg = build_dynamic_retroarch_cfg(sys, Language::En, None, 640, 480, &profile, false);
            assert!(cfg.contains("input_hold_fast_forward_btn = \"nul\""), "{}", sys);
            assert!(cfg.contains("input_rewind_btn = \"nul\""), "{}", sys);
            assert!(cfg.contains("input_player1_l2_btn = \"6\""), "{}", sys);
            assert!(cfg.contains("input_player1_r2_btn = \"7\""), "{}", sys);
            assert!(cfg.contains("rewind_enable = \"false\""), "{}", sys);
        }
    }

    #[test]
    fn test_dynamic_retroarch_cfg_scales_osd_font_and_fullscreen_with_resolution() {
        let profile = DeviceInputProfile::muos_keys_h700();
        let cfg_480 =
            build_dynamic_retroarch_cfg("GBA", Language::En, None, 640, 480, &profile, false);
        assert!(cfg_480.contains("video_font_size = \"30.000000\""));
        assert!(cfg_480.contains("video_fullscreen = \"true\""));
        assert!(cfg_480.contains("video_fullscreen_x = \"640\""));
        assert!(cfg_480.contains("video_fullscreen_y = \"480\""));

        let cfg_720 =
            build_dynamic_retroarch_cfg("GBA", Language::En, None, 1280, 720, &profile, true);
        assert!(cfg_720.contains("video_font_size = \"45.000000\""));
        assert!(cfg_720.contains("video_fullscreen_x = \"1280\""));
        assert!(cfg_720.contains("video_fullscreen_y = \"720\""));
        assert!(cfg_720.contains("aspect_ratio_index = \"22\""));
        assert!(!cfg_720.contains("custom_viewport_width"));
        assert!(cfg_720.contains("input_exit_emulator_btn = \"nul\""));
        assert!(cfg_720.contains("quit_press_twice = \"false\""));
        // Verify zero duplicate keys so RetroArch's first-match-wins parser never sees old values
        assert_eq!(cfg_720.matches("input_exit_emulator_btn =").count(), 1);
        assert_eq!(cfg_720.matches("quit_press_twice =").count(), 1);

        let cfg_768 =
            build_dynamic_retroarch_cfg("SNES", Language::En, None, 1024, 768, &profile, false);
        assert!(cfg_768.contains("video_font_size = \"48.000000\""));
        assert!(cfg_768.contains("video_fullscreen = \"true\""));
        assert!(cfg_768.contains("video_fullscreen_x = \"1024\""));
        assert!(cfg_768.contains("video_fullscreen_y = \"768\""));
        assert!(cfg_768.contains("aspect_ratio_index = \"22\""));
        assert!(cfg_768.contains("sort_savestates_enable = \"true\""));
        assert!(cfg_768.contains("sort_savefiles_enable = \"true\""));

        let cfg_480_snes =
            build_dynamic_retroarch_cfg("SNES", Language::Fr, None, 640, 480, &profile, false);
        assert!(cfg_480_snes.contains("video_font_size = \"30.000000\""));

        let cfg_1080 =
            build_dynamic_retroarch_cfg("GBA", Language::En, None, 1920, 1080, &profile, false);
        assert!(cfg_1080.contains("video_font_size = \"67.500000\""));
    }

    #[test]
    fn test_retroarch_args_include_fullscreen_flag_and_muos_wrapper_preserves_argv() {
        let args = build_retroarch_args(
            "/nonexistent/override.cfg",
            "/tmp/yasumu-lang.cfg",
            Path::new("/opt/muos/share/core/snes9x_libretro.so"),
            "/mnt/mmc/ROMS/SNES/Super Mario World (USA) [!].sfc",
        );
        assert_eq!(args[0], "-f");
        assert_eq!(args[1], "--appendconfig");
        assert_eq!(args[2], "/tmp/yasumu-lang.cfg");
        assert_eq!(args[3], "-L");
        assert_eq!(args[4], "/opt/muos/share/core/snes9x_libretro.so");
        assert_eq!(args[5], "/mnt/mmc/ROMS/SNES/Super Mario World (USA) [!].sfc");

        // Verify the `/bin/sh -c` wrapper preserves exact argv verbatim via `exec "$@"`
        let mut cmd = build_retroarch_command("/bin/echo", &args, true);
        let out = cmd.output().expect("run wrapper with /bin/echo");
        assert!(out.status.success());
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("-f --appendconfig /tmp/yasumu-lang.cfg -L /opt/muos/share/core/snes9x_libretro.so /mnt/mmc/ROMS/SNES/Super Mario World (USA) [!].sfc"));
    }
}
