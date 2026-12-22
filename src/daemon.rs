use crate::ipc::{read_battery_status, DaemonStatus, IpcRequest, IpcResponse};
use crate::portal::{PortalHandle, SharedCtx, SharedDaemonContext};
use crate::retroarch::{
    play_warning_chime_async, ChimeKind, RetroArchController, RetroArchProcessState,
};
use crate::roms::scan_roms;
use crate::state::{LockStatus, StateStore};
use crate::time_provider::TimeProvider;
use anyhow::{Context, Result};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::SocketAddr;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};

const EV_KEY: u16 = 0x01;
const KEY_MENU: u16 = 139;
const KEY_HOMEPAGE: u16 = 172;
const BTN_MODE: u16 = 316;

#[repr(C)]
#[derive(Copy, Clone, Default)]
struct LinuxInputEvent {
    tv_sec: libc::c_long,
    tv_usec: libc::c_long,
    type_: u16,
    code: u16,
    value: i32,
}

fn parse_evdev_menu_press(bytes: &[u8]) -> bool {
    let ev_size = std::mem::size_of::<LinuxInputEvent>();
    if ev_size == 0 || bytes.len() < ev_size {
        return false;
    }
    for chunk in bytes.chunks_exact(ev_size) {
        let ev = unsafe { std::ptr::read_unaligned(chunk.as_ptr() as *const LinuxInputEvent) };
        if ev.type_ == EV_KEY
            && ev.value == 1
            && matches!(ev.code, BTN_MODE | KEY_MENU | KEY_HOMEPAGE)
        {
            return true;
        }
    }
    false
}

fn is_candidate_gamepad_evdev(name: &str, preferred_sdl_name: Option<&str>) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    if lower.contains("muos-input-source")
        || lower.contains("axp2202")
        || lower.contains("power")
        || lower.contains("lid")
        || lower.contains("headset")
        || lower.contains("hdmi")
        || lower.contains("sunxi-ir")
    {
        return false;
    }
    if let Some(pref) = preferred_sdl_name {
        if lower == pref.trim().to_ascii_lowercase() {
            return true;
        }
    }
    lower.contains("muos-keys")
        || lower.contains("trimui")
        || lower.contains("gamepad")
        || lower.contains("controller")
        || lower.contains("joystick")
        || lower.contains("keys")
}

fn parse_sysfs_key_cap_has_code(cap_hex: &str, code: u16) -> bool {
    let words: Vec<&str> = cap_hex.split_whitespace().collect();
    let word_bits = usize::BITS as usize;
    let word_idx = (code as usize) / word_bits;
    let bit_idx = (code as usize) % word_bits;
    if word_idx >= words.len() {
        return false;
    }
    let hex_word = words[words.len() - 1 - word_idx];
    usize::from_str_radix(hex_word, 16)
        .map(|w| (w & (1usize << bit_idx)) != 0)
        .unwrap_or(false)
}

fn candidate_gamepad_evdev_paths() -> Vec<(String, PathBuf)> {
    let preferred_sdl_name = fs::read_to_string("/opt/muos/device/config/sdl/name")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let mut matched: Vec<(bool, String, PathBuf)> = Vec::new();
    let Ok(entries) = fs::read_dir("/sys/class/input") else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let fname = entry.file_name().to_string_lossy().into_owned();
        if !fname.starts_with("event") {
            continue;
        }
        let name_path = entry.path().join("device/name");
        let Ok(raw_name) = fs::read_to_string(&name_path) else {
            continue;
        };
        let name = raw_name.trim().to_string();
        if !is_candidate_gamepad_evdev(&name, preferred_sdl_name.as_deref()) {
            continue;
        }
        let cap_path = entry.path().join("device/capabilities/key");
        let has_menu_cap = fs::read_to_string(&cap_path)
            .map(|cap| {
                parse_sysfs_key_cap_has_code(&cap, BTN_MODE)
                    || parse_sysfs_key_cap_has_code(&cap, KEY_MENU)
                    || parse_sysfs_key_cap_has_code(&cap, KEY_HOMEPAGE)
            })
            .unwrap_or(false);
        if !has_menu_cap {
            continue;
        }
        let is_exact_pref = preferred_sdl_name
            .as_deref()
            .map(|p| p.eq_ignore_ascii_case(&name))
            .unwrap_or(false)
            || name.eq_ignore_ascii_case("muOS-Keys");
        matched.push((is_exact_pref, name, PathBuf::from("/dev/input").join(fname)));
    }

    // If an exact preferred gamepad (e.g. muOS-Keys) exists, only watch that node
    if matched.iter().any(|(exact, _, _)| *exact) {
        matched.retain(|(exact, _, _)| *exact);
    }

    matched
        .into_iter()
        .map(|(_, name, path)| (name, path))
        .collect()
}

/// Returns true when a readable gamepad `/dev/input/event*` node advertises `BTN_MODE` / `KEY_MENU`
/// / `KEY_HOMEPAGE`, allowing the daemon to handle double-tap MENU cleanly (showing remaining time
/// immediately on tap #1 and sending UDP `QUIT` on tap #2) without RetroArch's built-in message
/// blocking our `SHOW_MSG` in the queue.
pub fn evdev_menu_button_available() -> bool {
    for (_, dev_path) in candidate_gamepad_evdev_paths() {
        if fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&dev_path)
            .is_ok()
        {
            return true;
        }
    }
    false
}

fn open_active_gamepad_evdevs() -> Vec<(String, PathBuf, fs::File)> {
    let mut files = Vec::new();
    for (name, dev_path) in candidate_gamepad_evdev_paths() {
        if let Ok(f) = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&dev_path)
        {
            files.push((name, dev_path, f));
        }
    }
    files
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum MenuTapAction {
    Ignore,
    ShowOsd,
    QuitGame,
}

#[derive(Debug, Default)]
struct DoubleTapMenuState {
    armed_at: Option<Instant>,
}

impl DoubleTapMenuState {
    const DEBOUNCE: Duration = Duration::from_millis(120);
    const WINDOW: Duration = Duration::from_millis(2500);

    fn reset(&mut self) {
        self.armed_at = None;
    }

    fn on_press(&mut self, now: Instant) -> MenuTapAction {
        if let Some(first) = self.armed_at {
            let elapsed = now.saturating_duration_since(first);
            if elapsed < Self::DEBOUNCE {
                return MenuTapAction::Ignore;
            }
            if elapsed <= Self::WINDOW {
                self.armed_at = None;
                return MenuTapAction::QuitGame;
            }
        }
        self.armed_at = Some(now);
        MenuTapAction::ShowOsd
    }
}

pub struct DaemonConfig {
    pub data_dir: PathBuf,
    pub socket_path: PathBuf,
    pub rom_roots: Vec<PathBuf>,
    pub catalogue_roots: Vec<PathBuf>,
    pub retroarch_udp: SocketAddr,
    pub portal_bind: SocketAddr,
    pub dev_mode: bool,
    pub scan_proc_for_retroarch: bool,
    pub start_portal_on_boot: bool,
}

/// Maximum `CLOCK_MONOTONIC` jump accepted as active gameplay on a single 2-second watchdog tick
/// in production. On Allwinner H700 (e.g. RG35XXSP, Linux 4.9) muOS `freeze` (`s2idle`) suspend
/// freezes userspace tasks while `CLOCK_MONOTONIC` keeps advancing, producing a huge single-tick
/// delta upon wake; any jump above this threshold is treated as a suspend/resume gap (0s charged).
const MAX_ACTIVE_TICK_DELTA_SECS: u64 = 6;

pub(crate) fn parse_fb_blank_is_blanked(raw: &str) -> bool {
    raw.trim()
        .parse::<i32>()
        .map(|v| v != 0)
        .unwrap_or(false)
}

/// Detects whether muOS has blanked the display for sleep (`suspend.sh` `DISPLAY_OFF` / `bright.sh`).
fn is_muos_display_blanked() -> bool {
    if Path::new("/tmp/mux_blank").exists() {
        return true;
    }
    if let Ok(raw) = fs::read_to_string("/tmp/fb_blank") {
        if parse_fb_blank_is_blanked(&raw) {
            return true;
        }
    }
    if let Ok(raw) = fs::read_to_string("/sys/class/graphics/fb0/blank") {
        if parse_fb_blank_is_blanked(&raw) {
            return true;
        }
    }
    false
}

/// Computes how many monotonic seconds should be charged as active gameplay on a watchdog tick.
/// Returns `0` when RetroArch is not active (`NotRunning` or `SIGSTOP`-`Suspended`), when the
/// handheld display is blanked for sleep, or when a single real-clock tick jumped across a
/// kernel `freeze`/`s2idle` suspend interval.
pub(crate) fn compute_active_play_delta(
    delta_mono: u64,
    proc_state: RetroArchProcessState,
    display_blanked: bool,
    max_active_tick_delta: Option<u64>,
) -> u64 {
    if proc_state != RetroArchProcessState::Active || display_blanked || delta_mono == 0 {
        return 0;
    }
    if let Some(max_delta) = max_active_tick_delta {
        if delta_mono > max_delta {
            return 0;
        }
    }
    delta_mono
}

pub struct DaemonRuntime {
    pub ctx: SharedCtx,
    pub retroarch: RetroArchController,
    pub portal: Arc<Mutex<Option<PortalHandle>>>,
    pub portal_bind: SocketAddr,
    pub dev_mode: bool,
    pub last_tick_monotonic: Arc<Mutex<u64>>,
    pub last_flush_monotonic: Arc<Mutex<u64>>,
    pub was_retroarch_running: Arc<Mutex<bool>>,
    pub was_sleeping: Arc<Mutex<bool>>,
    pub active_game_id: Arc<Mutex<Option<String>>>,
}

impl DaemonRuntime {
    pub fn new(cfg: &DaemonConfig, time: TimeProvider) -> Result<Self> {
        let now_epoch = time.wall_clock_secs();
        let store = StateStore::load_or_init(&cfg.data_dir, &cfg.rom_roots, now_epoch)?;
        let mono_now = time.monotonic_secs();

        let portal_url = if cfg.dev_mode {
            format!("http://{}", cfg.portal_bind)
        } else {
            "http://192.168.4.1".to_string()
        };

        let ctx = Arc::new(Mutex::new(SharedDaemonContext {
            store,
            time,
            rom_roots: cfg.rom_roots.clone(),
            catalogue_roots: cfg.catalogue_roots.clone(),
            dev_mode: cfg.dev_mode,
            portal_mode: "ap".to_string(),
            portal_url,
            last_portal_activity_monotonic: mono_now,
            exit_to_muos_requested: false,
            update: crate::updater::UpdateRuntimeState::default(),
        }));

        let retroarch = RetroArchController::new(cfg.retroarch_udp, cfg.scan_proc_for_retroarch);

        Ok(Self {
            ctx,
            retroarch,
            portal: Arc::new(Mutex::new(None)),
            portal_bind: cfg.portal_bind,
            dev_mode: cfg.dev_mode,
            last_tick_monotonic: Arc::new(Mutex::new(mono_now)),
            last_flush_monotonic: Arc::new(Mutex::new(mono_now)),
            was_retroarch_running: Arc::new(Mutex::new(false)),
            was_sleeping: Arc::new(Mutex::new(false)),
            active_game_id: Arc::new(Mutex::new(None)),
        })
    }

    /// Runs a single watchdog tick:
    /// - Measures monotonic elapsed seconds if RetroArch is actively playing (pausing during sleep)
    /// - Evaluates quota & bedtime
    /// - Sends 5m / 1m UDP `SHOW_MSG` warnings or `QUIT` when time is up
    /// - Flushes `usage.json` every 60s, on sleep entry, or on game exit
    /// - Auto-closes Parent Portal after 300s of inactivity
    pub fn tick(&self) {
        let proc_state = self.retroarch.process_state();
        let is_running = proc_state != RetroArchProcessState::NotRunning;
        let display_blanked = !self.dev_mode && is_muos_display_blanked();
        let is_sleeping = proc_state == RetroArchProcessState::Suspended || display_blanked;
        let is_actively_playing = proc_state == RetroArchProcessState::Active && !display_blanked;

        let mut was_running = self.was_retroarch_running.lock().unwrap();
        let mut was_sleeping = self.was_sleeping.lock().unwrap();

        let (mono_now, wall_now, is_mock_time) = {
            let guard = self.ctx.lock().unwrap();
            (
                guard.time.monotonic_secs(),
                guard.time.wall_clock_secs(),
                guard.time.is_mock(),
            )
        };

        let mut last_tick = self.last_tick_monotonic.lock().unwrap();
        let delta_mono = mono_now.saturating_sub(*last_tick);
        *last_tick = mono_now;

        let max_active_tick_delta = if !self.dev_mode && !is_mock_time {
            Some(MAX_ACTIVE_TICK_DELTA_SECS)
        } else {
            None
        };
        let play_delta = compute_active_play_delta(
            delta_mono,
            proc_state,
            display_blanked,
            max_active_tick_delta,
        );
        let suspend_jump = max_active_tick_delta
            .map(|max_d| delta_mono > max_d)
            .unwrap_or(false);
        let entered_sleep = is_running && !*was_sleeping && is_sleeping;
        if is_running && (entered_sleep || (suspend_jump && delta_mono > 0)) {
            eprintln!(
                "[yasumu-daemon] sleep/suspend detected (delta_mono={}s proc={:?} blanked={}); skipping playtime charge",
                delta_mono, proc_state, display_blanked
            );
        } else if is_running && *was_sleeping && !is_sleeping {
            eprintln!("[yasumu-daemon] woke from sleep; resuming playtime counter");
        }

        let portal_active = self.portal.lock().unwrap().is_some();
        let mut should_quit_retroarch = false;
        let mut msg_to_send: Option<(&'static str, ChimeKind)> = None;
        let mut should_stop_portal = false;

        {
            let mut guard = self.ctx.lock().unwrap();
            let local = guard.time.local_now(&guard.store.config.timezone);

            if play_delta > 0 {
                guard.store.record_play_seconds(play_delta, &local);
                if let Some(ref gid) = *self.active_game_id.lock().unwrap() {
                    guard.store.record_game_seconds(gid, play_delta);
                }
            }

            let eval = guard.store.evaluate(&local, is_actively_playing);

            if is_actively_playing {
                let lang = crate::i18n::Language::from_code(&guard.store.config.language);
                let tr = crate::i18n::strings(lang);
                if eval.lock_status != LockStatus::Unlocked || eval.effective_remaining_seconds == 0
                {
                    should_quit_retroarch = true;
                } else if eval.trigger_1m_warning {
                    msg_to_send = Some((tr.osd_1m_left, ChimeKind::Warn1m));
                } else if eval.trigger_5m_warning {
                    msg_to_send = Some((tr.osd_5m_left, ChimeKind::Warn5m));
                }
            }

            let mut last_flush = self.last_flush_monotonic.lock().unwrap();
            let transitioned_off = *was_running && !is_running;
            let periodic_due = mono_now.saturating_sub(*last_flush) >= 60;

            if (is_actively_playing && periodic_due)
                || transitioned_off
                || entered_sleep
                || should_quit_retroarch
                || msg_to_send.is_some()
            {
                let _ = guard.store.save_usage(wall_now);
                *last_flush = mono_now;
            }

            // Check 5-minute (300s) Parent Portal inactivity timeout (never cut Wi-Fi mid-update)
            if portal_active
                && !guard.is_update_in_progress()
                && mono_now.saturating_sub(guard.last_portal_activity_monotonic) >= 300
            {
                should_stop_portal = true;
            }
        }

        *was_running = is_running;
        *was_sleeping = is_running && is_sleeping;

        if let Some((msg, chime)) = msg_to_send {
            let _ = self.retroarch.show_message(msg);
            if !self.dev_mode {
                play_warning_chime_async(chime);
            }
        }

        if should_quit_retroarch {
            let _ = self.retroarch.quit_retroarch(true);
        }

        if should_stop_portal {
            self.stop_portal();
        }
    }

    pub fn start_portal(&self) -> Result<()> {
        self.start_portal_with_mode(false)
    }

    pub fn start_portal_with_mode(&self, force_ap: bool) -> Result<()> {
        if !force_ap && self.portal.lock().unwrap().is_some() {
            self.ctx.lock().unwrap().touch_activity();
            return Ok(());
        }
        if force_ap {
            self.stop_portal();
        }
        eprintln!(
            "[yasumu-daemon] starting Parent Portal on {} (force_ap={})",
            self.portal_bind, force_ap
        );
        let handle =
            PortalHandle::start(self.ctx.clone(), self.portal_bind, self.dev_mode, force_ap)?;
        let mut guard = self.portal.lock().unwrap();
        if guard.is_none() {
            *guard = Some(handle);
        }
        eprintln!("[yasumu-daemon] Parent Portal started successfully");
        Ok(())
    }

    pub fn stop_portal(&self) {
        let taken = self.portal.lock().unwrap().take();
        if let Some(mut handle) = taken {
            eprintln!("[yasumu-daemon] stopping Parent Portal");
            handle.stop();
        }
    }

    /// Builds the localized OSD message shown immediately on the 1st MENU tap during gameplay:
    /// combines remaining playtime + quit prompt when quota is active, or just the quit prompt
    /// when playtime quotas are disabled.
    pub fn build_menu_osd_message(&self) -> String {
        let mut guard = self.ctx.lock().unwrap();
        let lang = crate::i18n::Language::from_code(&guard.store.config.language);
        let tr = crate::i18n::strings(lang);
        if !guard.store.config.quota_enabled {
            return tr.osd_press_again_quit.to_string();
        }
        let local = guard.time.local_now(&guard.store.config.timezone);
        let eval = guard.store.evaluate(&local, true);
        if eval.lock_status != LockStatus::Unlocked
            || eval.effective_remaining_seconds == 0
            || eval.effective_remaining_seconds == u64::MAX
        {
            return tr.osd_press_again_quit.to_string();
        }
        let rem_mins = (eval.effective_remaining_seconds + 59) / 60;
        crate::i18n::format_osd_menu_remaining(lang, rem_mins)
    }

    pub fn build_status(&self) -> DaemonStatus {
        let portal_active = self.portal.lock().unwrap().is_some();
        let mut guard = self.ctx.lock().unwrap();
        let local = guard.time.local_now(&guard.store.config.timezone);
        let eval = guard.store.evaluate(&local, false);
        let all_games = scan_roms(&guard.rom_roots, &guard.store.config, &guard.catalogue_roots);
        let allowed_games = all_games.into_iter().filter(|g| g.allowed).collect();
        let (battery_percent, battery_charging) = read_battery_status();

        DaemonStatus {
            lock_status: eval.lock_status,
            quota_enabled: guard.store.config.quota_enabled,
            bedtime_enabled: guard.store.config.bedtime.enabled,
            effective_remaining_seconds: eval.effective_remaining_seconds,
            quota_remaining_seconds: eval.quota_remaining_seconds,
            played_seconds_today: eval.played_seconds_today,
            bonus_minutes_today: guard.store.usage.bonus_minutes_today,
            on_device_bonus_used: guard.store.usage.on_device_bonus_used,
            has_pin: guard.store.config.has_pin(),
            pin_lockout_remaining_seconds: guard.store.pin_lockout_remaining(local.epoch_secs),
            portal_active,
            portal_mode: guard.portal_mode.clone(),
            portal_url: guard.portal_url.clone(),
            wifi_ssid: guard.store.config.wifi_ssid.clone(),
            wifi_passphrase: guard.store.config.wifi_passphrase.clone(),
            home_wifi_ssid: guard.store.config.home_wifi_ssid.clone(),
            language: guard.store.config.language.clone(),
            exit_to_muos_requested: guard.exit_to_muos_requested,
            battery_percent,
            battery_charging,
            allowed_games,
        }
    }

    pub fn handle_ipc_request(&self, req: IpcRequest) -> IpcResponse {
        match req {
            IpcRequest::GetStatus => IpcResponse::Status {
                status: self.build_status(),
            },
            IpcRequest::VerifyPinAndStartPortal { pin } => {
                let res = {
                    let mut guard = self.ctx.lock().unwrap();
                    let now = guard.time.wall_clock_secs();
                    if !guard.store.config.has_pin() {
                        Ok(true)
                    } else {
                        guard.store.attempt_pin(pin.trim(), now)
                    }
                };

                match res {
                    Ok(true) => {
                        if let Err(e) = self.start_portal() {
                            return IpcResponse::Error {
                                message: format!("failed to start portal: {}", e),
                            };
                        }
                        IpcResponse::PinResult {
                            unlocked: true,
                            lockout_seconds: 0,
                            status: self.build_status(),
                        }
                    }
                    Ok(false) => IpcResponse::PinResult {
                        unlocked: false,
                        lockout_seconds: 0,
                        status: self.build_status(),
                    },
                    Err(lockout_seconds) => IpcResponse::PinResult {
                        unlocked: false,
                        lockout_seconds,
                        status: self.build_status(),
                    },
                }
            }
            IpcRequest::StartPortalFirstBoot => {
                let has_pin = self.ctx.lock().unwrap().store.config.has_pin();
                if has_pin {
                    return IpcResponse::Error {
                        message: "PIN is already set; use VerifyPinAndStartPortal".to_string(),
                    };
                }
                if let Err(e) = self.start_portal() {
                    return IpcResponse::Error {
                        message: format!("failed to start portal: {}", e),
                    };
                }
                IpcResponse::Ok {
                    status: self.build_status(),
                }
            }
            IpcRequest::ForceOfflineAp => {
                if let Err(e) = self.start_portal_with_mode(true) {
                    return IpcResponse::Error {
                        message: format!("failed to start offline AP: {}", e),
                    };
                }
                IpcResponse::Ok {
                    status: self.build_status(),
                }
            }
            IpcRequest::StopPortal => {
                self.stop_portal();
                IpcResponse::Ok {
                    status: self.build_status(),
                }
            }
            IpcRequest::GrantOnDeviceBonus { minutes } => {
                if self.portal.lock().unwrap().is_none() {
                    return IpcResponse::Error {
                        message: "Parent Portal session required".to_string(),
                    };
                }
                let res = {
                    let mut guard = self.ctx.lock().unwrap();
                    if !guard.store.config.has_pin() {
                        Err(anyhow::anyhow!("PIN must be configured first"))
                    } else if !guard.store.config.quota_enabled && !guard.store.config.bedtime.enabled
                    {
                        Err(anyhow::anyhow!("Playtime controls are disabled"))
                    } else {
                        let local = guard.time.local_now(&guard.store.config.timezone);
                        guard
                            .store
                            .use_on_device_bonus(minutes, &local)
                            .and_then(|_| guard.store.save_usage(local.epoch_secs))
                    }
                };
                match res {
                    Ok(()) => {
                        self.stop_portal();
                        IpcResponse::Ok {
                            status: self.build_status(),
                        }
                    }
                    Err(e) => IpcResponse::Error {
                        message: e.to_string(),
                    },
                }
            }
            IpcRequest::PrepareGameLaunch { game_id } => {
                let status = self.build_status();
                if status.lock_status != LockStatus::Unlocked {
                    return IpcResponse::Error {
                        message: "Device is currently locked".to_string(),
                    };
                }
                match status.allowed_games.into_iter().find(|g| g.id == game_id) {
                    Some(game) => {
                        *self.active_game_id.lock().unwrap() = Some(game.id.clone());
                        IpcResponse::LaunchApproved { game }
                    }
                    None => IpcResponse::Error {
                        message: format!("Game '{}' is not on the allowlist", game_id),
                    },
                }
            }
            IpcRequest::NotifyGamePid { pid } => {
                self.retroarch.set_tracked_pid(pid);
                if pid.is_none() {
                    *self.active_game_id.lock().unwrap() = None;
                }
                self.tick();
                IpcResponse::Ok {
                    status: self.build_status(),
                }
            }
            IpcRequest::RequestExitToMuos => {
                {
                    let mut guard = self.ctx.lock().unwrap();
                    guard.exit_to_muos_requested = true;
                }
                self.stop_portal();
                IpcResponse::Ok {
                    status: self.build_status(),
                }
            }
            IpcRequest::RequestPowerOff => {
                {
                    let mut guard = self.ctx.lock().unwrap();
                    let now = guard.time.wall_clock_secs();
                    let _ = guard.store.save_usage(now);
                }
                self.stop_portal();
                if !self.dev_mode {
                    std::thread::spawn(|| {
                        let _ = std::process::Command::new("sync").status();
                        std::thread::sleep(Duration::from_millis(200));
                        if std::path::Path::new("/opt/muos/script/system/halt.sh").is_file() {
                            let _ = std::process::Command::new("/opt/muos/script/system/halt.sh")
                                .arg("poweroff")
                                .status();
                        }
                        let _ = std::process::Command::new("poweroff").status();
                    });
                }
                IpcResponse::Ok {
                    status: self.build_status(),
                }
            }
            IpcRequest::DevAdvanceTime {
                wall_delta_sec,
                monotonic_delta_sec,
            } => {
                {
                    let guard = self.ctx.lock().unwrap();
                    guard.time.advance(wall_delta_sec, monotonic_delta_sec);
                }
                self.tick();
                IpcResponse::Ok {
                    status: self.build_status(),
                }
            }
        }
    }
}

pub fn run_daemon(cfg: DaemonConfig, stop_flag: Option<Arc<AtomicBool>>) -> Result<()> {
    let time = TimeProvider::from_env();
    let runtime = Arc::new(DaemonRuntime::new(&cfg, time)?);
    if cfg.start_portal_on_boot {
        runtime.start_portal()?;
    }

    if cfg.socket_path.exists() {
        let _ = fs::remove_file(&cfg.socket_path);
    }
    if let Some(parent) = cfg.socket_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let listener = UnixListener::bind(&cfg.socket_path)
        .with_context(|| format!("bind Unix socket {}", cfg.socket_path.display()))?;
    listener.set_nonblocking(true)?;

    let stop = stop_flag.unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
    let stop_watchdog = stop.clone();
    let rt_watchdog = runtime.clone();

    // Spawn 2-second watchdog thread
    let watchdog_handle = thread::spawn(move || {
        while !stop_watchdog.load(Ordering::Relaxed) {
            rt_watchdog.tick();
            for _ in 0..20 {
                if stop_watchdog.load(Ordering::Relaxed) {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
    });

    // Spawn passive evdev MENU watcher (active only while RetroArch is running on real hardware):
    // 1st MENU tap immediately shows localized remaining time + quit prompt via UDP `SHOW_MSG`;
    // 2nd MENU tap within 2.5s sends UDP `QUIT` so RetroArch auto-saves and exits cleanly.
    let stop_menu = stop.clone();
    let rt_menu = runtime.clone();
    let dev_mode = cfg.dev_mode;
    let menu_watcher_handle = thread::spawn(move || {
        if dev_mode {
            return;
        }
        let mut open_devs: Vec<(String, PathBuf, fs::File)> = Vec::new();
        let mut tap_state = DoubleTapMenuState::default();
        let mut buf = [0u8; 24 * 16];

        while !stop_menu.load(Ordering::Relaxed) {
            if !rt_menu.retroarch.is_retroarch_running() {
                if !open_devs.is_empty() {
                    open_devs.clear();
                }
                tap_state.reset();
                thread::sleep(Duration::from_millis(200));
                continue;
            }

            if open_devs.is_empty() {
                open_devs = open_active_gamepad_evdevs();
                // Drain any buffered events left over from launcher navigation
                for (name, path, f) in &mut open_devs {
                    eprintln!(
                        "[yasumu-daemon] watching MENU on {} ({})",
                        path.display(),
                        name
                    );
                    while f.read(&mut buf).map(|n| n > 0).unwrap_or(false) {}
                }
                if open_devs.is_empty() {
                    thread::sleep(Duration::from_millis(300));
                    continue;
                }
            }

            let mut menu_pressed = false;
            for (_, _, f) in &mut open_devs {
                loop {
                    match f.read(&mut buf) {
                        Ok(n) if n > 0 => {
                            if parse_evdev_menu_press(&buf[..n]) {
                                menu_pressed = true;
                            }
                        }
                        _ => break,
                    }
                }
            }

            if menu_pressed {
                match tap_state.on_press(Instant::now()) {
                    MenuTapAction::Ignore => {}
                    MenuTapAction::ShowOsd => {
                        let msg = rt_menu.build_menu_osd_message();
                        eprintln!("[yasumu-daemon] MENU tap 1 -> SHOW_MSG {:?}", msg);
                        let _ = rt_menu.retroarch.show_message(&msg);
                    }
                    MenuTapAction::QuitGame => {
                        eprintln!("[yasumu-daemon] MENU tap 2 -> UDP QUIT");
                        let _ = rt_menu.retroarch.quit_retroarch(false);
                    }
                }
            }

            thread::sleep(Duration::from_millis(20));
        }
    });

    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _addr)) => {
                let rt_client = runtime.clone();
                thread::spawn(move || {
                    let _ = handle_client_stream(stream, &rt_client);
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(50));
            }
        }
    }

    runtime.stop_portal();
    let _ = watchdog_handle.join();
    let _ = menu_watcher_handle.join();
    let _ = fs::remove_file(&cfg.socket_path);
    Ok(())
}

fn handle_client_stream(mut stream: UnixStream, runtime: &DaemonRuntime) -> Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    if n == 0 {
        return Ok(());
    }

    let resp = match serde_json::from_str::<IpcRequest>(line.trim()) {
        Ok(req) => runtime.handle_ipc_request(req),
        Err(e) => IpcResponse::Error {
            message: format!("invalid IPC JSON: {}", e),
        },
    };

    let mut out = serde_json::to_string(&resp)?;
    out.push('\n');
    stream.write_all(out.as_bytes())?;
    stream.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::retroarch::run_mock_retroarch;
    use std::net::UdpSocket;

    #[test]
    fn test_daemon_watchdog_warnings_and_quit_over_udp() {
        let tmp = tempfile::tempdir().unwrap();
        let roms_dir = tmp.path().join("ROMS/GBA");
        fs::create_dir_all(&roms_dir).unwrap();
        fs::write(roms_dir.join(" Kirby (USA).gba"), b"rom").unwrap();

        // Find free UDP port for mock RetroArch
        let udp_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let udp_addr = udp_sock.local_addr().unwrap();
        drop(udp_sock);

        let log_file = tmp.path().join("udp.log");
        let log_clone = log_file.clone();
        let mock_thread = thread::spawn(move || {
            run_mock_retroarch(udp_addr, Some(&log_clone)).unwrap();
        });
        thread::sleep(Duration::from_millis(30));

        // 2026-11-18 14:00:00 UTC (Wednesday, 60m default quota)
        let t0 = 1795010400i64;
        let time = TimeProvider::new_mock(t0, 1.0);

        let cfg = DaemonConfig {
            data_dir: tmp.path().join("parental"),
            socket_path: tmp.path().join("yasumu.sock"),
            rom_roots: vec![tmp.path().join("ROMS")],
            catalogue_roots: vec![],
            retroarch_udp: udp_addr,
            portal_bind: "127.0.0.1:0".parse().unwrap(),
            dev_mode: true,
            scan_proc_for_retroarch: false,
            start_portal_on_boot: false,
        };

        let rt = DaemonRuntime::new(&cfg, time).unwrap();
        // Register our own process PID as the active game so `is_retroarch_running()` returns true
        rt.retroarch.set_tracked_pid(Some(std::process::id()));

        // Advance 55 minutes -> 5m remaining -> should send "5 minutes left!"
        rt.handle_ipc_request(IpcRequest::DevAdvanceTime {
            wall_delta_sec: 55 * 60,
            monotonic_delta_sec: 55 * 60,
        });

        // Advance 4 minutes -> 1m remaining -> should send "1 minute left!"
        rt.handle_ipc_request(IpcRequest::DevAdvanceTime {
            wall_delta_sec: 4 * 60,
            monotonic_delta_sec: 4 * 60,
        });

        // Clear tracked PID before the final 0m QUIT so we don't SIGTERM our own test runner process!
        // Instead, use a child sleep process for the final tick.
        let mut child = std::process::Command::new("sleep")
            .arg("10")
            .spawn()
            .unwrap();
        rt.retroarch.set_tracked_pid(Some(child.id()));

        // Advance final 60 seconds -> 0m remaining -> sends QUIT over UDP and SIGTERMs child
        rt.handle_ipc_request(IpcRequest::DevAdvanceTime {
            wall_delta_sec: 60,
            monotonic_delta_sec: 60,
        });
        let _ = child.wait();

        mock_thread.join().unwrap();
        let udp_log = fs::read_to_string(&log_file).unwrap();
        let lines: Vec<&str> = udp_log.lines().collect();
        assert_eq!(
            lines,
            vec![
                "SHOW_MSG 5 minutes left!",
                "SHOW_MSG 1 minute left!",
                "QUIT"
            ]
        );

        let st = rt.build_status();
        assert_eq!(st.lock_status, LockStatus::QuotaReached);
        assert_eq!(st.effective_remaining_seconds, 0);
    }

    #[test]
    fn test_evdev_menu_press_parsing_and_localized_osd_formatting() {
        let to_bytes = |ev: LinuxInputEvent| -> Vec<u8> {
            let sz = std::mem::size_of::<LinuxInputEvent>();
            let slice = unsafe {
                std::slice::from_raw_parts((&ev as *const LinuxInputEvent) as *const u8, sz)
            };
            slice.to_vec()
        };

        // BTN_MODE press down triggers
        assert!(parse_evdev_menu_press(&to_bytes(LinuxInputEvent {
            type_: EV_KEY,
            code: BTN_MODE,
            value: 1,
            ..Default::default()
        })));
        // Key release and repeat are ignored
        assert!(!parse_evdev_menu_press(&to_bytes(LinuxInputEvent {
            type_: EV_KEY,
            code: BTN_MODE,
            value: 0,
            ..Default::default()
        })));
        assert!(!parse_evdev_menu_press(&to_bytes(LinuxInputEvent {
            type_: EV_KEY,
            code: BTN_MODE,
            value: 2,
            ..Default::default()
        })));
        // Non-menu gamepad button (BTN_SOUTH = 304) is ignored
        assert!(!parse_evdev_menu_press(&to_bytes(LinuxInputEvent {
            type_: EV_KEY,
            code: 304,
            value: 1,
            ..Default::default()
        })));

        // Candidate gamepad filter skips internal raw source and power keys
        assert!(is_candidate_gamepad_evdev("muOS-Keys", Some("muOS-Keys")));
        assert!(!is_candidate_gamepad_evdev("muOS-Input-Source", Some("muOS-Keys")));
        assert!(!is_candidate_gamepad_evdev("axp2202-pek", Some("muOS-Keys")));

        // Sysfs key capability bitmask check for BTN_MODE (316)
        // On 64-bit Linux: word 4 (5th from right), bit 60 -> 0x1000000000000000
        let cap_with_mode = if usize::BITS == 64 {
            "1000000000000000 0 0 0 0"
        } else {
            "10000000 0 0 0 0 0 0 0 0 0"
        };
        assert!(parse_sysfs_key_cap_has_code(cap_with_mode, BTN_MODE));
        assert!(!parse_sysfs_key_cap_has_code("0 0 0 0 0", BTN_MODE));

        // Double-tap MENU state machine: tap 1 -> ShowOsd, bounce <120ms -> Ignore, tap 2 <=2.5s -> QuitGame
        let mut tap = DoubleTapMenuState::default();
        let t0 = Instant::now();
        assert_eq!(tap.on_press(t0), MenuTapAction::ShowOsd);
        assert_eq!(
            tap.on_press(t0 + Duration::from_millis(50)),
            MenuTapAction::Ignore
        );
        assert_eq!(
            tap.on_press(t0 + Duration::from_millis(400)),
            MenuTapAction::QuitGame
        );
        // Next tap after quit arms fresh
        assert_eq!(
            tap.on_press(t0 + Duration::from_millis(600)),
            MenuTapAction::ShowOsd
        );
        // Tap after 2.5s window expires re-shows OSD instead of quitting
        assert_eq!(
            tap.on_press(t0 + Duration::from_millis(3500)),
            MenuTapAction::ShowOsd
        );

        // Verify French & English combined OSD strings fit cleanly on 4:3 displays
        let fr = crate::i18n::format_osd_menu_remaining(crate::i18n::Language::Fr, 45);
        assert_eq!(fr, "45 min · Appuyez encore pour quitter");
        let en = crate::i18n::format_osd_menu_remaining(crate::i18n::Language::En, 45);
        assert_eq!(en, "45 min left · Press again to quit");
        let canvas = crate::ui_renderer::UiCanvas::new(640, 480);
        for lang in [
            crate::i18n::Language::En,
            crate::i18n::Language::Fr,
            crate::i18n::Language::Es,
            crate::i18n::Language::De,
        ] {
            let msg = crate::i18n::format_osd_menu_remaining(lang, 120);
            let w = canvas.measure_text(&msg, crate::ui_renderer::FontKind::SansExtraBold, 30.0, 0.0);
            assert!(
                w < 560.0,
                "OSD message {:?} ({:.1}px) too wide for 640x480 display",
                msg,
                w
            );
        }
    }

    #[test]
    fn test_sleep_pause_and_suspend_jump_never_deplete_playtime() {
        // Display blank parsing (`/tmp/fb_blank`, `/sys/class/graphics/fb0/blank`)
        assert!(parse_fb_blank_is_blanked("4\n"));
        assert!(parse_fb_blank_is_blanked("1"));
        assert!(!parse_fb_blank_is_blanked("0\n"));
        assert!(!parse_fb_blank_is_blanked(""));
        assert!(!parse_fb_blank_is_blanked("invalid"));

        // Normal active 2-second watchdog tick charges 2s
        assert_eq!(
            compute_active_play_delta(
                2,
                RetroArchProcessState::Active,
                false,
                Some(MAX_ACTIVE_TICK_DELTA_SECS),
            ),
            2
        );
        // Userspace sleep: RetroArch SIGSTOPped (Suspended) -> 0s charged
        assert_eq!(
            compute_active_play_delta(
                2,
                RetroArchProcessState::Suspended,
                false,
                Some(MAX_ACTIVE_TICK_DELTA_SECS),
            ),
            0
        );
        // Display blanked (`DISPLAY_OFF` / `/tmp/mux_blank` / `fb0/blank=4`) -> 0s charged
        assert_eq!(
            compute_active_play_delta(
                2,
                RetroArchProcessState::Active,
                true,
                Some(MAX_ACTIVE_TICK_DELTA_SECS),
            ),
            0
        );
        // Kernel `freeze`/`s2idle` suspend jump (e.g. RG35XXSP lid closed 10 min) -> 0s charged
        assert_eq!(
            compute_active_play_delta(
                600,
                RetroArchProcessState::Active,
                false,
                Some(MAX_ACTIVE_TICK_DELTA_SECS),
            ),
            0
        );
        // Mock/accelerated test clock (no tick clamp) still allows deterministic time jumps
        assert_eq!(
            compute_active_play_delta(300, RetroArchProcessState::Active, false, None),
            300
        );
    }
}
