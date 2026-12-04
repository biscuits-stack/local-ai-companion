use eframe::egui::{self, Color32, Pos2, Rect, Stroke, Vec2};
use crate::theme;
use crate::types::LlmStatus;

#[derive(Debug, Default)]
pub struct ToolbarActions {
    pub toggle_mic: bool,
    pub toggle_voice: bool,
    pub toggle_chat: bool,
    pub toggle_roam: bool,
    pub toggle_models: bool,
    pub toggle_agentic: bool,
    pub pick_agentic_folder: bool,
    pub capture_screen: bool,
    pub toggle_always_on_top: bool,
    pub exit_app: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VectorIcon {
    Mic,
    Voice,
    Chat,
    Vision,
    Model,
    Agentic,
    AddFolder,
    Roam,
    Pin,
    Close,
    Trash,
    Expand,
    Copy,
}

/// Paints a subtle 1.0px hairline vertical separator between toolbar icon groups.
pub fn draw_toolbar_divider(ui: &mut egui::Ui) {
    let t = theme::tokens();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(5.0, 20.0), egui::Sense::hover());
    let x = rect.center().x;
    ui.painter().line_segment(
        [Pos2::new(x, rect.min.y + 3.0), Pos2::new(x, rect.max.y - 3.0)],
        t.hairline_subtle,
    );
}

/// Draws a sleek pill-shaped procedural vector icon button matching Frontend_Reference states.
pub fn draw_icon_button(
    ui: &mut egui::Ui,
    icon: VectorIcon,
    is_active: bool,
    variant_flag: bool,
    icon_color: Color32,
    status_dot: Option<Color32>,
    tooltip: &str,
) -> egui::Response {
    let t = theme::tokens();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(26.0, 24.0), egui::Sense::click());
    let hovered = resp.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let fill = if is_active {
        t.bg_surface_active
    } else if hovered {
        t.bg_surface_hover
    } else {
        Color32::TRANSPARENT
    };
    let stroke = if hovered { t.hairline_subtle } else { Stroke::NONE };

    ui.painter()
        .rect(rect, egui::Rounding::same(999.0), fill, stroke);

    paint_vector_icon(ui.painter(), rect.center(), icon, variant_flag, icon_color);

    if let Some(dot) = status_dot {
        ui.painter()
            .circle_filled(Pos2::new(rect.max.x - 4.5, rect.min.y + 4.5), 2.8, dot);
    }

    resp.on_hover_text(tooltip)
}

/// Paints a crisp 1.45px-stroke procedural vector icon centered at `c`.
pub fn paint_vector_icon(
    painter: &egui::Painter,
    c: Pos2,
    icon: VectorIcon,
    variant_flag: bool,
    color: Color32,
) {
    let s = Stroke::new(1.45_f32, color);
    let thin = Stroke::new(1.25_f32, color);
    let p = |dx: f32, dy: f32| Pos2::new(c.x + dx, c.y + dy);

    match icon {
        VectorIcon::Mic => {
            // Capsule body
            let cap = Rect::from_min_max(p(-2.75, -5.75), p(2.75, 1.0));
            painter.rect_stroke(cap, egui::Rounding::same(2.75), s);
            // U-cradle
            painter.line_segment([p(-4.5, -0.5), p(-4.5, 1.8)], s);
            painter.line_segment([p(-4.5, 1.8), p(4.5, 1.8)], s);
            painter.line_segment([p(4.5, 1.8), p(4.5, -0.5)], s);
            // Stem & base
            painter.line_segment([p(0.0, 1.8), p(0.0, 5.2)], s);
            painter.line_segment([p(-3.0, 5.2), p(3.0, 5.2)], s);
            if variant_flag {
                painter.line_segment([p(-5.5, -5.0), p(5.5, 5.0)], s);
            }
        }
        VectorIcon::Voice => {
            // Speaker horn
            let horn = vec![
                p(-5.5, -2.0),
                p(-2.6, -2.0),
                p(0.8, -5.0),
                p(0.8, 5.0),
                p(-2.6, 2.0),
                p(-5.5, 2.0),
            ];
            painter.add(egui::Shape::convex_polygon(horn, color, Stroke::NONE));
            if variant_flag {
                // Muted X
                painter.line_segment([p(3.0, -2.5), p(6.5, 2.5)], s);
                painter.line_segment([p(6.5, -2.5), p(3.0, 2.5)], s);
            } else {
                // Dual sound waves
                painter.line_segment([p(3.0, -2.5), p(4.0, 0.0)], s);
                painter.line_segment([p(4.0, 0.0), p(3.0, 2.5)], s);
                painter.line_segment([p(5.2, -4.5), p(6.8, 0.0)], thin);
                painter.line_segment([p(6.8, 0.0), p(5.2, 4.5)], thin);
            }
        }
        VectorIcon::Chat => {
            let box_r = Rect::from_min_max(p(-6.5, -5.0), p(6.5, 3.5));
            painter.rect_stroke(box_r, egui::Rounding::same(2.5), s);
            painter.line_segment([p(-3.5, -1.8), p(3.5, -1.8)], thin);
            painter.line_segment([p(-3.5, 0.8), p(1.5, 0.8)], thin);
            painter.line_segment([p(-3.8, 3.5), p(-5.3, 5.8)], s);
            painter.line_segment([p(-5.3, 5.8), p(-1.5, 3.5)], s);
        }
        VectorIcon::Vision => {
            let body = Rect::from_min_max(p(-6.5, -4.2), p(6.5, 4.8));
            painter.rect_stroke(body, egui::Rounding::same(2.2), s);
            painter.line_segment([p(-2.5, -4.2), p(-1.4, -6.0)], thin);
            painter.line_segment([p(-1.4, -6.0), p(1.4, -6.0)], thin);
            painter.line_segment([p(1.4, -6.0), p(2.5, -4.2)], thin);
            painter.circle_stroke(p(0.0, 0.4), 2.4, s);
            painter.circle_filled(p(0.0, 0.4), 0.9, color);
        }
        VectorIcon::Model => {
            // Top isometric diamond + 2 lower stacked chevrons
            let top = [p(0.0, -6.0), p(5.5, -2.6), p(0.0, 0.6), p(-5.5, -2.6)];
            for i in 0..4 {
                painter.line_segment([top[i], top[(i + 1) % 4]], s);
            }
            painter.line_segment([p(-5.5, 0.8), p(0.0, 3.8)], thin);
            painter.line_segment([p(0.0, 3.8), p(5.5, 0.8)], thin);
            painter.line_segment([p(-5.5, 3.6), p(0.0, 6.6)], thin);
            painter.line_segment([p(0.0, 6.6), p(5.5, 3.6)], thin);
        }
        VectorIcon::Agentic => {
            // Improvised custom 4-point AI sparkle star + micro accent sparkle
            let sc = p(-0.6, 0.6);
            let pts = [
                Pos2::new(sc.x, sc.y - 5.4),
                Pos2::new(sc.x + 1.5, sc.y - 1.5),
                Pos2::new(sc.x + 5.4, sc.y),
                Pos2::new(sc.x + 1.5, sc.y + 1.5),
                Pos2::new(sc.x, sc.y + 5.4),
                Pos2::new(sc.x - 1.5, sc.y + 1.5),
                Pos2::new(sc.x - 5.4, sc.y),
                Pos2::new(sc.x - 1.5, sc.y - 1.5),
            ];
            for i in 0..pts.len() {
                painter.line_segment([pts[i], pts[(i + 1) % pts.len()]], s);
            }
            painter.circle_filled(p(4.4, -4.4), 1.35, color);
        }
        VectorIcon::AddFolder => {
            let plus = Stroke::new(1.65_f32, color);
            painter.line_segment([p(-4.5, 0.0), p(4.5, 0.0)], plus);
            painter.line_segment([p(0.0, -4.5), p(0.0, 4.5)], plus);
        }
        VectorIcon::Roam => {
            if variant_flag {
                // Play triangle (roaming active)
                let tri = vec![p(-3.0, -4.5), p(4.8, 0.0), p(-3.0, 4.5)];
                painter.add(egui::Shape::convex_polygon(tri, color, Stroke::NONE));
            } else {
                // Two vertical pause bars (parked)
                let bar = Stroke::new(2.0_f32, color);
                painter.line_segment([p(-2.5, -4.2), p(-2.5, 4.2)], bar);
                painter.line_segment([p(2.5, -4.2), p(2.5, 4.2)], bar);
            }
        }
        VectorIcon::Pin => {
            // Upright pushpin
            let head = Rect::from_min_max(p(-2.8, -5.2), p(2.8, -0.4));
            if variant_flag {
                painter.rect_filled(head, egui::Rounding::same(1.2), color);
            } else {
                painter.rect_stroke(head, egui::Rounding::same(1.2), s);
            }
            painter.line_segment([p(-4.5, 0.6), p(4.5, 0.6)], s);
            painter.line_segment([p(0.0, 0.6), p(0.0, 6.0)], s);
        }
        VectorIcon::Close => {
            painter.line_segment([p(-3.8, -3.8), p(3.8, 3.8)], s);
            painter.line_segment([p(3.8, -3.8), p(-3.8, 3.8)], s);
        }
        VectorIcon::Trash => {
            painter.line_segment([p(-5.0, -3.2), p(5.0, -3.2)], s);
            painter.line_segment([p(-2.0, -5.2), p(2.0, -5.2)], thin);
            painter.line_segment([p(-2.0, -5.2), p(-2.0, -3.2)], thin);
            painter.line_segment([p(2.0, -5.2), p(2.0, -3.2)], thin);
            painter.line_segment([p(-3.6, -3.2), p(-2.8, 5.0)], s);
            painter.line_segment([p(-2.8, 5.0), p(2.8, 5.0)], s);
            painter.line_segment([p(2.8, 5.0), p(3.6, -3.2)], s);
        }
        VectorIcon::Expand => {
            if variant_flag {
                // Compact (inward arrows)
                painter.line_segment([p(5.2, -5.2), p(1.4, -1.4)], thin);
                painter.line_segment([p(1.4, -4.2), p(1.4, -1.4)], thin);
                painter.line_segment([p(1.4, -1.4), p(4.2, -1.4)], thin);

                painter.line_segment([p(-5.2, 5.2), p(-1.4, 1.4)], thin);
                painter.line_segment([p(-4.2, 1.4), p(-1.4, 1.4)], thin);
                painter.line_segment([p(-1.4, 1.4), p(-1.4, 4.2)], thin);
            } else {
                // Expand (outward arrows)
                painter.line_segment([p(1.2, -1.2), p(4.8, -4.8)], thin);
                painter.line_segment([p(1.8, -4.8), p(4.8, -4.8)], thin);
                painter.line_segment([p(4.8, -4.8), p(4.8, -1.8)], thin);

                painter.line_segment([p(-1.2, 1.2), p(-4.8, 4.8)], thin);
                painter.line_segment([p(-4.8, 1.8), p(-4.8, 4.8)], thin);
                painter.line_segment([p(-4.8, 4.8), p(-1.8, 4.8)], thin);
            }
        }
        VectorIcon::Copy => {
            if variant_flag {
                // Checkmark
                painter.line_segment([p(-4.0, 0.2), p(-1.2, 3.2)], s);
                painter.line_segment([p(-1.2, 3.2), p(4.4, -3.2)], s);
            } else {
                let back = Rect::from_min_max(p(-4.8, -4.8), p(1.6, 1.6));
                let front = Rect::from_min_max(p(-1.6, -1.6), p(4.8, 4.8));
                painter.rect_stroke(back, egui::Rounding::same(1.5), thin);
                painter.rect_filled(front, egui::Rounding::same(1.5), theme::tokens().bg_surface_elevated);
                painter.rect_stroke(front, egui::Rounding::same(1.5), thin);
            }
        }
    }
}

pub struct Toolbar {
    pub pos: Pos2,
    pub size: Vec2,
    pub is_dragging: bool,
    pub drag_offset: Vec2,
}

impl Toolbar {
    pub fn new(screen_size: Vec2) -> Self {
        let initial_w = 340.0_f32;
        let default_x = ((screen_size.x - initial_w) * 0.5).max(20.0);
        let default_y = (screen_size.y - 75.0).max(20.0);

        Self {
            pos: Pos2::new(default_x, default_y),
            size: Vec2::new(initial_w, 36.0),
            is_dragging: false,
            drag_offset: Vec2::ZERO,
        }
    }

    pub fn get_rect(&self) -> Rect {
        Rect::from_min_size(self.pos, self.size)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        ui: &mut egui::Ui,
        is_mic_muted: bool,
        is_voice_muted: bool,
        is_chat_open: bool,
        is_roaming: bool,
        is_models_open: bool,
        is_agentic_mode: bool,
        agentic_workspace: Option<&std::path::Path>,
        llm_status: &LlmStatus,
        active_model_name: &str,
        active_engine_label: &str,
        is_always_on_top: bool,
    ) -> (ToolbarActions, Rect) {
        let t = theme::tokens();
        let mut actions = ToolbarActions::default();

        let area_resp = egui::Area::new(egui::Id::new("companion_toolbar"))
            .fixed_pos(self.pos)
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                egui::Frame::none()
                    .fill(t.bg_surface)
                    .stroke(t.hairline_border)
                    .rounding(egui::Rounding::same(999.0))
                    .inner_margin(egui::Margin::symmetric(10.0, 5.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;

                            // 6-dot drag grip
                            let grip_rect = Rect::from_min_size(ui.cursor().min, Vec2::new(12.0, 24.0));
                            let grip_resp = ui.allocate_rect(grip_rect, egui::Sense::drag());
                            if grip_resp.hovered() || self.is_dragging {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                            }
                            if grip_resp.drag_started() {
                                self.is_dragging = true;
                                if let Some(mouse_pos) = ui.ctx().pointer_latest_pos() {
                                    self.drag_offset = self.pos - mouse_pos;
                                }
                            }
                            if grip_resp.dragged() {
                                if let Some(mouse_pos) = ui.ctx().pointer_latest_pos() {
                                    self.pos = mouse_pos + self.drag_offset;
                                }
                            }
                            if grip_resp.drag_stopped() {
                                self.is_dragging = false;
                            }

                            let grip_painter = ui.painter();
                            for row in 0..3 {
                                let dot_y = grip_rect.min.y + 6.5 + row as f32 * 5.2;
                                grip_painter.circle_filled(Pos2::new(grip_rect.min.x + 3.0, dot_y), 1.15, t.text_muted);
                                grip_painter.circle_filled(Pos2::new(grip_rect.min.x + 7.5, dot_y), 1.15, t.text_muted);
                            }

                            // Group 1: Chat & Screen Vision
                            let chat_tip = if is_chat_open { "Close Chat" } else { "Open Chat" };
                            let chat_col = if is_chat_open { t.text_active_control } else { t.text_primary };
                            if draw_icon_button(ui, VectorIcon::Chat, is_chat_open, false, chat_col, None, chat_tip).clicked() {
                                actions.toggle_chat = true;
                            }

                            if draw_icon_button(
                                ui,
                                VectorIcon::Vision,
                                false,
                                false,
                                t.text_primary,
                                None,
                                "Capture Screen & Ask Companion",
                            )
                            .clicked()
                            {
                                actions.capture_screen = true;
                            }

                            draw_toolbar_divider(ui);

                            // Group 2: Audio, Model Switcher & Agentic Mode
                            let mic_live = !is_mic_muted;
                            let mic_col = if mic_live { t.status_live } else { t.text_muted };
                            let mic_dot = if mic_live { Some(t.status_live) } else { None };
                            let mic_tip = if is_mic_muted {
                                "Turn ON Mic (Whisper STT)"
                            } else {
                                "Mute Mic (Whisper STT)"
                            };
                            if draw_icon_button(ui, VectorIcon::Mic, mic_live, is_mic_muted, mic_col, mic_dot, mic_tip).clicked() {
                                actions.toggle_mic = true;
                            }

                            let voice_col = if is_voice_muted { t.text_muted } else { t.text_primary };
                            let voice_tip = if is_voice_muted {
                                "Unmute AI Voice (Kokoro TTS)"
                            } else {
                                "Mute AI Voice (Kokoro TTS)"
                            };
                            if draw_icon_button(ui, VectorIcon::Voice, false, is_voice_muted, voice_col, None, voice_tip).clicked() {
                                actions.toggle_voice = true;
                            }

                            let dot_color = match llm_status {
                                LlmStatus::Ready => t.status_live,
                                LlmStatus::Error(_) => t.status_muted,
                                _ => t.status_warn,
                            };
                            let model_col = if is_models_open {
                                t.text_active_control
                            } else {
                                t.text_primary
                            };
                            let model_tip = format!(
                                "{active_model_name} ({active_engine_label}) — Switch Model\n{}",
                                llm_status.label()
                            );
                            if draw_icon_button(
                                ui,
                                VectorIcon::Model,
                                is_models_open,
                                false,
                                model_col,
                                Some(dot_color),
                                &model_tip,
                            )
                            .clicked()
                            {
                                actions.toggle_models = true;
                            }

                            let agentic_col = if is_agentic_mode { t.accent } else { t.text_muted };
                            let agentic_tip = if is_agentic_mode {
                                "Disable Agentic Mode (Thinking Off · Shrimp Companion)"
                            } else {
                                "Enable Agentic Mode (Thinking High/XHigh · Tools & Sandbox)"
                            };
                            if draw_icon_button(
                                ui,
                                VectorIcon::Agentic,
                                is_agentic_mode,
                                is_agentic_mode,
                                agentic_col,
                                if is_agentic_mode { Some(t.accent) } else { None },
                                agentic_tip,
                            )
                            .clicked()
                            {
                                actions.toggle_agentic = true;
                            }

                            if is_agentic_mode {
                                let has_folder = agentic_workspace.is_some();
                                let folder_col = if has_folder { t.text_active_control } else { t.text_primary };
                                let folder_dot = if has_folder { Some(t.status_live) } else { None };
                                let folder_hint = match agentic_workspace {
                                    Some(folder) => format!(
                                        "Change Agentic Folder\nActive: {}\n(Full write, edit, delete & create rights)",
                                        folder.display()
                                    ),
                                    None => "Choose Agentic Workspace Folder\n(Grant write, edit, delete & create rights)"
                                        .to_string(),
                                };
                                if draw_icon_button(
                                    ui,
                                    VectorIcon::AddFolder,
                                    has_folder,
                                    false,
                                    folder_col,
                                    folder_dot,
                                    &folder_hint,
                                )
                                .clicked()
                                {
                                    actions.pick_agentic_folder = true;
                                }
                            }

                            draw_toolbar_divider(ui);

                            // Group 3: Roaming, Always-on-Top Pin & Exit
                            let roam_col = if is_roaming { t.text_primary } else { t.text_muted };
                            let roam_tip = if is_roaming {
                                "Park Companion (Stop roaming)"
                            } else {
                                "Free Companion (Resume roaming)"
                            };
                            if draw_icon_button(ui, VectorIcon::Roam, false, is_roaming, roam_col, None, roam_tip).clicked() {
                                actions.toggle_roam = true;
                            }

                            let pin_col = if is_always_on_top { t.accent } else { t.text_muted };
                            let pin_tip = if is_always_on_top {
                                "Unpin Window"
                            } else {
                                "Pin Always On Top"
                            };
                            if draw_icon_button(ui, VectorIcon::Pin, is_always_on_top, is_always_on_top, pin_col, None, pin_tip).clicked() {
                                actions.toggle_always_on_top = true;
                            }

                            if draw_icon_button(
                                ui,
                                VectorIcon::Close,
                                false,
                                false,
                                t.status_muted,
                                None,
                                "Exit Companion",
                            )
                            .clicked()
                            {
                                actions.exit_app = true;
                            }
                        });
                    });
            });

        let toolbar_rect = area_resp.response.rect;
        theme::draw_top_specular_sheen(ui.painter(), toolbar_rect, 18.0);
        self.size = toolbar_rect.size();

        // Keep inside screen boundaries
        let screen = ui.ctx().screen_rect();
        self.pos.x = self.pos.x.clamp(10.0, (screen.width() - self.size.x - 10.0).max(10.0));
        self.pos.y = self.pos.y.clamp(10.0, (screen.height() - self.size.y - 10.0).max(10.0));

        (actions, toolbar_rect)
    }
}
