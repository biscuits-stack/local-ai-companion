use eframe::egui::{self, Pos2, Rect, Vec2};

use super::approval::ApprovalRequest;
use crate::theme;

/// Renders the human verification modal for a pending sandbox command or deletion.
/// Returns `(Some(true), rect)` when allowed, `(Some(false), rect)` when denied, or `(None, rect)`.
pub fn draw_approval_modal(ctx: &egui::Context, req: &ApprovalRequest) -> (Option<bool>, Rect) {
    let t = theme::tokens();
    let screen = ctx.screen_rect();
    let modal_w = 440.0_f32.min((screen.width() - 32.0).max(280.0));
    let inner_w = modal_w - 24.0;
    let center = Pos2::new(screen.width() * 0.5, screen.height() * 0.45);

    let mut decision: Option<bool> = None;

    let area_resp = egui::Area::new(egui::Id::new("agentic_approval_modal"))
        .fixed_pos(center)
        .pivot(egui::Align2::CENTER_CENTER)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(t.bg_surface)
                .stroke(t.hairline_focus)
                .rounding(t.rounding_card)
                .inner_margin(egui::Margin::same(12.0))
                .show(ui, |ui| {
                    ui.set_width(inner_w);

                    // Header row
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("Human Verification Required")
                                .color(t.text_primary)
                                .size(13.5)
                                .strong(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            egui::Frame::none()
                                .fill(t.bg_surface_subtle)
                                .stroke(t.hairline_subtle)
                                .rounding(t.rounding_badge)
                                .inner_margin(egui::Margin::symmetric(6.0, 2.0))
                                .show(ui, |ui| {
                                    ui.label(
                                        egui::RichText::new(&req.tool_name)
                                            .font(egui::FontId::monospace(10.5))
                                            .color(t.text_primary),
                                    );
                                });
                        });
                    });

                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(format!("Sandbox: {}", req.working_dir))
                            .color(t.text_muted)
                            .size(11.0),
                    );

                    if !req.reason.trim().is_empty() {
                        ui.add_space(4.0);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(format!("Reason: {}", req.reason.trim()))
                                    .color(t.text_secondary)
                                    .size(11.5),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    }

                    ui.add_space(6.0);

                    // Command preview box
                    egui::Frame::none()
                        .fill(t.bg_code_body)
                        .stroke(t.hairline_subtle)
                        .rounding(t.rounding_control)
                        .inner_margin(egui::Margin::symmetric(8.0, 6.0))
                        .show(ui, |ui| {
                            ui.set_width((inner_w - 16.0).max(160.0));
                            egui::ScrollArea::vertical()
                                .id_salt("approval_command_scroll")
                                .max_height(110.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&req.command)
                                                .font(egui::FontId::monospace(11.5))
                                                .color(t.text_primary),
                                        )
                                        .wrap_mode(egui::TextWrapMode::Wrap),
                                    );
                                });
                        });

                    if !req.risk_notes.is_empty() {
                        ui.add_space(6.0);
                        for note in &req.risk_notes {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(format!("⚠ {note}"))
                                        .color(t.status_warn)
                                        .size(11.0),
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                        }
                    }

                    ui.add_space(10.0);

                    // Action buttons
                    ui.horizontal(|ui| {
                        let idle_btn_bg = ui.visuals().widgets.inactive.weak_bg_fill;
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let allow_btn = egui::Button::new(
                                egui::RichText::new("Allow Once")
                                    .color(theme::active_text_for_fill(t.bg_active_control))
                                    .size(12.0)
                                    .strong(),
                            )
                            .fill(t.bg_active_control)
                            .stroke(t.border_active_control)
                            .rounding(t.rounding_control);

                            if ui.add_sized(Vec2::new(92.0, 26.0), allow_btn).clicked() {
                                decision = Some(true);
                            }

                            let deny_btn = egui::Button::new(
                                egui::RichText::new("Deny")
                                    .color(theme::text_for_fill(idle_btn_bg, false))
                                    .size(12.0)
                                    .strong(),
                            )
                            .rounding(t.rounding_control);

                            if ui.add_sized(Vec2::new(72.0, 26.0), deny_btn).clicked() {
                                decision = Some(false);
                            }
                        });
                    });
                });
        });

    let modal_rect = area_resp.response.rect;
    theme::draw_top_specular_sheen(&ctx.layer_painter(area_resp.response.layer_id), modal_rect, 14.0);
    (decision, modal_rect)
}
