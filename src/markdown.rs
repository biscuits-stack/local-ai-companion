use eframe::egui::{self, text::LayoutJob, Color32, FontFamily, FontId, TextFormat};

use crate::theme;

#[derive(Debug, Clone, PartialEq, Eq)]
enum MdSegment<'a> {
    Text(&'a str),
    CodeBlock { lang: &'a str, code: &'a str },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InlineSpan<'a> {
    Plain(&'a str),
    Bold(&'a str),
    Italic(&'a str),
    Code(&'a str),
}

fn split_code_blocks(text: &str) -> Vec<MdSegment<'_>> {
    let mut out = Vec::new();
    let mut rest = text;

    while let Some(open) = rest.find("```") {
        let before = &rest[..open];
        if !before.is_empty() {
            out.push(MdSegment::Text(before));
        }

        let after_open = &rest[open + 3..];
        let (lang, body_start) = match after_open.find('\n') {
            Some(nl) => (after_open[..nl].trim(), &after_open[nl + 1..]),
            None => ("", after_open),
        };

        if let Some(close) = body_start.find("```") {
            let code = body_start[..close].trim_end_matches(&['\r', '\n'][..]);
            out.push(MdSegment::CodeBlock { lang, code });
            rest = &body_start[close + 3..];
        } else {
            let code = body_start.trim_end_matches(&['\r', '\n'][..]);
            out.push(MdSegment::CodeBlock { lang, code });
            rest = "";
            break;
        }
    }

    if !rest.is_empty() {
        out.push(MdSegment::Text(rest));
    }
    out
}

fn parse_inline_spans(line: &str) -> Vec<InlineSpan<'_>> {
    let mut spans = Vec::new();
    let mut rest = line;

    while !rest.is_empty() {
        let next_code = rest.find('`');
        let next_bold = rest.find("**");
        let next_ital = rest.find('*').filter(|&i| next_bold != Some(i));

        let next_pos = [next_code, next_bold, next_ital]
            .into_iter()
            .flatten()
            .min();

        let Some(pos) = next_pos else {
            spans.push(InlineSpan::Plain(rest));
            break;
        };

        if pos > 0 {
            spans.push(InlineSpan::Plain(&rest[..pos]));
        }

        if next_code == Some(pos) {
            let after = &rest[pos + 1..];
            if let Some(end) = after.find('`') {
                spans.push(InlineSpan::Code(&after[..end]));
                rest = &after[end + 1..];
                continue;
            }
            spans.push(InlineSpan::Plain(&rest[pos..pos + 1]));
            rest = &rest[pos + 1..];
        } else if next_bold == Some(pos) {
            let after = &rest[pos + 2..];
            if let Some(end) = after.find("**") {
                spans.push(InlineSpan::Bold(&after[..end]));
                rest = &after[end + 2..];
                continue;
            }
            spans.push(InlineSpan::Plain(&rest[pos..pos + 2]));
            rest = &rest[pos + 2..];
        } else {
            let after = &rest[pos + 1..];
            if let Some(end) = after.find('*') {
                spans.push(InlineSpan::Italic(&after[..end]));
                rest = &after[end + 1..];
                continue;
            }
            spans.push(InlineSpan::Plain(&rest[pos..pos + 1]));
            rest = &rest[pos + 1..];
        }
    }

    spans
}

fn append_inline_layout_job(job: &mut LayoutJob, text: &str, base_size: f32, base_color: Color32, force_strong: bool) {
    let t = theme::tokens();
    let normal_font = FontId::new(base_size, FontFamily::Proportional);
    let mono_font = FontId::new((base_size - 1.0).max(11.0), FontFamily::Monospace);

    for span in parse_inline_spans(text) {
        match span {
            InlineSpan::Plain(s) => {
                let mut fmt = TextFormat::simple(normal_font.clone(), base_color);
                if force_strong {
                    fmt.color = t.text_primary;
                }
                job.append(s, 0.0, fmt);
            }
            InlineSpan::Bold(s) => {
                let mut fmt = TextFormat::simple(normal_font.clone(), t.text_primary);
                fmt.extra_letter_spacing = 0.15;
                job.append(s, 0.0, fmt);
            }
            InlineSpan::Italic(s) => {
                let mut fmt = TextFormat::simple(normal_font.clone(), base_color);
                fmt.italics = true;
                job.append(s, 0.0, fmt);
            }
            InlineSpan::Code(s) => {
                let mut fmt = TextFormat::simple(mono_font.clone(), t.accent);
                fmt.background = t.bg_inline_code;
                job.append(&format!(" {s} "), 0.0, fmt);
            }
        }
    }
}

fn parse_ordered_list_item(trimmed: &str) -> Option<(&str, &str)> {
    let dot = trimmed.find(". ")?;
    if dot == 0 || dot > 3 {
        return None;
    }
    let num = &trimmed[..dot];
    if num.bytes().all(|b| b.is_ascii_digit()) {
        Some((num, trimmed[dot + 2..].trim_start()))
    } else {
        None
    }
}

fn render_text_lines(ui: &mut egui::Ui, text: &str) {
    let t = theme::tokens();
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            ui.add_space(4.0);
            continue;
        }

        if let Some(h) = trimmed.strip_prefix("### ") {
            let mut job = LayoutJob::default();
            append_inline_layout_job(&mut job, h.trim(), 13.5, t.text_primary, true);
            ui.add(egui::Label::new(job).wrap_mode(egui::TextWrapMode::Wrap));
            ui.add_space(2.0);
        } else if let Some(h) = trimmed.strip_prefix("## ") {
            let mut job = LayoutJob::default();
            append_inline_layout_job(&mut job, h.trim(), 14.5, t.text_primary, true);
            ui.add(egui::Label::new(job).wrap_mode(egui::TextWrapMode::Wrap));
            ui.add_space(2.0);
        } else if let Some(h) = trimmed.strip_prefix("# ") {
            let mut job = LayoutJob::default();
            append_inline_layout_job(&mut job, h.trim(), 15.5, t.text_primary, true);
            ui.add(egui::Label::new(job).wrap_mode(egui::TextWrapMode::Wrap));
            ui.add_space(3.0);
        } else if let Some(item) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            ui.horizontal_top(|ui| {
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new("•")
                        .color(t.accent)
                        .size(13.0),
                );
                let mut job = LayoutJob::default();
                append_inline_layout_job(&mut job, item.trim(), 13.0, t.text_primary, false);
                ui.add(egui::Label::new(job).wrap_mode(egui::TextWrapMode::Wrap));
            });
        } else if let Some((num, item)) = parse_ordered_list_item(trimmed) {
            ui.horizontal_top(|ui| {
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(format!("{num}."))
                        .color(t.accent)
                        .size(12.5),
                );
                let mut job = LayoutJob::default();
                append_inline_layout_job(&mut job, item, 13.0, t.text_primary, false);
                ui.add(egui::Label::new(job).wrap_mode(egui::TextWrapMode::Wrap));
            });
        } else {
            let mut job = LayoutJob::default();
            append_inline_layout_job(&mut job, line, 13.0, t.text_primary, false);
            ui.add(egui::Label::new(job).wrap_mode(egui::TextWrapMode::Wrap));
        }
    }
}

fn render_code_block(ui: &mut egui::Ui, lang: &str, code: &str, id_salt: &str, block_idx: usize) {
    let t = theme::tokens();
    let now = ui.ctx().input(|i| i.time);
    let copied_id = ui.make_persistent_id((id_salt, "code_copied", block_idx));
    let copied_until = ui.data(|d| d.get_temp::<f64>(copied_id)).unwrap_or(0.0);
    let is_copied = now < copied_until;
    if is_copied {
        ui.ctx().request_repaint();
    }

    ui.add_space(3.0);
    egui::Frame::none()
        .fill(t.bg_code_body)
        .stroke(t.hairline_subtle)
        .rounding(t.rounding_control)
        .show(ui, |ui| {
            // Code block header strip
            egui::Frame::none()
                .fill(t.bg_code_header)
                .inner_margin(egui::Margin::symmetric(8.0, 4.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let lang_label = if lang.is_empty() { "code" } else { lang };
                        ui.label(
                            egui::RichText::new(lang_label)
                                .font(FontId::new(10.5, FontFamily::Monospace))
                                .color(t.text_muted),
                        );

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let btn_label = if is_copied { "Copied" } else { "Copy" };
                            let btn_color = if is_copied { t.status_live } else { t.text_secondary };
                            let copy_btn = egui::Button::new(
                                egui::RichText::new(btn_label)
                                    .color(btn_color)
                                    .size(10.5),
                            )
                            .fill(t.bg_surface_subtle)
                            .rounding(t.rounding_badge);

                            let resp = ui
                                .add(copy_btn)
                                .on_hover_text("Copy code to clipboard");
                            if resp.hovered() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }
                            if resp.clicked() {
                                ui.ctx().copy_text(code.to_string());
                                ui.data_mut(|d| d.insert_temp(copied_id, now + 1.5));
                            }
                        });
                    });
                });

            // Code body
            egui::Frame::none()
                .inner_margin(egui::Margin::symmetric(8.0, 6.0))
                .show(ui, |ui| {
                    egui::ScrollArea::horizontal()
                        .id_salt((id_salt, "code_scroll", block_idx))
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let mut code_buf = code;
                            ui.add(
                                egui::TextEdit::multiline(&mut code_buf)
                                    .font(FontId::new(11.8, FontFamily::Monospace))
                                    .text_color(t.text_primary)
                                    .frame(false)
                                    .desired_width(f32::INFINITY),
                            );
                        });
                });
        });
    ui.add_space(3.0);
}

/// Renders assistant reply markdown with code blocks, inline code, emphasis, and lists.
pub fn render_markdown(ui: &mut egui::Ui, text: &str, id_salt: &str) {
    let mut code_idx = 0usize;
    for seg in split_code_blocks(text) {
        match seg {
            MdSegment::Text(plain) => render_text_lines(ui, plain),
            MdSegment::CodeBlock { lang, code } => {
                render_code_block(ui, lang, code, id_salt, code_idx);
                code_idx += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_fenced_code_blocks_cleanly() {
        let input = "Intro text\n```rust\nfn main() {}\n```\nTrailing";
        let segs = split_code_blocks(input);
        assert_eq!(segs.len(), 3);
        assert_eq!(segs[0], MdSegment::Text("Intro text\n"));
        assert_eq!(
            segs[1],
            MdSegment::CodeBlock {
                lang: "rust",
                code: "fn main() {}"
            }
        );
        assert_eq!(segs[2], MdSegment::Text("\nTrailing"));
    }

    #[test]
    fn parses_inline_bold_italic_and_code() {
        let spans = parse_inline_spans("Use `cargo test` for **fast** and *clean* checks");
        assert_eq!(
            spans,
            vec![
                InlineSpan::Plain("Use "),
                InlineSpan::Code("cargo test"),
                InlineSpan::Plain(" for "),
                InlineSpan::Bold("fast"),
                InlineSpan::Plain(" and "),
                InlineSpan::Italic("clean"),
                InlineSpan::Plain(" checks"),
            ]
        );
    }
}
