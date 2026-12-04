//! Centralized Design Theme for AI Desktop Companion
//!
//! Aesthetic Direction: "Smoked Mica"
//! A quiet, layered Windows 11 translucent utility aesthetic tailored for a compact,
//! frameless desktop companion. It pairs deep obsidian/mica neutral surface tones with
//! 1.0px specular hairline borders at low opacity, restrained corner roundings, and
//! a single muted warm-ivory accent.
//!
//! Guaranteed zero neon/cyan glows, zero >1.0px colored borders, zero window shadows,
//! and 0.0 expansion across all widget states so hover effects never expand or jitter
//! outside the Win32 `SetWindowRgn` GDI hit-test boundaries.

use std::sync::{Arc, OnceLock};
use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle, Vec2};

static THEME_TOKENS: OnceLock<ThemeTokens> = OnceLock::new();

/// Centralized design tokens for surface colors, strokes, typography, and metrics.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct ThemeTokens {
    // -------------------------------------------------------------------------
    // Layered Neutral Surface Tones
    // -------------------------------------------------------------------------
    /// Fully transparent window background for click-through frameless desktop overlay.
    pub bg_transparent: Color32,
    /// Primary card background (Chat card, speech bubble): deep smoked obsidian mica.
    pub bg_surface: Color32,
    /// Elevated element fill (Pill toolbar, input containers, frame panels).
    pub bg_surface_elevated: Color32,
    /// Subtle button / badge fill.
    pub bg_surface_subtle: Color32,
    /// Hovered interactive element fill.
    pub bg_surface_hover: Color32,
    /// Active / pressed element fill.
    pub bg_surface_active: Color32,
    /// High-contrast monochrome light glass fill for user chat bubbles.
    pub bg_user_bubble: Color32,
    /// Muted slate fill for active toggle controls (Chat pill, Send button).
    pub bg_active_control: Color32,
    /// Crisp off-white text for active toggle controls.
    pub text_active_control: Color32,
    /// Subtle 1.0px hairline border for active toggle controls.
    pub border_active_control: Stroke,

    // -------------------------------------------------------------------------
    // Hairline Specular Borders (1.0px, low opacity - no colored glows)
    // -------------------------------------------------------------------------
    /// Faintest divider / subtle separator hairline.
    pub hairline_subtle: Stroke,
    /// Standard card / pill container specular glass rim.
    pub hairline_border: Stroke,
    /// Top specular sheen highlight segment.
    pub hairline_sheen: Stroke,
    /// Interactive focus / active hairline stroke.
    pub hairline_focus: Stroke,

    // -------------------------------------------------------------------------
    // 1 Muted Accent Color
    // -------------------------------------------------------------------------
    /// Soft warm ivory / muted sand accent for key states and tags.
    pub accent: Color32,
    /// Subtle tinted fill of the accent color.
    pub accent_subtle: Color32,

    // -------------------------------------------------------------------------
    // Neutral Typography
    // -------------------------------------------------------------------------
    /// Crisp primary text for dark surfaces.
    pub text_primary: Color32,
    /// Secondary / muted label text.
    pub text_secondary: Color32,
    /// De-emphasized placeholder / timestamp text.
    pub text_muted: Color32,
    /// High-contrast dark charcoal text for white/light backgrounds.
    pub text_on_light: Color32,
    /// Muted dark slate text for white/light backgrounds.
    pub text_on_light_muted: Color32,

    // -------------------------------------------------------------------------
    // Status Indicators (Muted, non-neon)
    // -------------------------------------------------------------------------
    /// Subdued sage green for active/listening microphone.
    pub status_live: Color32,
    /// Muted warm amber for busy / loading / downloading indicators.
    pub status_warn: Color32,
    /// Subdued terracotta red for muted state.
    pub status_muted: Color32,
    /// Muted crimson for Stop Generating control.
    pub status_stop: Color32,

    // -------------------------------------------------------------------------
    // Markdown / Code Block Surfaces
    // -------------------------------------------------------------------------
    /// Container fill for markdown code blocks.
    pub bg_code_block: Color32,
    /// Deep background for scrollable code body & preview boxes.
    pub bg_code_body: Color32,
    /// Code block header bar fill (language tag + Copy button).
    pub bg_code_header: Color32,
    /// Subtle pill background for inline `code` spans.
    pub bg_inline_code: Color32,

    // -------------------------------------------------------------------------
    // Restrained Roundings
    // -------------------------------------------------------------------------
    /// 12.0px for primary cards, speech bubbles, and window panels.
    pub rounding_card: egui::Rounding,
    /// 7.0px for inputs, buttons, and control pills.
    pub rounding_control: egui::Rounding,
    /// 5.0px for small badges and tags.
    pub rounding_badge: egui::Rounding,

    // -------------------------------------------------------------------------
    // Compact Desktop Metrics
    // -------------------------------------------------------------------------
    pub item_spacing: Vec2,
    pub window_margin: egui::Margin,
    pub button_padding: Vec2,
}

impl Default for ThemeTokens {
    fn default() -> Self {
        Self::smoked_mica()
    }
}

impl ThemeTokens {
    /// Factory for the "Smoked Mica" aesthetic matching Frontend_Reference.
    pub fn smoked_mica() -> Self {
        Self {
            bg_transparent: Color32::from_rgba_premultiplied(0, 0, 0, 0),
            bg_surface: Color32::from_rgba_unmultiplied(20, 20, 24, 244), // #141418 (96%)
            bg_surface_elevated: Color32::from_rgb(30, 30, 36),           // #1E1E24
            bg_surface_subtle: Color32::from_rgb(38, 39, 46),             // #26272E
            bg_surface_hover: Color32::from_rgb(48, 50, 59),              // #30323B
            bg_surface_active: Color32::from_rgba_premultiplied(62, 64, 78, 230),
            bg_user_bubble: Color32::from_rgb(45, 54, 68),                // #2D3644
            bg_active_control: Color32::from_rgb(64, 74, 92),             // #404A5C
            text_active_control: Color32::from_rgb(242, 244, 248),        // #F2F4F8
            border_active_control: Stroke::new(
                1.0_f32,
                Color32::from_rgba_unmultiplied(255, 255, 255, 34),
            ),

            hairline_subtle: Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 14)),
            hairline_border: Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 22)),
            hairline_sheen: Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 32)),
            hairline_focus: Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 42)),

            accent: Color32::from_rgb(224, 212, 194),                     // #E0D4C2 champagne ivory
            accent_subtle: Color32::from_rgba_premultiplied(224, 212, 194, 35),

            text_primary: Color32::from_rgb(240, 241, 245),               // #F0F1F5
            text_secondary: Color32::from_rgb(162, 165, 176),             // #A2A5B0
            text_muted: Color32::from_rgb(115, 118, 130),                 // #737682
            text_on_light: Color32::from_rgb(24, 24, 28),                 // #18181C
            text_on_light_muted: Color32::from_rgb(72, 72, 80),           // #484850

            status_live: Color32::from_rgb(82, 196, 130),                 // #52C482
            status_warn: Color32::from_rgb(232, 180, 88),                 // #E8B458
            status_muted: Color32::from_rgb(218, 92, 92),                 // #DA5C5C
            status_stop: Color32::from_rgb(155, 58, 58),                  // #9B3A3A

            bg_code_block: Color32::from_rgb(18, 18, 21),                 // #121215
            bg_code_body: Color32::from_rgb(13, 13, 17),                  // #0D0D11
            bg_code_header: Color32::from_rgb(16, 16, 21),                // #101015
            bg_inline_code: Color32::from_rgb(24, 25, 31),                // #18191F

            rounding_card: egui::Rounding::same(12.0),
            rounding_control: egui::Rounding::same(7.0),
            rounding_badge: egui::Rounding::same(5.0),

            item_spacing: Vec2::new(6.0, 6.0),
            window_margin: egui::Margin::symmetric(10.0, 8.0),
            button_padding: Vec2::new(8.0, 5.0),
        }
    }
}

/// Access the active design tokens.
pub fn tokens() -> &'static ThemeTokens {
    THEME_TOKENS.get_or_init(ThemeTokens::smoked_mica)
}

/// Paints a crisp 1.0px top-edge specular sheen highlight for Smoked Mica glass surfaces.
pub fn draw_top_specular_sheen(painter: &egui::Painter, rect: egui::Rect, inset_x: f32) {
    if rect.width() <= inset_x * 2.0 + 4.0 {
        return;
    }
    let y = rect.min.y + 1.0;
    painter.line_segment(
        [egui::Pos2::new(rect.min.x + inset_x, y), egui::Pos2::new(rect.max.x - inset_x, y)],
        tokens().hairline_sheen,
    );
}

/// Returns true when `fill` is perceptually light and requires dark text.
pub fn is_light_color(fill: Color32) -> bool {
    let luma = 0.299 * fill.r() as f32 + 0.587 * fill.g() as f32 + 0.114 * fill.b() as f32;
    luma >= 140.0
}

/// Chooses dark text for white/light backgrounds and soft non-neon off-white text for dark backgrounds.
pub fn text_for_fill(fill: Color32, muted: bool) -> Color32 {
    let t = tokens();
    if is_light_color(fill) {
        if muted {
            t.text_on_light_muted
        } else {
            t.text_on_light
        }
    } else if muted {
        t.text_muted
    } else {
        t.text_primary
    }
}

/// Chooses high-contrast text for active toggle controls based on their fill luminance.
pub fn active_text_for_fill(fill: Color32) -> Color32 {
    let t = tokens();
    if is_light_color(fill) {
        t.text_on_light
    } else {
        t.text_active_control
    }
}

fn resolve_font_bytes(candidates: &[&str]) -> Option<Vec<u8>> {
    let mut search_dirs = Vec::new();
    for root in crate::config::app_search_roots() {
        search_dirs.push(root.join("assets").join("fonts"));
        search_dirs.push(root.join("fonts"));
    }

    if let Ok(win_dir) = std::env::var("WINDIR").or_else(|_| std::env::var("SYSTEMROOT")) {
        search_dirs.push(std::path::PathBuf::from(win_dir).join("Fonts"));
    }

    for dir in &search_dirs {
        for filename in candidates {
            let p = dir.join(filename);
            if let Ok(bytes) = std::fs::read(&p) {
                return Some(bytes);
            }
        }
    }
    None
}

/// Applies local bundled or system fonts with safe fallback to embedded egui glyphs.
pub fn configure_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    // 1. Try loading Segoe UI from bundled assets/fonts or dynamic Windows Fonts dir
    let segoe_loaded = if let Some(data) = resolve_font_bytes(&["segoeui.ttf"]) {
        fonts.font_data.insert(
            "segoe_ui".to_owned(),
            Arc::new(FontData::from_owned(data)),
        );
        true
    } else {
        false
    };

    // 2. Try loading monospace font (Cascadia Mono, then Consolas)
    let mono_loaded = if let Some(data) = resolve_font_bytes(&["CascadiaMono.ttf", "consola.ttf"]) {
        fonts.font_data.insert(
            "windows_mono".to_owned(),
            Arc::new(FontData::from_owned(data)),
        );
        true
    } else {
        false
    };

    // 3. Prepend native fonts to families with fallback to embedded egui glyphs
    if segoe_loaded {
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe_ui".to_owned());
    }

    if mono_loaded {
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "windows_mono".to_owned());
    }

    ctx.set_fonts(fonts);
}

/// Configures `egui::Style`, `egui::Visuals`, and typography sizes once on startup.
pub fn apply_theme(ctx: &egui::Context) {
    let t = tokens();

    // 1. Native fonts & TextStyles
    configure_fonts(ctx);

    let mut style = (*ctx.style()).clone();

    // Explicit TextStyle hierarchy
    style.text_styles = [
        (TextStyle::Small, FontId::new(11.0, FontFamily::Proportional)),
        (TextStyle::Body, FontId::new(13.5, FontFamily::Proportional)),
        (TextStyle::Button, FontId::new(13.0, FontFamily::Proportional)),
        (TextStyle::Heading, FontId::new(16.0, FontFamily::Proportional)),
        (TextStyle::Monospace, FontId::new(12.0, FontFamily::Monospace)),
    ]
    .into();

    // 2. Compact desktop spacing
    style.spacing.item_spacing = t.item_spacing;
    style.spacing.button_padding = t.button_padding;
    style.spacing.window_margin = t.window_margin;
    style.spacing.interact_size = Vec2::new(20.0, 20.0);

    // 3. Visuals configuration
    let mut visuals = egui::Visuals::dark();

    // Frameless transparent base
    visuals.panel_fill = t.bg_transparent;
    visuals.window_fill = t.bg_surface;
    visuals.extreme_bg_color = t.bg_surface_elevated;
    visuals.faint_bg_color = t.bg_surface_subtle;

    // Zero window / popup shadows so visuals never bleed outside hit-test bounds
    visuals.window_shadow = egui::Shadow::NONE;
    visuals.popup_shadow = egui::Shadow::NONE;

    // Roundings
    visuals.window_rounding = t.rounding_card;
    visuals.menu_rounding = t.rounding_card;

    // Window stroke: subtle hairline border matching smoked glass
    visuals.window_stroke = t.hairline_border;

    // Widget visuals:
    // CRITICAL: expansion = 0.0 across all states prevents bounds jitter or hit-test region mismatch.
    visuals.widgets.noninteractive.expansion = 0.0;
    visuals.widgets.noninteractive.weak_bg_fill = t.bg_surface_elevated;
    visuals.widgets.noninteractive.bg_fill = t.bg_surface_elevated;
    visuals.widgets.noninteractive.bg_stroke = t.hairline_subtle;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, t.text_secondary);
    visuals.widgets.noninteractive.rounding = t.rounding_control;

    visuals.widgets.inactive.expansion = 0.0;
    visuals.widgets.inactive.weak_bg_fill = t.bg_surface_subtle;
    visuals.widgets.inactive.bg_fill = t.bg_surface_subtle;
    visuals.widgets.inactive.bg_stroke = Stroke::NONE;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, t.text_primary);
    visuals.widgets.inactive.rounding = t.rounding_control;

    visuals.widgets.hovered.expansion = 0.0;
    visuals.widgets.hovered.weak_bg_fill = t.bg_surface_hover;
    visuals.widgets.hovered.bg_fill = t.bg_surface_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 28));
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, t.text_primary);
    visuals.widgets.hovered.rounding = t.rounding_control;

    visuals.widgets.active.expansion = 0.0;
    visuals.widgets.active.weak_bg_fill = t.bg_surface_active;
    visuals.widgets.active.bg_fill = t.bg_surface_active;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, t.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, t.text_primary);
    visuals.widgets.active.rounding = t.rounding_control;

    visuals.widgets.open.expansion = 0.0;
    visuals.widgets.open.weak_bg_fill = t.bg_surface_hover;
    visuals.widgets.open.bg_fill = t.bg_surface_hover;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 28));
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, t.text_primary);
    visuals.widgets.open.rounding = t.rounding_control;

    // Subtle selection fill without colored glow
    visuals.selection.bg_fill = Color32::from_rgba_premultiplied(255, 255, 255, 45);
    visuals.selection.stroke = Stroke::new(1.0_f32, t.accent);

    style.visuals = visuals;

    ctx.set_style(style);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contrast_helpers_adapt_to_light_and_dark_fills() {
        let t = tokens();

        // White / light button backgrounds get dark text
        assert!(is_light_color(Color32::WHITE));
        assert!(is_light_color(Color32::from_gray(230)));
        assert_eq!(text_for_fill(Color32::from_gray(230), false), t.text_on_light);
        assert_eq!(text_for_fill(Color32::from_gray(230), true), t.text_on_light_muted);
        assert_eq!(active_text_for_fill(Color32::WHITE), t.text_on_light);

        // Dark button backgrounds get soft off-white text
        assert!(!is_light_color(t.bg_active_control));
        assert!(!is_light_color(t.bg_surface_subtle));
        assert!(!is_light_color(Color32::from_gray(60)));
        assert_eq!(text_for_fill(t.bg_surface_subtle, false), t.text_primary);
        assert_eq!(text_for_fill(t.bg_surface_subtle, true), t.text_muted);
        assert_eq!(active_text_for_fill(t.bg_active_control), t.text_active_control);
    }
}
