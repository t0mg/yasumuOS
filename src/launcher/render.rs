use super::LauncherApp;
use crate::qrcode::QrCode;
use crate::state::LockStatus;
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

        // Keep the top of the countdown pill flush with the top game row and match pill & cover widths
        let box_h = 72.0;
        let box_y = list_top;
        let art_y_with_countdown = box_y + box_h + 20.0;
        let max_art_h_with_countdown = ((y_bar - 34.0) - art_y_with_countdown).max(120.0);
        let art_size_with_countdown = (204.0 + (extra_w * 0.08).min(16.0))
            .min(max_art_h_with_countdown);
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
        let art_y_no_countdown =
            list_top + (((y_bar - 38.0) - list_top - art_size_no_countdown) * 0.5).max(0.0);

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

impl LauncherApp {
    pub(super) fn render_game_list(&mut self) {
        let tr = self.tr();
        let vw = self.ui.logical_width();
        let vh = self.ui.logical_height();
        let layout = GameListLayout::compute(vw, vh);

        // When the quota system is turned off, display nothing so we don't draw attention to it.
        let has_countdown =
            self.status.quota_enabled && self.status.effective_remaining_seconds < u64::MAX;

        self.ui.draw_ambient_bg(SIGNAL_ORANGE, 0.20);
        self.ui
            .draw_top_bar(None, self.status.battery_percent, self.status.battery_charging);

        // Left column: flush vertical game list — larger handheld-friendly typography, no platform clutter
        let total_items = self.total_list_items();
        let visible_rows = layout.visible_rows;
        let start_idx = if self.selected_index >= visible_rows {
            self.selected_index + 1 - visible_rows
        } else {
            0
        };

        let list_x = layout.list_x;
        let list_w = layout.list_w;
        let row_h = layout.row_h;
        let row_step = layout.row_step;
        let list_top = layout.list_top;
        let max_title_w = layout.max_title_w;

        for row in 0..visible_rows {
            let item_idx = start_idx + row;
            if item_idx >= total_items {
                break;
            }
            let y = list_top + (row as f32) * row_step;
            let is_selected = item_idx == self.selected_index;
            let baseline = y + 31.0;

            if item_idx < self.status.allowed_games.len() {
                let g = &self.status.allowed_games[item_idx];
                if is_selected {
                    self.ui
                        .fill_rounded_rect(list_x, y, list_w, row_h, 10.0, SIGNAL_ORANGE, 255);
                    let font = FontKind::SansExtraBold;
                    let size = 21.0;
                    let full_w = self.ui.measure_text(&g.display_title, font, size, 0.01);
                    let clip_x = list_x + 14.0;
                    if full_w > max_title_w {
                        // Smooth continuous horizontal marquee with initial 1.2s pause
                        let gap = 56.0f32;
                        let cycle_w = full_w + gap;
                        let speed_px_s = 48.0f32;
                        let hold_s = 1.2f32;
                        let scroll_s = cycle_w / speed_px_s;
                        let period_s = hold_s + scroll_s;
                        let t = self.marquee_started_at.elapsed().as_secs_f32() % period_s;
                        let offset = if t < hold_s {
                            0.0
                        } else {
                            (t - hold_s) * speed_px_s
                        };
                        self.ui.draw_text_clipped(
                            &g.display_title,
                            clip_x - offset,
                            baseline,
                            font,
                            size,
                            0.01,
                            CANVAS_BASE,
                            clip_x,
                            y,
                            max_title_w,
                            row_h,
                        );
                        if offset > 0.0 {
                            self.ui.draw_text_clipped(
                                &g.display_title,
                                clip_x - offset + cycle_w,
                                baseline,
                                font,
                                size,
                                0.01,
                                CANVAS_BASE,
                                clip_x,
                                y,
                                max_title_w,
                                row_h,
                            );
                        }
                    } else {
                        self.ui.draw_text(
                            &g.display_title,
                            clip_x,
                            baseline,
                            font,
                            size,
                            0.01,
                            CANVAS_BASE,
                        );
                    }
                } else {
                    let title = self.ui.truncate_text(
                        &g.display_title,
                        FontKind::SansRegular,
                        20.5,
                        0.01,
                        max_title_w,
                    );
                    self.ui.draw_text(
                        &title,
                        list_x + 14.0,
                        baseline,
                        FontKind::SansRegular,
                        20.5,
                        0.01,
                        TEXT_PRIMARY,
                    );
                }
            } else {
                // Bottom system entry: Power Off
                if is_selected {
                    self.ui
                        .fill_rounded_rect(list_x, y, list_w, row_h, 10.0, SURFACE_KEYCAP, 255);
                    self.ui
                        .fill_rounded_rect(list_x, y + 9.0, 4.0, row_h - 18.0, 2.0, SIGNAL_ORANGE, 255);
                    self.ui.draw_text(
                        tr.power_off_row,
                        list_x + 16.0,
                        baseline,
                        FontKind::SansExtraBold,
                        19.5,
                        0.01,
                        TEXT_PRIMARY,
                    );
                } else {
                    self.ui.draw_text(
                        tr.power_off_row,
                        list_x + 14.0,
                        baseline,
                        FontKind::SansRegular,
                        19.0,
                        0.01,
                        TEXT_MUTED,
                    );
                }
            }
        }

        // Right column: prominent top-right time counter (when active) + clean cover/cartridge below (zero redundant text)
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
                if let Some(tex) = self.load_box_art(art_path) {
                    let tex_w = tex.width;
                    let tex_h = tex.height;
                    let tex_rgba = tex.rgba.clone();
                    self.ui.draw_rgba_image_rounded(
                        &tex_rgba, tex_w, tex_h, art_x, art_y, art_size, art_size, 14.0,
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
                self.ui.fill_rounded_rect(cx, cy, cw, ch, 14.0, SURFACE_MATTE, 255);
                self.ui
                    .fill_rounded_rect(cx + 18.0, cy + 24.0, cw - 36.0, ch * 0.52, 8.0, CANVAS_BASE, 255);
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
            self.ui.draw_text_centered(&l1, right_cx, cy + 34.0, FontKind::SansRegular, 16.5, 0.01, TEXT_MUTED);
            if !l2.is_empty() {
                self.ui.draw_text_centered(&l2, right_cx, cy + 58.0, FontKind::SansRegular, 16.5, 0.01, TEXT_MUTED);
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
            self.ui.draw_text_centered(&l1, right_cx, cy + 34.0, FontKind::SansRegular, 16.5, 0.01, TEXT_MUTED);
            if !l2.is_empty() {
                self.ui.draw_text_centered(&l2, right_cx, cy + 58.0, FontKind::SansRegular, 16.5, 0.01, TEXT_MUTED);
            }
        }

        // Flush bottom hardware button bar
        let action_verb = if self.selected_index < self.status.allowed_games.len() {
            tr.key_play
        } else {
            tr.key_confirm
        };
        let y_bar = layout.y_bar;
        self.ui.draw_keycap_pair(layout.edge_margin_x, y_bar, "A", action_verb);
        let right_w = self.ui.measure_keycap_pair("SELECT", tr.key_parent);
        self.ui
            .draw_keycap_pair(vw - layout.edge_margin_x - right_w, y_bar, "SELECT", tr.key_parent);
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
            self.ui.draw_keycap_row_centered(
                &[("B", tr.key_close_portal), ("X", tr.key_exit_muos)],
                y_bar,
                28.0,
            );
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

            self.ui.draw_keycap_row_centered(
                &[
                    ("B", tr.key_close_portal),
                    ("Y", tr.key_offline_ap),
                    ("X", tr.key_exit_muos),
                ],
                y_bar,
                22.0,
            );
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

        self.ui.draw_keycap_row_centered(
            &[("B", tr.key_close_portal), ("X", tr.key_exit_muos)],
            y_bar,
            32.0,
        );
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
        assert_eq!(base.art_size_with_countdown, 204.0);
        assert_eq!(base.art_y_with_countdown, 170.0);

        // Square 1:1 (720x720 -> 640x640 logical) fits more rows cleanly
        let sq = GameListLayout::compute(640.0, 640.0);
        assert!(sq.visible_rows >= 8, "expected >=8 rows on 1:1, got {}", sq.visible_rows);
    }
}

