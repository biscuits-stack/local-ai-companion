use std::time::{Duration, Instant};

use eframe::egui::{self, text::LayoutJob, Color32, FontId, Margin, RichText, TextFormat};

use crate::theme::ThemeTokens;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageBlock {
    Text(String),
    Code { lang: String, code: String },
}

/// Strips a leading `[emotion]` bracket tag (e.g. `[happy]`, `[excited]`) from display text
/// since the assistant header already displays the active emotion badge.
pub fn strip_leading_emotion_tag(input: &str) -> &str {
    let trimmed = input.trim_start();
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            let tag = &rest[..end];
            if !tag.is_empty()
                && tag.len() <= 20
                && tag
                    .chars()
                    .all(|c| c.is_ascii_alphabetic() || c == '_' || c == '-')
            {
                return rest[end + 1..].trim_start();
            }
        }
    }
    trimmed
}

/// Splits a markdown message into prose and fenced code blocks.
/// Supports unclosed fences so code blocks render immediately while streaming.
pub fn parse_message_blocks(input: &str) -> Vec<MessageBlock> {
    let cleaned = strip_leading_emotion_tag(input);
    let mut blocks = Vec::new();
    let mut in_code = false;
    let mut code_lang = String::new();
    let mut buf: Vec<&str> = Vec::new();

    for line in cleaned.lines() {
        let trimmed = line.trim_start();
        if let Some(after_fence) = trimmed.strip_prefix("```") {
            if !in_code {
                flush_text(&mut blocks, &mut buf);
                code_lang = after_fence.trim().to_string();
                in_code = true;
            } else {
                flush_code(&mut blocks, &mut code_lang, &mut buf);
                in_code = false;
            }
        } else {
            buf.push(line);
        }
    }

    if in_code {
        flush_code(&mut blocks, &mut code_lang, &mut buf);
    } else {
        flush_text(&mut blocks, &mut buf);
    }

    blocks
}

fn flush_text(blocks: &mut Vec<MessageBlock>, buf: &mut Vec<&str>) {
    let text = buf.join("\n");
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        blocks.push(MessageBlock::Text(trimmed.to_string()));
    }
    buf.clear();
}

fn flush_code(blocks: &mut Vec<MessageBlock>, lang: &mut String, buf: &mut Vec<&str>) {
    let code = buf.join("\n").trim_end_matches('\n').to_string();
    blocks.push(MessageBlock::Code {
        lang: if lang.is_empty() {
            "code".to_string()
        } else {
            lang.clone()
        },
        code,
    });
    lang.clear();
    buf.clear();
}

fn append_inline_formatted(
    job: &mut LayoutJob,
    line: &str,
    normal_fmt: &TextFormat,
    bold_fmt: &TextFormat,
    code_fmt: &TextFormat,
) {
    let mut rest = line;
    while !rest.is_empty() {
        let next_tick = rest.find('`');
        let next_bold = rest.find("**");

        match (next_tick, next_bold) {
            (Some(ti), None) => {
                if ti > 0 {
                    job.append(&rest[..ti], 0.0, normal_fmt.clone());
                }
                let after = &rest[ti + 1..];
                if let Some(end) = after.find('`') {
                    job.append(&after[..end], 0.0, code_fmt.clone());
                    rest = &after[end + 1..];
                } else {
                    job.append(&rest[ti..], 0.0, normal_fmt.clone());
                    break;
                }
            }
            (Some(ti), Some(bi)) if ti < bi => {
                if ti > 0 {
                    job.append(&rest[..ti], 0.0, normal_fmt.clone());
                }
                let after = &rest[ti + 1..];
                if let Some(end) = after.find('`') {
                    job.append(&after[..end], 0.0, code_fmt.clone());
                    rest = &after[end + 1..];
                } else {
                    job.append(&rest[ti..], 0.0, normal_fmt.clone());
                    break;
                }
            }
            (_, Some(bi)) => {
                if bi > 0 {
                    job.append(&rest[..bi], 0.0, normal_fmt.clone());
                }
                let after = &rest[bi + 2..];
                if let Some(end) = after.find("**") {
                    job.append(&after[..end], 0.0, bold_fmt.clone());
                    rest = &after[end + 2..];
                } else {
                    job.append(&rest[bi..], 0.0, normal_fmt.clone());
                    break;
                }
            }
            (None, None) => {
                job.append(rest, 0.0, normal_fmt.clone());
                break;
            }
        }
    }
}

/// Renders prose with headings, bullets, inline `code`, and **bold** formatting.
fn build_prose_layout_job(text: &str, t: &ThemeTokens, wrap_width: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap_width;

    let normal_fmt = TextFormat {
        font_id: FontId::proportional(13.0),
        color: t.text_primary,
        ..Default::default()
    };
    let bold_fmt = TextFormat {
        font_id: FontId::proportional(13.0),
        color: Color32::WHITE,
        ..Default::default()
    };
    let heading_fmt = TextFormat {
        font_id: FontId::proportional(14.5),
        color: Color32::WHITE,
        ..Default::default()
    };
    let bullet_fmt = TextFormat {
        font_id: FontId::proportional(13.0),
        color: t.accent,
        ..Default::default()
    };
    let code_fmt = TextFormat {
        font_id: FontId::monospace(11.8),
        color: t.accent,
        background: Color32::from_rgb(16, 16, 21),
        ..Default::default()
    };

    for (line_idx, raw_line) in text.lines().enumerate() {
        if line_idx > 0 {
            job.append("\n", 0.0, normal_fmt.clone());
        }
        let trimmed = raw_line.trim_start();
        if let Some(h) = trimmed
            .strip_prefix("### ")
            .or_else(|| trimmed.strip_prefix("## "))
            .or_else(|| trimmed.strip_prefix("# "))
        {
            append_inline_formatted(&mut job, h, &heading_fmt, &heading_fmt, &code_fmt);
        } else if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            job.append("  • ", 0.0, bullet_fmt.clone());
            append_inline_formatted(&mut job, item, &normal_fmt, &bold_fmt, &code_fmt);
        } else {
            append_inline_formatted(&mut job, raw_line, &normal_fmt, &bold_fmt, &code_fmt);
        }
    }

    job
}

const KEYWORDS: &[&str] = &[
    "def", "class", "import", "from", "return", "if", "elif", "else", "for", "while", "in", "try",
    "except", "finally", "with", "as", "pass", "break", "continue", "lambda", "yield", "None",
    "True", "False", "and", "or", "not", "fn", "let", "mut", "pub", "struct", "enum", "impl",
    "trait", "match", "use", "mod", "const", "static", "async", "await", "where", "self", "Self",
    "function", "var", "true", "false", "null", "new", "export", "default",
];

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Lightweight pure-Rust syntax highlighter for fenced code blocks.
fn build_code_layout_job(code: &str) -> LayoutJob {
    let mut job = LayoutJob::default();
    let font = FontId::monospace(12.0);
    let plain = TextFormat {
        font_id: font.clone(),
        color: Color32::from_rgb(228, 232, 240),
        ..Default::default()
    };
    let kw_fmt = TextFormat {
        font_id: font.clone(),
        color: Color32::from_rgb(198, 149, 232),
        ..Default::default()
    };
    let str_fmt = TextFormat {
        font_id: font.clone(),
        color: Color32::from_rgb(152, 195, 121),
        ..Default::default()
    };
    let cmt_fmt = TextFormat {
        font_id: font.clone(),
        color: Color32::from_rgb(122, 130, 142),
        ..Default::default()
    };
    let num_fmt = TextFormat {
        font_id: font,
        color: Color32::from_rgb(229, 169, 112),
        ..Default::default()
    };

    for (line_idx, line) in code.lines().enumerate() {
        if line_idx > 0 {
            job.append("\n", 0.0, plain.clone());
        }
        let bytes = line.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            // Line comments (`#` or `//`)
            if bytes[i] == b'#' || (bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/')) {
                job.append(&line[i..], 0.0, cmt_fmt.clone());
                break;
            }
            // Quoted string literals
            if bytes[i] == b'"' || bytes[i] == b'\'' {
                let quote = bytes[i];
                let start = i;
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' && i + 1 < bytes.len() {
                        i += 2;
                        continue;
                    }
                    if bytes[i] == quote {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                job.append(&line[start..i], 0.0, str_fmt.clone());
                continue;
            }
            // Numbers
            if bytes[i].is_ascii_digit() && (i == 0 || !is_ident_char(bytes[i - 1])) {
                let start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_digit() || bytes[i] == b'.' || bytes[i] == b'_')
                {
                    i += 1;
                }
                job.append(&line[start..i], 0.0, num_fmt.clone());
                continue;
            }
            // Identifiers / Keywords
            if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
                let start = i;
                while i < bytes.len() && is_ident_char(bytes[i]) {
                    i += 1;
                }
                let word = &line[start..i];
                let fmt = if KEYWORDS.contains(&word) {
                    &kw_fmt
                } else {
                    &plain
                };
                job.append(word, 0.0, fmt.clone());
                continue;
            }
            // Multi-byte UTF-8 or punctuation
            let ch_len = line[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
            job.append(&line[i..i + ch_len], 0.0, plain.clone());
            i += ch_len;
        }
    }

    job
}

/// Renders an assistant message with formatted prose, syntax-highlighted code blocks, and Copy buttons.
pub fn render_assistant_blocks(
    ui: &mut egui::Ui,
    msg_id: &str,
    text: &str,
    max_width: f32,
    t: &ThemeTokens,
    copied_feedback: &mut Option<(String, Instant)>,
) {
    let blocks = parse_message_blocks(text);
    let content_w = (max_width - 20.0).max(120.0);

    for (idx, block) in blocks.iter().enumerate() {
        if idx > 0 {
            ui.add_space(6.0);
        }
        match block {
            MessageBlock::Text(prose) => {
                let job = build_prose_layout_job(prose, t, content_w);
                ui.add(egui::Label::new(job).selectable(true));
            }
            MessageBlock::Code { lang, code } => {
                let block_key = format!("{msg_id}_code_{idx}");
                render_code_block(ui, &block_key, lang, code, content_w, t, copied_feedback);
            }
        }
    }
}

fn render_code_block(
    ui: &mut egui::Ui,
    block_key: &str,
    lang: &str,
    code: &str,
    width: f32,
    t: &ThemeTokens,
    copied_feedback: &mut Option<(String, Instant)>,
) {
    let is_copied = copied_feedback
        .as_ref()
        .map(|(k, ts)| k == block_key && ts.elapsed() < Duration::from_secs(2))
        .unwrap_or(false);

    let code_bg = Color32::from_rgb(13, 13, 17);
    let header_bg = Color32::from_rgb(24, 25, 31);

    egui::Frame::none()
        .fill(code_bg)
        .stroke(t.hairline_border)
        .rounding(t.rounding_control)
        .show(ui, |ui| {
            ui.set_width(width);
            ui.vertical(|ui| {
                egui::Frame::none()
                    .fill(header_bg)
                    .inner_margin(Margin::symmetric(8.0, 4.0))
                    .show(ui, |ui| {
                        ui.set_width((width - 16.0).max(80.0));
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(lang)
                                    .font(FontId::monospace(11.0))
                                    .color(t.accent),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let (label, color) = if is_copied {
                                        ("Copied ✓", t.status_live)
                                    } else {
                                        ("Copy", t.text_primary)
                                    };
                                    let btn = egui::Button::new(
                                        RichText::new(label).color(color).size(11.0),
                                    )
                                    .fill(t.bg_surface_subtle)
                                    .stroke(t.hairline_subtle)
                                    .rounding(t.rounding_badge);

                                    if ui
                                        .add(btn)
                                        .on_hover_text("Copy code to clipboard")
                                        .clicked()
                                    {
                                        ui.ctx().copy_text(code.to_string());
                                        *copied_feedback =
                                            Some((block_key.to_string(), Instant::now()));
                                    }
                                },
                            );
                        });
                    });

                egui::Frame::none()
                    .inner_margin(Margin::symmetric(8.0, 6.0))
                    .show(ui, |ui| {
                        egui::ScrollArea::horizontal()
                            .id_salt(block_key)
                            .max_width((width - 16.0).max(80.0))
                            .show(ui, |ui| {
                                let code_job = build_code_layout_job(code);
                                ui.add(
                                    egui::Label::new(code_job)
                                        .selectable(true)
                                        .wrap_mode(egui::TextWrapMode::Extend),
                                );
                            });
                    });
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_leading_emotion_tag() {
        assert_eq!(strip_leading_emotion_tag("[excited] Hello!"), "Hello!");
        assert_eq!(strip_leading_emotion_tag("  [happy] Hi there"), "Hi there");
        assert_eq!(
            strip_leading_emotion_tag("[not a tag] keep"),
            "[not a tag] keep"
        );
    }

    #[test]
    fn parses_prose_and_python_code_block() {
        let sample =
            "[happy] Here is your donut:\n\n```python\nimport math\nprint('donut')\n```\n\nEnjoy!";
        let blocks = parse_message_blocks(sample);
        assert_eq!(
            blocks,
            vec![
                MessageBlock::Text("Here is your donut:".to_string()),
                MessageBlock::Code {
                    lang: "python".to_string(),
                    code: "import math\nprint('donut')".to_string(),
                },
                MessageBlock::Text("Enjoy!".to_string()),
            ]
        );
    }

    #[test]
    fn parses_streaming_unclosed_code_fence() {
        let streaming = "Starting code:\n```python\nimport numpy as np\nx = 1";
        let blocks = parse_message_blocks(streaming);
        assert_eq!(
            blocks,
            vec![
                MessageBlock::Text("Starting code:".to_string()),
                MessageBlock::Code {
                    lang: "python".to_string(),
                    code: "import numpy as np\nx = 1".to_string(),
                },
            ]
        );
    }

    #[test]
    fn highlights_code_without_dropping_utf8_text() {
        let snippet = "def hello():\n    # xin chào\n    return \"đẹp\" + str(42)";
        let job = build_code_layout_job(snippet);
        assert_eq!(job.text, snippet);
        assert!(job.sections.len() >= 6);
    }
}
