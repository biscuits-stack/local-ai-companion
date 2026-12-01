use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Pos2, Rect, Stroke, Vec2};

use crate::markdown;
use crate::theme::{self, ThemeTokens};
use crate::types::{ChatMessage, LlmStatus, MessageRole};

#[derive(Debug, Default)]
pub struct ChatActions {
    pub send_text: Option<String>,
    pub stop_generation: bool,
    pub clear_chat: bool,
    pub toggle_mic: bool,
    pub capture_screen: bool,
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
    pub user_scrolled_up: bool,
    pub copied_feedback: Option<(String, Instant)>,
}

impl ChatWindow {
    pub fn new(screen_size: Vec2) -> Self {
        let normal_w = 410.0_f32;
        let normal_h = 540.0_f32;
        let initial_x = (screen_size.x - normal_w - 36.0).max(20.0);
        let initial_y = (screen_size.y - normal_h - 86.0).max(40.0);

        Self {
            pos: Pos2::new(initial_x, initial_y),
            size: Vec2::new(normal_w, normal_h),
            is_dragging: false,
            drag_offset: Vec2::ZERO,
            is_resizing: false,
            is_enlarged: false,
            normal_size: Vec2::new(normal_w, normal_h),
            enlarged_size: Vec2::new(
                (screen_size.x * 0.44).clamp(540.0, 760.0),
                (screen_size.y * 0.74).clamp(640.0, 860.0),
            ),
            input_text: String::new(),
            should_scroll_to_bottom: true,
            user_scrolled_up: false,
            copied_feedback: None,
        }
    }

    pub fn get_rect(&self) -> Rect {
        Rect::from_min_size(self.pos, self.size)
    }

    /// Places the chat panel directly beside the companion.
    /// Prefers the right side when it fits, otherwise opens to the left.
    /// The panel is vertically centered on the companion and clamped on-screen.
    pub fn open_beside(&mut self, anchor: Pos2, screen_size: Vec2) {
        const SIDE_GAP: f32 = 84.0; // clear the shrimp body (~140px wide)
        const EDGE_MARGIN: f32 = 12.0;

        let max_x = (screen_size.x - self.size.x - EDGE_MARGIN).max(EDGE_MARGIN);
        let max_y = (screen_size.y - self.size.y - EDGE_MARGIN).max(EDGE_MARGIN);

        let fits_right = anchor.x + SIDE_GAP + self.size.x + EDGE_MARGIN <= screen_size.x;
        let x = if fits_right {
            anchor.x + SIDE_GAP
        } else {
            anchor.x - SIDE_GAP - self.size.x
        };

        let y = anchor.y - self.size.y * 0.5;

        self.pos = Pos2::new(x.clamp(EDGE_MARGIN, max_x), y.clamp(EDGE_MARGIN, max_y));
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        ui: &mut egui::Ui,
        messages: &[ChatMessage],
        llm_status: &LlmStatus,
        is_thinking: bool,
        is_busy: bool,
        thinking_tokens: usize,
        tokens_per_sec: Option<f32>,
        is_mic_muted: bool,
    ) -> (ChatActions, Rect) {
        let t = theme::tokens();
        let screen = ui.ctx().screen_rect();
        let chat_rect = Rect::from_min_size(self.pos, self.size);
        let mut actions = ChatActions::default();

        let mut child_ui = ui.new_child(egui::UiBuilder::new().max_rect(chat_rect));

        let inner_w = (self.size.x - t.window_margin.left - t.window_margin.right).max(240.0);
        let inner_h = (self.size.y - t.window_margin.top - t.window_margin.bottom).max(240.0);
        let header_h = 44.0_f32; // title row (26) + tps strip (~10) + spacing (8)
        let composer_h = 92.0_f32;
        let scroll_h = (inner_h - header_h - composer_h - 16.0).max(100.0);

        egui::Frame::none()
            .fill(t.bg_surface)
            .stroke(t.hairline_border)
            .rounding(t.rounding_card)
            .inner_margin(t.window_margin)
            .show(&mut child_ui, |ui| {
                ui.set_width(inner_w);
                ui.set_height(inner_h);

                ui.vertical(|ui| {
                    // A. PINNED HEADER BAR
                    self.draw_header(
                        ui,
                        screen,
                        inner_w,
                        llm_status,
                        is_busy,
                        tokens_per_sec,
                        t,
                        &mut actions,
                    );
                    ui.add_space(4.0);
                    ui.separator();
                    ui.add_space(4.0);

                    // B. MIDDLE SCROLLABLE MESSAGES AREA (exact remaining height)
                    self.draw_messages(
                        ui,
                        messages,
                        is_thinking,
                        thinking_tokens,
                        inner_w,
                        scroll_h,
                        t,
                        &mut actions,
                    );

                    ui.add_space(6.0);

                    // C. PINNED BOTTOM COMPOSER CARD (Send/Stop button locked in bottom row)
                    self.draw_composer(
                        ui,
                        inner_w,
                        composer_h,
                        is_busy,
                        is_mic_muted,
                        t,
                        &mut actions,
                    );
                });
            });

        self.handle_resize_grip(ui, screen, chat_rect, t);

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

    #[allow(clippy::too_many_arguments)]
    fn draw_header(
        &mut self,
        ui: &mut egui::Ui,
        screen: Rect,
        inner_w: f32,
        llm_status: &LlmStatus,
        is_busy: bool,
        tokens_per_sec: Option<f32>,
        t: &ThemeTokens,
        actions: &mut ChatActions,
    ) {
        let (dot_color, status_text) = if is_busy {
            (t.status_warn, "Responding")
        } else {
            match llm_status {
                LlmStatus::Ready => (t.status_live, "Ready"),
                LlmStatus::Error(_) => (t.status_muted, "Error"),
                LlmStatus::DownloadingModel(_) | LlmStatus::DownloadingRuntime(_) => {
                    (t.status_warn, "Downloading")
                }
                _ => (t.status_warn, "Loading"),
            }
        };

        ui.horizontal(|ui| {
            ui.set_height(26.0);
            ui.add_space(2.0);

            // Drag region (shrinks to leave room for right-side controls)
            let drag_w = (inner_w - 160.0).max(80.0);
            let drag_rect = Rect::from_min_size(ui.cursor().min, Vec2::new(drag_w, 24.0));
            let drag_resp = ui.allocate_rect(drag_rect, egui::Sense::drag());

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

            // Status dot + title + status text — all as painter calls within the drag rect
            let painter = ui.painter();
            let dot_center = egui::Pos2::new(drag_rect.min.x + 5.0, drag_rect.center().y);
            painter.circle_filled(dot_center, 3.2, dot_color);

            let title_x = drag_rect.min.x + 14.0;
            painter.text(
                egui::Pos2::new(title_x, drag_rect.center().y),
                egui::Align2::LEFT_CENTER,
                "AI Companion",
                egui::FontId::proportional(13.0),
                t.text_primary,
            );
            // Status label sits 6px after the title's approximate end (≈94px wide at 13px)
            let status_x = (title_x + 98.0).min(drag_rect.max.x - 4.0);
            painter.text(
                egui::Pos2::new(status_x, drag_rect.center().y),
                egui::Align2::LEFT_CENTER,
                format!("· {status_text}"),
                egui::FontId::proportional(10.5),
                t.text_muted,
            );

            // Right-side controls
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Close
                let close_btn =
                    egui::Button::new(egui::RichText::new("×").color(t.text_secondary).size(13.5))
                        .rounding(t.rounding_control)
                        .fill(egui::Color32::TRANSPARENT);
                if ui.add(close_btn).on_hover_text("Close chat").clicked() {
                    actions.close = true;
                }

                // Compact / Expand
                let (size_label, size_hover) = if self.is_enlarged {
                    ("Compact", "Switch to compact view")
                } else {
                    ("Expand", "Switch to expanded view")
                };
                let size_btn = egui::Button::new(
                    egui::RichText::new(size_label)
                        .color(t.text_secondary)
                        .size(11.0),
                )
                .rounding(t.rounding_control)
                .fill(egui::Color32::TRANSPARENT);
                if ui.add(size_btn).on_hover_text(size_hover).clicked() {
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

                // Clear
                let clear_btn = egui::Button::new(
                    egui::RichText::new("Clear")
                        .color(t.text_secondary)
                        .size(11.0),
                )
                .rounding(t.rounding_control)
                .fill(egui::Color32::TRANSPARENT);
                if ui
                    .add(clear_btn)
                    .on_hover_text("Clear conversation")
                    .clicked()
                {
                    actions.clear_chat = true;
                }
            });
        });

        // Tokens-per-second status strip — sits between header and separator
        let (tps_text, tps_color) = if let Some(tps) = tokens_per_sec {
            (format!("{tps:.1} t/s"), t.accent)
        } else {
            ("-- t/s".to_string(), t.text_muted)
        };
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(tps_text)
                        .color(tps_color)
                        .size(10.0)
                        .monospace(),
                )
            ).on_hover_text("Last reply generation speed (tokens/sec)");
        });
        ui.add_space(2.0);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_messages(
        &mut self,
        ui: &mut egui::Ui,
        messages: &[ChatMessage],
        is_thinking: bool,
        thinking_tokens: usize,
        inner_w: f32,
        scroll_h: f32,
        t: &ThemeTokens,
        actions: &mut ChatActions,
    ) {
        let max_bubble_w = (inner_w - 26.0).max(180.0);
        let has_chat = messages
            .iter()
            .any(|m| matches!(m.role, MessageRole::User | MessageRole::Assistant));

        let scroll_output = egui::ScrollArea::vertical()
            .id_salt("chat_messages_scroll")
            .min_scrolled_height(scroll_h)
            .max_height(scroll_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(inner_w - 6.0);
                ui.add_space(4.0);

                if !has_chat && !is_thinking {
                    self.draw_empty_state(ui, inner_w - 16.0, t, actions);
                }

                for msg in messages {
                    match msg.role {
                        MessageRole::User => {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                                ui.add_space(4.0);
                                egui::Frame::none()
                                    .fill(t.bg_user_bubble)
                                    .rounding(t.rounding_card)
                                    .inner_margin(egui::Margin::symmetric(11.0, 8.0))
                                    .stroke(Stroke::new(
                                        1.0_f32,
                                        Color32::from_rgba_unmultiplied(
                                            t.accent.r(),
                                            t.accent.g(),
                                            t.accent.b(),
                                            40,
                                        ),
                                    ))
                                    .show(ui, |ui| {
                                        ui.set_max_width((max_bubble_w * 0.85).max(160.0));
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&msg.text)
                                                    .color(t.text_primary)
                                                    .size(13.0),
                                            )
                                            .selectable(true)
                                            .wrap_mode(egui::TextWrapMode::Wrap),
                                        );
                                    });
                            });
                        }
                        MessageRole::Assistant => {
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::TOP), |ui| {
                                ui.add_space(2.0);
                                let frame_resp = egui::Frame::none()
                                    .fill(t.bg_surface_subtle) // flatter than user bubble — AI card recedes
                                    .rounding(t.rounding_card)
                                    .inner_margin(egui::Margin::symmetric(11.0, 9.0))
                                    .stroke(t.hairline_subtle)
                                    .show(ui, |ui| {
                                        ui.set_max_width(max_bubble_w);
                                        ui.vertical(|ui| {
                                            let is_copied = self
                                                .copied_feedback
                                                .as_ref()
                                                .map(|(k, ts)| {
                                                    k == &msg.id
                                                        && ts.elapsed() < Duration::from_secs(2)
                                                })
                                                .unwrap_or(false);
                                            let card_hovered =
                                                ui.rect_contains_pointer(ui.max_rect().expand(6.0));

                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    egui::RichText::new("Convene")
                                                        .color(t.accent)
                                                        .size(11.0)
                                                        .strong(),
                                                );
                                                if let Some(emo) = msg.emotion {
                                                    ui.label(
                                                        egui::RichText::new(format!(
                                                            "· {}",
                                                            emo.display_name()
                                                        ))
                                                        .color(t.text_muted)
                                                        .size(10.5),
                                                    );
                                                }
                                                if card_hovered || is_copied {
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            let (label, color) = if is_copied {
                                                                ("Copied ✓", t.status_live)
                                                            } else {
                                                                ("Copy", t.text_muted)
                                                            };
                                                            let copy_btn = egui::Button::new(
                                                                egui::RichText::new(label)
                                                                    .color(color)
                                                                    .size(10.0),
                                                            )
                                                            .fill(t.bg_surface_subtle)
                                                            .rounding(t.rounding_badge);
                                                            if ui
                                                                .add(copy_btn)
                                                                .on_hover_text("Copy entire reply")
                                                                .clicked()
                                                            {
                                                                ui.ctx()
                                                                    .copy_text(msg.text.clone());
                                                                self.copied_feedback = Some((
                                                                    msg.id.clone(),
                                                                    Instant::now(),
                                                                ));
                                                            }
                                                        },
                                                    );
                                                }
                                            });
                                            ui.add_space(4.0);
                                            markdown::render_assistant_blocks(
                                                ui,
                                                &msg.id,
                                                &msg.text,
                                                max_bubble_w,
                                                t,
                                                &mut self.copied_feedback,
                                            );
                                        });
                                    });
                                let _ = frame_resp;
                            });
                        }
                        MessageRole::System => {
                            if has_chat {
                                ui.horizontal(|ui| {
                                    ui.add_space(6.0);
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(format!("• {}", msg.text))
                                                .color(t.text_muted)
                                                .size(11.0)
                                                .italics(),
                                        )
                                        .wrap_mode(egui::TextWrapMode::Wrap),
                                    );
                                });
                            }
                        }
                    }
                    ui.add_space(8.0);
                }

                if is_thinking {
                    ui.horizontal(|ui| {
                        ui.add_space(4.0);
                        let label = if thinking_tokens > 0 {
                            format!("Thinking… {thinking_tokens} tok")
                        } else {
                            "Thinking…".to_string()
                        };
                        egui::Frame::none()
                            .fill(t.bg_surface_elevated)
                            .stroke(t.hairline_subtle)
                            .rounding(t.rounding_badge)
                            .inner_margin(egui::Margin::symmetric(10.0, 4.0))
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new(label)
                                        .color(t.text_secondary)
                                        .size(11.0),
                                );
                            });
                    });
                    ui.add_space(4.0);
                }

                if self.should_scroll_to_bottom {
                    ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                    self.should_scroll_to_bottom = false;
                }
            });

        // Track whether the user has manually scrolled up so we don't hijack their position.
        // content_size - inner_rect height = max scroll offset; near-bottom threshold = 40px.
        let near_bottom = scroll_output.content_size.y
            - scroll_output.inner_rect.height()
            - scroll_output.state.offset.y
            < 40.0;
        if scroll_output.state.offset.y < 1.0 || near_bottom {
            self.user_scrolled_up = false;
        } else if ui.ctx().input(|i| i.raw_scroll_delta.y > 0.0) {
            self.user_scrolled_up = true;
        }
        // If a new message arrives and user is already near bottom, re-enable auto-scroll.
        if near_bottom {
            self.user_scrolled_up = false;
        }
    }

    fn draw_empty_state(
        &mut self,
        ui: &mut egui::Ui,
        width: f32,
        t: &ThemeTokens,
        actions: &mut ChatActions,
    ) {
        ui.add_space(22.0);
        ui.vertical_centered(|ui| {
            ui.set_max_width(width);
            ui.label(
                egui::RichText::new("How can I help today?")
                    .color(t.text_primary)
                    .size(15.0)
                    .strong(),
            );
            ui.add_space(14.0);

            let suggestions = [
                ("Inspect my screen", true),
                ("Write a Python spinning donut", false),
                ("Summarize my notes concisely", false),
            ];
            for (prompt, is_vision) in suggestions {
                let chip = egui::Button::new(
                    egui::RichText::new(prompt)
                        .color(t.text_secondary)
                        .size(12.0),
                )
                .fill(t.bg_surface_elevated)
                .stroke(t.hairline_subtle)
                .rounding(t.rounding_control);
                if ui.add(chip).clicked() {
                    if is_vision {
                        actions.capture_screen = true;
                    } else {
                        actions.send_text = Some(prompt.to_string());
                        self.should_scroll_to_bottom = true;
                    }
                }
                ui.add_space(4.0);
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_composer(
        &mut self,
        ui: &mut egui::Ui,
        inner_w: f32,
        composer_h: f32,
        is_busy: bool,
        is_mic_muted: bool,
        t: &ThemeTokens,
        actions: &mut ChatActions,
    ) {
        let input_id = ui.make_persistent_id("chat_composer_multiline");
        let has_focus = ui.memory(|m| m.has_focus(input_id));
        let submit_enter = has_focus
            && !is_busy
            && ui.input_mut(|i| {
                !i.modifiers.shift && i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
            });

        egui::Frame::none()
            .fill(t.bg_surface_elevated)
            .stroke(if has_focus {
                t.hairline_focus
            } else {
                t.hairline_border
            })
            .rounding(t.rounding_card)
            .inner_margin(egui::Margin::symmetric(10.0, 7.0))
            .show(ui, |ui| {
                ui.set_width((inner_w - 20.0).max(180.0));
                ui.set_min_height((composer_h - 14.0).max(66.0));

                ui.vertical(|ui| {
                    // Row 1: Dedicated scrollable multiline text area (never collides with Send)
                    egui::ScrollArea::vertical()
                        .id_salt("composer_input_scroll")
                        .max_height(60.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let edit = egui::TextEdit::multiline(&mut self.input_text)
                                .id(input_id)
                                .frame(false)
                                .desired_rows(1)
                                .desired_width(f32::INFINITY)
                                .hint_text("Message… (↵ send, ⇧↵ newline)")
                                .text_color(t.text_primary);
                            ui.add(edit);
                        });

                    ui.add_space(4.0);

                    // Row 2: Fixed bottom action bar (left: Cam & Mic, right: Send / Stop)
                    ui.horizontal(|ui| {
                        let vision_btn = egui::Button::new(
                            egui::RichText::new("Vision")
                                .color(t.text_secondary)
                                .size(11.0),
                        )
                        .fill(t.bg_surface_subtle)
                        .rounding(t.rounding_control);
                        if ui
                            .add(vision_btn)
                            .on_hover_text("Capture screen and ask")
                            .clicked()
                        {
                            actions.capture_screen = true;
                        }

                        let mic_active = !is_mic_muted;
                        let mic_fill = if mic_active {
                            Color32::from_rgba_unmultiplied(
                                t.status_live.r(),
                                t.status_live.g(),
                                t.status_live.b(),
                                38, // ~15% alpha tint
                            )
                        } else {
                            t.bg_surface_subtle
                        };
                        let mic_color = if mic_active {
                            t.status_live
                        } else {
                            t.status_muted
                        };
                        let mic_btn = egui::Button::new(
                            egui::RichText::new(if mic_active { "Mic On" } else { "Mic Off" })
                                .color(mic_color)
                                .size(11.0),
                        )
                        .fill(mic_fill)
                        .rounding(t.rounding_control);
                        if ui
                            .add(mic_btn)
                            .on_hover_text(if mic_active { "Mute Mic" } else { "Turn ON Mic" })
                            .clicked()
                        {
                            actions.toggle_mic = true;
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if is_busy {
                                let stop_btn = egui::Button::new(
                                    egui::RichText::new("Stop")
                                        .color(Color32::WHITE)
                                        .size(11.5)
                                        .strong(),
                                )
                                .fill(Color32::from_rgb(155, 58, 58))
                                .stroke(t.hairline_subtle)
                                .rounding(t.rounding_control);
                                if ui.add(stop_btn).on_hover_text("Stop generating").clicked() {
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
                                .stroke(t.border_active_control)
                                .rounding(t.rounding_control);

                                let send_clicked = ui.add_enabled(can_send, send_btn).clicked();
                                if (submit_enter || send_clicked) && can_send {
                                    let to_send = self.input_text.trim().to_string();
                                    self.input_text.clear();
                                    self.should_scroll_to_bottom = true;
                                    self.user_scrolled_up = false;
                                    actions.send_text = Some(to_send);
                                    ui.memory_mut(|m| m.request_focus(input_id));
                                }
                            }
                        });
                    });
                });
            });
    }

    fn handle_resize_grip(
        &mut self,
        ui: &mut egui::Ui,
        screen: Rect,
        chat_rect: Rect,
        t: &ThemeTokens,
    ) {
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
            self.size.x = (self.size.x + delta.x).clamp(320.0, (screen.width() - 40.0).max(320.0));
            self.size.y = (self.size.y + delta.y).clamp(380.0, (screen.height() - 60.0).max(380.0));
        }
        if resize_resp.drag_stopped() {
            self.is_resizing = false;
        }

        let grip_stroke = if resize_resp.hovered() || self.is_resizing {
            t.hairline_sheen
        } else {
            t.hairline_subtle
        };
        let br = chat_rect.max - Vec2::new(4.0, 4.0);
        ui.painter().line_segment(
            [br - Vec2::new(8.0, 0.0), br - Vec2::new(0.0, 8.0)],
            grip_stroke,
        );
        ui.painter().line_segment(
            [br - Vec2::new(4.0, 0.0), br - Vec2::new(0.0, 4.0)],
            grip_stroke,
        );
    }
}
