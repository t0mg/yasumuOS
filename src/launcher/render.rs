use super::LauncherApp;
use crate::qrcode::QrCode;
use crate::state::{LockStatus, ON_DEVICE_BONUS_MAX_MINUTES, ON_DEVICE_BONUS_MIN_MINUTES};
use crate::ui_renderer::{
    FontKind, AMBER_GOLD, CANVAS_BASE, CRIMSON_ROSE, EMERALD_GREEN, HAIRLINE, NOCTURNE_INDIGO,
    SIGNAL_ORANGE, SURFACE_KEYCAP, SURFACE_MATTE, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};

#[derive(Debug, Clone, Copy)]
pub(super) struct GameListLayout {
    pub list_x: f32,
    pub list_w: f32,
    pub list_top: f32,
    pub row_h: f32,
    pub row_step: f32,
    pub visible_rows: usize,
    pub max_title_w: f32,
    pub right_cx: f32,
    pub box_w: f32,
    pub box_h: f32,
    pub box_y: f32,
    pub art_size_with_countdown: f32,
    pub art_y_with_countdown: f32,
    pub art_size_no_countdown: f32,
    pub art_y_no_countdown: f32,
    pub y_bar: f32,
    pub edge_margin_x: f32,
}

impl GameListLayout {
    pub fn compute(vw: f32, vh: f32) -> Self {
        let extra_w = (vw - 640.0).max(0.0);
        let extra_h = (vh - 480.0).max(0.0);
        let edge_margin_x = 28.0 + (extra_w * 0.06).min(16.0);
        let list_x = 24.0 + (extra_w * 0.06).min(16.0);
        let list_top = 78.0;
        let row_h = 48.0;
        let row_step = 54.0;
        let y_bar = vh - 38.0;

        let visible_rows = (((y_bar - 26.0) - list_top + 6.0) / row_step)
            .floor()
            .max(4.0) as usize;

        // Vertically center the right-hand timer+cover showcase within the viewport
        let box_h = 72.0;
        let combo_gap = 20.0;
        let max_art_h_with_countdown = ((y_bar - 34.0) - (list_top + box_h + combo_gap)).max(120.0);
        let art_size_with_countdown = (204.0 + (extra_w * 0.08).min(16.0))
            .min(max_art_h_with_countdown);
        let combo_h = box_h + combo_gap + art_size_with_countdown;
        let box_y = ((vh - combo_h) * 0.5)
            .max(list_top)
            .min((y_bar - 28.0) - combo_h);
        let art_y_with_countdown = box_y + box_h + combo_gap;
        let box_w = art_size_with_countdown;

        // Align the right showcase edge cleanly with the top-bar battery & bottom-bar SELECT margin
        let box_right = vw - edge_margin_x - 4.0;
        let box_left = box_right - box_w;
        let right_cx = (box_left + box_right) * 0.5;

        let gutter = 32.0 + (extra_w * 0.06).min(12.0);
        let list_w = (box_left - gutter - list_x).clamp(280.0, 520.0);
        let max_title_w = list_w - 28.0;

        let max_art_h_no_countdown = ((y_bar - 36.0) - list_top).max(140.0);
        let art_size_no_countdown = (216.0
            + (extra_w * 0.10).min(24.0)
            + (extra_h * 0.08).min(16.0))
        .min(max_art_h_no_countdown)
        .min(box_w + 24.0);
        let art_y_no_countdown = ((vh - art_size_no_countdown) * 0.5)
            .max(list_top)
            .min((y_bar - 28.0) - art_size_no_countdown);

        Self {
            list_x,
            list_w,
            list_top,
            row_h,
            row_step,
            visible_rows,
            max_title_w,
            right_cx,
            box_w,
            box_h,
            box_y,
            art_size_with_countdown,
            art_y_with_countdown,
            art_size_no_countdown,
            art_y_no_countdown,
            y_bar,
            edge_margin_x,
        }
    }
}

const MARQUEE_GAP_PX: f32 = 56.0;
const MARQUEE_SPEED_PX_S: f32 = 48.0;
const MARQUEE_HOLD_S: f32 = 1.2;

/// Snapshot captured once when launching a game so every transition frame renders in <2 ms.
pub struct LaunchTransitionState {
    pub backdrop_rgba: Vec<u8>,
    pub start_marquee_offset: f32,
    pub marquee_cycle_w: f32,
}

#[derive(Debug, Copy, Clone)]
enum TitleRenderMode {
    LiveMarquee,
    Truncated,
    FixedMarqueeOffset { offset: f32, cycle_w: f32 },
}

fn lerp_rgb(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    let ch = |x: u8, y: u8| -> u8 {
        (x as f32 + (y as f32 - x as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    (ch(a.0, b.0), ch(a.1, b.1), ch(a.2, b.2))
}

impl LauncherApp {
    fn current_marquee_offset(&self, full_w: f32, max_title_w: f32) -> (f32, f32) {
        if full_w <= max_title_w {
            return (0.0, 0.0);
        }
        let cycle_w = full_w + MARQUEE_GAP_PX;
        let scroll_s = cycle_w / MARQUEE_SPEED_PX_S;
        let period_s = MARQUEE_HOLD_S + scroll_s;
        let t = self.marquee_started_at.elapsed().as_secs_f32() % period_s;
        let offset = if t < MARQUEE_HOLD_S {
            0.0
        } else {
            (t - MARQUEE_HOLD_S) * MARQUEE_SPEED_PX_S
        };
        (offset, cycle_w)
    }

    fn game_list_start_idx(&self, visible_rows: usize) -> usize {
        if self.selected_index >= visible_rows {
            self.selected_index + 1 - visible_rows
        } else {
            0
        }
    }

    /// Renders all chrome that fades out during a game launch: ambient background, top bar,
    /// unselected rows, and bottom hardware keycaps.
    fn render_game_list_backdrop(&mut self, layout: &GameListLayout) {
        let tr = self.tr();
        let vw = self.ui.logical_width();

        self.ui.draw_ambient_bg(SIGNAL_ORANGE, 0.20);
        self.ui
            .draw_top_bar(None, self.status.battery_percent, self.status.battery_charging);

        let total_items = self.total_list_items();
        let visible_rows = layout.visible_rows;
        let start_idx = self.game_list_start_idx(visible_rows);

        for row in 0..visible_rows {
            let item_idx = start_idx + row;
            if item_idx >= total_items {
                break;
            }
            if item_idx == self.selected_index {
                continue;
            }
            let y = layout.list_top + (row as f32) * layout.row_step;
            let baseline = y + 31.0;

            if item_idx < self.status.allowed_games.len() {
                let title = self.ui.truncate_text(
                    &self.status.allowed_games[item_idx].display_title,
                    FontKind::SansRegular,
                    20.5,
                    0.01,
                    layout.max_title_w,
                );
                self.ui.draw_text(
                    &title,
                    layout.list_x + 14.0,
                    baseline,
                    FontKind::SansRegular,
                    20.5,
                    0.01,
                    TEXT_PRIMARY,
                );
            } else {
                self.ui.draw_text(
                    tr.power_off_row,
                    layout.list_x + 14.0,
                    baseline,
                    FontKind::SansRegular,
                    19.0,
                    0.01,
                    TEXT_MUTED,
                );
            }
        }

        // Flush bottom hardware button bar
        let action_verb = if self.selected_index < self.status.allowed_games.len() {
            tr.key_play
        } else {
            tr.key_confirm
        };
        let y_bar = layout.y_bar;
        self.ui
            .draw_keycap_pair(layout.edge_margin_x, y_bar, "A", action_verb);
        let right_w = self.ui.measure_keycap_pair("SELECT", tr.key_parent);
        self.ui.draw_keycap_pair(
            vw - layout.edge_margin_x - right_w,
            y_bar,
            "SELECT",
            tr.key_parent,
        );
    }

    /// Renders a selected game row at arbitrary vertical position `y`, optional opaque pill color
    /// `pill_color`, and text color `text_color`.
    fn render_selected_game_row(
        &mut self,
        layout: &GameListLayout,
        game_idx: usize,
        y: f32,
        pill_color: Option<(u8, u8, u8)>,
        text_color: (u8, u8, u8),
        mode: TitleRenderMode,
    ) {
        let Some(g) = self.status.allowed_games.get(game_idx) else {
            return;
        };
        let title_str = g.display_title.clone();
        let baseline = y + 31.0;

        if let Some(bg) = pill_color {
            self.ui.fill_rounded_rect(
                layout.list_x,
                y,
                layout.list_w,
                layout.row_h,
                10.0,
                bg,
                255,
            );
        }

        let font = FontKind::SansExtraBold;
        let size = 21.0;
        let clip_x = layout.list_x + 14.0;
        let full_w = self.ui.measure_text(&title_str, font, size, 0.01);

        if full_w > layout.max_title_w {
            match mode {
                TitleRenderMode::LiveMarquee => {
                    let (offset, cycle_w) =
                        self.current_marquee_offset(full_w, layout.max_title_w);
                    self.ui.draw_text_clipped(
                        &title_str,
                        clip_x - offset,
                        baseline,
                        font,
                        size,
                        0.01,
                        text_color,
                        clip_x,
                        y,
                        layout.max_title_w,
                        layout.row_h,
                    );
                    if offset > 0.0 {
                        self.ui.draw_text_clipped(
                            &title_str,
                            clip_x - offset + cycle_w,
                            baseline,
                            font,
                            size,
                            0.01,
                            text_color,
                            clip_x,
                            y,
                            layout.max_title_w,
                            layout.row_h,
                        );
                    }
                }
                TitleRenderMode::FixedMarqueeOffset { offset, cycle_w } => {
                    self.ui.draw_text_clipped(
                        &title_str,
                        clip_x - offset,
                        baseline,
                        font,
                        size,
                        0.01,
                        text_color,
                        clip_x,
                        y,
                        layout.max_title_w,
                        layout.row_h,
                    );
                    if offset > 0.0 && cycle_w > 0.0 {
                        self.ui.draw_text_clipped(
                            &title_str,
                            clip_x - offset + cycle_w,
                            baseline,
                            font,
                            size,
                            0.01,
                            text_color,
                            clip_x,
                            y,
                            layout.max_title_w,
                            layout.row_h,
                        );
                    }
                }
                TitleRenderMode::Truncated => {
                    let truncated = self
                        .ui
                        .truncate_text(&title_str, font, size, 0.01, layout.max_title_w);
                    self.ui
                        .draw_text(&truncated, clip_x, baseline, font, size, 0.01, text_color);
                }
            }
        } else {
            self.ui
                .draw_text(&title_str, clip_x, baseline, font, size, 0.01, text_color);
        }
    }

    /// Renders the right showcase column: active playtime timer + cover art (or cartridge/status).
    fn render_game_list_right_showcase(&mut self, layout: &GameListLayout, has_countdown: bool) {
        let tr = self.tr();
        let right_cx = layout.right_cx;

        if has_countdown {
            let rem_mins = (self.status.effective_remaining_seconds + 59) / 60;
            let timer_str = format!("{} min", rem_mins);
            let box_w = layout.box_w;
            let box_h = layout.box_h;
            let box_x = right_cx - box_w * 0.5;
            let box_y = layout.box_y;
            self.ui
                .fill_rounded_rect(box_x, box_y, box_w, box_h, 14.0, SURFACE_MATTE, 255);
            self.ui.draw_text_centered(
                &timer_str,
                right_cx,
                box_y + 49.0,
                FontKind::MonoBold,
                36.0,
                0.03,
                SIGNAL_ORANGE,
            );
        }

        if let Some(selected_game) = self.status.allowed_games.get(self.selected_index).cloned() {
            let (art_size, art_y) = if has_countdown {
                (layout.art_size_with_countdown, layout.art_y_with_countdown)
            } else {
                (layout.art_size_no_countdown, layout.art_y_no_countdown)
            };
            let art_x = right_cx - art_size * 0.5;

            let mut drew_art = false;
            if let Some(art_path) = &selected_game.box_art_path {
                let _ = self.load_box_art(art_path);
                if let Some(Some(tex)) = self.box_art_cache.get(art_path) {
                    self.ui.draw_rgba_image_rounded(
                        &tex.rgba, tex.width, tex.height, art_x, art_y, art_size, art_size, 14.0,
                    );
                    drew_art = true;
                }
            }

            if !drew_art {
                // Minimal matte cartridge silhouette (shows platform badge once on the cartridge, zero text below)
                let cw = art_size - 12.0;
                let ch = art_size;
                let cx = right_cx - cw * 0.5;
                let cy = art_y;
                self.ui
                    .fill_rounded_rect(cx, cy, cw, ch, 14.0, SURFACE_MATTE, 255);
                self.ui.fill_rounded_rect(
                    cx + 18.0,
                    cy + 24.0,
                    cw - 36.0,
                    ch * 0.52,
                    8.0,
                    CANVAS_BASE,
                    255,
                );
                self.ui.draw_text_centered(
                    &selected_game.system_badge,
                    right_cx,
                    cy + 24.0 + ch * 0.31,
                    FontKind::MonoBold,
                    28.0,
                    0.10,
                    TEXT_MUTED,
                );
                for i in 0..3 {
                    let gy = cy + ch - 46.0 + (i as f32) * 11.0;
                    self.ui
                        .draw_line(cx + 46.0, gy, cx + cw - 46.0, gy, 2.2, HAIRLINE, 255);
                }
            }
        } else if self.status.allowed_games.is_empty() {
            let cy = if has_countdown {
                layout.art_y_with_countdown + layout.art_size_with_countdown * 0.39
            } else {
                layout.art_y_no_countdown + layout.art_size_no_countdown * 0.45
            };
            self.ui.draw_text_centered(
                tr.no_games_title,
                right_cx,
                cy,
                FontKind::SansExtraBold,
                19.0,
                0.05,
                SIGNAL_ORANGE,
            );
            let (l1, l2) = wrap_title_two_lines(tr.no_games_sub, 20);
            self.ui.draw_text_centered(
                &l1,
                right_cx,
                cy + 34.0,
                FontKind::SansRegular,
                16.5,
                0.01,
                TEXT_MUTED,
            );
            if !l2.is_empty() {
                self.ui.draw_text_centered(
                    &l2,
                    right_cx,
                    cy + 58.0,
                    FontKind::SansRegular,
                    16.5,
                    0.01,
                    TEXT_MUTED,
                );
            }
        } else {
            let cy = if has_countdown {
                layout.art_y_with_countdown + layout.art_size_with_countdown * 0.39
            } else {
                layout.art_y_no_countdown + layout.art_size_no_countdown * 0.45
            };
            self.ui.draw_text_centered(
                tr.power_off_row,
                right_cx,
                cy,
                FontKind::SansExtraBold,
                22.0,
                0.02,
                TEXT_PRIMARY,
            );
            let (l1, l2) = wrap_title_two_lines(tr.power_off_desc, 22);
            self.ui.draw_text_centered(
                &l1,
                right_cx,
                cy + 34.0,
                FontKind::SansRegular,
                16.5,
                0.01,
                TEXT_MUTED,
            );
            if !l2.is_empty() {
                self.ui.draw_text_centered(
                    &l2,
                    right_cx,
                    cy + 58.0,
                    FontKind::SansRegular,
                    16.5,
                    0.01,
                    TEXT_MUTED,
                );
            }
        }
    }

    pub(super) fn render_game_list(&mut self) {
        let tr = self.tr();
        let vw = self.ui.logical_width();
        let vh = self.ui.logical_height();
        let layout = GameListLayout::compute(vw, vh);

        // When the quota system is turned off, display nothing so we don't draw attention to it.
        let has_countdown =
            self.status.quota_enabled && self.status.effective_remaining_seconds < u64::MAX;

        self.render_game_list_backdrop(&layout);

        let total_items = self.total_list_items();
        if self.selected_index < total_items {
            let start_idx = self.game_list_start_idx(layout.visible_rows);
            let selected_row = self.selected_index.saturating_sub(start_idx);
            let y = layout.list_top + (selected_row as f32) * layout.row_step;

            if self.selected_index < self.status.allowed_games.len() {
                self.render_selected_game_row(
                    &layout,
                    self.selected_index,
                    y,
                    Some(SIGNAL_ORANGE),
                    CANVAS_BASE,
                    TitleRenderMode::LiveMarquee,
                );
            } else {
                // Bottom system entry: Power Off
                let baseline = y + 31.0;
                self.ui.fill_rounded_rect(
                    layout.list_x,
                    y,
                    layout.list_w,
                    layout.row_h,
                    10.0,
                    SURFACE_KEYCAP,
                    255,
                );
                self.ui.fill_rounded_rect(
                    layout.list_x,
                    y + 9.0,
                    4.0,
                    layout.row_h - 18.0,
                    2.0,
                    SIGNAL_ORANGE,
                    255,
                );
                self.ui.draw_text(
                    tr.power_off_row,
                    layout.list_x + 16.0,
                    baseline,
                    FontKind::SansExtraBold,
                    19.5,
                    0.01,
                    TEXT_PRIMARY,
                );
            }
        }

        self.render_game_list_right_showcase(&layout, has_countdown);
    }

    /// Captures the fading backdrop and current marquee offset once so each launch-transition frame
    /// can fade to black in <2 ms without snapping a mid-scroll title.
    pub fn capture_launch_transition(&mut self) -> LaunchTransitionState {
        let layout = GameListLayout::compute(self.ui.logical_width(), self.ui.logical_height());
        let (start_marquee_offset, marquee_cycle_w) = self
            .status
            .allowed_games
            .get(self.selected_index)
            .map(|g| {
                let full_w =
                    self.ui
                        .measure_text(&g.display_title, FontKind::SansExtraBold, 21.0, 0.01);
                self.current_marquee_offset(full_w, layout.max_title_w)
            })
            .unwrap_or((0.0, 0.0));
        self.render_game_list_backdrop(&layout);
        LaunchTransitionState {
            backdrop_rgba: self.ui.rgba_bytes().to_vec(),
            start_marquee_offset,
            marquee_cycle_w,
        }
    }

    /// Renders a single frame of the minimalist launch transition (`progress` in `0.0..=1.0`):
    /// fades everything to pure black except the cover, playtime timer, and selected title,
    /// smoothly unwinds any active marquee scroll along the shortest wrap path, shifts the
    /// selected pill to black and text to light color, and glides the title to vertical center.
    pub fn render_launch_transition_frame(&mut self, state: &LaunchTransitionState, progress: f32) {
        if self.selected_index >= self.status.allowed_games.len() {
            return;
        }
        let vw = self.ui.logical_width();
        let vh = self.ui.logical_height();
        let layout = GameListLayout::compute(vw, vh);
        let has_countdown =
            self.status.quota_enabled && self.status.effective_remaining_seconds < u64::MAX;

        let t = progress.clamp(0.0, 1.0);
        let bg_ease = 1.0 - (1.0 - (t * 1.45).min(1.0)).powi(3);
        let glide_ease = 1.0 - (1.0 - t).powi(3);
        let pill_ease = 1.0 - (1.0 - (t * 1.35).min(1.0)).powi(2);
        let text_ease = 1.0 - (1.0 - (t * 1.15).min(1.0)).powi(3);

        self.ui
            .blit_darkened_rgba(&state.backdrop_rgba, 1.0 - bg_ease);
        self.render_game_list_right_showcase(&layout, has_countdown);

        let start_idx = self.game_list_start_idx(layout.visible_rows);
        let selected_row = self.selected_index.saturating_sub(start_idx);
        let start_y = layout.list_top + (selected_row as f32) * layout.row_step;
        let target_y = (vh - layout.row_h) * 0.5;
        let y = start_y + (target_y - start_y) * glide_ease;

        // Opaque pill lerping SIGNAL_ORANGE -> pure black cleanly occludes fading rows behind it
        let pill_color = if t >= 1.0 {
            None
        } else {
            Some(lerp_rgb(SIGNAL_ORANGE, (0, 0, 0), pill_ease))
        };
        let text_color = lerp_rgb(CANVAS_BASE, TEXT_PRIMARY, text_ease);

        // Smoothly unwind mid-scroll marquee via shortest path back to 0, then settle on ellipsis
        let title_mode = if state.start_marquee_offset > 0.0 && state.marquee_cycle_w > 0.0 && t < 0.98
        {
            let offset = if state.start_marquee_offset <= state.marquee_cycle_w * 0.5 {
                state.start_marquee_offset * (1.0 - glide_ease)
            } else {
                state.start_marquee_offset
                    + (state.marquee_cycle_w - state.start_marquee_offset) * glide_ease
            };
            TitleRenderMode::FixedMarqueeOffset {
                offset,
                cycle_w: state.marquee_cycle_w,
            }
        } else {
            TitleRenderMode::Truncated
        };

        self.render_selected_game_row(
            &layout,
            self.selected_index,
            y,
            pill_color,
            text_color,
            title_mode,
        );
    }

    pub(super) fn render_power_off_confirm(&mut self) {
        let tr = self.tr();
        let cx = self.ui.logical_width() * 0.5;
        let cy = self.ui.logical_height() * 0.5;
        let y_bar = self.ui.logical_height() - 40.0;

        self.ui.draw_ambient_bg(SIGNAL_ORANGE, 0.18);
        self.ui
            .draw_top_bar(None, self.status.battery_percent, self.status.battery_charging);

        self.ui.draw_text_centered(
            tr.power_off_title,
            cx,
            cy - 30.0,
            FontKind::SansExtraBold,
            42.0,
            0.05,
            SIGNAL_ORANGE,
        );
        self.ui.draw_text_centered(
            tr.power_off_confirm_q,
            cx,
            cy + 18.0,
            FontKind::SansRegular,
            21.0,
            0.01,
            TEXT_PRIMARY,
        );
        let (tip1, tip2) = wrap_title_two_lines(tr.power_off_sleep_tip, 40);
        self.ui.draw_text_centered(
            &tip1,
            cx,
            cy + 56.0,
            FontKind::SansRegular,
            17.0,
            0.01,
            TEXT_MUTED,
        );
        if !tip2.is_empty() {
            self.ui.draw_text_centered(
                &tip2,
                cx,
                cy + 82.0,
                FontKind::SansRegular,
                17.0,
                0.01,
                TEXT_MUTED,
            );
        }

        self.ui.draw_keycap_row_centered(
            &[("A", tr.power_off_row), ("B", tr.key_cancel)],
            y_bar,
            44.0,
        );
    }

    pub(super) fn render_shutdown_screen(&mut self) {
        let tr = self.tr();
        let cx = self.ui.logical_width() * 0.5;
        let cy = self.ui.logical_height() * 0.5;
        // Matches bootlogo.bmp (Y emblem + yasu in Signal Orange + muOS in Amber Gold)
        self.ui.render_splash_screen("yasumuOS");
        self.ui.draw_text_centered(
            tr.shutting_down_sub,
            cx,
            cy + 108.0,
            FontKind::SansRegular,
            19.0,
            0.02,
            TEXT_MUTED,
        );
    }

    pub(super) fn render_exiting_to_muos_screen(&mut self) {
        let tr = self.tr();
        let cx = self.ui.logical_width() * 0.5;
        let cy = self.ui.logical_height() * 0.5;
        self.ui.render_splash_screen("yasumuOS");
        self.ui.draw_text_centered(
            tr.exiting_to_muos_sub,
            cx,
            cy + 108.0,
            FontKind::SansRegular,
            19.0,
            0.02,
            TEXT_MUTED,
        );
    }

    pub(super) fn render_lock_screen(&mut self) {
        let tr = self.tr();
        let cx = self.ui.logical_width() * 0.5;
        let cy = self.ui.logical_height() * 0.5;
        let y_bar = self.ui.logical_height() - 40.0;

        let (accent, title, subtitle, left_verb) = match &self.status.lock_status {
            LockStatus::QuotaReached => (
                SIGNAL_ORANGE,
                tr.time_up_title.to_string(),
                tr.time_up_sub.to_string(),
                tr.key_parent_access,
            ),
            LockStatus::BedtimeActive { wake_time } => (
                NOCTURNE_INDIGO,
                tr.bedtime_title.to_string(),
                format!("{} {}.", tr.bedtime_sub_prefix, wake_time),
                tr.key_parent_access,
            ),
            LockStatus::ClockSyncRequired | LockStatus::TamperLocked { .. } => (
                AMBER_GOLD,
                tr.clock_sync_title.to_string(),
                tr.clock_sync_sub.to_string(),
                tr.key_set_clock,
            ),
            LockStatus::Unlocked => return,
        };

        // Full-screen obsidian radial ambient glow matching contextual state accent
        self.ui.draw_ambient_bg(accent, 0.22);
        self.ui
            .draw_top_bar(None, self.status.battery_percent, self.status.battery_charging);

        // Centered bold uppercase headline + calm subtitle (zero container boxes or badges)
        let title_size = if title.chars().count() > 14 { 40.0 } else { 46.0 };
        self.ui.draw_text_centered(
            &title,
            cx,
            cy - 10.0,
            FontKind::SansExtraBold,
            title_size,
            0.05,
            accent,
        );
        self.ui.draw_text_centered(
            &subtitle,
            cx,
            cy + 38.0,
            FontKind::SansRegular,
            21.5,
            0.01,
            TEXT_SECONDARY,
        );

        // Flush bottom hardware button prompts: Unlock (A) and Power Off (X)
        self.ui.draw_keycap_row_centered(
            &[("A", left_verb), ("X", tr.power_off_row)],
            y_bar,
            40.0,
        );
    }

    pub(super) fn render_pin_tumbler(&mut self, digits: [u8; 4], cursor: usize, error_msg: Option<&str>) {
        let tr = self.tr();
        let vw = self.ui.logical_width();
        let cx = vw * 0.5;
        let cy = self.ui.logical_height() * 0.5;
        let y_bar = self.ui.logical_height() - 40.0;

        let is_cooldown = self.status.pin_lockout_remaining_seconds > 0;
        let is_error = is_cooldown || error_msg.is_some();

        let (accent, title) = if is_error {
            (CRIMSON_ROSE, tr.pin_error_title)
        } else {
            (AMBER_GOLD, tr.pin_title)
        };

        self.ui.draw_ambient_bg(accent, 0.18);
        self.ui
            .draw_top_bar(None, self.status.battery_percent, self.status.battery_charging);

        self.ui.draw_text_centered(
            title,
            cx,
            cy - 102.0,
            FontKind::SansExtraBold,
            34.0,
            0.05,
            accent,
        );

        // 4 clean matte rounded tumblers centered horizontally
        let box_w = 78.0f32;
        let box_h = 92.0f32;
        let gap = 20.0f32;
        let total_w = box_w * 4.0 + gap * 3.0;
        let start_x = (vw - total_w) * 0.5;
        let box_y = cy - 52.0;

        for (i, &digit) in digits.iter().enumerate() {
            let bx = start_x + (i as f32) * (box_w + gap);
            // The selected digit stays marked after a wrong PIN too (in the error colour).
            let is_active = i == cursor;

            self.ui
                .fill_rounded_rect(bx, box_y, box_w, box_h, 14.0, SURFACE_MATTE, 255);

            if is_active {
                self.ui
                    .fill_rounded_rect(bx, box_y, box_w, box_h, 14.0, accent, 46);
                self.ui
                    .stroke_rounded_rect(bx, box_y, box_w, box_h, 14.0, 3.2, accent, 255);
                // Crisp vector ▲ and ▼ carets above & below active tumbler
                let tcx = bx + box_w * 0.5;
                self.ui.fill_triangle(
                    (tcx, box_y - 16.0),
                    (tcx - 9.0, box_y - 5.0),
                    (tcx + 9.0, box_y - 5.0),
                    accent,
                    255,
                );
                self.ui.fill_triangle(
                    (tcx, box_y + box_h + 16.0),
                    (tcx - 9.0, box_y + box_h + 5.0),
                    (tcx + 9.0, box_y + box_h + 5.0),
                    accent,
                    255,
                );
            } else if is_error {
                self.ui
                    .stroke_rounded_rect(bx, box_y, box_w, box_h, 14.0, 1.6, CRIMSON_ROSE, 210);
            } else {
                self.ui
                    .stroke_rounded_rect(bx, box_y, box_w, box_h, 14.0, 1.2, HAIRLINE, 255);
            }

            let d_str = digit.to_string();
            let digit_color = if is_error && !is_active {
                (252, 165, 165)
            } else {
                TEXT_PRIMARY
            };
            self.ui.draw_text_centered(
                &d_str,
                bx + box_w * 0.5,
                box_y + 60.0,
                FontKind::MonoBold,
                42.0,
                0.0,
                digit_color,
            );
        }

        if is_cooldown {
            let msg = format!(
                "{} {}s.",
                tr.pin_cooldown_prefix, self.status.pin_lockout_remaining_seconds
            );
            self.ui.draw_text_centered(
                &msg,
                cx,
                cy + 96.0,
                FontKind::SansRegular,
                18.5,
                0.01,
                CRIMSON_ROSE,
            );
        } else if let Some(err) = error_msg {
            self.ui.draw_text_centered(
                err,
                cx,
                cy + 96.0,
                FontKind::SansRegular,
                18.5,
                0.01,
                CRIMSON_ROSE,
            );
        }

        self.ui.draw_keycap_row_centered(
            &[
                ("UP/DN", tr.key_digit),
                ("L/R", tr.key_move),
                ("A", tr.key_confirm),
                ("B", tr.key_back),
            ],
            y_bar,
            16.0,
        );
    }

    pub(super) fn render_parent_portal(&mut self) {
        let tr = self.tr();
        let vw = self.ui.logical_width();
        let vh = self.ui.logical_height();
        let cx = vw * 0.5;
        let cy = vh * 0.5;
        let y_bar = vh - 40.0;
        let v_shift = (vh - 480.0).max(0.0) * 0.35;

        self.ui.draw_ambient_bg(EMERALD_GREEN, 0.16);
        self.ui
            .draw_top_bar(None, self.status.battery_percent, self.status.battery_charging);

        let show_extra_time = self.can_open_extra_time();

        if self.status.portal_mode == "connecting" {
            self.ui.draw_text_centered(
                tr.portal_connecting_title,
                cx,
                cy - 20.0,
                FontKind::SansExtraBold,
                34.0,
                0.05,
                EMERALD_GREEN,
            );
            let sub = if let Some(hs) = &self.status.home_wifi_ssid {
                format!("{} {}", tr.portal_trying_home, hs)
            } else {
                format!("{} {}", tr.portal_starting_ap, self.status.wifi_ssid)
            };
            self.ui.draw_text_centered(
                &sub,
                cx,
                cy + 28.0,
                FontKind::SansRegular,
                20.0,
                0.01,
                TEXT_SECONDARY,
            );
            if show_extra_time {
                self.ui.draw_keycap_row_centered(
                    &[
                        ("A", tr.key_extra_time),
                        ("B", tr.key_close_portal),
                        ("X", tr.key_exit_muos),
                    ],
                    y_bar,
                    24.0,
                );
            } else {
                self.ui.draw_keycap_row_centered(
                    &[("B", tr.key_close_portal), ("X", tr.key_exit_muos)],
                    y_bar,
                    28.0,
                );
            }
            return;
        }

        // Bold emerald headline
        self.ui.draw_text_centered(
            tr.portal_title,
            cx,
            106.0 + v_shift,
            FontKind::SansExtraBold,
            36.0,
            0.05,
            EMERALD_GREEN,
        );

        if self.status.portal_mode == "home_wifi" {
            // Centered Home Wi-Fi LAN IP QR screen (zero redundant frames)
            let heading = self
                .status
                .home_wifi_ssid
                .as_deref()
                .map(|s| format!("{} : {}", tr.portal_home_heading, s))
                .unwrap_or_else(|| tr.portal_home_heading.to_string());
            self.ui.draw_text_centered(
                &heading,
                cx,
                142.0 + v_shift,
                FontKind::MonoBold,
                16.5,
                0.08,
                EMERALD_GREEN,
            );

            let url_qr = QrCode::encode_text(&self.status.portal_url);
            self.ui.draw_qr_tile(&url_qr, cx, 246.0 + v_shift, 5.5, 12.0);

            self.ui.draw_text_centered(
                &self.status.portal_url,
                cx,
                362.0 + v_shift,
                FontKind::MonoRegular,
                17.5,
                0.02,
                TEXT_PRIMARY,
            );
            self.ui.draw_text_centered(
                tr.portal_clock_sync_note,
                cx,
                394.0 + v_shift,
                FontKind::SansRegular,
                15.0,
                0.01,
                TEXT_MUTED,
            );

            if show_extra_time {
                self.ui.draw_keycap_row_centered(
                    &[
                        ("A", tr.key_extra_time),
                        ("B", tr.key_close_portal),
                        ("Y", tr.key_offline_ap),
                        ("X", tr.key_exit_muos),
                    ],
                    y_bar,
                    18.0,
                );
            } else {
                self.ui.draw_keycap_row_centered(
                    &[
                        ("B", tr.key_close_portal),
                        ("Y", tr.key_offline_ap),
                        ("X", tr.key_exit_muos),
                    ],
                    y_bar,
                    22.0,
                );
            }
            return;
        }

        // Local Wi-Fi Mode — clean minimal two-column layout constrained to a cohesive max width
        let content_w = vw.min(720.0);
        let content_left = (vw - content_w) * 0.5;
        self.ui.draw_line(
            cx,
            146.0 + v_shift,
            cx,
            348.0 + v_shift,
            1.0,
            HAIRLINE,
            255,
        );

        // Left column: Local Wi-Fi credentials (flush, zero nested box)
        let left_x = content_left + 40.0;
        self.ui.draw_text(
            tr.portal_ap_heading,
            left_x,
            174.0 + v_shift,
            FontKind::MonoBold,
            16.0,
            0.10,
            EMERALD_GREEN,
        );
        self.ui.draw_text(
            tr.portal_network_label,
            left_x,
            212.0 + v_shift,
            FontKind::SansRegular,
            17.5,
            0.01,
            TEXT_MUTED,
        );
        self.ui.draw_text(
            &self.status.wifi_ssid,
            left_x,
            246.0 + v_shift,
            FontKind::MonoBold,
            24.5,
            0.02,
            TEXT_PRIMARY,
        );
        self.ui.draw_text(
            tr.portal_password_label,
            left_x,
            290.0 + v_shift,
            FontKind::SansRegular,
            17.5,
            0.01,
            TEXT_MUTED,
        );
        self.ui.draw_text(
            &self.status.wifi_passphrase,
            left_x,
            324.0 + v_shift,
            FontKind::MonoBold,
            24.5,
            0.02,
            EMERALD_GREEN,
        );

        // Right column: Crisp scannable Wi-Fi QR tile + fallback URL below
        let right_cx = cx + (content_w * 0.5) * 0.48;
        let wifi_payload = format!(
            "WIFI:T:WPA;S:{};P:{};;",
            self.status.wifi_ssid, self.status.wifi_passphrase
        );
        let wifi_qr = QrCode::encode_text(&wifi_payload);
        let module_px = if wifi_qr.size >= 33 { 4.2 } else { 4.8 };
        self.ui
            .draw_qr_tile(&wifi_qr, right_cx, 232.0 + v_shift, module_px, 12.0);

        self.ui.draw_text_centered(
            &self.status.portal_url,
            right_cx,
            348.0 + v_shift,
            FontKind::MonoRegular,
            16.5,
            0.01,
            TEXT_MUTED,
        );

        // Calm centered sync note + bottom hardware buttons
        self.ui.draw_text_centered(
            tr.portal_clock_sync_note,
            cx,
            394.0 + v_shift,
            FontKind::SansRegular,
            15.0,
            0.01,
            TEXT_MUTED,
        );

        if show_extra_time {
            self.ui.draw_keycap_row_centered(
                &[
                    ("A", tr.key_extra_time),
                    ("B", tr.key_close_portal),
                    ("X", tr.key_exit_muos),
                ],
                y_bar,
                24.0,
            );
        } else {
            self.ui.draw_keycap_row_centered(
                &[("B", tr.key_close_portal), ("X", tr.key_exit_muos)],
                y_bar,
                32.0,
            );
        }
    }

    pub(super) fn render_extra_time(&mut self, minutes: u32) {
        let tr = self.tr();
        let vw = self.ui.logical_width();
        let vh = self.ui.logical_height();
        let cx = vw * 0.5;
        let cy = vh * 0.5;
        let y_bar = vh - 40.0;
        let max_note_w = vw.min(640.0) - 96.0;

        self.ui.draw_ambient_bg(AMBER_GOLD, 0.18);
        self.ui
            .draw_top_bar(None, self.status.battery_percent, self.status.battery_charging);

        if self.status.on_device_bonus_used {
            self.ui.draw_text_centered(
                tr.extra_time_title,
                cx,
                cy - 36.0,
                FontKind::SansExtraBold,
                38.0,
                0.05,
                AMBER_GOLD,
            );
            self.ui.draw_text_centered(
                tr.extra_time_used_title,
                cx,
                cy + 14.0,
                FontKind::SansRegular,
                21.0,
                0.01,
                TEXT_PRIMARY,
            );
            let (l1, l2) = self.wrap_text_two_lines_px(
                tr.extra_time_used_sub,
                FontKind::SansRegular,
                17.5,
                0.01,
                max_note_w,
            );
            self.ui.draw_text_centered(
                &l1,
                cx,
                cy + 54.0,
                FontKind::SansRegular,
                17.5,
                0.01,
                TEXT_MUTED,
            );
            if !l2.is_empty() {
                self.ui.draw_text_centered(
                    &l2,
                    cx,
                    cy + 78.0,
                    FontKind::SansRegular,
                    17.5,
                    0.01,
                    TEXT_MUTED,
                );
            }
            self.ui
                .draw_keycap_row_centered(&[("B", tr.key_back)], y_bar, 32.0);
            return;
        }

        // Armed emergency fuse: centered Amber Gold tumbler matching the PIN screen
        self.ui.draw_text_centered(
            tr.extra_time_title,
            cx,
            cy - 102.0,
            FontKind::SansExtraBold,
            34.0,
            0.05,
            AMBER_GOLD,
        );

        let value_str = format!("+{}{}", minutes, tr.extra_time_unit);
        let text_w = self
            .ui
            .measure_text(&value_str, FontKind::MonoBold, 40.0, 0.01);
        let box_w = (text_w + 68.0).max(220.0);
        let box_h = 96.0f32;
        let box_x = cx - box_w * 0.5;
        let box_y = cy - 52.0;

        self.ui
            .fill_rounded_rect(box_x, box_y, box_w, box_h, 14.0, SURFACE_MATTE, 255);
        self.ui
            .fill_rounded_rect(box_x, box_y, box_w, box_h, 14.0, AMBER_GOLD, 46);
        self.ui
            .stroke_rounded_rect(box_x, box_y, box_w, box_h, 14.0, 3.2, AMBER_GOLD, 255);

        let up_alpha = if minutes < ON_DEVICE_BONUS_MAX_MINUTES {
            255
        } else {
            64
        };
        let dn_alpha = if minutes > ON_DEVICE_BONUS_MIN_MINUTES {
            255
        } else {
            64
        };
        self.ui.fill_triangle(
            (cx, box_y - 16.0),
            (cx - 9.0, box_y - 5.0),
            (cx + 9.0, box_y - 5.0),
            AMBER_GOLD,
            up_alpha,
        );
        self.ui.fill_triangle(
            (cx, box_y + box_h + 16.0),
            (cx - 9.0, box_y + box_h + 5.0),
            (cx + 9.0, box_y + box_h + 5.0),
            AMBER_GOLD,
            dn_alpha,
        );

        self.ui.draw_text_centered(
            &value_str,
            cx,
            box_y + 62.0,
            FontKind::MonoBold,
            40.0,
            0.01,
            TEXT_PRIMARY,
        );

        let (n1, n2) = self.wrap_text_two_lines_px(
            tr.extra_time_note,
            FontKind::SansRegular,
            17.5,
            0.01,
            max_note_w,
        );
        self.ui.draw_text_centered(
            &n1,
            cx,
            cy + 94.0,
            FontKind::SansRegular,
            17.5,
            0.01,
            TEXT_MUTED,
        );
        if !n2.is_empty() {
            self.ui.draw_text_centered(
                &n2,
                cx,
                cy + 118.0,
                FontKind::SansRegular,
                17.5,
                0.01,
                TEXT_MUTED,
            );
        }

        self.ui.draw_keycap_row_centered(
            &[
                ("UP/DN", tr.key_amount),
                ("A", tr.key_confirm),
                ("B", tr.key_back),
            ],
            y_bar,
            28.0,
        );
    }

    /// Wraps `text` into at most two balanced lines fitting within `max_width_px`.
    /// Splits on whitespace for Latin text and on character boundaries for CJK text.
    fn wrap_text_two_lines_px(
        &self,
        text: &str,
        font: FontKind,
        size_px: f32,
        tracking_em: f32,
        max_width_px: f32,
    ) -> (String, String) {
        if self.ui.measure_text(text, font, size_px, tracking_em) <= max_width_px {
            return (text.to_string(), String::new());
        }
        if text.contains(char::is_whitespace) {
            let words: Vec<&str> = text.split_whitespace().collect();
            let mut best_split = 0usize;
            for i in 1..words.len() {
                let l1 = words[..i].join(" ");
                let l2 = words[i..].join(" ");
                let w1 = self.ui.measure_text(&l1, font, size_px, tracking_em);
                let w2 = self.ui.measure_text(&l2, font, size_px, tracking_em);
                if w1 <= max_width_px && w2 <= max_width_px {
                    // Pick the most balanced split that keeps both lines within max_width_px
                    if best_split == 0 {
                        best_split = i;
                    } else {
                        let prev_l1 = words[..best_split].join(" ");
                        let prev_l2 = words[best_split..].join(" ");
                        let prev_diff = (self.ui.measure_text(&prev_l1, font, size_px, tracking_em)
                            - self.ui.measure_text(&prev_l2, font, size_px, tracking_em))
                        .abs();
                        if (w1 - w2).abs() < prev_diff {
                            best_split = i;
                        }
                    }
                }
            }
            if best_split > 0 {
                return (words[..best_split].join(" "), words[best_split..].join(" "));
            }
            // Fallback greedy word wrap
            let mut line1 = String::new();
            let mut line2 = String::new();
            for word in words {
                let cand = if line1.is_empty() {
                    word.to_string()
                } else {
                    format!("{} {}", line1, word)
                };
                if line2.is_empty()
                    && self.ui.measure_text(&cand, font, size_px, tracking_em) <= max_width_px
                {
                    line1 = cand;
                } else {
                    if !line2.is_empty() {
                        line2.push(' ');
                    }
                    line2.push_str(word);
                }
            }
            return (line1, line2);
        }

        // Character-level balanced split for CJK strings without spaces
        let chars: Vec<char> = text.chars().collect();
        let mid = chars.len() / 2;
        let l1: String = chars[..mid].iter().collect();
        let l2: String = chars[mid..].iter().collect();
        (l1, l2)
    }
}

fn wrap_title_two_lines(title: &str, max_chars: usize) -> (String, String) {
    if title.chars().count() <= max_chars {
        return (title.to_string(), String::new());
    }
    let mut line1 = String::new();
    let mut line2 = String::new();
    for word in title.split_whitespace() {
        let candidate = if line1.is_empty() {
            word.to_string()
        } else {
            format!("{} {}", line1, word)
        };
        if line2.is_empty() && candidate.chars().count() <= max_chars {
            line1 = candidate;
        } else {
            let candidate2 = if line2.is_empty() {
                word.to_string()
            } else {
                format!("{} {}", line2, word)
            };
            line2 = candidate2.chars().take(max_chars).collect();
        }
    }
    if line1.is_empty() {
        let chars: Vec<char> = title.chars().collect();
        line1 = chars.iter().take(max_chars).collect();
        line2 = chars.iter().skip(max_chars).take(max_chars).collect();
    }
    (line1, line2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_renderer::UiCanvas;

    #[test]
    fn test_game_list_layout_invariants_across_aspect_ratios() {
        let resolutions = [
            (640, 480),   // 4:3 (RG35XXSP)
            (720, 480),   // 3:2 (RG34XX / RG34XXSP)
            (720, 720),   // 1:1 (RG CubeXX)
            (1024, 768),  // 4:3 HiDPI (TrimUI Brick)
            (1280, 720),  // 16:9 (TrimUI Smart Pro)
            (1920, 1080), // 16:9 FHD (RG Vita Pro)
        ];

        for (w, h) in resolutions {
            let ui = UiCanvas::new(w, h);
            let vw = ui.logical_width();
            let vh = ui.logical_height();
            let lay = GameListLayout::compute(vw, vh);

            // List stays clear of right panel and bottom keycap bar
            let list_right = lay.list_x + lay.list_w;
            let right_box_left = lay.right_cx - lay.box_w * 0.5;
            let right_box_right = lay.right_cx + lay.box_w * 0.5;
            assert!(
                right_box_left > list_right + 12.0,
                "{}x{}: right box overlaps list ({} <= {})",
                w,
                h,
                right_box_left,
                list_right
            );
            assert!(
                right_box_right < vw - 12.0,
                "{}x{}: right box overflows viewport ({} >= {})",
                w,
                h,
                right_box_right,
                vw
            );

            // Art stays above bottom bar in both countdown and non-countdown modes
            assert!(
                lay.art_y_with_countdown + lay.art_size_with_countdown < lay.y_bar - 18.0,
                "{}x{}: countdown art overlaps bottom bar",
                w,
                h
            );
            assert!(
                lay.art_y_no_countdown + lay.art_size_no_countdown < lay.y_bar - 18.0,
                "{}x{}: art overlaps bottom bar",
                w,
                h
            );

            // Last visible row stays above bottom bar
            let last_row_bottom =
                lay.list_top + ((lay.visible_rows - 1) as f32) * lay.row_step + lay.row_h;
            assert!(
                last_row_bottom < lay.y_bar - 16.0,
                "{}x{}: last row ({}) overlaps bottom bar ({})",
                w,
                h,
                last_row_bottom,
                lay.y_bar
            );
        }

        // Exact baseline verification at 640x480
        let base = GameListLayout::compute(640.0, 480.0);
        assert_eq!(base.list_x, 24.0);
        assert_eq!(base.list_w, 348.0);
        assert_eq!(base.right_cx, 506.0);
        assert_eq!(base.visible_rows, 6);
        assert_eq!(base.box_y, 92.0);
        assert_eq!(base.art_size_with_countdown, 204.0);
        assert_eq!(base.art_y_with_countdown, 184.0);

        // Square 1:1 (720x720 -> 640x640 logical) fits more rows cleanly
        let sq = GameListLayout::compute(640.0, 640.0);
        assert!(sq.visible_rows >= 8, "expected >=8 rows on 1:1, got {}", sq.visible_rows);
    }

    #[test]
    fn test_launch_transition_fades_chrome_and_centers_selected_title() {
        use crate::ipc::DaemonStatus;
        use crate::launcher::UiScreen;
        use crate::roms::DiscoveredGame;
        use crate::ui_renderer::UiCanvas;
        use std::collections::HashMap;
        use std::path::PathBuf;
        use std::time::Instant;

        let make_game = |id: &str, title: &str, sys: &str| DiscoveredGame {
            id: id.to_string(),
            display_title: title.to_string(),
            default_title: title.to_string(),
            custom_title: None,
            system_badge: sys.to_string(),
            rom_path: format!("/roms/{}/{}.gba", sys, id),
            core_so: "mgba_libretro.so".to_string(),
            core_override: None,
            box_art_path: None,
            allowed: true,
        };

        let status = DaemonStatus {
            lock_status: LockStatus::Unlocked,
            quota_enabled: true,
            bedtime_enabled: false,
            effective_remaining_seconds: 2700,
            quota_remaining_seconds: 2700,
            played_seconds_today: 900,
            bonus_minutes_today: 0,
            on_device_bonus_used: false,
            has_pin: true,
            pin_lockout_remaining_seconds: 0,
            portal_active: false,
            portal_mode: String::new(),
            portal_url: String::new(),
            wifi_ssid: String::new(),
            wifi_passphrase: String::new(),
            home_wifi_ssid: None,
            language: "en".to_string(),
            exit_to_muos_requested: false,
            battery_percent: 82,
            battery_charging: false,
            allowed_games: vec![
                make_game("minish", "The Legend of Zelda: The Minish Cap", "GBA"),
                make_game("metroid", "Metroid Fusion", "GBA"),
                make_game("kirby", "Kirby: Nightmare in Dream Land", "GBA"),
                make_game("pokemon", "Pokemon Emerald", "GBA"),
            ],
        };

        let mut app = LauncherApp {
            socket_path: PathBuf::from("/tmp/unused.sock"),
            status,
            screen: UiScreen::MainOrLock,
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

        let state = app.capture_launch_transition();
        let pixel_at = |canvas: &UiCanvas, x: u32, y: u32| -> (u8, u8, u8, u8) {
            let idx = ((y * canvas.width + x) * 4) as usize;
            let d = canvas.rgba_bytes();
            (d[idx], d[idx + 1], d[idx + 2], d[idx + 3])
        };

        // At t = 0.0: orange pill visible at row 0 (y=78..126), right timer already centered at y=92..164
        app.render_launch_transition_frame(&state, 0.0);
        let pill_t0 = pixel_at(&app.ui, 30, 84);
        assert_eq!((pill_t0.0, pill_t0.1, pill_t0.2), SIGNAL_ORANGE);
        let timer_t0 = pixel_at(&app.ui, 420, 102);
        assert_eq!((timer_t0.0, timer_t0.1, timer_t0.2), SURFACE_MATTE);

        // Optional preview frame dump for visual review
        if let Ok(dir) = std::env::var("YASUMU_DUMP_LAUNCH_PREVIEW_DIR") {
            let dir = PathBuf::from(dir);
            let _ = std::fs::create_dir_all(&dir);
            for (label, t) in [("t000", 0.0f32), ("t035", 0.35), ("t070", 0.70), ("t100", 1.0)] {
                app.render_launch_transition_frame(&state, t);
                let _ = app.ui.save_png(&dir.join(format!("launch_{}.png", label)));
            }
        }

        // At t = 1.0: backdrop/top-bar/row-0/bottom-bar are pure black, right timer+cover stays
        // stationary at y=92..388, and title is centered at y=216..264
        app.render_launch_transition_frame(&state, 1.0);
        assert_eq!(pixel_at(&app.ui, 10, 10), (0, 0, 0, 255)); // faded top-left background
        assert_eq!(pixel_at(&app.ui, 30, 84), (0, 0, 0, 255)); // row 0 pill faded away
        assert_eq!(pixel_at(&app.ui, 40, 446), (0, 0, 0, 255)); // faded bottom keycap bar
        assert_eq!(pixel_at(&app.ui, 420, 84), (0, 0, 0, 255)); // above centered timer (y=92) is pure black

        // Vertically centered timer pill (y=92..164) & cover/cartridge (y=184..388) stay full brightness
        let timer_bg = pixel_at(&app.ui, 420, 102);
        assert_eq!((timer_bg.0, timer_bg.1, timer_bg.2), SURFACE_MATTE);
        let cover_bg = pixel_at(&app.ui, 430, 194);
        assert_eq!((cover_bg.0, cover_bg.1, cover_bg.2), SURFACE_MATTE);

        // Centered selected title (y = 216..264, x = 38..340) contains bright TEXT_PRIMARY pixels
        let mut bright_title_pixels = 0usize;
        for y in 225..258 {
            for x in 38..340 {
                let (r, g, b, _) = pixel_at(&app.ui, x, y);
                if r > 200 && g > 200 && b > 200 {
                    bright_title_pixels += 1;
                }
            }
        }
        assert!(
            bright_title_pixels > 150,
            "expected centered light-colored title pixels at t=1.0, got {}",
            bright_title_pixels
        );

        // Verify mid-scroll marquee capture records a non-zero offset and settles cleanly to identical t=1.0 frame
        let final_without_scroll = app.ui.rgba_bytes().to_vec();
        app.marquee_started_at = Instant::now() - std::time::Duration::from_secs(3);
        let scrolled_state = app.capture_launch_transition();
        assert!(
            scrolled_state.start_marquee_offset > 0.0 && scrolled_state.marquee_cycle_w > 0.0,
            "expected non-zero marquee offset after 3s elapsed"
        );
        app.render_launch_transition_frame(&scrolled_state, 0.35);
        app.render_launch_transition_frame(&scrolled_state, 1.0);
        assert_eq!(app.ui.rgba_bytes(), final_without_scroll.as_slice());
    }

    #[test]
    fn test_portal_and_extra_time_footer_fit_all_languages() {
        use crate::i18n::{strings, Language};
        use crate::ui_renderer::UiCanvas;

        let ui = UiCanvas::new(640, 480);
        for lang in [
            Language::En,
            Language::Fr,
            Language::Es,
            Language::De,
            Language::Ja,
            Language::Zh,
        ] {
            let tr = strings(lang);
            let home_pairs = [
                ("A", tr.key_extra_time),
                ("B", tr.key_close_portal),
                ("Y", tr.key_offline_ap),
                ("X", tr.key_exit_muos),
            ];
            let (home_w, home_gap) = ui.measure_keycap_row_width(&home_pairs, 18.0);
            assert!(
                home_w <= 616.0,
                "lang={} Home Wi-Fi 4-button footer too wide ({:.1}px, gap={:.1}px)",
                lang.code(),
                home_w,
                home_gap
            );
            assert!(
                home_gap >= 10.0,
                "lang={} Home Wi-Fi footer gap too tight ({:.1}px)",
                lang.code(),
                home_gap
            );

            let extra_pairs = [
                ("UP/DN", tr.key_amount),
                ("A", tr.key_confirm),
                ("B", tr.key_back),
            ];
            let (extra_w, _) = ui.measure_keycap_row_width(&extra_pairs, 28.0);
            assert!(
                extra_w <= 616.0,
                "lang={} Extra Time footer too wide ({:.1}px)",
                lang.code(),
                extra_w
            );

            // Optional preview frame dump for visual review across all 6 languages
            if let Ok(dir) = std::env::var("YASUMU_DUMP_EXTRA_TIME_PREVIEW_DIR") {
                use crate::ipc::DaemonStatus;
                use crate::launcher::UiScreen;
                use std::collections::HashMap;
                use std::path::PathBuf;
                use std::time::Instant;

                let dir = PathBuf::from(dir);
                let _ = std::fs::create_dir_all(&dir);
                let mut app = LauncherApp {
                    socket_path: PathBuf::from("/tmp/unused.sock"),
                    status: DaemonStatus {
                        lock_status: LockStatus::QuotaReached,
                        quota_enabled: true,
                        bedtime_enabled: true,
                        effective_remaining_seconds: 0,
                        quota_remaining_seconds: 0,
                        played_seconds_today: 2700,
                        bonus_minutes_today: 0,
                        on_device_bonus_used: false,
                        has_pin: true,
                        pin_lockout_remaining_seconds: 0,
                        portal_active: true,
                        portal_mode: "home_wifi".to_string(),
                        portal_url: "http://192.168.1.42".to_string(),
                        wifi_ssid: "Yasumu".to_string(),
                        wifi_passphrase: "xdWraPxswu".to_string(),
                        home_wifi_ssid: Some("HomeWiFi".to_string()),
                        language: lang.code().to_string(),
                        exit_to_muos_requested: false,
                        battery_percent: 88,
                        battery_charging: false,
                        allowed_games: vec![],
                    },
                    screen: UiScreen::ParentPortal,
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

                // 1. Portal Home Wi-Fi (4-button footer check)
                app.render_to_ui();
                let _ = app
                    .ui
                    .save_png(&dir.join(format!("portal_home_{}.png", lang.code())));

                // 2. Portal Local AP
                app.status.portal_mode = "ap".to_string();
                app.status.portal_url = "http://192.168.4.1".to_string();
                app.render_to_ui();
                let _ = app
                    .ui
                    .save_png(&dir.join(format!("portal_ap_{}.png", lang.code())));

                // 3. Extra Time armed (+15 min default)
                app.screen = UiScreen::ExtraTime { minutes: 15 };
                app.render_to_ui();
                let _ = app
                    .ui
                    .save_png(&dir.join(format!("extra_armed_{}.png", lang.code())));

                // 4. Extra Time blown fuse
                app.status.on_device_bonus_used = true;
                app.render_to_ui();
                let _ = app
                    .ui
                    .save_png(&dir.join(format!("extra_blown_{}.png", lang.code())));

                if lang == Language::En {
                    // 5. Extra Time at 60 min max (to inspect dimmed ▲ caret)
                    app.status.on_device_bonus_used = false;
                    app.screen = UiScreen::ExtraTime { minutes: 60 };
                    app.render_to_ui();
                    let _ = app.ui.save_png(&dir.join("extra_max_en.png"));

                    // 6. Portal Connecting state with (A) Extra Time
                    app.status.portal_mode = "connecting".to_string();
                    app.screen = UiScreen::ParentPortal;
                    app.render_to_ui();
                    let _ = app.ui.save_png(&dir.join("portal_connecting_en.png"));
                }
            }
        }
    }
}

