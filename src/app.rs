use std::path::{Path, PathBuf};
use std::time::Instant;
use eframe::egui::{self, Pos2, Rect, Vec2};

use crate::agentic_ability::approval::ApprovalRequest;
use crate::backend::{BackendEvent, BackendHandle};
use crate::chat::ChatWindow;
use crate::companion::Companion;
use crate::models::{self, DownloadableModel, InstalledModel};
use crate::toolbar::Toolbar;
use crate::types::{ChatMessage, CompanionEmotion, LlmStatus, MessageRole, Toast};
use crate::window_helper::WindowHitTestManager;

pub struct DesktopCompanionApp {
    pub companion: Companion,
    pub toolbar: Toolbar,
    pub chat_window: ChatWindow,
    pub backend: BackendHandle,
    pub llm_status: LlmStatus,
    pub messages: Vec<ChatMessage>,
    pub is_chat_open: bool,
    pub is_models_open: bool,
    pub is_download_section_open: bool,
    pub installed_models: Vec<InstalledModel>,
    pub download_catalog: Vec<DownloadableModel>,
    pub active_model_path: Option<PathBuf>,
    pub active_model_name: String,
    pub active_engine_label: String,
    pub model_popover_rect: Option<Rect>,
    pub last_tokens_per_sec: Option<f32>,
    pub is_mic_muted: bool,
    pub is_voice_muted: bool,
    pub is_always_on_top: bool,
    pub is_agentic_mode: bool,
    pub pre_agentic_voice_muted: Option<bool>,
    pub agentic_workspace: Option<PathBuf>,
    pub pending_approval: Option<ApprovalRequest>,
    pub approval_modal_rect: Option<Rect>,
    pub toast: Option<Toast>,
    pub hit_test_mgr: WindowHitTestManager,
    pub start_time: Instant,
    pub last_frame_time: Instant,
}

impl DesktopCompanionApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let screen_size = cc.egui_ctx.screen_rect().size();
        let companion = Companion::new(screen_size);
        let toolbar = Toolbar::new(screen_size);
        let chat_window = ChatWindow::new(screen_size);
        let backend = BackendHandle::new();

        let initial_messages = Vec::new();

        Self {
            companion,
            toolbar,
            chat_window,
            backend,
            llm_status: LlmStatus::DetectingHardware,
            messages: initial_messages,
            is_chat_open: false,
            is_models_open: false,
            is_download_section_open: false,
            installed_models: Vec::new(),
            download_catalog: models::curated_download_catalog(),
            active_model_path: None,
            active_model_name: "Detecting model...".to_string(),
            active_engine_label: "Auto-routing".to_string(),
            model_popover_rect: None,
            last_tokens_per_sec: None,
            is_mic_muted: true,
            is_voice_muted: false,
            is_always_on_top: true,
            is_agentic_mode: false,
            pre_agentic_voice_muted: None,
            agentic_workspace: None,
            pending_approval: None,
            approval_modal_rect: None,
            toast: Some(Toast {
                message: "🟢 Desktop Companion Active".to_string(),
                expires_at: 3.0,
            }),
            hit_test_mgr: WindowHitTestManager::new(),
            start_time: Instant::now(),
            last_frame_time: Instant::now(),
        }
    }

    pub fn show_toast(&mut self, msg: String, duration_secs: f64) {
        let current_time = self.start_time.elapsed().as_secs_f64();
        self.toast = Some(Toast {
            message: msg,
            expires_at: current_time + duration_secs,
        });
    }

    pub fn handle_send_message(&mut self, text: String, force_screenshot: bool) {
        let current_time = self.start_time.elapsed().as_secs_f64();
        self.messages.push(ChatMessage {
            id: format!("user_{current_time}"),
            role: MessageRole::User,
            text: text.clone(),
            emotion: None,
            timestamp: "Now".to_string(),
        });

        self.companion.is_thinking = true;
        self.companion.emotion = CompanionEmotion::Thinking;
        self.backend.send_message(text, force_screenshot);
    }

    fn is_same_model_path(a: &Path, b: &Path) -> bool {
        if a == b {
            return true;
        }
        a.file_name()
            .and_then(|n| n.to_str())
            .zip(b.file_name().and_then(|n| n.to_str()))
            .map(|(na, nb)| na.eq_ignore_ascii_case(nb))
            .unwrap_or(false)
    }

    fn is_catalog_item_installed(&self, item: &DownloadableModel) -> bool {
        let item_leaf = Path::new(&item.filename)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&item.filename);
        self.installed_models.iter().any(|m| {
            m.path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|f| f.eq_ignore_ascii_case(item_leaf))
                .unwrap_or(false)
        })
    }

    fn draw_model_popover(&mut self, ctx: &egui::Context, toolbar_rect: Rect) -> Rect {
        let t = crate::theme::tokens();
        let screen = ctx.screen_rect();
        let pop_w = 340.0_f32;
        let inner_w = pop_w - 24.0;
        let pos_x = (toolbar_rect.center().x - pop_w * 0.5)
            .clamp(10.0, (screen.width() - pop_w - 10.0).max(10.0));

        let open_above = toolbar_rect.min.y > 260.0;
        let (anchor_pos, pivot) = if open_above {
            (
                Pos2::new(pos_x, (toolbar_rect.min.y - 8.0).max(10.0)),
                egui::Align2::LEFT_BOTTOM,
            )
        } else {
            (
                Pos2::new(pos_x, (toolbar_rect.max.y + 8.0).min(screen.height() - 40.0)),
                egui::Align2::LEFT_TOP,
            )
        };

        let mut switch_target: Option<(PathBuf, String)> = None;
        let mut download_target: Option<DownloadableModel> = None;
        let mut refresh_clicked = false;
        let mut close_clicked = false;

        let area_resp = egui::Area::new(egui::Id::new("model_selector_popover"))
            .fixed_pos(anchor_pos)
            .pivot(pivot)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(t.bg_surface)
                    .stroke(t.hairline_border)
                    .rounding(t.rounding_card)
                    .inner_margin(egui::Margin::same(12.0))
                    .show(ui, |ui| {
                        ui.set_width(inner_w);

                        // Header: Active model title + Close button
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&self.active_model_name)
                                        .color(t.text_primary)
                                        .size(13.0)
                                        .strong(),
                                )
                                .truncate(),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if crate::toolbar::draw_icon_button(
                                    ui,
                                    crate::toolbar::VectorIcon::Close,
                                    false,
                                    false,
                                    t.text_secondary,
                                    None,
                                    "Close model picker",
                                )
                                .clicked()
                                {
                                    close_clicked = true;
                                }
                            });
                        });

                        ui.add_space(4.0);

                        // Engine badge + live status dot & label
                        ui.horizontal_wrapped(|ui| {
                            egui::Frame::none()
                                .fill(t.bg_surface_subtle)
                                .rounding(t.rounding_badge)
                                .inner_margin(egui::Margin::symmetric(6.0, 2.0))
                                .show(ui, |ui| {
                                    ui.label(
                                        egui::RichText::new(&self.active_engine_label)
                                            .color(t.text_primary)
                                            .size(10.5)
                                            .strong(),
                                    );
                                });

                            let dot_color = match &self.llm_status {
                                LlmStatus::Ready => t.status_live,
                                LlmStatus::Error(_) => t.status_muted,
                                _ => t.status_warn,
                            };
                            let (dot_rect, _) = ui.allocate_exact_size(Vec2::new(8.0, 14.0), egui::Sense::hover());
                            ui.painter().circle_filled(dot_rect.center(), 3.0, dot_color);

                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(self.llm_status.label())
                                        .color(t.text_secondary)
                                        .size(11.0),
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                        });

                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(6.0);

                        // Installed Models header
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new("Installed Models")
                                    .color(t.text_secondary)
                                    .size(11.5)
                                    .strong(),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(
                                    egui::RichText::new(format!("{}", self.installed_models.len()))
                                        .color(t.text_muted)
                                        .size(11.0),
                                );
                            });
                        });
                        ui.add_space(4.0);

                        if self.installed_models.is_empty() {
                            ui.label(
                                egui::RichText::new("No local models found in runtime/models/ yet.")
                                    .color(t.text_muted)
                                    .size(11.5)
                                    .italics(),
                            );
                        } else {
                            let is_busy = self.llm_status.is_busy();
                            egui::ScrollArea::vertical()
                                .id_salt("installed_models_scroll")
                                .max_height(190.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    for model in &self.installed_models {
                                        let is_active = self
                                            .active_model_path
                                            .as_ref()
                                            .map(|p| Self::is_same_model_path(p, &model.path))
                                            .unwrap_or(false);

                                        let hover_id = ui.make_persistent_id(("inst_model_hover", &model.id));
                                        let was_hovered = ui.data(|d| d.get_temp::<bool>(hover_id)).unwrap_or(false);

                                        let fill = if is_active {
                                            t.bg_active_control
                                        } else if was_hovered && !is_busy {
                                            t.bg_surface_hover
                                        } else {
                                            t.bg_surface_subtle
                                        };
                                        let stroke = if is_active {
                                            t.border_active_control
                                        } else {
                                            egui::Stroke::NONE
                                        };

                                        let card_resp = egui::Frame::none()
                                            .fill(fill)
                                            .stroke(stroke)
                                            .rounding(t.rounding_control)
                                            .inner_margin(egui::Margin::symmetric(8.0, 6.0))
                                            .show(ui, |ui| {
                                                ui.set_width((inner_w - 18.0).max(180.0));
                                                ui.horizontal(|ui| {
                                                    let title_color = if is_active {
                                                        t.text_active_control
                                                    } else {
                                                        t.text_primary
                                                    };
                                                    ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new(&model.display_name)
                                                                .color(title_color)
                                                                .size(12.0)
                                                                .strong(),
                                                        )
                                                        .truncate(),
                                                    );
                                                    if is_active {
                                                        ui.with_layout(
                                                            egui::Layout::right_to_left(egui::Align::Center),
                                                            |ui| {
                                                                ui.label(
                                                                    egui::RichText::new("✓")
                                                                        .color(t.text_active_control)
                                                                        .size(12.0)
                                                                        .strong(),
                                                                );
                                                            },
                                                        );
                                                    }
                                                });

                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        egui::RichText::new(&model.quant_tag)
                                                            .color(t.text_primary)
                                                            .size(10.5),
                                                    );
                                                    ui.label(
                                                        egui::RichText::new(format!(
                                                            "· {}",
                                                            models::format_bytes(model.size_bytes)
                                                        ))
                                                        .color(t.text_secondary)
                                                        .size(10.5),
                                                    );
                                                    let cap_badge = if model.vision_supported {
                                                        "· Vision"
                                                    } else {
                                                        "· Screen OCR"
                                                    };
                                                    ui.label(
                                                        egui::RichText::new(cap_badge)
                                                            .color(t.text_secondary)
                                                            .size(10.5),
                                                    );
                                                });
                                            });

                                        let click_resp = ui.interact(
                                            card_resp.response.rect,
                                            ui.make_persistent_id(("inst_model_click", &model.id)),
                                            egui::Sense::click(),
                                        );
                                        ui.data_mut(|d| d.insert_temp(hover_id, click_resp.hovered()));
                                        if click_resp.hovered() && !is_active && !is_busy {
                                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                        }
                                        if click_resp.clicked() && !is_active && !is_busy {
                                            switch_target = Some((
                                                model.path.clone(),
                                                model.display_name.clone(),
                                            ));
                                        }

                                        ui.add_space(4.0);
                                    }
                                });
                        }

                        ui.add_space(4.0);
                        ui.separator();
                        ui.add_space(4.0);

                        // Available to Download collapsible header
                        ui.horizontal(|ui| {
                            let arrow = if self.is_download_section_open { "▾" } else { "▸" };
                            let toggle_btn = egui::Button::new(
                                egui::RichText::new(format!("{arrow} Available to Download"))
                                    .color(t.text_secondary)
                                    .size(11.5)
                                    .strong(),
                            )
                            .fill(t.bg_transparent)
                            .rounding(t.rounding_control);

                            if ui.add(toggle_btn).clicked() {
                                self.is_download_section_open = !self.is_download_section_open;
                            }

                            if self.is_download_section_open {
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let idle_btn_bg = ui.visuals().widgets.inactive.weak_bg_fill;
                                    let refresh_btn = egui::Button::new(
                                        egui::RichText::new("Refresh")
                                            .color(crate::theme::text_for_fill(idle_btn_bg, false))
                                            .size(10.5),
                                    )
                                    .rounding(t.rounding_badge);
                                    if ui
                                        .add(refresh_btn)
                                        .on_hover_text("Query Hugging Face for latest quantizations")
                                        .clicked()
                                    {
                                        refresh_clicked = true;
                                    }
                                });
                            }
                        });

                        if self.is_download_section_open {
                            ui.add_space(4.0);
                            let downloadable: Vec<&DownloadableModel> = self
                                .download_catalog
                                .iter()
                                .filter(|item| !self.is_catalog_item_installed(item))
                                .collect();

                            if downloadable.is_empty() {
                                ui.label(
                                    egui::RichText::new("All curated models are already installed.")
                                        .color(t.text_muted)
                                        .size(11.0)
                                        .italics(),
                                );
                            } else {
                                let is_busy = self.llm_status.is_busy();
                                egui::ScrollArea::vertical()
                                    .id_salt("download_models_scroll")
                                    .max_height(180.0)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        for item in downloadable {
                                            ui.push_id(&item.id, |ui| {
                                                egui::Frame::none()
                                                    .fill(t.bg_surface_subtle)
                                                    .rounding(t.rounding_control)
                                                    .inner_margin(egui::Margin::symmetric(8.0, 6.0))
                                                    .show(ui, |ui| {
                                                        ui.set_width((inner_w - 18.0).max(180.0));
                                                        ui.horizontal(|ui| {
                                                            ui.vertical(|ui| {
                                                                ui.set_max_width((inner_w - 105.0).max(110.0));
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        egui::RichText::new(&item.display_name)
                                                                            .color(t.text_primary)
                                                                            .size(11.5)
                                                                            .strong(),
                                                                    )
                                                                    .truncate(),
                                                                );
                                                                let vis = if item.vision_supported {
                                                                    " · Vision"
                                                                } else if item.vram_hint.contains("OCR") {
                                                                    ""
                                                                } else {
                                                                    " · Screen OCR"
                                                                };
                                                                ui.label(
                                                                    egui::RichText::new(format!(
                                                                        "{} · {} · {}{}",
                                                                        item.quant_tag, item.size_label, item.vram_hint, vis
                                                                    ))
                                                                    .color(t.text_secondary)
                                                                    .size(10.0),
                                                                );
                                                            });

                                                            ui.with_layout(
                                                                egui::Layout::right_to_left(egui::Align::Center),
                                                                |ui| {
                                                                    let dl_btn = egui::Button::new(
                                                                        egui::RichText::new("Download")
                                                                            .color(crate::theme::active_text_for_fill(t.bg_active_control))
                                                                            .size(11.0)
                                                                            .strong(),
                                                                    )
                                                                    .fill(t.bg_active_control)
                                                                    .stroke(t.border_active_control)
                                                                    .rounding(t.rounding_badge);

                                                                    if ui
                                                                        .add_enabled(!is_busy, dl_btn)
                                                                        .on_hover_text(format!("Download from {}", item.repo_id))
                                                                        .clicked()
                                                                    {
                                                                        download_target = Some(item.clone());
                                                                    }
                                                                },
                                                            );
                                                        });
                                                    });
                                                ui.add_space(4.0);
                                            });
                                        }
                                    });
                            }
                        }
                    });
            });

        if close_clicked {
            self.is_models_open = false;
        }
        if refresh_clicked {
            self.backend.refresh_model_catalog();
            self.show_toast("Refreshing Hugging Face catalog...".to_string(), 2.5);
        }
        if let Some((path, name)) = switch_target {
            self.backend.switch_model(path);
            self.show_toast(format!("Switching to {name}..."), 3.5);
        }
        if let Some(dl) = download_target {
            self.show_toast(format!("Downloading {}...", dl.display_name), 4.0);
            self.backend.download_and_switch_model(dl);
        }

        let pop_rect = area_resp.response.rect;
        crate::theme::draw_top_specular_sheen(
            &ctx.layer_painter(area_resp.response.layer_id),
            pop_rect,
            14.0,
        );
        pop_rect
    }
}

impl eframe::App for DesktopCompanionApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        egui::Rgba::TRANSPARENT.to_array()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = Instant::now();
        let dt = (now - self.last_frame_time).as_secs_f32().min(0.1);
        self.last_frame_time = now;
        let current_time = self.start_time.elapsed().as_secs_f64();

        let screen_size = ctx.screen_rect().size();

        // 1. Process backend events
        while let Ok(event) = self.backend.event_receiver.try_recv() {
            match event {
                BackendEvent::ServerStatus { connected: _, mic_active, bot_is_talking } => {
                    self.is_mic_muted = !mic_active;
                    self.companion.is_listening = mic_active;
                    self.companion.is_speaking = bot_is_talking && !self.is_voice_muted;
                }
                BackendEvent::LlmStatusChanged(status) => {
                    self.llm_status = status.clone();
                    let label = self.active_model_name.clone();
                    match status {
                        LlmStatus::DetectingHardware => {
                            self.show_toast("Detecting GPU & compute backend...".to_string(), 2.5);
                        }
                        LlmStatus::DownloadingRuntime(detail) => {
                            self.show_toast(format!("Runtime: {detail}"), 6.0);
                        }
                        LlmStatus::DownloadingModel(detail) => {
                            self.show_toast(format!("Model: {detail}"), 6.0);
                        }
                        LlmStatus::LoadingModel => {
                            self.show_toast(format!("{label}: Loading model into VRAM..."), 4.0);
                        }
                        LlmStatus::Ready => {
                            self.show_toast(format!("{label}: Ready"), 3.0);
                        }
                        LlmStatus::Error(err) => {
                            self.show_toast(format!("{label} Error: {err}"), 5.0);
                        }
                        LlmStatus::Starting => {
                            self.show_toast(format!("Starting {label}..."), 2.5);
                        }
                    }
                }
                BackendEvent::ModelsUpdated {
                    installed,
                    catalog,
                    active_model_path,
                    active_model_name,
                    active_engine_label,
                } => {
                    self.installed_models = installed;
                    self.download_catalog = catalog;
                    self.active_model_path = active_model_path;
                    self.active_model_name = active_model_name;
                    self.active_engine_label = active_engine_label;
                }
                BackendEvent::AssistantMessage {
                    text,
                    emotion,
                    tokens_per_sec,
                } => {
                    self.companion.is_thinking = false;
                    self.companion.emotion = emotion;
                    if let Some(tps) = tokens_per_sec {
                        self.last_tokens_per_sec = Some(tps);
                    }
                    self.companion.set_subtitle(text.clone(), current_time, 7.0);

                    self.messages.push(ChatMessage {
                        id: format!("ai_{current_time}"),
                        role: MessageRole::Assistant,
                        text,
                        emotion: Some(emotion),
                        timestamp: "Now".to_string(),
                    });
                    self.chat_window.should_scroll_to_bottom = true;
                }
                BackendEvent::AssistantState { phase, emotion } => {
                    self.companion.emotion = emotion;
                    self.companion.is_thinking =
                        phase == "thinking" || phase == "scanning_screen";
                    if phase == "scanning_screen" {
                        self.show_toast("Scanning screen...".to_string(), 2.0);
                    } else if phase == "speaking" {
                        self.companion.is_speaking = !self.is_voice_muted;
                    } else if phase == "idle" {
                        self.companion.is_speaking = false;
                    }
                }
                BackendEvent::UserVoiceMessage(text) => {
                    self.messages.push(ChatMessage {
                        id: format!("voice_{current_time}"),
                        role: MessageRole::User,
                        text,
                        emotion: None,
                        timestamp: "Voice".to_string(),
                    });
                    self.chat_window.should_scroll_to_bottom = true;
                }
                BackendEvent::ApprovalRequested(req) => {
                    self.pending_approval = Some(req);
                    self.show_toast("Command approval required".to_string(), 4.0);
                }
                BackendEvent::AgenticWorkspaceChanged(path) => {
                    let leaf = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| path.display().to_string());
                    self.agentic_workspace = Some(path.clone());
                    self.show_toast(format!("Folder: {leaf}"), 3.0);
                    self.messages.push(ChatMessage {
                        id: format!("ws_{current_time}"),
                        role: MessageRole::System,
                        text: format!(
                            "Agentic workspace set to: {} (full write/edit/delete/create rights)",
                            path.display()
                        ),
                        emotion: None,
                        timestamp: "Tool".to_string(),
                    });
                    self.chat_window.should_scroll_to_bottom = true;
                }
                BackendEvent::ToolLog(msg) => {
                    self.messages.push(ChatMessage {
                        id: format!("tool_{current_time}"),
                        role: MessageRole::System,
                        text: msg,
                        emotion: None,
                        timestamp: "Tool".to_string(),
                    });
                    self.chat_window.should_scroll_to_bottom = true;
                }
                BackendEvent::Error(err) => {
                    self.show_toast(format!("⚠ {err}"), 6.0);
                    self.messages.push(ChatMessage {
                        id: format!("err_{current_time}"),
                        role: MessageRole::System,
                        text: format!("⚠ {err}"),
                        emotion: None,
                        timestamp: "Error".to_string(),
                    });
                    self.chat_window.should_scroll_to_bottom = true;
                    self.companion.is_thinking = false;
                }
            }
        }

        // 2. Global hotkeys
        if ctx.input(|i| i.modifiers.ctrl && i.modifiers.alt && i.key_pressed(egui::Key::M)) {
            self.backend.toggle_mic();
        }

        // 3. Update companion roaming physics
        self.companion.update(screen_size, dt, current_time);

        // 4. Render main overlay with full transparent frame
        let frame = egui::Frame::none().fill(crate::theme::tokens().bg_transparent);
        let toast_rect_opt = egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            // A. Draw Companion Pet
            if self.companion.draw(ui, current_time) {
                self.is_chat_open = !self.is_chat_open;
            }

            // B. Draw Chat Box if open
            if self.is_chat_open {
                let (chat_actions, _) = self.chat_window.draw(
                    ui,
                    &self.messages,
                    self.companion.is_thinking,
                    self.is_mic_muted,
                    self.is_agentic_mode,
                    self.last_tokens_per_sec,
                );

                if let Some(text) = chat_actions.send_message {
                    self.handle_send_message(text, false);
                }
                if chat_actions.toggle_mic {
                    self.backend.toggle_mic();
                }
                if chat_actions.capture_screen {
                    self.show_toast("Capturing screen for AI companion...".to_string(), 3.0);
                    self.handle_send_message("What is on my screen right now?".to_string(), true);
                }
                if chat_actions.clear_chat {
                    self.messages.clear();
                    self.backend.clear_history();
                    self.show_toast("Conversation cleared".to_string(), 2.0);
                }
                if chat_actions.stop_generation {
                    self.backend.cancel_generation();
                    self.companion.is_thinking = false;
                    self.pending_approval = None;
                    self.show_toast("Stopped generating".to_string(), 2.0);
                }
                if chat_actions.close {
                    self.is_chat_open = false;
                }
            }

            // C. Draw Floating Pill Toolbar
            let (actions, toolbar_rect) = self.toolbar.draw(
                ui,
                self.is_mic_muted,
                self.is_voice_muted,
                self.is_chat_open,
                self.companion.is_roaming,
                self.is_models_open,
                self.is_agentic_mode,
                self.agentic_workspace.as_deref(),
                &self.llm_status,
                &self.active_model_name,
                &self.active_engine_label,
                self.is_always_on_top,
            );

            if actions.toggle_mic {
                self.backend.toggle_mic();
                self.show_toast(
                    if self.is_mic_muted { "Mic: LISTENING" } else { "Mic: MUTED" }.to_string(),
                    2.5,
                );
            }

            if actions.toggle_voice {
                self.is_voice_muted = !self.is_voice_muted;
                self.pre_agentic_voice_muted = None;
                self.backend.set_voice_muted(self.is_voice_muted);
                self.show_toast(
                    if self.is_voice_muted { "AI Voice: MUTED" } else { "AI Voice: ACTIVE" }.to_string(),
                    2.5,
                );
            }

            if actions.toggle_chat {
                self.is_chat_open = !self.is_chat_open;
            }

            if actions.toggle_roam {
                self.companion.is_roaming = !self.companion.is_roaming;
                self.show_toast(
                    if self.companion.is_roaming { "Roaming: ON" } else { "Companion Parked" }.to_string(),
                    2.5,
                );
            }

            if actions.capture_screen {
                self.show_toast("Capturing screen for AI companion...".to_string(), 3.0);
                self.handle_send_message("What is on my screen right now?".to_string(), true);
            }

            if actions.toggle_models {
                self.is_models_open = !self.is_models_open;
                if self.is_models_open {
                    self.backend.refresh_model_catalog();
                }
            }

            if actions.toggle_agentic {
                self.is_agentic_mode = !self.is_agentic_mode;
                self.backend.set_agentic_mode(self.is_agentic_mode);
                if self.is_agentic_mode {
                    self.pre_agentic_voice_muted = Some(self.is_voice_muted);
                    self.is_mic_muted = true;
                    self.companion.is_listening = false;
                    self.backend.set_mic_muted(true);
                    self.is_voice_muted = true;
                    self.companion.is_speaking = false;
                    self.backend.set_voice_muted(true);
                    self.show_toast("Agentic ON (XHigh · Audio Muted)".to_string(), 2.5);
                } else {
                    if let Some(prev_voice_muted) = self.pre_agentic_voice_muted.take() {
                        self.is_voice_muted = prev_voice_muted;
                        self.backend.set_voice_muted(prev_voice_muted);
                    }
                    self.show_toast("Agentic OFF (Companion Mode)".to_string(), 2.5);
                }
            }

            if actions.pick_agentic_folder {
                self.backend.pick_agentic_workspace_folder();
            }

            // C2. Draw Floating Model Switcher Popover if open
            if self.is_models_open {
                let pop_rect = self.draw_model_popover(ctx, toolbar_rect);
                self.model_popover_rect = Some(pop_rect);
            } else {
                self.model_popover_rect = None;
            }

            // C3. Draw Human Verification Modal for Agentic Commands / Deletions
            if let Some(req) = self.pending_approval.clone() {
                let (decision, modal_rect) =
                    crate::agentic_ability::ui::draw_approval_modal(ctx, &req);
                self.approval_modal_rect = Some(modal_rect);
                if let Some(allow) = decision {
                    self.backend.respond_approval(req.id, allow);
                    self.pending_approval = None;
                    self.show_toast(
                        if allow {
                            "Command allowed"
                        } else {
                            "Command denied"
                        }
                        .to_string(),
                        2.5,
                    );
                }
            } else {
                self.approval_modal_rect = None;
            }

            if actions.toggle_always_on_top {
                self.is_always_on_top = !self.is_always_on_top;
                let level = if self.is_always_on_top {
                    egui::viewport::WindowLevel::AlwaysOnTop
                } else {
                    egui::viewport::WindowLevel::Normal
                };
                ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
                self.show_toast(
                    if self.is_always_on_top { "Always on Top: ON" } else { "Always on Top: OFF" }.to_string(),
                    2.5,
                );
            }

            if actions.exit_app {
                self.backend.shutdown();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }

            // D. Minimalist Pill Toast Notification
            let mut active_toast_rect: Option<Rect> = None;
            if let Some(toast) = &self.toast {
                if current_time < toast.expires_at {
                    let t = crate::theme::tokens();
                    let screen = ctx.screen_rect();
                    let painter = ui.painter();
                    let font = egui::FontId::proportional(12.0);
                    let galley = painter.layout_no_wrap(toast.message.clone(), font, t.text_primary);
                    let toast_w = (galley.size().x + 28.0).clamp(200.0, (screen.width() - 40.0).min(440.0));
                    let toast_h = 32.0;
                    let toast_rect = egui::Rect::from_min_size(
                        egui::Pos2::new((screen.width() - toast_w) * 0.5, 22.0),
                        Vec2::new(toast_w, toast_h),
                    );
                    active_toast_rect = Some(toast_rect);

                    painter.rect(
                        toast_rect,
                        egui::Rounding::same(999.0),
                        t.bg_surface,
                        t.hairline_border,
                    );
                    crate::theme::draw_top_specular_sheen(painter, toast_rect, 16.0);
                    painter.galley(
                        toast_rect.center() - galley.size() * 0.5,
                        galley,
                        t.text_primary,
                    );
                } else {
                    self.toast = None;
                }
            }

            active_toast_rect
        })
        .inner;

        // Update OS-level interactive hit regions so background is 100% click-through
        let mut interactive_rects = Vec::with_capacity(6);
        interactive_rects.push(self.companion.get_interactive_rect());
        if let Some(bubble_r) = self.companion.get_bubble_rect(screen_size.x) {
            interactive_rects.push(bubble_r);
        }
        interactive_rects.push(self.toolbar.get_rect());
        if self.is_chat_open {
            interactive_rects.push(self.chat_window.get_rect());
        }
        if let Some(pop_rect) = self.model_popover_rect {
            interactive_rects.push(pop_rect);
        }
        if let Some(modal_rect) = self.approval_modal_rect {
            interactive_rects.push(modal_rect);
        }
        if let Some(toast_rect) = toast_rect_opt {
            interactive_rects.push(toast_rect);
        }

        let scale_factor = ctx.pixels_per_point();
        let origin = ctx.input(|i| {
            i.viewport()
                .inner_rect
                .map(|r| r.min)
                .unwrap_or(egui::Pos2::ZERO)
        });
        let exclude_px: Vec<[i32; 4]> = interactive_rects
            .iter()
            .map(|r| {
                [
                    ((origin.x + r.min.x) * scale_factor).floor() as i32,
                    ((origin.y + r.min.y) * scale_factor).floor() as i32,
                    ((origin.x + r.max.x) * scale_factor).ceil() as i32,
                    ((origin.y + r.max.y) * scale_factor).ceil() as i32,
                ]
            })
            .collect();
        crate::screen::set_overlay_exclude_rects(exclude_px);

        self.hit_test_mgr.update_interactive_regions(
            "AI Desktop Companion",
            &interactive_rects,
            scale_factor,
        );

        // Continuous redraw for fluid swimming animation
        ctx.request_repaint();
    }
}
