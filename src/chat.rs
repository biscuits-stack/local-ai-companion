use eframe::egui::{self, Pos2, Rect, Vec2};
use crate::markdown;
use crate::theme;
use crate::toolbar::{draw_icon_button, paint_vector_icon, VectorIcon};
use crate::types::{ChatMessage, MessageRole};

#[derive(Debug, Default)]
pub struct ChatActions {
    pub send_message: Option<String>,
    pub toggle_mic: bool,
    pub capture_screen: bool,
    pub clear_chat: bool,
    pub stop_generation: bool,
    pub close: bool,
}

pub struct ChatWindow {
    pub pos: Pos2,
    pub size: Vec2,
    pub is_dragging: bool,
    pub drag_offset: Vec2,
    pub is_resizing: bool,
    pub is_enlarged: bool,
    pub normal_size: Vec2,
    pub enlarged_size: Vec2,
    pub input_text: String,
    pub should_scroll_to_bottom: bool,
}

impl ChatWindow {
    pub fn new(screen_size: Vec2) -> Self {
        let normal_w = 390.0_f32;
        let normal_h = 530.0_f32;
        let initial_x = (screen_size.x - normal_w - 40.0).max(20.0);
        let initial_y = (screen_size.y - normal_h - 90.0).max(40.0);

        Self {
            pos: Pos2::new(initial_x, initial_y),
            size: Vec2::new(normal_w, normal_h),
            is_dragging: false,
            drag_offset: Vec2::ZERO,
            is_resizing: false,
            is_enlarged: false,
            normal_size: Vec2::new(normal_w, normal_h),
            enlarged_size: Vec2::new(
                (screen_size.x * 0.42).clamp(520.0, 740.0),
                (screen_size.y * 0.72).clamp(620.0, 860.0),
            ),
            input_text: String::new(),
            should_scroll_to_bottom: true,
        }
    }

    pub fn get_rect(&self) -> Rect {
        Rect::from_min_size(self.pos, self.size)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        ui: &mut egui::Ui,
        messages: &[ChatMessage],
        is_thinking: bool,
        is_mic_muted: bool,
        is_agentic_mode: bool,
        tokens_per_sec: Option<f32>,
    ) -> (ChatActions, Rect) {
        let t = theme::tokens();
        let screen = ui.ctx().screen_rect();
        let chat_rect = Rect::from_min_size(self.pos, self.size);
        let mut actions = ChatActions::default();

        let mut child_ui = ui.new_child(egui::UiBuilder::new().max_rect(chat_rect));

        // 1. Outer Smoked Mica Container Frame
        egui::Frame::none()
            .fill(t.bg_surface)
            .stroke(t.hairline_border)
            .rounding(t.rounding_card)
            .inner_margin(t.window_margin)
            .show(&mut child_ui, |ui| {
                ui.set_width(self.size.x - t.window_margin.sum().x);
                ui.set_height(self.size.y - t.window_margin.sum().y);

                ui.vertical(|ui| {
                    // A. HEADER BAR
                    ui.horizontal(|ui| {
                        ui.add_space(2.0);

                        // Upper-left tokens/sec pill
                        let (tps_text, tps_color) = if let Some(tps) = tokens_per_sec {
                            (format!("{tps:.1} t/s"), t.text_primary)
                        } else {
                            ("--.- t/s".to_string(), t.text_muted)
                        };
                        let speed_resp = egui::Frame::none()
                            .fill(t.bg_surface_subtle)
                            .stroke(t.hairline_subtle)
                            .rounding(t.rounding_badge)
                            .inner_margin(egui::Margin::symmetric(6.0, 2.0))
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new(tps_text)
                                        .font(egui::FontId::monospace(10.5))
                                        .color(tps_color),
                                );
                            })
                            .response;
                        speed_resp.on_hover_text("Last reply generation speed (tokens/sec)");

                        // Draggable title region + optional Agentic badge
                        let right_controls_w = 90.0_f32;
                        let title_w = (ui.available_width() - right_controls_w).max(60.0);
                        let title_rect = Rect::from_min_size(ui.cursor().min, Vec2::new(title_w, 24.0));
                        let drag_resp = ui.allocate_rect(title_rect, egui::Sense::drag());

                        if drag_resp.hovered() || self.is_dragging {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                        }
                        if drag_resp.drag_started() {
                            self.is_dragging = true;
                            if let Some(mouse_pos) = ui.ctx().pointer_latest_pos() {
                                self.drag_offset = self.pos - mouse_pos;
                            }
                        }
                        if drag_resp.dragged() {
                            if let Some(mouse_pos) = ui.ctx().pointer_latest_pos() {
                                self.pos = mouse_pos + self.drag_offset;
                            }
                        }
                        if drag_resp.drag_stopped() {
                            self.is_dragging = false;
                        }

                        let title_galley = ui.painter().layout_no_wrap(
                            "AI Companion".to_string(),
                            egui::FontId::proportional(14.0),
                            t.text_primary,
                        );
                        let title_pos = title_rect.min + Vec2::new(2.0, 3.0);
                        ui.painter().galley(title_pos, title_galley.clone(), t.text_primary);

                        if is_agentic_mode {
                            let badge_x = title_pos.x + title_galley.size().x + 6.0;
                            if badge_x + 48.0 < title_rect.max.x {
                                let badge_rect = Rect::from_min_size(
                                    Pos2::new(badge_x, title_rect.min.y + 4.0),
                                    Vec2::new(48.0, 16.0),
                                );
                                ui.painter().rect(
                                    badge_rect,
                                    t.rounding_badge,
                                    t.bg_surface_subtle,
                                    t.hairline_subtle,
                                );
                                ui.painter().text(
                                    badge_rect.center(),
                                    egui::Align2::CENTER_CENTER,
                                    "Agentic",
                                    egui::FontId::proportional(9.5),
                                    t.accent,
                                );
                            }
                        }

                        // Right header icon controls (Close, Expand/Compact, Clear)
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;

                            if draw_icon_button(
                                ui,
                                VectorIcon::Close,
                                false,
                                false,
                                t.text_secondary,
                                None,
                                "Close chat",
                            )
                            .clicked()
                            {
                                actions.close = true;
                            }

                            let size_hover = if self.is_enlarged {
                                "Switch to compact view"
                            } else {
                                "Switch to expanded view"
                            };
                            if draw_icon_button(
                                ui,
                                VectorIcon::Expand,
                                false,
                                self.is_enlarged,
                                t.text_secondary,
                                None,
                                size_hover,
                            )
                            .clicked()
                            {
                                self.is_enlarged = !self.is_enlarged;
                                self.size = if self.is_enlarged {
                                    self.enlarged_size
                                } else {
                                    self.normal_size
                                };
                                self.pos.x = self
                                    .pos
                                    .x
                                    .clamp(10.0, (screen.width() - self.size.x - 10.0).max(10.0));
                                self.pos.y = self
                                    .pos
                                    .y
                                    .clamp(10.0, (screen.height() - self.size.y - 10.0).max(10.0));
                            }

                            if draw_icon_button(
                                ui,
                                VectorIcon::Trash,
                                false,
                                false,
                                t.text_secondary,
                                None,
                                "Clear conversation",
                            )
                            .clicked()
                            {
                                actions.clear_chat = true;
                            }
                        });
                    });

                    // Hairline separator
                    ui.add_space(2.0);
                    ui.separator();
                    ui.add_space(4.0);

                    // B. SCROLLABLE MESSAGES / WELCOME AREA
                    let available_w = (self.size.x - t.window_margin.sum().x).max(200.0);
                    let max_bubble_w = (available_w - 28.0).max(160.0);
                    let approx_chars_per_line = ((available_w - 175.0) / 7.2).max(16.0) as usize;
                    let wrapped_lines: usize = self
                        .input_text
                        .split('\n')
                        .map(|line| (line.chars().count() / approx_chars_per_line) + 1)
                        .sum::<usize>()
                        .clamp(1, 3);
                    let max_input_h = 61.0_f32;
                    let input_est_h = (wrapped_lines as f32 * 17.0 + 16.0).clamp(36.0, max_input_h + 8.0);
                    let scroll_height = (self.size.y - 86.0 - input_est_h).max(120.0);

                    let has_dialogue = messages
                        .iter()
                        .any(|m| matches!(m.role, MessageRole::User | MessageRole::Assistant));

                    let now_secs = ui.ctx().input(|i| i.time);

                    egui::ScrollArea::vertical()
                        .max_height(scroll_height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_width(available_w);
                            ui.add_space(2.0);

                            // Any early system notes (e.g. chosen workspace)
                            for msg in messages {
                                match msg.role {
                                    MessageRole::User => {
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                                            ui.add_space(4.0);
                                            egui::Frame::none()
                                                .fill(t.bg_user_bubble)
                                                .rounding(t.rounding_card)
                                                .inner_margin(egui::Margin::symmetric(10.0, 8.0))
                                                .stroke(t.hairline_subtle)
                                                .show(ui, |ui| {
                                                    ui.set_max_width(max_bubble_w);
                                                    ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new(&msg.text)
                                                                .color(t.text_primary)
                                                                .size(13.0),
                                                        )
                                                        .wrap_mode(egui::TextWrapMode::Wrap),
                                                    );
                                                });
                                        });
                                    }
                                    MessageRole::Assistant => {
                                        ui.with_layout(egui::Layout::left_to_right(egui::Align::TOP), |ui| {
                                            ui.add_space(4.0);
                                            egui::Frame::none()
                                                .fill(t.bg_surface_elevated)
                                                .rounding(t.rounding_card)
                                                .inner_margin(egui::Margin::symmetric(10.0, 8.0))
                                                .stroke(t.hairline_subtle)
                                                .show(ui, |ui| {
                                                    ui.set_max_width(max_bubble_w);
                                                    ui.vertical(|ui| {
                                                        ui.horizontal(|ui| {
                                                            ui.label(
                                                                egui::RichText::new("AI")
                                                                    .color(t.accent)
                                                                    .size(11.0)
                                                                    .strong(),
                                                            );
                                                            if let Some(emo) = msg.emotion {
                                                                ui.label(
                                                                    egui::RichText::new(format!("· {}", emo.display_name()))
                                                                        .color(t.text_secondary)
                                                                        .size(11.0),
                                                                );
                                                            }
                                                            ui.with_layout(
                                                                egui::Layout::right_to_left(egui::Align::Center),
                                                                |ui| {
                                                                    let copy_id = ui.make_persistent_id(("reply_copied", &msg.id));
                                                                    let copied_until = ui
                                                                        .data(|d| d.get_temp::<f64>(copy_id))
                                                                        .unwrap_or(0.0);
                                                                    let is_copied = now_secs < copied_until;
                                                                    if is_copied {
                                                                        ui.ctx().request_repaint();
                                                                    }
                                                                    let icon_col = if is_copied {
                                                                        t.status_live
                                                                    } else {
                                                                        t.text_muted
                                                                    };
                                                                    if draw_icon_button(
                                                                        ui,
                                                                        VectorIcon::Copy,
                                                                        false,
                                                                        is_copied,
                                                                        icon_col,
                                                                        None,
                                                                        "Copy entire reply",
                                                                    )
                                                                    .clicked()
                                                                    {
                                                                        ui.ctx().copy_text(msg.text.clone());
                                                                        ui.data_mut(|d| d.insert_temp(copy_id, now_secs + 1.5));
                                                                    }
                                                                },
                                                            );
                                                        });
                                                        ui.add_space(3.0);
                                                        markdown::render_markdown(ui, &msg.text, &msg.id);
                                                    });
                                                });
                                        });
                                    }
                                    MessageRole::System => {
                                        let sys_color = if msg.text.starts_with("⚠") {
                                            t.status_warn
                                        } else {
                                            t.text_muted
                                        };
                                        ui.horizontal(|ui| {
                                            ui.add_space(8.0);
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(format!("• {}", msg.text))
                                                        .color(sys_color)
                                                        .size(11.5)
                                                        .italics(),
                                                )
                                                .wrap_mode(egui::TextWrapMode::Wrap),
                                            );
                                        });
                                    }
                                }
                                ui.add_space(6.0);
                            }

                            if !has_dialogue && !is_thinking {
                                let top_pad = ((scroll_height - 200.0) * 0.35).max(20.0);
                                ui.add_space(top_pad);
                                ui.vertical_centered(|ui| {
                                    let (emblem_rect, _) = ui.allocate_exact_size(Vec2::new(28.0, 28.0), egui::Sense::hover());
                                    ui.painter().circle_filled(emblem_rect.center(), 13.0, t.bg_surface_subtle);
                                    ui.painter().circle_stroke(emblem_rect.center(), 13.0, t.hairline_border);
                                    paint_vector_icon(
                                        ui.painter(),
                                        emblem_rect.center(),
                                        VectorIcon::Agentic,
                                        true,
                                        t.accent,
                                    );
                                    ui.add_space(10.0);
                                    ui.label(
                                        egui::RichText::new("How can I help today?")
                                            .color(t.text_primary)
                                            .size(16.0)
                                            .strong(),
                                    );
                                    ui.add_space(12.0);

                                    let suggestions = [
                                        ("Inspect my screen", true),
                                        ("Write a Python spinning donut", false),
                                        ("Summarize my notes concisely", false),
                                    ];
                                    for (label, is_vision_chip) in suggestions {
                                        let chip_btn = egui::Button::new(
                                            egui::RichText::new(label)
                                                .color(t.text_secondary)
                                                .size(12.0),
                                        )
                                        .fill(t.bg_surface_subtle)
                                        .stroke(t.hairline_subtle)
                                        .rounding(egui::Rounding::same(999.0));

                                        let resp = ui.add(chip_btn);
                                        if resp.hovered() {
                                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                        }
                                        if resp.clicked() {
                                            if is_vision_chip {
                                                actions.capture_screen = true;
                                            } else {
                                                actions.send_message = Some(label.to_string());
                                                self.should_scroll_to_bottom = true;
                                            }
                                        }
                                        ui.add_space(4.0);
                                    }
                                });
                            }

                            if is_thinking {
                                ui.ctx().request_repaint();
                                let dot_count = ((now_secs * 2.5) as usize % 3) + 1;
                                let dots = ".".repeat(dot_count);
                                ui.horizontal(|ui| {
                                    ui.add_space(6.0);
                                    egui::Frame::none()
                                        .fill(t.bg_surface_subtle)
                                        .stroke(t.hairline_subtle)
                                        .rounding(egui::Rounding::same(999.0))
                                        .inner_margin(egui::Margin::symmetric(10.0, 5.0))
                                        .show(ui, |ui| {
                                            ui.label(
                                                egui::RichText::new(format!("Thinking…{dots}"))
                                                    .color(t.accent)
                                                    .size(12.0)
                                                    .italics(),
                                            );
                                        });
                                });
                            }

                            if self.should_scroll_to_bottom {
                                ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                                self.should_scroll_to_bottom = false;
                            }
                        });

                    // Hairline separator before input bar
                    ui.separator();
                    ui.add_space(5.0);

                    // C. INPUT BAR (Rounded Smoked Container with Icon Controls + Send / Stop)
                    egui::Frame::none()
                        .fill(t.bg_surface_elevated)
                        .stroke(t.hairline_border)
                        .rounding(t.rounding_control)
                        .inner_margin(egui::Margin::symmetric(6.0, 4.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;

                                // 1. Vision Capture Icon
                                if draw_icon_button(
                                    ui,
                                    VectorIcon::Vision,
                                    false,
                                    false,
                                    t.text_secondary,
                                    None,
                                    "Capture screen and ask",
                                )
                                .clicked()
                                {
                                    actions.capture_screen = true;
                                }

                                // 2. Mic Toggle Icon
                                let mic_live = !is_mic_muted;
                                let mic_col = if mic_live { t.status_live } else { t.text_muted };
                                let mic_dot = if mic_live { Some(t.status_live) } else { None };
                                let mic_tip = if is_mic_muted { "Turn ON Mic" } else { "Mute Mic" };
                                if draw_icon_button(ui, VectorIcon::Mic, mic_live, is_mic_muted, mic_col, mic_dot, mic_tip)
                                    .clicked()
                                {
                                    actions.toggle_mic = true;
                                }

                                // 3. Multiline Input Box
                                let action_btn_w = if is_thinking { 56.0_f32 } else { 62.0_f32 };
                                let input_w =
                                    (ui.available_width() - action_btn_w - 6.0).max(80.0);
                                let input_id = ui.make_persistent_id("chat_input_box");
                                let has_focus = ui.memory(|m| m.has_focus(input_id));
                                let enter_pressed = has_focus
                                    && ui.input_mut(|i| {
                                        !i.modifiers.shift
                                            && i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                                    });

                                let text_resp = ui
                                    .vertical(|ui| {
                                        ui.set_min_width(input_w);
                                        ui.set_max_width(input_w);
                                        egui::ScrollArea::vertical()
                                            .id_salt("chat_input_scroll")
                                            .max_width(input_w)
                                            .max_height(max_input_h)
                                            .auto_shrink([false, true])
                                            .show(ui, |ui| {
                                                let inner_w = (input_w - 6.0).max(60.0);
                                                ui.set_max_width(inner_w);
                                                let text_edit = egui::TextEdit::multiline(&mut self.input_text)
                                                    .id(input_id)
                                                    .frame(false)
                                                    .hint_text(
                                                        egui::RichText::new("Message… (↵ send, ⇧↵ newline)")
                                                            .color(t.text_muted),
                                                    )
                                                    .text_color(t.text_primary)
                                                    .desired_rows(1)
                                                    .desired_width(inner_w);
                                                ui.add(text_edit)
                                            })
                                            .inner
                                    })
                                    .inner;

                                // 4. Stop (while thinking) OR Send → Button
                                if is_thinking {
                                    let stop_btn = egui::Button::new(
                                        egui::RichText::new("Stop")
                                            .color(t.text_active_control)
                                            .size(11.5)
                                            .strong(),
                                    )
                                    .fill(t.status_stop)
                                    .stroke(t.hairline_subtle)
                                    .rounding(t.rounding_control);

                                    let resp = ui
                                        .add_sized(Vec2::new(action_btn_w, 26.0), stop_btn)
                                        .on_hover_text("Stop generating");
                                    if resp.hovered() {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                    if resp.clicked() {
                                        actions.stop_generation = true;
                                    }
                                } else {
                                    let can_send = !self.input_text.trim().is_empty();
                                    let send_btn = egui::Button::new(
                                        egui::RichText::new("Send →")
                                            .color(if can_send {
                                                t.text_active_control
                                            } else {
                                                t.text_muted
                                            })
                                            .size(11.5)
                                            .strong(),
                                    )
                                    .fill(if can_send {
                                        t.bg_active_control
                                    } else {
                                        t.bg_surface_subtle
                                    })
                                    .stroke(if can_send {
                                        t.border_active_control
                                    } else {
                                        t.hairline_subtle
                                    })
                                    .rounding(t.rounding_control);

                                    let resp = ui.add_sized(Vec2::new(action_btn_w, 26.0), send_btn);
                                    if resp.hovered() && can_send {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                    if (enter_pressed || resp.clicked()) && can_send {
                                        let to_send = self.input_text.trim().to_string();
                                        self.input_text.clear();
                                        self.should_scroll_to_bottom = true;
                                        actions.send_message = Some(to_send);
                                        text_resp.request_focus();
                                    }
                                }
                            });
                        });
                });
            });

        theme::draw_top_specular_sheen(ui.painter(), chat_rect, 14.0);

        // 2. Interactive Resize Drag Handle (Bottom-Right Corner)
        let handle_size = Vec2::new(16.0, 16.0);
        let handle_rect = Rect::from_min_size(chat_rect.max - handle_size, handle_size);
        let resize_resp = ui.allocate_rect(handle_rect, egui::Sense::drag());

        if resize_resp.hovered() || self.is_resizing {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeNwSe);
        }

        if resize_resp.drag_started() {
            self.is_resizing = true;
        }

        if resize_resp.dragged() {
            let delta = resize_resp.drag_delta();
            self.size.x = (self.size.x + delta.x).clamp(300.0, (screen.width() - 40.0).max(300.0));
            self.size.y = (self.size.y + delta.y).clamp(360.0, (screen.height() - 60.0).max(360.0));
        }

        if resize_resp.drag_stopped() {
            self.is_resizing = false;
        }

        // Corner resize grip indication
        let grip_stroke = if resize_resp.hovered() || self.is_resizing {
            t.hairline_sheen
        } else {
            t.hairline_subtle
        };
        let br = chat_rect.max - Vec2::new(4.0, 4.0);
        ui.painter()
            .line_segment([br - Vec2::new(8.0, 0.0), br - Vec2::new(0.0, 8.0)], grip_stroke);
        ui.painter()
            .line_segment([br - Vec2::new(4.0, 0.0), br - Vec2::new(0.0, 4.0)], grip_stroke);

        // Clamp chat window inside viewport
        self.pos.x = self
            .pos
            .x
            .clamp(10.0, (screen.width() - self.size.x - 10.0).max(10.0));
        self.pos.y = self
            .pos
            .y
            .clamp(10.0, (screen.height() - self.size.y - 10.0).max(10.0));

        (actions, chat_rect)
    }
}
