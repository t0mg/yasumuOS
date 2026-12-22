pub mod input_profile;
mod render;
mod retroarch_exec;

use crate::i18n::{strings, Language, Strings};
use crate::ipc::{send_ipc_request, DaemonStatus, IpcRequest, IpcResponse};
use crate::roms::DiscoveredGame;
use crate::sdl2_sys::*;
use crate::state::{
    LockStatus, ON_DEVICE_BONUS_DEFAULT_MINUTES, ON_DEVICE_BONUS_MAX_MINUTES,
    ON_DEVICE_BONUS_MIN_MINUTES, ON_DEVICE_BONUS_STEP_MINUTES,
};
use crate::ui_renderer::{resolve_screen_size, FontKind, UiCanvas};
use anyhow::{bail, Context, Result};
use render::GameListLayout;
use retroarch_exec::execute_retroarch_game;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum InputAction {
    Up,
    Down,
    Left,
    Right,
    Confirm,      // A button / Enter / Z
    Back,         // B button / Backspace / X
    ActionX,      // X button / C key (Exit to muOS from Parent Portal screen)
    ActionY,      // Y button (Force Offline AP from Parent Portal screen)
    ParentSelect, // Select button / Shift / Tab
    QuitApp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiScreen {
    MainOrLock,
    PowerOffConfirm,
    ShuttingDown,
    ExitingToMuos,
    PinTumbler {
        digits: [u8; 4],
        cursor: usize,
        error_msg: Option<String>,
    },
    ParentPortal,
    ExtraTime {
        minutes: u32,
    },
}

pub struct BoxArtTexture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub struct LauncherApp {
    pub socket_path: PathBuf,
    pub status: DaemonStatus,
    pub screen: UiScreen,
    pub selected_index: usize,
    pub box_art_cache: HashMap<String, Option<BoxArtTexture>>,
    pub ui: UiCanvas,
    pub should_exit: bool,
    pub exit_to_muos: bool,
    pub pending_exit_to_muos: bool,
    pub pending_power_off: bool,
    pub pending_game: Option<DiscoveredGame>,
    pub marquee_started_at: Instant,
    pub input_cooldown_until: Option<Instant>,
}

impl LauncherApp {
    pub fn new(socket_path: PathBuf) -> Result<Self> {
        Self::new_with_size(socket_path, 640, 480)
    }

    pub fn new_with_size(socket_path: PathBuf, width: u32, height: u32) -> Result<Self> {
        let mut status = Self::fetch_status(&socket_path)?;
        let screen = if status.portal_active {
            UiScreen::ParentPortal
        } else if !status.has_pin && status.allowed_games.is_empty() {
            // First-boot onboarding: open the Web Portal automatically so the parent can sync
            // the clock/timezone, set a 4-digit PIN, and approve their first games.
            match send_ipc_request(&socket_path, &IpcRequest::StartPortalFirstBoot) {
                Ok(IpcResponse::Ok { status: next }) => {
                    status = next;
                    UiScreen::ParentPortal
                }
                _ => UiScreen::MainOrLock,
            }
        } else {
            UiScreen::MainOrLock
        };
        Ok(Self {
            socket_path,
            status,
            screen,
            selected_index: 0,
            box_art_cache: HashMap::new(),
            ui: UiCanvas::new(width, height),
            should_exit: false,
            exit_to_muos: false,
            pending_exit_to_muos: false,
            pending_power_off: false,
            pending_game: None,
            marquee_started_at: Instant::now(),
            input_cooldown_until: None,
        })
    }

    pub fn fetch_status(socket_path: &Path) -> Result<DaemonStatus> {
        match send_ipc_request(socket_path, &IpcRequest::GetStatus)? {
            IpcResponse::Status { status } | IpcResponse::Ok { status } => Ok(status),
            IpcResponse::Error { message } => bail!("daemon error: {}", message),
            other => bail!("unexpected IPC response: {:?}", other),
        }
    }

    pub fn apply_status(&mut self, st: DaemonStatus) {
        let was_unlocked = self.status.lock_status == LockStatus::Unlocked;
        if st.exit_to_muos_requested {
            self.screen = UiScreen::ExitingToMuos;
            self.exit_to_muos = true;
            self.should_exit = true;
        }
        if matches!(
            self.screen,
            UiScreen::ParentPortal | UiScreen::ExtraTime { .. }
        ) && !st.portal_active
        {
            self.box_art_cache.clear();
            self.screen = UiScreen::MainOrLock;
        }
        if was_unlocked && st.lock_status != LockStatus::Unlocked {
            // Ignore trailing gameplay button presses for 2s when a lock screen appears
            self.input_cooldown_until = Some(Instant::now() + Duration::from_secs(2));
        }
        self.status = st;
        let total_entries = self.total_list_items();
        if self.selected_index >= total_entries && total_entries > 0 {
            self.selected_index = total_entries - 1;
        }
    }

    pub fn refresh_status(&mut self) {
        if let Ok(st) = Self::fetch_status(&self.socket_path) {
            self.apply_status(st);
        }
    }

    pub fn tr(&self) -> &'static Strings {
        strings(Language::from_code(&self.status.language))
    }

    /// Total items in the vertical list: allowlisted games + Power Off at bottom.
    pub fn total_list_items(&self) -> usize {
        self.status.allowed_games.len() + 1
    }

    /// Returns true when the on-device Extra Time screen is reachable from the Parent Portal.
    /// Hidden on first boot (no PIN yet), when clock-sync/tamper locked, or when all controls are off.
    pub fn can_open_extra_time(&self) -> bool {
        self.status.has_pin
            && (self.status.quota_enabled || self.status.bedtime_enabled)
            && !matches!(
                self.status.lock_status,
                LockStatus::ClockSyncRequired | LockStatus::TamperLocked { .. }
            )
    }

    pub fn request_power_off(&mut self) {
        // Render the shutdown splash and release SDL2 cleanly before asking the daemon to invoke
        // muOS's `halt.sh poweroff`, so our UI never fights muOS's powering-off screen on `/dev/fb0`.
        self.screen = UiScreen::ShuttingDown;
        self.pending_power_off = true;
        self.should_exit = true;
    }

    pub fn open_parent_flow(&mut self) {
        self.refresh_status();
        eprintln!(
            "[yasumu-launcher] open_parent_flow has_pin={} portal_active={}",
            self.status.has_pin, self.status.portal_active
        );
        if !self.status.has_pin {
            // First-boot flow: skip PIN gate and launch Parent Portal directly.
            // Never fall through to PinTumbler when no PIN has been configured yet.
            match send_ipc_request(&self.socket_path, &IpcRequest::StartPortalFirstBoot) {
                Ok(IpcResponse::Ok { status }) => {
                    self.status = status;
                    self.screen = UiScreen::ParentPortal;
                    eprintln!("[yasumu-launcher] entered ParentPortal (first boot)");
                }
                Ok(IpcResponse::Error { message }) => {
                    eprintln!("[yasumu-launcher] StartPortalFirstBoot error: {}", message);
                }
                Err(e) => {
                    eprintln!("[yasumu-launcher] StartPortalFirstBoot IPC failed: {}", e);
                }
                _ => {}
            }
            return;
        }
        self.screen = UiScreen::PinTumbler {
            digits: [0, 0, 0, 0],
            cursor: 0,
            error_msg: None,
        };
    }

    pub fn handle_action(&mut self, action: InputAction) {
        if action == InputAction::QuitApp {
            self.should_exit = true;
            return;
        }

        match self.screen.clone() {
            UiScreen::MainOrLock => {
                if action == InputAction::ParentSelect {
                    self.open_parent_flow();
                    return;
                }

                if self.status.lock_status != LockStatus::Unlocked {
                    // On any lock screen: A opens PIN/Portal, X opens Power Off confirmation
                    if action == InputAction::Confirm {
                        self.open_parent_flow();
                    } else if action == InputAction::ActionX {
                        self.screen = UiScreen::PowerOffConfirm;
                    }
                    return;
                }

                let count = self.total_list_items();
                match action {
                    InputAction::Up => {
                        if self.selected_index > 0 {
                            self.selected_index -= 1;
                        } else if count > 0 {
                            self.selected_index = count - 1;
                        }
                        self.marquee_started_at = Instant::now();
                    }
                    InputAction::Down => {
                        if self.selected_index + 1 < count {
                            self.selected_index += 1;
                        } else {
                            self.selected_index = 0;
                        }
                        self.marquee_started_at = Instant::now();
                    }
                    InputAction::Confirm => {
                        if self.selected_index == self.status.allowed_games.len() {
                            // Bottom entry: Power Off (opens confirmation dialog)
                            self.screen = UiScreen::PowerOffConfirm;
                        } else if let Some(game) =
                            self.status.allowed_games.get(self.selected_index).cloned()
                        {
                            self.launch_game(&game);
                        }
                    }
                    _ => {}
                }
            }
            UiScreen::PowerOffConfirm => match action {
                InputAction::Confirm => self.request_power_off(),
                InputAction::Back => self.screen = UiScreen::MainOrLock,
                _ => {}
            },
            UiScreen::ShuttingDown | UiScreen::ExitingToMuos => {}
            UiScreen::PinTumbler {
                mut digits,
                mut cursor,
                mut error_msg,
            } => match action {
                InputAction::Up => {
                    digits[cursor] = (digits[cursor] + 1) % 10;
                    error_msg = None;
                    self.screen = UiScreen::PinTumbler {
                        digits,
                        cursor,
                        error_msg,
                    };
                }
                InputAction::Down => {
                    digits[cursor] = (digits[cursor] + 9) % 10;
                    error_msg = None;
                    self.screen = UiScreen::PinTumbler {
                        digits,
                        cursor,
                        error_msg,
                    };
                }
                InputAction::Left => {
                    cursor = if cursor > 0 { cursor - 1 } else { 3 };
                    self.screen = UiScreen::PinTumbler {
                        digits,
                        cursor,
                        error_msg,
                    };
                }
                InputAction::Right => {
                    cursor = (cursor + 1) % 4;
                    self.screen = UiScreen::PinTumbler {
                        digits,
                        cursor,
                        error_msg,
                    };
                }
                InputAction::Back => {
                    self.screen = UiScreen::MainOrLock;
                }
                InputAction::Confirm => {
                    let pin = format!("{}{}{}{}", digits[0], digits[1], digits[2], digits[3]);
                    match send_ipc_request(
                        &self.socket_path,
                        &IpcRequest::VerifyPinAndStartPortal { pin },
                    ) {
                        Ok(IpcResponse::PinResult {
                            unlocked: true,
                            status,
                            ..
                        }) => {
                            self.status = status;
                            self.screen = UiScreen::ParentPortal;
                        }
                        Ok(IpcResponse::PinResult {
                            unlocked: false,
                            lockout_seconds,
                            status,
                        }) => {
                            self.status = status;
                            let tr = self.tr();
                            let msg = if lockout_seconds > 0 {
                                format!("{} {}s.", tr.pin_cooldown_prefix, lockout_seconds)
                            } else {
                                tr.pin_error_sub.to_string()
                            };
                            self.screen = UiScreen::PinTumbler {
                                digits: [0, 0, 0, 0],
                                cursor: 0,
                                error_msg: Some(msg),
                            };
                        }
                        Ok(IpcResponse::Error { message }) => {
                            self.screen = UiScreen::PinTumbler {
                                digits,
                                cursor,
                                error_msg: Some(message),
                            };
                        }
                        _ => {}
                    }
                }
                _ => {}
            },
            UiScreen::ParentPortal => match action {
                InputAction::Confirm => {
                    if self.can_open_extra_time() {
                        self.screen = UiScreen::ExtraTime {
                            minutes: ON_DEVICE_BONUS_DEFAULT_MINUTES,
                        };
                    }
                }
                InputAction::Back => {
                    if let Ok(IpcResponse::Ok { status }) =
                        send_ipc_request(&self.socket_path, &IpcRequest::StopPortal)
                    {
                        self.status = status;
                    }
                    self.box_art_cache.clear();
                    self.screen = UiScreen::MainOrLock;
                }
                InputAction::ActionY => {
                    if let Ok(IpcResponse::Ok { status }) =
                        send_ipc_request(&self.socket_path, &IpcRequest::ForceOfflineAp)
                    {
                        self.status = status;
                    }
                }
                InputAction::ActionX => {
                    // Show the "Returning to MustardOS..." splash immediately before stopping the
                    // portal and launching stock muOS so the portal screen never appears frozen.
                    self.screen = UiScreen::ExitingToMuos;
                    self.pending_exit_to_muos = true;
                    self.exit_to_muos = true;
                    self.should_exit = true;
                }
                _ => {}
            },
            UiScreen::ExtraTime { mut minutes } => match action {
                InputAction::Back => {
                    self.screen = UiScreen::ParentPortal;
                }
                InputAction::Up | InputAction::Right if !self.status.on_device_bonus_used => {
                    minutes = (minutes + ON_DEVICE_BONUS_STEP_MINUTES)
                        .min(ON_DEVICE_BONUS_MAX_MINUTES);
                    self.screen = UiScreen::ExtraTime { minutes };
                }
                InputAction::Down | InputAction::Left if !self.status.on_device_bonus_used => {
                    minutes = minutes
                        .saturating_sub(ON_DEVICE_BONUS_STEP_MINUTES)
                        .max(ON_DEVICE_BONUS_MIN_MINUTES);
                    self.screen = UiScreen::ExtraTime { minutes };
                }
                InputAction::Confirm if !self.status.on_device_bonus_used => {
                    match send_ipc_request(
                        &self.socket_path,
                        &IpcRequest::GrantOnDeviceBonus { minutes },
                    ) {
                        Ok(IpcResponse::Ok { status }) => {
                            self.status = status;
                            self.box_art_cache.clear();
                            self.screen = UiScreen::MainOrLock;
                        }
                        _ => {
                            self.refresh_status();
                        }
                    }
                }
                _ => {}
            },
        }
    }

    fn launch_game(&mut self, game: &DiscoveredGame) {
        match send_ipc_request(
            &self.socket_path,
            &IpcRequest::PrepareGameLaunch {
                game_id: game.id.clone(),
            },
        ) {
            Ok(IpcResponse::LaunchApproved { game }) => {
                eprintln!(
                    "[yasumu-launcher] approved game launch: {} (core={})",
                    game.rom_path, game.core_so
                );
                self.pending_game = Some(game);
            }
            Ok(IpcResponse::Error { message }) => {
                eprintln!("[yasumu-launcher] launch denied: {}", message);
                self.refresh_status();
            }
            Err(e) => {
                eprintln!("[yasumu-launcher] PrepareGameLaunch IPC error: {}", e);
                self.refresh_status();
            }
            _ => {
                self.refresh_status();
            }
        }
    }

    fn load_box_art(&mut self, path: &str) -> Option<&BoxArtTexture> {
        if !self.box_art_cache.contains_key(path) {
            let loaded = image::open(path).ok().map(|img| {
                let rgba = img.to_rgba8();
                let (w, h) = rgba.dimensions();
                BoxArtTexture {
                    width: w,
                    height: h,
                    rgba: rgba.into_raw(),
                }
            });
            self.box_art_cache.insert(path.to_string(), loaded);
        }
        self.box_art_cache.get(path).and_then(|v| v.as_ref())
    }

    /// Renders the active screen into the native-resolution `UiCanvas` and presents it via SDL2.
    pub fn render(&mut self, canvas: &SdlCanvas) {
        self.render_to_ui();
        canvas.present_rgba(self.ui.rgba_bytes());
    }

    /// Plays a smooth ~300 ms minimalist fade-out & title-centering transition right before
    /// releasing SDL2 to RetroArch so the screen immediately confirms launch instead of looking frozen.
    fn play_launch_transition(&mut self, canvas: &SdlCanvas) {
        let state = self.capture_launch_transition();
        let duration = Duration::from_millis(300);
        let started = Instant::now();
        loop {
            let mut ev = SDL_Event { bytes: [0u8; 64] };
            while unsafe { SDL_PollEvent(&mut ev) } != 0 {}

            let progress = (started.elapsed().as_secs_f32() / duration.as_secs_f32()).min(1.0);
            self.render_launch_transition_frame(&state, progress);
            canvas.present_rgba(self.ui.rgba_bytes());

            if progress >= 1.0 {
                break;
            }
            unsafe {
                SDL_Delay(16);
            }
        }
    }

    /// Plays a smooth ~300 ms fade-in from pure black when returning from RetroArch.
    /// Presents two pure-black frames first so EGL/PowerVR swapchains flush to black before
    /// timing the fade-in curve.
    fn play_return_from_game_transition(&mut self, canvas: &SdlCanvas) {
        self.render_to_ui();
        let target_rgba = self.ui.rgba_bytes().to_vec();

        self.ui.clear_black();
        for _ in 0..2 {
            let mut ev = SDL_Event { bytes: [0u8; 64] };
            while unsafe { SDL_PollEvent(&mut ev) } != 0 {}
            canvas.present_rgba(self.ui.rgba_bytes());
            unsafe {
                SDL_Delay(16);
            }
        }

        let fade_dur = Duration::from_millis(300);
        let fade_started = Instant::now();
        loop {
            let mut ev = SDL_Event { bytes: [0u8; 64] };
            while unsafe { SDL_PollEvent(&mut ev) } != 0 {}

            let t = (fade_started.elapsed().as_secs_f32() / fade_dur.as_secs_f32()).min(1.0);
            // Smoothstep ease-in-out: stays dark long enough to read cleanly as a fade from black
            let ease = t * t * (3.0 - 2.0 * t);
            self.ui.blit_darkened_rgba(&target_rgba, ease);
            canvas.present_rgba(self.ui.rgba_bytes());

            if t >= 1.0 {
                break;
            }
            unsafe {
                SDL_Delay(16);
            }
        }
    }

    pub fn render_to_ui(&mut self) {
        match self.screen.clone() {
            UiScreen::MainOrLock => {
                if self.status.lock_status == LockStatus::Unlocked {
                    self.render_game_list();
                } else {
                    self.render_lock_screen();
                }
            }
            UiScreen::PowerOffConfirm => {
                self.render_power_off_confirm();
            }
            UiScreen::ShuttingDown => {
                self.render_shutdown_screen();
            }
            UiScreen::ExitingToMuos => {
                self.render_exiting_to_muos_screen();
            }
            UiScreen::PinTumbler {
                digits,
                cursor,
                error_msg,
            } => {
                self.render_pin_tumbler(digits, cursor, error_msg.as_deref());
            }
            UiScreen::ParentPortal => {
                self.render_parent_portal();
            }
            UiScreen::ExtraTime { minutes } => {
                self.render_extra_time(minutes);
            }
        }
    }

    pub fn selected_title_needs_marquee(&self) -> bool {
        if self.screen != UiScreen::MainOrLock || self.status.lock_status != LockStatus::Unlocked {
            return false;
        }
        if let Some(g) = self.status.allowed_games.get(self.selected_index) {
            let layout = GameListLayout::compute(self.ui.logical_width(), self.ui.logical_height());
            let full_w = self
                .ui
                .measure_text(&g.display_title, FontKind::SansExtraBold, 21.0, 0.01);
            return full_w > layout.max_title_w;
        }
        false
    }

}

/// Tracks left-stick tilt state with deadzone hysteresis, post-release debounce, and dominant-axis
/// filtering so small handheld thumbsticks emit one crisp directional step without double-firing
/// or spring snap-back misfires.
#[derive(Debug, Default)]
pub struct AnalogStickState {
    x_dir: i8, // -1 = left, 0 = neutral, 1 = right
    y_dir: i8, // -1 = up,   0 = neutral, 1 = down
    raw_x: i16,
    raw_y: i16,
    last_x_fire: Option<Instant>,
    last_y_fire: Option<Instant>,
    last_x_release: Option<Instant>,
    last_y_release: Option<Instant>,
}

impl AnalogStickState {
    const ENGAGE_THRESHOLD: i16 = 20_000;
    const RELEASE_THRESHOLD: i16 = 10_000;
    const REENGAGE_DEBOUNCE: Duration = Duration::from_millis(120);

    pub fn update_axis(&mut self, axis: u8, value: i16) -> Option<InputAction> {
        self.update_axis_at(axis, value, Instant::now())
    }

    pub fn update_axis_at(&mut self, axis: u8, value: i16, now: Instant) -> Option<InputAction> {
        match axis {
            SDL_CONTROLLER_AXIS_LEFTX => {
                self.raw_x = value;
                if value.unsigned_abs() <= Self::RELEASE_THRESHOLD as u16 {
                    if self.x_dir != 0 {
                        self.x_dir = 0;
                        self.last_x_release = Some(now);
                    }
                    return None;
                }
                let want = if value <= -Self::ENGAGE_THRESHOLD {
                    -1
                } else if value >= Self::ENGAGE_THRESHOLD {
                    1
                } else {
                    0
                };
                if want != 0 && want != self.x_dir {
                    // Reject stray cross-axis wobble when Y is strongly dominant
                    if (self.raw_y as i32).abs() > (value as i32).abs() * 3 / 2 {
                        return None;
                    }
                    let cooled = self
                        .last_x_release
                        .map(|t| now.saturating_duration_since(t) >= Self::REENGAGE_DEBOUNCE)
                        .unwrap_or(true)
                        && self
                            .last_x_fire
                            .map(|t| now.saturating_duration_since(t) >= Self::REENGAGE_DEBOUNCE)
                            .unwrap_or(true);
                    if !cooled {
                        return None;
                    }
                    self.x_dir = want;
                    self.last_x_fire = Some(now);
                    return Some(if want < 0 {
                        InputAction::Left
                    } else {
                        InputAction::Right
                    });
                }
            }
            SDL_CONTROLLER_AXIS_LEFTY => {
                self.raw_y = value;
                if value.unsigned_abs() <= Self::RELEASE_THRESHOLD as u16 {
                    if self.y_dir != 0 {
                        self.y_dir = 0;
                        self.last_y_release = Some(now);
                    }
                    return None;
                }
                let want = if value <= -Self::ENGAGE_THRESHOLD {
                    -1
                } else if value >= Self::ENGAGE_THRESHOLD {
                    1
                } else {
                    0
                };
                if want != 0 && want != self.y_dir {
                    // Reject stray cross-axis wobble when X is strongly dominant
                    if (self.raw_x as i32).abs() > (value as i32).abs() * 3 / 2 {
                        return None;
                    }
                    let cooled = self
                        .last_y_release
                        .map(|t| now.saturating_duration_since(t) >= Self::REENGAGE_DEBOUNCE)
                        .unwrap_or(true)
                        && self
                            .last_y_fire
                            .map(|t| now.saturating_duration_since(t) >= Self::REENGAGE_DEBOUNCE)
                            .unwrap_or(true);
                    if !cooled {
                        return None;
                    }
                    self.y_dir = want;
                    self.last_y_fire = Some(now);
                    return Some(if want < 0 {
                        InputAction::Up
                    } else {
                        InputAction::Down
                    });
                }
            }
            _ => {}
        }
        None
    }

    pub fn held_direction(&self) -> Option<InputAction> {
        let ax = (self.raw_x as i32).abs();
        let ay = (self.raw_y as i32).abs();
        if self.y_dir != 0 && (self.x_dir == 0 || ay >= ax) {
            Some(if self.y_dir < 0 {
                InputAction::Up
            } else {
                InputAction::Down
            })
        } else if self.x_dir != 0 {
            Some(if self.x_dir < 0 {
                InputAction::Left
            } else {
                InputAction::Right
            })
        } else {
            None
        }
    }
}

/// Unified directional input state supporting debounced analog stick + smooth continuous
/// hold-to-repeat across D-pad, analog stick, joy hat, and keyboard arrows (for game list,
/// PIN tumbler, and extra-time picker).
#[derive(Debug, Default)]
pub struct NavInputState {
    pub stick: AnalogStickState,
    held_button_dir: Option<InputAction>,
    active_repeat_dir: Option<InputAction>,
    next_repeat_at: Option<Instant>,
}

impl NavInputState {
    const INITIAL_REPEAT_DELAY: Duration = Duration::from_millis(380);
    const REPEAT_INTERVAL: Duration = Duration::from_millis(110);

    pub fn on_direction_pressed(&mut self, dir: InputAction, from_button: bool, now: Instant) {
        if from_button {
            self.held_button_dir = Some(dir);
        }
        self.active_repeat_dir = Some(dir);
        self.next_repeat_at = Some(now + Self::INITIAL_REPEAT_DELAY);
    }

    pub fn on_button_direction_released(&mut self, dir: InputAction) {
        if self.held_button_dir == Some(dir) {
            self.held_button_dir = None;
        }
        if self.held_button_dir.is_none() && self.stick.held_direction().is_none() {
            self.active_repeat_dir = None;
            self.next_repeat_at = None;
        }
    }

    pub fn clear_button_direction(&mut self) {
        self.held_button_dir = None;
        if self.stick.held_direction().is_none() {
            self.active_repeat_dir = None;
            self.next_repeat_at = None;
        }
    }

    pub fn update_stick_at(&mut self, axis: u8, value: i16, now: Instant) -> Option<InputAction> {
        let emitted = self.stick.update_axis_at(axis, value, now);
        if let Some(dir) = emitted {
            self.on_direction_pressed(dir, false, now);
        } else if self.held_button_dir.is_none() && self.stick.held_direction().is_none() {
            self.active_repeat_dir = None;
            self.next_repeat_at = None;
        }
        emitted
    }

    pub fn poll_repeat_at(&mut self, now: Instant) -> Option<InputAction> {
        let held = self.held_button_dir.or_else(|| self.stick.held_direction());
        let Some(dir) = held else {
            self.active_repeat_dir = None;
            self.next_repeat_at = None;
            return None;
        };
        if self.active_repeat_dir != Some(dir) {
            self.active_repeat_dir = Some(dir);
            self.next_repeat_at = Some(now + Self::INITIAL_REPEAT_DELAY);
            return None;
        }
        if let Some(due) = self.next_repeat_at {
            if now >= due {
                self.next_repeat_at = Some(now + Self::REPEAT_INTERVAL);
                return Some(dir);
            }
        }
        None
    }
}

pub fn poll_input_action(
    has_game_controller: bool,
    nav: &mut NavInputState,
) -> Option<InputAction> {
    let mut ev = SDL_Event { bytes: [0u8; 64] };
    while unsafe { SDL_PollEvent(&mut ev) } != 0 {
        let now = Instant::now();
        match ev.event_type() {
            SDL_QUIT => return Some(InputAction::QuitApp),
            SDL_KEYDOWN => {
                if ev.key_repeat() != 0 {
                    continue;
                }
                match ev.keycode() {
                    SDLK_UP => {
                        nav.on_direction_pressed(InputAction::Up, true, now);
                        return Some(InputAction::Up);
                    }
                    SDLK_DOWN => {
                        nav.on_direction_pressed(InputAction::Down, true, now);
                        return Some(InputAction::Down);
                    }
                    SDLK_LEFT => {
                        nav.on_direction_pressed(InputAction::Left, true, now);
                        return Some(InputAction::Left);
                    }
                    SDLK_RIGHT => {
                        nav.on_direction_pressed(InputAction::Right, true, now);
                        return Some(InputAction::Right);
                    }
                    SDLK_RETURN | SDLK_SPACE | SDLK_Z | SDLK_A => {
                        return Some(InputAction::Confirm)
                    }
                    SDLK_BACKSPACE | SDLK_ESCAPE | SDLK_X | SDLK_B => {
                        return Some(InputAction::Back)
                    }
                    SDLK_C => return Some(InputAction::ActionX),
                    SDLK_LSHIFT | SDLK_RSHIFT | SDLK_TAB => {
                        return Some(InputAction::ParentSelect)
                    }
                    _ => {}
                }
            }
            SDL_KEYUP => match ev.keycode() {
                SDLK_UP => nav.on_button_direction_released(InputAction::Up),
                SDLK_DOWN => nav.on_button_direction_released(InputAction::Down),
                SDLK_LEFT => nav.on_button_direction_released(InputAction::Left),
                SDLK_RIGHT => nav.on_button_direction_released(InputAction::Right),
                _ => {}
            },
            SDL_CONTROLLERBUTTONDOWN => {
                let btn = ev.controller_button();
                eprintln!("[yasumu-input] controller_btn={}", btn);
                match btn {
                    SDL_CONTROLLER_BUTTON_DPAD_UP => {
                        nav.on_direction_pressed(InputAction::Up, true, now);
                        return Some(InputAction::Up);
                    }
                    SDL_CONTROLLER_BUTTON_DPAD_DOWN => {
                        nav.on_direction_pressed(InputAction::Down, true, now);
                        return Some(InputAction::Down);
                    }
                    SDL_CONTROLLER_BUTTON_DPAD_LEFT => {
                        nav.on_direction_pressed(InputAction::Left, true, now);
                        return Some(InputAction::Left);
                    }
                    SDL_CONTROLLER_BUTTON_DPAD_RIGHT => {
                        nav.on_direction_pressed(InputAction::Right, true, now);
                        return Some(InputAction::Right);
                    }
                    SDL_CONTROLLER_BUTTON_A => return Some(InputAction::Confirm),
                    SDL_CONTROLLER_BUTTON_B => return Some(InputAction::Back),
                    SDL_CONTROLLER_BUTTON_X => return Some(InputAction::ActionX),
                    SDL_CONTROLLER_BUTTON_Y => return Some(InputAction::ActionY),
                    SDL_CONTROLLER_BUTTON_BACK | SDL_CONTROLLER_BUTTON_GUIDE => {
                        return Some(InputAction::ParentSelect)
                    }
                    _ => {}
                }
            }
            SDL_CONTROLLERBUTTONUP => match ev.controller_button() {
                SDL_CONTROLLER_BUTTON_DPAD_UP => nav.on_button_direction_released(InputAction::Up),
                SDL_CONTROLLER_BUTTON_DPAD_DOWN => {
                    nav.on_button_direction_released(InputAction::Down)
                }
                SDL_CONTROLLER_BUTTON_DPAD_LEFT => {
                    nav.on_button_direction_released(InputAction::Left)
                }
                SDL_CONTROLLER_BUTTON_DPAD_RIGHT => {
                    nav.on_button_direction_released(InputAction::Right)
                }
                _ => {}
            },
            SDL_CONTROLLERAXISMOTION => {
                if let Some(act) =
                    nav.update_stick_at(ev.controller_axis(), ev.controller_axis_value(), now)
                {
                    return Some(act);
                }
            }
            SDL_JOYHATMOTION if !has_game_controller => {
                let val = ev.joy_hat_value();
                if (val & SDL_HAT_UP) != 0 {
                    nav.on_direction_pressed(InputAction::Up, true, now);
                    return Some(InputAction::Up);
                }
                if (val & SDL_HAT_DOWN) != 0 {
                    nav.on_direction_pressed(InputAction::Down, true, now);
                    return Some(InputAction::Down);
                }
                if (val & SDL_HAT_LEFT) != 0 {
                    nav.on_direction_pressed(InputAction::Left, true, now);
                    return Some(InputAction::Left);
                }
                if (val & SDL_HAT_RIGHT) != 0 {
                    nav.on_direction_pressed(InputAction::Right, true, now);
                    return Some(InputAction::Right);
                }
                nav.clear_button_direction();
            }
            SDL_JOYBUTTONDOWN if !has_game_controller => {
                let btn = ev.controller_button();
                eprintln!("[yasumu-input] raw_joy_btn={}", btn);
                match btn {
                    2 => return Some(InputAction::Confirm),            // A on muOS-Keys
                    3 => return Some(InputAction::Back),               // B on muOS-Keys
                    4 => return Some(InputAction::ActionX),            // X on muOS-Keys
                    5 => return Some(InputAction::ActionY),            // Y on muOS-Keys
                    10 | 12 => return Some(InputAction::ParentSelect), // SELECT / MENU on muOS-Keys
                    _ => {}
                }
            }
            _ => {}
        }
    }
    None
}

/// Runs `yasumu launcher` either interactively, with `--dump-frame`, or with `--script`,
/// automatically detecting the device display resolution.
pub fn run_launcher(
    socket_path: PathBuf,
    dump_frame: Option<PathBuf>,
    script_path: Option<PathBuf>,
) -> Result<()> {
    run_launcher_with_size(socket_path, dump_frame, script_path, None, None)
}

/// Runs `yasumu launcher` with optional explicit `--width` / `--height` overrides.
pub fn run_launcher_with_size(
    socket_path: PathBuf,
    dump_frame: Option<PathBuf>,
    script_path: Option<PathBuf>,
    width: Option<u32>,
    height: Option<u32>,
) -> Result<()> {
    let (screen_w, screen_h) = resolve_screen_size(width, height);
    let mut app = LauncherApp::new_with_size(socket_path.clone(), screen_w, screen_h)?;

    if let Some(script_file) = script_path {
        let canvas = SdlCanvas::new("yasumuOS Launcher", screen_w as i32, screen_h as i32)?;
        run_launcher_script(&mut app, &canvas, &script_file)?;
        if let Some(frame_out) = dump_frame {
            app.render(&canvas);
            app.ui.save_png(&frame_out)?;
        }
        return Ok(());
    }

    if let Some(frame_out) = dump_frame {
        let canvas = SdlCanvas::new("yasumuOS Launcher", screen_w as i32, screen_h as i32)?;
        app.render(&canvas);
        app.ui.save_png(&frame_out)?;
        return Ok(());
    }

    let mut returning_from_game = false;

    while !app.should_exit {
        // Scope `canvas` so SDL2 releases DRM/KMS & Mali framebuffer before spawning RetroArch
        {
            let sdl_t = Instant::now();
            let canvas = SdlCanvas::new("yasumuOS Launcher", screen_w as i32, screen_h as i32)?;
            if returning_from_game {
                eprintln!(
                    "[yasumu-launcher] post-exit SdlCanvas::new took {}ms",
                    sdl_t.elapsed().as_millis()
                );
            }
            let mut nav = NavInputState::default();
            let mut frame_counter = 0u32;
            let mut dirty = true;
            if returning_from_game {
                app.play_return_from_game_transition(&canvas);
                returning_from_game = false;
                dirty = false;
            }
            while !app.should_exit && app.pending_game.is_none() {
                let cooling_down = app
                    .input_cooldown_until
                    .map(|until| Instant::now() < until)
                    .unwrap_or(false);
                if !cooling_down {
                    app.input_cooldown_until = None;
                }
                while let Some(action) = poll_input_action(canvas.has_game_controller, &mut nav) {
                    if cooling_down && action != InputAction::QuitApp {
                        continue;
                    }
                    app.handle_action(action);
                    dirty = true;
                    if app.pending_game.is_some() || app.should_exit {
                        break;
                    }
                }
                if !cooling_down && app.pending_game.is_none() && !app.should_exit {
                    if let Some(rep_action) = nav.poll_repeat_at(Instant::now()) {
                        app.handle_action(rep_action);
                        dirty = true;
                    }
                }
                if app.pending_game.is_some() || app.should_exit {
                    break;
                }

                frame_counter = frame_counter.wrapping_add(1);
                if frame_counter % 30 == 0 {
                    app.refresh_status();
                    dirty = true;
                }
                if app.selected_title_needs_marquee() {
                    dirty = true;
                }

                if dirty {
                    app.render(&canvas);
                    dirty = false;
                }
                unsafe {
                    SDL_Delay(33);
                }
            }

            if matches!(app.screen, UiScreen::ShuttingDown | UiScreen::ExitingToMuos) {
                // Flush the transition splash across all swapchain buffers (including
                // triple-buffered PowerVR/Mali fbdev) so tearing down SDL2 can never pan
                // back to a stale PIN or Parent Portal frame.
                app.render_to_ui();
                for _ in 0..4 {
                    canvas.present_rgba(app.ui.rgba_bytes());
                    unsafe {
                        SDL_Delay(16);
                    }
                }
                if app.pending_exit_to_muos {
                    // Tear down the portal / AP while `ExitingToMuos` stays actively presented.
                    let _ = send_ipc_request(&socket_path, &IpcRequest::RequestExitToMuos);
                    app.pending_exit_to_muos = false;
                }
            } else if !app.should_exit && app.pending_game.is_some() {
                app.play_launch_transition(&canvas);
            }
        }

        if let Some(game) = app.pending_game.take() {
            let lang = Language::from_code(&app.status.language);
            if let Some(st) = execute_retroarch_game(&socket_path, &game, lang, screen_w, screen_h)
            {
                app.apply_status(st);
            } else {
                app.refresh_status();
            }
            returning_from_game = true;
            if app.status.lock_status != LockStatus::Unlocked {
                app.input_cooldown_until = Some(Instant::now() + Duration::from_secs(2));
            }
        }
    }

    if app.pending_power_off {
        let _ = fs::write("/tmp/yasumu_poweroff", "1\n");
        let _ = send_ipc_request(&socket_path, &IpcRequest::RequestPowerOff);
        return Ok(());
    }

    if app.exit_to_muos {
        if app.pending_exit_to_muos {
            let _ = send_ipc_request(&socket_path, &IpcRequest::RequestExitToMuos);
        }
        let _ = fs::write("/tmp/yasumu_exit_to_muos", "1\n");
        let stock_mux = Path::new("/opt/muos/extra/muxlaunch");
        if stock_mux.is_file() {
            let _ = Command::new(stock_mux).status();
        }
    }

    Ok(())
}


/// Executes a deterministic UI test script:
/// - `WAIT <ms>`
/// - `PRESS <UP|DOWN|LEFT|RIGHT|A|CONFIRM|B|BACK|X|SELECT|PARENT>`
/// - `SCREENSHOT <path.png|bmp>`
/// - `REFRESH`
fn run_launcher_script(
    app: &mut LauncherApp,
    canvas: &SdlCanvas,
    script_file: &Path,
) -> Result<()> {
    let raw = fs::read_to_string(script_file)
        .with_context(|| format!("read script file {}", script_file.display()))?;

    app.render(canvas);

    for (line_no, raw_line) in raw.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let verb = parts.next().unwrap_or("").to_ascii_uppercase();
        let arg = parts.next().unwrap_or("").trim();

        match verb.as_str() {
            "WAIT" => {
                let ms = arg.parse::<u32>().unwrap_or(10).min(2000);
                unsafe {
                    SDL_Delay(ms);
                }
                app.refresh_status();
                app.render(canvas);
            }
            "REFRESH" => {
                app.refresh_status();
                app.render(canvas);
            }
            "PRESS" => {
                let act = match arg.to_ascii_uppercase().as_str() {
                    "UP" => InputAction::Up,
                    "DOWN" => InputAction::Down,
                    "LEFT" => InputAction::Left,
                    "RIGHT" => InputAction::Right,
                    "A" | "CONFIRM" | "ENTER" => InputAction::Confirm,
                    "B" | "BACK" | "CANCEL" => InputAction::Back,
                    "X" => InputAction::ActionX,
                    "Y" => InputAction::ActionY,
                    "SELECT" | "PARENT" => InputAction::ParentSelect,
                    "QUIT" => InputAction::QuitApp,
                    other => bail!("line {}: unknown PRESS button '{}'", line_no + 1, other),
                };
                app.handle_action(act);
                app.render(canvas);
            }
            "SCREENSHOT" => {
                if arg.is_empty() {
                    bail!("line {}: SCREENSHOT requires a file path", line_no + 1);
                }
                app.render(canvas);
                app.ui.save_png(Path::new(arg))?;
            }
            other => bail!("line {}: unknown script command '{}'", line_no + 1, other),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_analog_stick_deadzone_debounce_and_hysteresis() {
        let mut stick = AnalogStickState::default();
        let t0 = Instant::now();

        // Inside deadzone: no action
        assert_eq!(stick.update_axis_at(SDL_CONTROLLER_AXIS_LEFTY, 5_000, t0), None);
        assert_eq!(stick.update_axis_at(SDL_CONTROLLER_AXIS_LEFTY, 19_999, t0), None);

        // Push up past threshold -> fires once, holds without double-firing (including full i16::MIN!)
        assert_eq!(
            stick.update_axis_at(SDL_CONTROLLER_AXIS_LEFTY, -24_000, t0),
            Some(InputAction::Up)
        );
        assert_eq!(stick.update_axis_at(SDL_CONTROLLER_AXIS_LEFTY, i16::MIN, t0), None);
        assert_eq!(stick.held_direction(), Some(InputAction::Up));
        assert_eq!(stick.update_axis_at(SDL_CONTROLLER_AXIS_LEFTY, -32_767, t0), None);
        assert_eq!(stick.held_direction(), Some(InputAction::Up));
        // Partial release above hysteresis threshold -> still held
        assert_eq!(stick.update_axis_at(SDL_CONTROLLER_AXIS_LEFTY, -12_000, t0), None);
        assert_eq!(stick.update_axis_at(SDL_CONTROLLER_AXIS_LEFTY, -25_000, t0), None);

        // Release to neutral, then bounce / snap-back within 120ms debounce -> suppressed!
        let t_rel = t0 + Duration::from_millis(40);
        assert_eq!(stick.update_axis_at(SDL_CONTROLLER_AXIS_LEFTY, 2_000, t_rel), None);
        let t_bounce = t_rel + Duration::from_millis(50);
        assert_eq!(stick.update_axis_at(SDL_CONTROLLER_AXIS_LEFTY, -22_000, t_bounce), None);
        assert_eq!(stick.update_axis_at(SDL_CONTROLLER_AXIS_LEFTY, 22_000, t_bounce), None);

        // After debounce window (>120ms), pushing again fires cleanly
        let t_ok = t_rel + Duration::from_millis(130);
        assert_eq!(
            stick.update_axis_at(SDL_CONTROLLER_AXIS_LEFTY, 22_000, t_ok),
            Some(InputAction::Down)
        );
        // Return Y to neutral, wait debounce, then test X axis
        let t_y_rel = t_ok + Duration::from_millis(30);
        assert_eq!(stick.update_axis_at(SDL_CONTROLLER_AXIS_LEFTY, 0, t_y_rel), None);
        assert_eq!(
            stick.update_axis_at(SDL_CONTROLLER_AXIS_LEFTX, -22_000, t_y_rel),
            Some(InputAction::Left)
        );
        // Release X and after debounce push right
        let t_x_rel = t_y_rel + Duration::from_millis(30);
        assert_eq!(stick.update_axis_at(SDL_CONTROLLER_AXIS_LEFTX, 0, t_x_rel), None);
        let t_x_right = t_x_rel + Duration::from_millis(130);
        assert_eq!(
            stick.update_axis_at(SDL_CONTROLLER_AXIS_LEFTX, 22_000, t_x_right),
            Some(InputAction::Right)
        );
    }

    #[test]
    fn test_nav_hold_to_repeat_for_dpad_and_analog_stick() {
        let mut nav = NavInputState::default();
        let t0 = Instant::now();

        // Hold D-pad Down -> no repeat before 380ms, then repeats every 110ms
        nav.on_direction_pressed(InputAction::Down, true, t0);
        assert_eq!(nav.poll_repeat_at(t0 + Duration::from_millis(200)), None);
        assert_eq!(
            nav.poll_repeat_at(t0 + Duration::from_millis(380)),
            Some(InputAction::Down)
        );
        assert_eq!(nav.poll_repeat_at(t0 + Duration::from_millis(450)), None);
        assert_eq!(
            nav.poll_repeat_at(t0 + Duration::from_millis(490)),
            Some(InputAction::Down)
        );
        // Releasing stops repeat immediately
        nav.on_button_direction_released(InputAction::Down);
        assert_eq!(nav.poll_repeat_at(t0 + Duration::from_millis(700)), None);

        // Hold left stick full Up (i16::MIN = -32768) -> emits once on push, then repeats smoothly
        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(
            nav.update_stick_at(SDL_CONTROLLER_AXIS_LEFTY, -26_000, t1),
            Some(InputAction::Up)
        );
        assert_eq!(
            nav.update_stick_at(SDL_CONTROLLER_AXIS_LEFTY, i16::MIN, t1 + Duration::from_millis(10)),
            None
        );
        assert_eq!(nav.poll_repeat_at(t1 + Duration::from_millis(300)), None);
        assert_eq!(
            nav.poll_repeat_at(t1 + Duration::from_millis(380)),
            Some(InputAction::Up)
        );
        assert_eq!(
            nav.poll_repeat_at(t1 + Duration::from_millis(490)),
            Some(InputAction::Up)
        );
        // Returning stick to neutral stops repeat
        assert_eq!(
            nav.update_stick_at(SDL_CONTROLLER_AXIS_LEFTY, 0, t1 + Duration::from_millis(520)),
            None
        );
        assert_eq!(nav.poll_repeat_at(t1 + Duration::from_millis(800)), None);

        // Hold left stick full Left (i16::MIN = -32768) -> also repeats cleanly without wrapping
        let t2 = t1 + Duration::from_secs(1);
        assert_eq!(
            nav.update_stick_at(SDL_CONTROLLER_AXIS_LEFTX, i16::MIN, t2),
            Some(InputAction::Left)
        );
        assert_eq!(
            nav.poll_repeat_at(t2 + Duration::from_millis(380)),
            Some(InputAction::Left)
        );
    }

    #[test]
    fn test_exit_to_muos_and_power_off_defer_ipc_after_setting_transition_screen() {
        let mk_app = |screen: UiScreen| LauncherApp {
            socket_path: PathBuf::from("/tmp/nonexistent-yasumu-test.sock"),
            status: DaemonStatus {
                lock_status: LockStatus::Unlocked,
                quota_enabled: true,
                bedtime_enabled: false,
                effective_remaining_seconds: 1800,
                quota_remaining_seconds: 1800,
                played_seconds_today: 0,
                bonus_minutes_today: 0,
                on_device_bonus_used: false,
                has_pin: true,
                pin_lockout_remaining_seconds: 0,
                portal_active: true,
                portal_mode: "ap".to_string(),
                portal_url: "http://192.168.4.1".to_string(),
                wifi_ssid: "Yasumu".to_string(),
                wifi_passphrase: "pass".to_string(),
                home_wifi_ssid: None,
                language: "fr".to_string(),
                exit_to_muos_requested: false,
                battery_percent: 80,
                battery_charging: false,
                allowed_games: vec![],
            },
            screen,
            selected_index: 0,
            box_art_cache: HashMap::new(),
            ui: UiCanvas::new(640, 480),
            should_exit: false,
            exit_to_muos: false,
            pending_exit_to_muos: false,
            pending_power_off: false,
            pending_game: None,
            marquee_started_at: Instant::now(),
            input_cooldown_until: None,
        };

        // Pressing X in ParentPortal immediately switches to ExitingToMuos + exits loop
        let mut exit_app = mk_app(UiScreen::ParentPortal);
        exit_app.handle_action(InputAction::ActionX);
        assert_eq!(exit_app.screen, UiScreen::ExitingToMuos);
        assert!(exit_app.exit_to_muos);
        assert!(exit_app.pending_exit_to_muos);
        assert!(exit_app.should_exit);
        exit_app.render_to_ui();

        // Confirming PowerOffConfirm immediately switches to ShuttingDown + exits loop
        let mut power_app = mk_app(UiScreen::PowerOffConfirm);
        power_app.handle_action(InputAction::Confirm);
        assert_eq!(power_app.screen, UiScreen::ShuttingDown);
        assert!(power_app.pending_power_off);
        assert!(power_app.should_exit);
        power_app.render_to_ui();
    }
}
