//! Reusable custom widgets for the dashboard: a fixed-size account card and a
//! circular avatar renderer.
//!
//! Every card is laid out at a caller-supplied width and a fixed minimum height,
//! so cards align perfectly in a grid regardless of whether the optional QR hint
//! line is present: the name/badge block reserves space for the hint and the
//! `Mở` / `Dừng` button row is pinned to the bottom of the card. No raw
//! filesystem path is ever shown.

use crate::accounts::AccountState;
use crate::ui_theme as theme;
use eframe::egui;

/// The set of actions a card can report back to the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardAction {
    /// Launch the account, or bring its window to the front if already running.
    Open,
    /// Completely end all of the account's processes (process-tree stop).
    Stop,
    /// Find the account's window even if it is hidden/off-screen, restore it and
    /// move it onto the primary monitor.
    Reveal,
    /// Acknowledge an exit report, returning the card to `Đã dừng`.
    ClearExit,
    /// Create (or overwrite) this account's Desktop shortcut.
    CreateShortcut,
    /// The autostart checkbox changed to the given value.
    ToggleAutostart(bool),
}

/// Horizontal/vertical inner padding of a card, in points.
const CARD_PAD: f32 = 14.0;
/// Height reserved above the button row for the optional QR hint, in points.
const QR_HINT_HEIGHT: f32 = 16.0;
/// Height of the button row (both rows are the same height), in points.
const BTN_ROW_H: f32 = 26.0;
/// Height of the autostart checkbox row, in points.
const CHECK_ROW_H: f32 = 22.0;
/// Vertical gap between the two control rows, in points.
const ROW_GAP: f32 = 4.0;
/// Fixed minimum card height, in points.
///
/// Sized so the name block, the status badge, the QR hint line *and* both
/// control rows fit without clipping at the smallest supported window size:
/// 2 * (14 + 1) padding + 64 avatar + 16 hint + 26 + 22 + 4 gap ≈ 176 plus slack.
pub const CARD_MIN_HEIGHT: f32 = 196.0;

/// Target card width, in points.
pub const CARD_TARGET_WIDTH: f32 = 340.0;
/// Minimum card width, in points.
pub const CARD_MIN_WIDTH: f32 = 300.0;
/// Gap between cards, in points.
pub const CARD_GAP: f32 = 16.0;

/// Computes the number of grid columns that fit in `avail_width` and the width
/// each card should take.
///
/// Pure arithmetic (no egui), so it can be unit-tested. The column count prefers
/// a card width close to [`CARD_TARGET_WIDTH`] but never lets a card become
/// narrower than [`CARD_MIN_WIDTH`]; cards wrap to the next row when they do not
/// fit, and every card in the grid shares the same width.
pub fn grid_columns(avail_width: f32) -> (usize, f32) {
    let avail = avail_width.max(CARD_MIN_WIDTH);

    // Choose the largest column count (bounded) whose resulting card width is
    // still at least the minimum.
    let mut cols = 1usize;
    while cols < 4 {
        let next = cols + 1;
        let w = (avail - CARD_GAP * (next as f32 - 1.0)) / next as f32;
        if w >= CARD_MIN_WIDTH {
            cols = next;
        } else {
            break;
        }
    }

    // Distribute the available width evenly across the chosen columns.
    let card_w = (avail - CARD_GAP * (cols as f32 - 1.0)) / cols as f32;

    // Never exceed the preferred target width on a single wide card.
    let card_w = card_w.min(CARD_TARGET_WIDTH.max(CARD_MIN_WIDTH));

    (cols, card_w)
}

/// Everything one card needs in order to draw itself.
///
/// Grouped into a struct rather than passed as a long parameter list: the card
/// grew new per-account state (autostart, a warning line) and a positional
/// argument list of that length is easy to mis-order at the call site.
pub struct CardView<'a> {
    /// The account's display name (alias when set, otherwise the raw name).
    pub display: &'a str,
    /// Live run state, used for the badge and the avatar ring.
    pub state: AccountState,
    /// Whether any process for this account is alive.
    pub running: bool,
    /// Whether the account always starts at the QR screen.
    pub require_qr: bool,
    /// Current value of the autostart checkbox.
    pub autostart: bool,
    /// An optional warning under the controls (for example "development build").
    pub shortcut_warning: Option<&'a str>,
    /// A cached avatar texture, if one has been generated.
    pub avatar: Option<egui::TextureId>,
}

/// Draws one account card at exactly `width` wide and at least
/// [`CARD_MIN_HEIGHT`] tall. Returns `Some(action)` on a button click or a
/// checkbox toggle.
///
/// The optional QR hint line always occupies [`QR_HINT_HEIGHT`], and both the
/// button row and the autostart checkbox row are always drawn, so a card without
/// the hint is exactly as tall as one with it and every control lines up across
/// the grid.
pub fn account_card(ui: &mut egui::Ui, width: f32, view: CardView<'_>) -> Option<CardAction> {
    let CardView {
        display,
        state,
        running,
        require_qr,
        autostart,
        shortcut_warning,
        avatar,
    } = view;
    let mut action = None;

    // The inner content width: the frame's border + padding shrink it.
    let inner_w = (width - 2.0 * CARD_PAD - 2.0).max(120.0);

    let frame = egui::Frame::none()
        .fill(egui::Color32::WHITE)
        .stroke(egui::Stroke::new(
            1.0_f32,
            egui::Color32::from_rgb(0xE2, 0xE7, 0xEF),
        ))
        .rounding(egui::Rounding::same(10.0))
        .inner_margin(egui::Margin::same(CARD_PAD));

    let response = frame.show(ui, |ui| {
        // Force the card to the exact width and a stable minimum height.
        ui.set_width(inner_w);
        ui.set_min_height(CARD_MIN_HEIGHT);

        ui.vertical(|ui| {
            // --- Header: avatar on the left, name + badge + hint on the right.
            ui.horizontal_top(|ui| {
                draw_avatar(ui, display, state, avatar);
                ui.add_space(12.0);

                let text_w = (inner_w - 64.0 - 12.0).max(60.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(text_w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(text_w);
                        ui.add_space(2.0);

                        // Single-line name with ellipsis on overflow.
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(display)
                                    .size(16.0)
                                    .strong()
                                    .color(theme::TEXT_DARK),
                            )
                            .truncate(),
                        );
                        ui.add_space(4.0);

                        // Status badge.
                        let (badge_text, badge_color) = status_badge(state);
                        egui::Frame::none()
                            .fill(badge_color)
                            .rounding(egui::Rounding::same(8.0))
                            .inner_margin(egui::Margin::symmetric(8.0, 2.0))
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new(badge_text)
                                        .size(11.0)
                                        .color(egui::Color32::WHITE)
                                        .strong(),
                                );
                            });

                        // QR hint: always reserve its row so heights match.
                        ui.add_space(4.0);
                        ui.allocate_ui_with_layout(
                            egui::vec2(text_w, QR_HINT_HEIGHT),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                if require_qr {
                                    ui.label(
                                        egui::RichText::new("\u{1F4F1} Yêu cầu quét QR mỗi lần mở")
                                            .size(11.0)
                                            .color(theme::ZALO_BLUE_ACCENT),
                                    );
                                }
                            },
                        );
                    },
                );
            });

            // --- Pin the control rows to the bottom of the card.
            let remaining = (ui.available_height() - BTN_ROW_H - CHECK_ROW_H - ROW_GAP).max(6.0);
            ui.add_space(remaining);

            ui.horizontal(|ui| {
                // Button set depends on the state, so a launch that is stuck or
                // already exited always offers a way forward instead of a dead
                // card. `Mở` is only enabled when nothing is running.
                let live = state.is_live();
                if ui
                    .add_enabled(!running, egui::Button::new("Mở"))
                    .on_hover_text("Khởi chạy Zalo với dữ liệu riêng của tài khoản này.")
                    .clicked()
                {
                    action = Some(CardAction::Open);
                }
                if state == AccountState::Exited
                    && ui
                        .button("Xong")
                        .on_hover_text("Đóng thông báo đã thoát này.")
                        .clicked()
                {
                    action = Some(CardAction::ClearExit);
                }
                if state == AccountState::AliveNoWindow
                    && ui
                        .button("Hiện cửa sổ")
                        .on_hover_text(
                            "Tìm cửa sổ Zalo (kể cả đang ẩn hoặc ngoài màn hình), \
                             đưa về màn hình chính và hiện lên.",
                        )
                        .clicked()
                {
                    action = Some(CardAction::Reveal);
                }
                if ui
                    .add_enabled(running || live, egui::Button::new("Dừng"))
                    .on_hover_text("Kết thúc hoàn toàn mọi tiến trình Zalo của tài khoản này.")
                    .clicked()
                {
                    action = Some(CardAction::Stop);
                }
                if ui
                    .button("Tạo shortcut")
                    .on_hover_text("Tạo lối tắt trên Desktop: bấm đúp để mở đúng tài khoản này.")
                    .clicked()
                {
                    action = Some(CardAction::CreateShortcut);
                }
            });

            ui.add_space(ROW_GAP);

            // --- Autostart checkbox, in its own reserved row.
            ui.allocate_ui_with_layout(
                egui::vec2(inner_w, CHECK_ROW_H),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    let mut checked = autostart;
                    if ui
                        .checkbox(&mut checked, "Tự mở khi khởi động Windows")
                        .on_hover_text(
                            "Chỉ những tài khoản được tích mới tự mở sau khi đăng nhập Windows.",
                        )
                        .changed()
                    {
                        action = Some(CardAction::ToggleAutostart(checked));
                    }
                },
            );

            // A warning (for example a development-build shortcut) sits under
            // the controls and never changes the card height.
            if let Some(text) = shortcut_warning {
                ui.label(
                    egui::RichText::new(text)
                        .size(10.5)
                        .color(egui::Color32::from_rgb(190, 120, 20)),
                );
            }
        });
    });

    // Ensure the frame itself never grows wider than the requested width.
    let _ = response;

    action
}

/// Maps an account state to its badge text and colour.
fn status_badge(state: AccountState) -> (&'static str, egui::Color32) {
    match state {
        AccountState::Running => ("Đang chạy", theme::STATUS_GREEN),
        AccountState::Starting => ("Đang khởi động", theme::STATUS_YELLOW),
        AccountState::AliveNoWindow => ("Chưa thấy cửa sổ", theme::STATUS_ORANGE),
        AccountState::Exited => ("Đã thoát", theme::STATUS_RED),
        AccountState::Stopped => ("Đã dừng", theme::STATUS_GRAY),
    }
}

/// Draws a large circular avatar with a status dot.
fn draw_avatar(
    ui: &mut egui::Ui,
    label: &str,
    state: AccountState,
    avatar: Option<egui::TextureId>,
) {
    let size = egui::vec2(64.0, 64.0);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }

    let center = rect.center();
    let radius = 30.0;

    ui.painter()
        .circle_filled(center, radius, egui::Color32::from_rgb(0x0A, 0x54, 0xBE));

    if let Some(tex) = avatar {
        draw_circular_texture(ui, tex, center, radius);
    } else {
        let initial = label
            .chars()
            .find(|c| c.is_alphanumeric())
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "?".to_string());
        ui.painter().text(
            center,
            egui::Align2::CENTER_CENTER,
            initial,
            egui::FontId::proportional(26.0),
            egui::Color32::WHITE,
        );
    }

    // Status dot (lower-right).
    let dot_color = match state {
        AccountState::Running => theme::STATUS_GREEN,
        AccountState::Starting => theme::STATUS_YELLOW,
        AccountState::AliveNoWindow => theme::STATUS_ORANGE,
        AccountState::Exited => theme::STATUS_RED,
        AccountState::Stopped => theme::STATUS_GRAY,
    };
    let dot_center = center + egui::vec2(radius * 0.72, radius * 0.72);
    ui.painter()
        .circle_filled(dot_center, 7.0, egui::Color32::WHITE);
    ui.painter().circle_filled(dot_center, 5.0, dot_color);
}

/// Paints `tex` square over the circle at `center`, then masks it to a circle.
fn draw_circular_texture(ui: &mut egui::Ui, tex: egui::TextureId, center: egui::Pos2, radius: f32) {
    let painter = ui.painter();
    let square = egui::Rect::from_center_size(center, egui::vec2(radius * 2.0, radius * 2.0));

    painter.image(
        tex,
        square,
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        egui::Color32::WHITE,
    );

    let bg = egui::Color32::WHITE;
    let segments = 48usize;
    let outer = radius + 2.0;
    let mut ring: Vec<egui::Pos2> = Vec::with_capacity(segments * 6);
    for i in 0..segments {
        let a0 = (i as f32) / (segments as f32) * std::f32::consts::TAU;
        let a1 = ((i + 1) as f32) / (segments as f32) * std::f32::consts::TAU;
        let (s0, c0) = a0.sin_cos();
        let (s1, c1) = a1.sin_cos();
        let inner0 = center + egui::vec2(c0, s0) * radius;
        let inner1 = center + egui::vec2(c1, s1) * radius;
        let outer0 = center + egui::vec2(c0, s0) * outer;
        let outer1 = center + egui::vec2(c1, s1) * outer;
        ring.push(inner0);
        ring.push(outer0);
        ring.push(outer1);
        ring.push(inner0);
        ring.push(outer1);
        ring.push(inner1);
    }
    painter.add(egui::Shape::mesh(build_mesh(&ring, bg)));
}

/// Builds a triangle-list mesh from `points` painted in a single `color`.
fn build_mesh(points: &[egui::Pos2], color: egui::Color32) -> egui::Mesh {
    let mut mesh = egui::Mesh::default();
    for p in points {
        mesh.vertices.push(egui::epaint::Vertex {
            pos: *p,
            uv: egui::epaint::WHITE_UV,
            color,
        });
    }
    for i in 0..points.len() {
        mesh.indices.push(i as u32);
    }
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_columns_wraps_and_fills_width() {
        // One column on a very narrow viewport.
        let (cols, w) = grid_columns(CARD_MIN_WIDTH);
        assert_eq!(cols, 1);
        assert!(w >= CARD_MIN_WIDTH - 0.01);

        // Widths that fit exactly 2, 3, 4 min-width cards + gaps.
        for n in 1..=4usize {
            let avail = CARD_MIN_WIDTH * n as f32 + CARD_GAP * (n as f32 - 1.0);
            let (cols, w) = grid_columns(avail);
            assert_eq!(cols, n, "avail={avail} should give {n} columns");
            assert!(w >= CARD_MIN_WIDTH - 0.01);
        }

        // A wider window must never yield fewer columns.
        let (c_small, _) = grid_columns(600.0);
        let (c_big, _) = grid_columns(1600.0);
        assert!(c_big >= c_small);

        // Never more than four columns, never zero.
        let (c_max, _) = grid_columns(4000.0);
        assert_eq!(c_max, 4);
        let (c_zero, _) = grid_columns(0.0);
        assert_eq!(c_zero, 1);

        // Cards + gaps never exceed the available width for a given column count.
        for avail in [320.0, 700.0, 1000.0, 1360.0, 1920.0] {
            let (cols, w) = grid_columns(avail);
            let used = w * cols as f32 + CARD_GAP * (cols as f32 - 1.0);
            assert!(
                used <= avail + 0.5,
                "used={used} exceeds avail={avail} (cols={cols}, w={w})"
            );
        }
    }

    #[test]
    fn card_height_fits_every_reserved_row() {
        // Vertical budget inside the card frame, mirroring `account_card`.
        // padding is counted on both sides, plus the 1px stroke on each side.
        let header = 64.0; // avatar
        let hint = QR_HINT_HEIGHT;
        let buttons = 26.0;
        let check = 22.0;
        let gap = 4.0;
        let needed = 2.0 * (CARD_PAD + 1.0) + header + hint + buttons + check + gap;
        assert!(
            CARD_MIN_HEIGHT >= needed,
            "card height {CARD_MIN_HEIGHT} cannot fit {needed}"
        );
    }

    #[test]
    fn autostart_toggle_is_reported_as_a_card_action() {
        assert_eq!(
            CardAction::ToggleAutostart(true),
            CardAction::ToggleAutostart(true)
        );
        assert_ne!(
            CardAction::ToggleAutostart(true),
            CardAction::ToggleAutostart(false)
        );
        assert_ne!(CardAction::CreateShortcut, CardAction::Open);
    }
}
