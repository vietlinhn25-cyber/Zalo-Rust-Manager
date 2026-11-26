//! Zalo-inspired visual theme: colors, fonts and egui style.
//!
//! Fonts are loaded from the Windows system font directory with a graceful
//! fallback chain so Vietnamese diacritics always render.

use eframe::egui;

/// Primary sidebar blue.
pub const ZALO_BLUE: egui::Color32 = egui::Color32::from_rgb(0x00, 0x4B, 0xB5);
/// Accent / call-to-action blue.
pub const ZALO_BLUE_ACCENT: egui::Color32 = egui::Color32::from_rgb(0x00, 0x68, 0xFF);
/// Light blue used for hover states.
pub const ZALO_BLUE_LIGHT: egui::Color32 = egui::Color32::from_rgb(0x4D, 0x93, 0xFF);
/// Primary text color.
pub const TEXT_DARK: egui::Color32 = egui::Color32::from_rgb(0x1F, 0x2A, 0x37);
/// Secondary text color.
pub const TEXT_MUTED: egui::Color32 = egui::Color32::from_rgb(0x6B, 0x77, 0x85);
/// Online / running status dot.
pub const STATUS_GREEN: egui::Color32 = egui::Color32::from_rgb(0x22, 0xC5, 0x5E);
/// Starting status dot.
pub const STATUS_YELLOW: egui::Color32 = egui::Color32::from_rgb(0xF5, 0xB5, 0x00);
/// Stopped status dot.
pub const STATUS_GRAY: egui::Color32 = egui::Color32::from_rgb(0x9A, 0xA4, 0xB0);
/// Alive-but-no-window status dot (a warning, not a failure).
pub const STATUS_ORANGE: egui::Color32 = egui::Color32::from_rgb(0xE8, 0x7A, 0x1E);
/// Exited-immediately status dot.
pub const STATUS_RED: egui::Color32 = egui::Color32::from_rgb(0xD6, 0x3A, 0x3A);

/// Loads Vietnamese-capable fonts into the egui context.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();

    // Prefer Segoe UI, then Arial, then Tahoma, then Verdana.
    let candidates: [&str; 4] = [
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\arial.ttf",
        r"C:\Windows\Fonts\tahoma.ttf",
        r"C:\Windows\Fonts\verdana.ttf",
    ];

    let mut installed = false;
    for (idx, path) in candidates.iter().enumerate() {
        if let Ok(bytes) = std::fs::read(path) {
            let key = format!("system_font_{idx}");
            fonts
                .font_data
                .insert(key.clone(), egui::FontData::from_owned(bytes));
            // Put the system font first for proportional text.
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, key);
            installed = true;
            break;
        }
    }

    if installed {
        // Also make it available for monospace so paths render consistently.
        if let Some(first_key) = fonts
            .families
            .get(&egui::FontFamily::Proportional)
            .and_then(|v| v.first().cloned())
        {
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .insert(0, first_key);
        }
    }

    ctx.set_fonts(fonts);
}

/// Applies global widget styling.
pub fn apply_style(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();

    style.spacing.item_spacing = egui::vec2(6.0, 6.0);
    style.spacing.button_padding = egui::vec2(8.0, 4.0);
    style.spacing.interact_size.y = 24.0;

    let visuals = &mut style.visuals;
    visuals.widgets.noninteractive.bg_fill = egui::Color32::from_rgb(250, 251, 253);
    visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, TEXT_DARK);
    visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(240, 242, 246);
    visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0_f32, TEXT_DARK);
    visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(226, 233, 245);
    visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0_f32, ZALO_BLUE_ACCENT);
    visuals.widgets.active.bg_fill = ZALO_BLUE_LIGHT;
    visuals.widgets.active.fg_stroke = egui::Stroke::new(1.0_f32, egui::Color32::WHITE);

    visuals.selection.bg_fill = ZALO_BLUE_ACCENT;
    visuals.window_rounding = egui::Rounding::same(6.0);
    visuals.window_shadow = egui::epaint::Shadow {
        offset: egui::vec2(0.0, 4.0),
        blur: 16.0,
        spread: 0.0,
        color: egui::Color32::from_black_alpha(60),
    };
    visuals.window_fill = egui::Color32::from_rgb(255, 255, 255);
    visuals.panel_fill = egui::Color32::from_rgb(250, 251, 253);

    // Give every text input a clearly visible dark border and a white fill so
    // password fields are unmistakable on the light dialog background. In egui
    // 0.28 a `TextEdit` uses the `inactive` widget visuals for its frame.
    visuals.widgets.inactive.bg_fill = egui::Color32::WHITE;
    visuals.widgets.inactive.weak_bg_fill = egui::Color32::WHITE;
    visuals.widgets.inactive.bg_stroke =
        egui::Stroke::new(1.2_f32, egui::Color32::from_rgb(0x8A, 0x94, 0xA3));
    visuals.widgets.hovered.bg_fill = egui::Color32::WHITE;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.6_f32, ZALO_BLUE_ACCENT);
    visuals.widgets.active.bg_fill = egui::Color32::WHITE;
    visuals.widgets.active.bg_stroke = egui::Stroke::new(1.6_f32, ZALO_BLUE_ACCENT);

    ctx.set_style(style);
}
