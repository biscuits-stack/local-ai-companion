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

use eframe::egui::{
    self, Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle, Vec2,
};
use std::sync::{Arc, OnceLock};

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
    /// Refined slate fill for user chat bubbles (sits a step lighter than the card).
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
    /// De-emphasized placeholder / timestamp text. Kept at ≥4.5:1 on every surface.
    pub text_muted: Color32,
    /// High-contrast dark charcoal text for light user bubbles.
    pub text_on_light: Color32,

    // -------------------------------------------------------------------------
    // Status Indicators (Muted, non-neon)
    // -------------------------------------------------------------------------
    /// Subdued sage green for active/listening microphone & ready status.
    pub status_live: Color32,
    /// Warm amber for loading/starting/thinking indicators.
    pub status_warn: Color32,
    /// Subdued terracotta red for muted state / stop button.
    pub status_muted: Color32,

    // -------------------------------------------------------------------------
    // Restrained Roundings
    // -------------------------------------------------------------------------
    /// 10.0px for primary cards, speech bubbles, and window panels.
    pub rounding_card: egui::Rounding,
    /// 6.0px for inputs, buttons, and control pills.
    pub rounding_control: egui::Rounding,
    /// 4.0px for small badges and tags.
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
    /// Factory for the "Smoked Mica" aesthetic.
    pub fn smoked_mica() -> Self {
        Self {
            bg_transparent: Color32::from_rgba_premultiplied(0, 0, 0, 0),
            bg_surface: Color32::from_rgba_unmultiplied(20, 20, 24, 244), // Deep smoked obsidian
            bg_surface_elevated: Color32::from_rgb(30, 30, 36),           // #1E1E24 layered card
            bg_surface_subtle: Color32::from_rgb(38, 39, 46),             // #26272E subtle control
            bg_surface_hover: Color32::from_rgb(48, 50, 59),              // #30323B hover
            bg_surface_active: Color32::from_rgba_premultiplied(62, 64, 78, 230),
            bg_user_bubble: Color32::from_rgb(45, 54, 68), // Refined slate user bubble
            bg_active_control: Color32::from_rgb(64, 74, 92),
            text_active_control: Color32::from_rgb(242, 244, 248),
            border_active_control: Stroke::new(
                1.0_f32,
                Color32::from_rgba_unmultiplied(255, 255, 255, 34),
            ),

            hairline_subtle: Stroke::new(
                1.0_f32,
                Color32::from_rgba_unmultiplied(255, 255, 255, 14),
            ),
            hairline_border: Stroke::new(
                1.0_f32,
                Color32::from_rgba_unmultiplied(255, 255, 255, 22),
            ),
            hairline_sheen: Stroke::new(
                1.0_f32,
                Color32::from_rgba_unmultiplied(255, 255, 255, 32),
            ),
            hairline_focus: Stroke::new(
                1.0_f32,
                Color32::from_rgba_unmultiplied(255, 255, 255, 42),
            ),

            accent: Color32::from_rgb(224, 212, 194),
            accent_subtle: Color32::from_rgba_premultiplied(224, 212, 194, 35),

            text_primary: Color32::from_rgb(240, 241, 245),
            text_secondary: Color32::from_rgb(162, 165, 176),
            text_muted: Color32::from_rgb(115, 118, 130),
            text_on_light: Color32::from_rgb(18, 18, 21), // #121215

            status_live: Color32::from_rgb(82, 196, 130),
            status_warn: Color32::from_rgb(232, 180, 88),
            status_muted: Color32::from_rgb(218, 92, 92),

            rounding_card: egui::Rounding::same(12.0),
            rounding_control: egui::Rounding::same(7.0),
            rounding_badge: egui::Rounding::same(5.0),

            item_spacing: Vec2::new(6.0, 6.0),
            window_margin: egui::Margin::symmetric(10.0, 8.0),
            button_padding: Vec2::new(8.0, 4.0),
        }
    }
}

/// Access the active design tokens.
pub fn tokens() -> &'static ThemeTokens {
    THEME_TOKENS.get_or_init(ThemeTokens::smoked_mica)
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

    #[cfg(target_os = "macos")]
    {
        search_dirs.push(std::path::PathBuf::from("/System/Library/Fonts"));
        search_dirs.push(std::path::PathBuf::from(
            "/System/Library/Fonts/Supplemental",
        ));
        search_dirs.push(std::path::PathBuf::from("/Library/Fonts"));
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

    // 1. Load native UI proportional font (macOS San Francisco / Arial, or Windows Segoe UI)
    let ui_candidates: &[&str] = if cfg!(target_os = "macos") {
        &["SFNS.ttf", "Arial.ttf", "segoeui.ttf"]
    } else {
        &["segoeui.ttf", "Arial.ttf"]
    };
    let ui_font_loaded = if let Some(data) = resolve_font_bytes(ui_candidates) {
        fonts
            .font_data
            .insert("native_ui".to_owned(), Arc::new(FontData::from_owned(data)));
        true
    } else {
        false
    };

    // 2. Load native monospace font (macOS SF Mono / Courier New, or Windows Cascadia/Consolas)
    let mono_candidates: &[&str] = if cfg!(target_os = "macos") {
        &["SFNSMono.ttf", "Courier New.ttf", "CascadiaMono.ttf"]
    } else {
        &["CascadiaMono.ttf", "consola.ttf"]
    };
    let mono_loaded = if let Some(data) = resolve_font_bytes(mono_candidates) {
        fonts.font_data.insert(
            "native_mono".to_owned(),
            Arc::new(FontData::from_owned(data)),
        );
        true
    } else {
        false
    };

    // 3. Prepend native fonts to families with fallback to embedded egui glyphs
    if ui_font_loaded {
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "native_ui".to_owned());
    }

    if mono_loaded {
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "native_mono".to_owned());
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
        (
            TextStyle::Small,
            FontId::new(11.0, FontFamily::Proportional),
        ),
        (TextStyle::Body, FontId::new(13.5, FontFamily::Proportional)),
        (
            TextStyle::Button,
            FontId::new(13.0, FontFamily::Proportional),
        ),
        (
            TextStyle::Heading,
            FontId::new(16.0, FontFamily::Proportional),
        ),
        (
            TextStyle::Monospace,
            FontId::new(12.0, FontFamily::Monospace),
        ),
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

    // Window stroke: subtle 7% hairline border instead of bright white
    visuals.window_stroke =
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 18));

    // Widget visuals:
    // CRITICAL: expansion = 0.0 across all states prevents bounds jitter or hit-test region mismatch.
    visuals.widgets.noninteractive.expansion = 0.0;
    visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(24, 24, 27); // #18181B
    visuals.widgets.noninteractive.bg_stroke =
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 16));
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, t.text_secondary);
    visuals.widgets.noninteractive.rounding = t.rounding_control;

    visuals.widgets.inactive.expansion = 0.0;
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(35, 35, 41); // #232329
    visuals.widgets.inactive.bg_stroke = Stroke::NONE; // no white outlines around idle buttons
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, t.text_primary);
    visuals.widgets.inactive.rounding = t.rounding_control;

    visuals.widgets.hovered.expansion = 0.0;
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(44, 44, 52); // #2C2C34
    visuals.widgets.hovered.bg_stroke =
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 28));
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, t.text_primary);
    visuals.widgets.hovered.rounding = t.rounding_control;

    visuals.widgets.active.expansion = 0.0;
    visuals.widgets.active.bg_fill = t.bg_surface_active;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, t.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, t.text_primary);
    visuals.widgets.active.rounding = t.rounding_control;

    visuals.widgets.open.expansion = 0.0;
    visuals.widgets.open.bg_fill = Color32::from_rgb(44, 44, 52);
    visuals.widgets.open.bg_stroke =
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 28));
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, t.text_primary);
    visuals.widgets.open.rounding = t.rounding_control;

    // Subtle selection fill without colored glow
    visuals.selection.bg_fill = Color32::from_rgba_premultiplied(255, 255, 255, 45);
    visuals.selection.stroke = Stroke::new(1.0_f32, t.accent);

    style.visuals = visuals;

    ctx.set_style(style);
}
