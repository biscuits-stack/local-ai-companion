use eframe::egui::{self, Color32, Pos2, Rect, Rounding, Stroke, Vec2};

use crate::theme::{self, ThemeTokens};
use crate::types::LlmStatus;

#[derive(Debug, Default)]
pub struct ToolbarActions {
    pub toggle_mic: bool,
    pub toggle_voice: bool,
    pub toggle_chat: bool,
    pub toggle_roam: bool,
    pub toggle_models: bool,
    pub capture_screen: bool,
    pub toggle_always_on_top: bool,
    pub exit_app: bool,
}

pub struct Toolbar {
    pub pos: Pos2,
    pub size: Vec2,
    pub is_dragging: bool,
    pub drag_offset: Vec2,
}

#[derive(Clone, Copy)]
enum DockIcon {
    Mic,
    Voice { muted: bool },
    Chat,
    Vision,
    Models,
    Roam { active: bool },
    Pin { active: bool },
    Close,
}

impl Toolbar {
    pub fn new(screen_size: Vec2) -> Self {
        let initial_w = 264.0_f32;
        let default_x = ((screen_size.x - initial_w) * 0.5).max(20.0);
        let default_y = (screen_size.y - 72.0).max(20.0);

        Self {
            pos: Pos2::new(default_x, default_y),
            size: Vec2::new(initial_w, 40.0),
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
                    .rounding(Rounding::same(999.0))
                    .inner_margin(egui::Margin::symmetric(8.0, 4.0))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        ui.horizontal(|ui| {
                            self.draw_drag_grip(ui, t);

                            // Group 1: Chat + Vision
                            if dock_icon_button(
                                ui,
                                DockIcon::Chat,
                                if is_chat_open {
                                    t.text_active_control
                                } else {
                                    t.text_primary
                                },
                                is_chat_open,
                                None,
                                if is_chat_open { "Close Chat" } else { "Open Chat" },
                                t,
                            ) {
                                actions.toggle_chat = true;
                            }

                            if dock_icon_button(
                                ui,
                                DockIcon::Vision,
                                t.text_primary,
                                false,
                                None,
                                "Capture Screen & Ask Companion",
                                t,
                            ) {
                                actions.capture_screen = true;
                            }

                            draw_divider(ui, t);

                            // Group 2: Mic + Voice
                            if dock_icon_button(
                                ui,
                                DockIcon::Mic,
                                if is_mic_muted {
                                    t.text_secondary
                                } else {
                                    t.status_live
                                },
                                !is_mic_muted,
                                Some(if is_mic_muted {
                                    t.status_muted
                                } else {
                                    t.status_live
                                }),
                                if is_mic_muted {
                                    "Turn ON Mic (Whisper STT)"
                                } else {
                                    "Mute Mic (Whisper STT)"
                                },
                                t,
                            ) {
                                actions.toggle_mic = true;
                            }

                            if dock_icon_button(
                                ui,
                                DockIcon::Voice {
                                    muted: is_voice_muted,
                                },
                                if is_voice_muted {
                                    t.text_muted
                                } else {
                                    t.text_primary
                                },
                                false,
                                None,
                                if is_voice_muted {
                                    "Unmute AI Voice (Kokoro TTS)"
                                } else {
                                    "Mute AI Voice (Kokoro TTS)"
                                },
                                t,
                            ) {
                                actions.toggle_voice = true;
                            }

                            let model_dot = match llm_status {
                                LlmStatus::Ready => t.status_live,
                                LlmStatus::Error(_) => t.status_muted,
                                _ => t.status_warn,
                            };
                            let model_tooltip = format!(
                                "{active_model_name} ({active_engine_label}) — Switch Model"
                            );
                            if dock_icon_button(
                                ui,
                                DockIcon::Models,
                                if is_models_open {
                                    t.text_active_control
                                } else {
                                    t.text_primary
                                },
                                is_models_open,
                                Some(model_dot),
                                &model_tooltip,
                                t,
                            ) {
                                actions.toggle_models = true;
                            }

                            draw_divider(ui, t);

                            // Group 3: Window controls (Roam, Pin, Exit)
                            if dock_icon_button(
                                ui,
                                DockIcon::Roam { active: is_roaming },
                                if is_roaming {
                                    t.text_primary
                                } else {
                                    t.text_muted
                                },
                                false,
                                None,
                                if is_roaming {
                                    "Park Companion (Stop roaming)"
                                } else {
                                    "Free Companion (Resume roaming)"
                                },
                                t,
                            ) {
                                actions.toggle_roam = true;
                            }

                            if dock_icon_button(
                                ui,
                                DockIcon::Pin {
                                    active: is_always_on_top,
                                },
                                if is_always_on_top {
                                    t.accent
                                } else {
                                    t.text_muted
                                },
                                is_always_on_top,
                                None,
                                if is_always_on_top {
                                    "Unpin Window"
                                } else {
                                    "Pin Always On Top"
                                },
                                t,
                            ) {
                                actions.toggle_always_on_top = true;
                            }

                            if dock_icon_button(
                                ui,
                                DockIcon::Close,
                                t.status_muted,
                                false,
                                None,
                                "Exit Companion",
                                t,
                            ) {
                                actions.exit_app = true;
                            }
                        });
                    });
            });

        let toolbar_rect = area_resp.response.rect;
        self.size = toolbar_rect.size();

        let screen = ui.ctx().screen_rect();
        self.pos.x = self
            .pos
            .x
            .clamp(10.0, (screen.width() - self.size.x - 10.0).max(10.0));
        self.pos.y = self
            .pos
            .y
            .clamp(10.0, (screen.height() - self.size.y - 10.0).max(10.0));

        (actions, toolbar_rect)
    }

    fn draw_drag_grip(&mut self, ui: &mut egui::Ui, t: &ThemeTokens) {
        let grip_rect = Rect::from_min_size(ui.cursor().min, Vec2::new(10.0, 24.0));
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

        // ⠿ braille-dots drag handle — compact 2-column grid of 6 dots
        let p = ui.painter();
        let cx = grip_rect.center().x;
        let base_y = grip_rect.center().y - 5.0;
        let dot_color = if grip_resp.hovered() || self.is_dragging {
            t.text_secondary
        } else {
            t.text_muted
        };
        for row in 0..3_i32 {
            let dy = base_y + row as f32 * 3.8;
            p.circle_filled(Pos2::new(cx - 2.0, dy), 1.0, dot_color);
            p.circle_filled(Pos2::new(cx + 2.0, dy), 1.0, dot_color);
        }
    }
}

fn draw_divider(ui: &mut egui::Ui, t: &ThemeTokens) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(5.0, 20.0), egui::Sense::hover());
    let x = rect.center().x;
    ui.painter().line_segment(
        [
            Pos2::new(x, rect.min.y + 2.0),
            Pos2::new(x, rect.max.y - 2.0),
        ],
        t.hairline_border,
    );
}

fn dock_icon_button(
    ui: &mut egui::Ui,
    icon: DockIcon,
    fg: Color32,
    active: bool,
    status_dot: Option<Color32>,
    tooltip: &str,
    t: &ThemeTokens,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(26.0, 24.0), egui::Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let bg = if resp.is_pointer_button_down_on() {
        t.bg_surface_active
    } else if resp.hovered() {
        t.bg_surface_hover
    } else {
        Color32::TRANSPARENT
    };

    let border_stroke = if resp.hovered() {
        t.hairline_subtle
    } else {
        Stroke::NONE
    };

    let p = ui.painter();
    p.rect(rect, Rounding::same(999.0), bg, border_stroke);
    paint_icon(p, rect.center(), icon, fg);

    // Active state: slim accent underline instead of full fill
    if active {
        let accent_color = Color32::from_rgba_unmultiplied(
            t.accent.r(),
            t.accent.g(),
            t.accent.b(),
            153, // ~60% alpha
        );
        p.line_segment(
            [
                Pos2::new(rect.center().x - 5.0, rect.max.y - 1.5),
                Pos2::new(rect.center().x + 5.0, rect.max.y - 1.5),
            ],
            Stroke::new(1.5_f32, accent_color),
        );
    }

    // Status dot: inset 3px from icon edge so it doesn't touch the pill border
    if let Some(dot) = status_dot {
        p.circle_filled(Pos2::new(rect.max.x - 6.5, rect.min.y + 6.5), 2.5, dot);
    }

    resp.on_hover_text(tooltip).clicked()
}

fn paint_icon(p: &egui::Painter, c: Pos2, icon: DockIcon, color: Color32) {
    let stroke = Stroke::new(1.45_f32, color);
    match icon {
        DockIcon::Chat => {
            let r = Rect::from_center_size(Pos2::new(c.x, c.y - 1.0), Vec2::new(13.0, 10.0));
            p.rect_stroke(r, Rounding::same(3.0), stroke);
            p.line_segment(
                [
                    Pos2::new(c.x - 3.0, r.max.y),
                    Pos2::new(c.x - 5.0, r.max.y + 3.0),
                ],
                stroke,
            );
            p.line_segment(
                [
                    Pos2::new(c.x - 5.0, r.max.y + 3.0),
                    Pos2::new(c.x + 0.5, r.max.y),
                ],
                stroke,
            );
        }
        DockIcon::Vision => {
            // Minimalist camera / eye lens icon
            let r = Rect::from_center_size(c, Vec2::new(13.0, 9.5));
            p.rect_stroke(r, Rounding::same(2.5), stroke);
            p.circle_stroke(c, 2.5, stroke);
        }
        DockIcon::Models => {
            // Stacked layers icon representing local AI models
            let top = [
                Pos2::new(c.x, c.y - 5.5),
                Pos2::new(c.x + 6.0, c.y - 2.5),
                Pos2::new(c.x, c.y + 0.5),
                Pos2::new(c.x - 6.0, c.y - 2.5),
            ];
            p.add(egui::Shape::convex_polygon(
                top.to_vec(),
                Color32::TRANSPARENT,
                stroke,
            ));
            p.line_segment(
                [Pos2::new(c.x - 6.0, c.y + 1.0), Pos2::new(c.x, c.y + 4.0)],
                stroke,
            );
            p.line_segment(
                [Pos2::new(c.x, c.y + 4.0), Pos2::new(c.x + 6.0, c.y + 1.0)],
                stroke,
            );
            p.line_segment(
                [Pos2::new(c.x - 6.0, c.y + 4.0), Pos2::new(c.x, c.y + 7.0)],
                stroke,
            );
            p.line_segment(
                [Pos2::new(c.x, c.y + 7.0), Pos2::new(c.x + 6.0, c.y + 4.0)],
                stroke,
            );
        }
        DockIcon::Mic => {
            let capsule = Rect::from_center_size(Pos2::new(c.x, c.y - 2.0), Vec2::new(5.5, 8.5));
            p.rect_stroke(capsule, Rounding::same(2.75), stroke);
            p.line_segment(
                [
                    Pos2::new(c.x - 4.5, c.y + 1.5),
                    Pos2::new(c.x + 4.5, c.y + 1.5),
                ],
                Stroke::new(1.2_f32, color),
            );
            p.line_segment(
                [Pos2::new(c.x, c.y + 2.5), Pos2::new(c.x, c.y + 6.0)],
                stroke,
            );
            p.line_segment(
                [
                    Pos2::new(c.x - 3.0, c.y + 6.0),
                    Pos2::new(c.x + 3.0, c.y + 6.0),
                ],
                stroke,
            );
        }
        DockIcon::Voice { muted } => {
            // Speaker cone
            let cone = vec![
                Pos2::new(c.x - 5.5, c.y - 2.0),
                Pos2::new(c.x - 2.5, c.y - 2.0),
                Pos2::new(c.x + 1.0, c.y - 5.0),
                Pos2::new(c.x + 1.0, c.y + 5.0),
                Pos2::new(c.x - 2.5, c.y + 2.0),
                Pos2::new(c.x - 5.5, c.y + 2.0),
            ];
            p.add(egui::Shape::convex_polygon(
                cone,
                Color32::TRANSPARENT,
                stroke,
            ));
            if muted {
                p.line_segment(
                    [
                        Pos2::new(c.x + 3.0, c.y - 2.5),
                        Pos2::new(c.x + 6.5, c.y + 2.5),
                    ],
                    stroke,
                );
                p.line_segment(
                    [
                        Pos2::new(c.x + 6.5, c.y - 2.5),
                        Pos2::new(c.x + 3.0, c.y + 2.5),
                    ],
                    stroke,
                );
            } else {
                p.line_segment(
                    [Pos2::new(c.x + 3.5, c.y - 3.0), Pos2::new(c.x + 4.8, c.y)],
                    stroke,
                );
                p.line_segment(
                    [Pos2::new(c.x + 4.8, c.y), Pos2::new(c.x + 3.5, c.y + 3.0)],
                    stroke,
                );
            }
        }
        DockIcon::Roam { active } => {
            if active {
                // Play / swimming chevron
                p.line_segment(
                    [Pos2::new(c.x - 4.0, c.y - 4.5), Pos2::new(c.x + 4.5, c.y)],
                    stroke,
                );
                p.line_segment(
                    [Pos2::new(c.x + 4.5, c.y), Pos2::new(c.x - 4.0, c.y + 4.5)],
                    stroke,
                );
                p.line_segment(
                    [
                        Pos2::new(c.x - 4.0, c.y - 4.5),
                        Pos2::new(c.x - 4.0, c.y + 4.5),
                    ],
                    stroke,
                );
            } else {
                // Pause bars
                p.line_segment(
                    [
                        Pos2::new(c.x - 2.5, c.y - 4.5),
                        Pos2::new(c.x - 2.5, c.y + 4.5),
                    ],
                    Stroke::new(2.0_f32, color),
                );
                p.line_segment(
                    [
                        Pos2::new(c.x + 2.5, c.y - 4.5),
                        Pos2::new(c.x + 2.5, c.y + 4.5),
                    ],
                    Stroke::new(2.0_f32, color),
                );
            }
        }
        DockIcon::Pin { active } => {
            let head = Pos2::new(c.x, c.y - 2.5);
            if active {
                p.circle_filled(head, 3.3, color);
            } else {
                p.circle_stroke(head, 3.3, stroke);
            }
            p.line_segment(
                [Pos2::new(c.x, c.y + 0.8), Pos2::new(c.x, c.y + 6.0)],
                stroke,
            );
        }
        DockIcon::Close => {
            p.line_segment(
                [
                    Pos2::new(c.x - 4.0, c.y - 4.0),
                    Pos2::new(c.x + 4.0, c.y + 4.0),
                ],
                stroke,
            );
            p.line_segment(
                [
                    Pos2::new(c.x + 4.0, c.y - 4.0),
                    Pos2::new(c.x - 4.0, c.y + 4.0),
                ],
                stroke,
            );
        }
    }
}
