use crate::links::{WaLinkTarget, parse_whatsapp_link};
use crate::ui::theme::{WaPalette, wa_font_id};
use egui::text::{LayoutJob, TextFormat};
use egui::{Align, Color32, CornerRadius, CursorIcon, Layout, Pos2, Rect, Sense, Stroke, Vec2, pos2};
use std::ops::Range;
use std::sync::Arc;

const PREVIEW_CHAR_THRESHOLD: usize = 850;
const PREVIEW_LINE_THRESHOLD: usize = 18;
const PREVIEW_CUTOFF_CHARS: usize = 650;

#[derive(Debug, Clone, Copy)]
pub struct FormattedColors {
    pub text: Color32,
    pub link: Color32,
    pub code_bg: Color32,
    pub quote_bg: Color32,
    pub quote_bar: Color32,
}

impl FormattedColors {
    #[cfg(test)]
    pub fn for_bubble(pal: &WaPalette, from_me: bool) -> Self {
        let bg = if from_me {
            pal.bubble_outgoing
        } else {
            pal.bubble_incoming
        };
        let text = if from_me {
            pal.text_outgoing
        } else {
            pal.text_incoming
        };
        Self::for_bubble_colors(pal, from_me, bg, text)
    }

    pub fn for_bubble_colors(pal: &WaPalette, from_me: bool, bg: Color32, text: Color32) -> Self {
        let light_bg = crate::ui::bubble_style::bubble_luminance(bg) > 0.40;
        let crimson_bg = bg.r() > 160 && bg.g() < 80 && !light_bg;
        if from_me {
            let blue_outgoing = bg.b() > 160 && !light_bg;
            Self {
                text,
                link: if light_bg {
                    Color32::from_rgb(0x09, 0x58, 0xB8)
                } else if crimson_bg {
                    Color32::WHITE
                } else {
                    pal.link_outgoing
                },
                code_bg: if light_bg {
                    Color32::from_rgba_unmultiplied(0, 0, 0, 22)
                } else if blue_outgoing {
                    Color32::from_rgba_unmultiplied(0, 0, 0, 48)
                } else {
                    Color32::from_rgba_unmultiplied(255, 255, 255, 28)
                },
                quote_bg: if light_bg {
                    Color32::from_rgba_unmultiplied(0, 0, 0, 18)
                } else if blue_outgoing {
                    Color32::from_rgba_unmultiplied(0, 0, 0, 36)
                } else {
                    Color32::from_rgba_unmultiplied(255, 255, 255, 22)
                },
                quote_bar: if light_bg {
                    Color32::from_rgb(0x4F, 0x4C, 0x45)
                } else {
                    Color32::from_rgba_unmultiplied(255, 255, 255, 210)
                },
            }
        } else {
            Self {
                text,
                link: if light_bg && pal.link_incoming.r() > 90 {
                    Color32::from_rgb(0x09, 0x58, 0xB8)
                } else if crimson_bg {
                    Color32::WHITE
                } else {
                    pal.link_incoming
                },
                code_bg: pal.bg_elevated,
                quote_bg: pal.quote_incoming_bg,
                quote_bar: if light_bg {
                    Color32::from_rgb(0x4F, 0x4C, 0x45)
                } else {
                    pal.quote_incoming_bar
                },
            }
        }
    }
}

pub type MentionResolver<'a> = dyn Fn(&str) -> Option<(String, String)> + 'a;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormattedClick {
    OpenUrl(String),
    WaLink(WaLinkTarget),
    OpenMention(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InlineStyle {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineSpan {
    Text {
        text: String,
        style: InlineStyle,
    },
    Link {
        display: String,
        url: String,
        style: InlineStyle,
    },
    Mention {
        text: String,
        target_jid: Option<String>,
        style: InlineStyle,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaBlock {
    Paragraph(Vec<InlineSpan>),
    BulletItem(Vec<InlineSpan>),
    NumberedItem {
        number: String,
        spans: Vec<InlineSpan>,
    },
    Blockquote(Vec<Vec<InlineSpan>>),
    CodeBlock(String),
    EmptyLine,
}

pub fn parse_blocks(text: &str) -> Vec<WaBlock> {
    parse_blocks_with_mentions(text, None)
}

pub fn parse_blocks_with_mentions(
    text: &str,
    mention_resolver: Option<&MentionResolver<'_>>,
) -> Vec<WaBlock> {
    let lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let mut blocks = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed.is_empty() {
            if !matches!(blocks.last(), Some(WaBlock::EmptyLine) | None) {
                blocks.push(WaBlock::EmptyLine);
            }
            i += 1;
            continue;
        }

        // Single-line standalone fenced block ```code```
        if trimmed.starts_with("```") && trimmed.ends_with("```") && trimmed.len() > 6 {
            let inner = &trimmed[3..trimmed.len() - 3];
            if !inner.contains("```") {
                blocks.push(WaBlock::CodeBlock(inner.to_string()));
                i += 1;
                continue;
            }
        }

        // Multi-line fenced code block starting with ```
        if let Some(after_open) = trimmed.strip_prefix("```") {
            let mut close_idx = None;
            for (j, cand) in lines.iter().enumerate().skip(i + 1) {
                if cand.trim() == "```" || cand.trim().ends_with("```") {
                    close_idx = Some(j);
                    break;
                }
            }
            if let Some(end_j) = close_idx {
                let mut code_lines = Vec::new();
                if !after_open.is_empty() {
                    code_lines.push(after_open);
                }
                for cand in &lines[(i + 1)..end_j] {
                    code_lines.push(*cand);
                }
                let end_trim = lines[end_j].trim();
                if end_trim != "```"
                    && let Some(before_close) = end_trim.strip_suffix("```")
                    && !before_close.is_empty()
                {
                    code_lines.push(before_close);
                }
                blocks.push(WaBlock::CodeBlock(code_lines.join("\n")));
                i = end_j + 1;
                continue;
            }
        }

        // Blockquote (> text), grouping consecutive quoted lines
        if let Some(q_content) = strip_blockquote_prefix(line) {
            let mut quote_lines = vec![parse_inline_spans_with_mentions(q_content, mention_resolver)];
            i += 1;
            while i < lines.len() {
                if let Some(next_q) = strip_blockquote_prefix(lines[i]) {
                    quote_lines.push(parse_inline_spans_with_mentions(next_q, mention_resolver));
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(WaBlock::Blockquote(quote_lines));
            continue;
        }

        // Bulleted list (- item or * item; preserves *bold* because bullet requires whitespace after marker)
        let indent_trimmed = line.trim_start();
        if let Some(rest) = indent_trimmed
            .strip_prefix("- ")
            .or_else(|| indent_trimmed.strip_prefix("* "))
        {
            blocks.push(WaBlock::BulletItem(parse_inline_spans_with_mentions(
                rest,
                mention_resolver,
            )));
            i += 1;
            continue;
        }

        // Numbered list (1. item .. 999. item)
        if let Some((num, rest)) = parse_numbered_prefix(indent_trimmed) {
            blocks.push(WaBlock::NumberedItem {
                number: num.to_string(),
                spans: parse_inline_spans_with_mentions(rest, mention_resolver),
            });
            i += 1;
            continue;
        }

        blocks.push(WaBlock::Paragraph(parse_inline_spans_with_mentions(
            line,
            mention_resolver,
        )));
        i += 1;
    }

    while matches!(blocks.last(), Some(WaBlock::EmptyLine)) {
        blocks.pop();
    }
    blocks
}

fn strip_blockquote_prefix(line: &str) -> Option<&str> {
    let t = line.trim_start();
    if let Some(rest) = t.strip_prefix("> ") {
        Some(rest)
    } else if t == ">" {
        Some("")
    } else {
        None
    }
}

fn parse_numbered_prefix(line: &str) -> Option<(&str, &str)> {
    let dot_idx = line.find(". ")?;
    if dot_idx == 0 || dot_idx > 4 {
        return None;
    }
    let num = &line[..dot_idx];
    if num.chars().all(|c| c.is_ascii_digit()) {
        Some((num, &line[dot_idx + 2..]))
    } else {
        None
    }
}

#[cfg(test)]
pub fn parse_inline_spans(input: &str) -> Vec<InlineSpan> {
    parse_inline_spans_with_mentions(input, None)
}

pub fn parse_inline_spans_with_mentions(
    input: &str,
    mention_resolver: Option<&MentionResolver<'_>>,
) -> Vec<InlineSpan> {
    let mut raw = Vec::new();
    parse_inline_into(input, InlineStyle::default(), mention_resolver, &mut raw);
    coalesce_spans(raw)
}

fn parse_inline_into(
    input: &str,
    style: InlineStyle,
    mention_resolver: Option<&MentionResolver<'_>>,
    out: &mut Vec<InlineSpan>,
) {
    let mut i = 0usize;
    let mut plain_start = 0usize;

    let flush_plain = |out: &mut Vec<InlineSpan>, start: usize, end: usize| {
        if end > start {
            out.push(InlineSpan::Text {
                text: input[start..end].to_string(),
                style: style.clone(),
            });
        }
    };

    while i < input.len() {
        let rest = &input[i..];

        // 1. Inline monospace code: ```...``` then `...` (no nested styling inside code)
        if !style.code {
            if rest.starts_with("```")
                && let Some(end_rel) = rest[3..].find("```")
                && end_rel > 0
            {
                flush_plain(out, plain_start, i);
                out.push(InlineSpan::Text {
                    text: rest[3..3 + end_rel].to_string(),
                    style: InlineStyle {
                        code: true,
                        ..Default::default()
                    },
                });
                i += 3 + end_rel + 3;
                plain_start = i;
                continue;
            }
            if rest.starts_with('`')
                && !rest.starts_with("``")
                && let Some(end_rel) = rest[1..].find('`')
                && end_rel > 0
            {
                let code_body = &rest[1..1 + end_rel];
                if !code_body.trim().is_empty() {
                    flush_plain(out, plain_start, i);
                    out.push(InlineSpan::Text {
                        text: code_body.to_string(),
                        style: InlineStyle {
                            code: true,
                            ..Default::default()
                        },
                    });
                    i += 1 + end_rel + 1;
                    plain_start = i;
                    continue;
                }
            }
        }

        // 2. Direct inline URLs BEFORE _/*/~ so URLs with underscores or query params stay intact
        let prev_char = input[..i].chars().next_back();
        if let Some((display_len, target_url)) = match_inline_url(rest, prev_char) {
            flush_plain(out, plain_start, i);
            out.push(InlineSpan::Link {
                display: input[i..i + display_len].to_string(),
                url: target_url,
                style: style.clone(),
            });
            i += display_len;
            plain_start = i;
            continue;
        }

        // 3. @mentions (outside email addresses and inline code)
        if !style.code
            && rest.starts_with('@')
            && is_mention_boundary_before(prev_char)
        {
            let mut digit_end = 1usize;
            while digit_end < rest.len() && rest.as_bytes()[digit_end].is_ascii_digit() {
                digit_end += 1;
            }
            let digit_len = digit_end - 1;
            if (7..=20).contains(&digit_len)
                && let Some(resolver) = mention_resolver
                && let Some((resolved_name, target_jid)) = resolver(&rest[1..digit_end])
            {
                flush_plain(out, plain_start, i);
                out.push(InlineSpan::Mention {
                    text: format!("@{resolved_name}"),
                    target_jid: Some(target_jid),
                    style: style.clone(),
                });
                i += digit_end;
                plain_start = i;
                continue;
            }
            if let Some(m_len) = match_mention_token(rest) {
                flush_plain(out, plain_start, i);
                out.push(InlineSpan::Mention {
                    text: input[i..i + m_len].to_string(),
                    target_jid: None,
                    style: style.clone(),
                });
                i += m_len;
                plain_start = i;
                continue;
            }
        }

        // 4. WhatsApp paired inline styles (*bold*, _italic_, ~strikethrough~)
        let ch = rest.chars().next().expect("non-empty rest");
        if !style.code
            && matches!(ch, '*' | '_' | '~')
            && !style_has_marker(&style, ch)
            && is_open_delim_valid(input, i, ch)
            && let Some(close_rel) = find_closing_delim(&rest[ch.len_utf8()..], ch)
        {
            let inner = &rest[ch.len_utf8()..ch.len_utf8() + close_rel];
            flush_plain(out, plain_start, i);
            let mut next_style = style.clone();
            match ch {
                '*' => next_style.bold = true,
                '_' => next_style.italic = true,
                '~' => next_style.strike = true,
                _ => {}
            }
            parse_inline_into(inner, next_style, mention_resolver, out);
            i += ch.len_utf8() + close_rel + ch.len_utf8();
            plain_start = i;
            continue;
        }

        i += ch.len_utf8();
    }

    flush_plain(out, plain_start, input.len());
}

fn coalesce_spans(spans: Vec<InlineSpan>) -> Vec<InlineSpan> {
    let mut out: Vec<InlineSpan> = Vec::with_capacity(spans.len());
    for span in spans {
        match (out.last_mut(), &span) {
            (
                Some(InlineSpan::Text {
                    text: prev_t,
                    style: prev_s,
                }),
                InlineSpan::Text { text, style },
            ) if prev_s == style => {
                prev_t.push_str(text);
            }
            _ => out.push(span),
        }
    }
    out
}

fn style_has_marker(style: &InlineStyle, marker: char) -> bool {
    match marker {
        '*' => style.bold,
        '_' => style.italic,
        '~' => style.strike,
        _ => false,
    }
}

fn is_open_delim_valid(full: &str, idx: usize, delim: char) -> bool {
    let prev = full[..idx].chars().next_back();
    if let Some(p) = prev
        && (p.is_alphanumeric() || p == delim)
    {
        return false;
    }
    let after = &full[idx + delim.len_utf8()..];
    let Some(next) = after.chars().next() else {
        return false;
    };
    !next.is_whitespace() && next != delim
}

fn find_closing_delim(after_open: &str, delim: char) -> Option<usize> {
    let mut i = 0usize;
    while i < after_open.len() {
        let ch = after_open[i..].chars().next()?;
        if ch == delim {
            let prev = after_open[..i].chars().next_back();
            let after = &after_open[i + ch.len_utf8()..];
            let next = after.chars().next();
            let prev_ok = prev.is_some_and(|p| !p.is_whitespace() && p != delim);
            let next_ok = next.is_none_or(|n| !n.is_alphanumeric() && n != delim);
            if prev_ok && next_ok && i > 0 {
                return Some(i);
            }
        }
        i += ch.len_utf8();
    }
    None
}

fn is_mention_boundary_before(prev: Option<char>) -> bool {
    prev.is_none_or(|c| c.is_whitespace() || matches!(c, '(' | '[' | '{' | '*' | '_' | '~'))
}

fn match_mention_token(rest: &str) -> Option<usize> {
    let mut len = 1usize; // '@'
    for (rel, ch) in rest[1..].char_indices() {
        if ch.is_alphanumeric() || matches!(ch, '_' | '-') {
            len = 1 + rel + ch.len_utf8();
        } else {
            break;
        }
    }
    (len > 1).then_some(len)
}

fn match_inline_url(rest: &str, prev: Option<char>) -> Option<(usize, String)> {
    let boundary_ok = prev.is_none_or(|c| {
        c.is_whitespace() || matches!(c, '(' | '[' | '{' | '<' | '"' | '\'' | '*' | '_' | '~')
    });
    if !boundary_ok {
        return None;
    }

    let add_https = if rest.starts_with("https://") || rest.starts_with("http://") {
        false
    } else if rest.starts_with("www.")
        || rest.starts_with("wa.me/")
        || rest.starts_with("chat.whatsapp.com/")
    {
        true
    } else {
        return None;
    };

    let mut raw_end = 0usize;
    for (idx, ch) in rest.char_indices() {
        if ch.is_whitespace() || matches!(ch, '<' | '>') {
            break;
        }
        raw_end = idx + ch.len_utf8();
    }
    if raw_end == 0 {
        return None;
    }

    let mut candidate = &rest[..raw_end];
    while !candidate.is_empty() {
        let last = candidate.chars().next_back()?;
        let should_strip = matches!(
            last,
            ',' | '.' | ';' | '!' | '?' | '"' | '\'' | ']' | '}' | '*' | '~'
        ) || (last == ')' && {
            let opens = candidate.chars().filter(|&c| c == '(').count();
            let closes = candidate.chars().filter(|&c| c == ')').count();
            closes > opens
        });
        if should_strip {
            candidate = &candidate[..candidate.len() - last.len_utf8()];
        } else {
            break;
        }
    }

    let min_prefix_len = if add_https {
        if rest.starts_with("www.") { 7 } else { 8 }
    } else {
        11
    };
    if candidate.len() < min_prefix_len {
        return None;
    }
    let after_scheme = candidate
        .strip_prefix("https://")
        .or_else(|| candidate.strip_prefix("http://"))
        .unwrap_or(candidate);
    let host = after_scheme.split('/').next().unwrap_or("");
    if !host.contains('.') || host.starts_with('.') || host.ends_with('.') {
        return None;
    }

    let target_url = if add_https {
        format!("https://{candidate}")
    } else {
        candidate.to_string()
    };
    Some((candidate.len(), target_url))
}

/// Returns true if the message contains multiline blocks, URLs, mentions, or WhatsApp markdown syntax.
pub fn has_rich_formatting(text: &str) -> bool {
    if text.contains('\n') {
        return true;
    }
    let has_num_prefix = text.as_bytes().first().is_some_and(|b| b.is_ascii_digit())
        && text.contains(". ");
    if !has_num_prefix
        && !text.starts_with("> ")
        && !text.starts_with("- ")
        && !text
            .bytes()
            .any(|b| matches!(b, b'*' | b'_' | b'~' | b'`' | b'@'))
        && !text.contains("http")
        && !text.contains("www.")
    {
        return false;
    }
    let blocks = parse_blocks(text);
    if blocks.len() != 1 {
        return !blocks.is_empty();
    }
    match &blocks[0] {
        WaBlock::Paragraph(spans) => {
            if spans.len() != 1 {
                return !spans.is_empty();
            }
            !matches!(
                &spans[0],
                InlineSpan::Text { style, .. } if *style == InlineStyle::default()
            )
        }
        _ => true,
    }
}

fn truncate_for_preview(text: &str) -> Option<&str> {
    let char_count = text.chars().count();
    let line_count = text.lines().count();
    if char_count <= PREVIEW_CHAR_THRESHOLD && line_count <= PREVIEW_LINE_THRESHOLD {
        return None;
    }
    let mut lines_seen = 0usize;
    let mut byte_cap = text.len();
    for (c_idx, (b_idx, ch)) in text.char_indices().enumerate() {
        if ch == '\n' {
            lines_seen += 1;
            if lines_seen >= PREVIEW_LINE_THRESHOLD {
                byte_cap = b_idx;
                break;
            }
        }
        if c_idx >= PREVIEW_CUTOFF_CHARS {
            byte_cap = b_idx;
            break;
        }
    }
    let slice = &text[..byte_cap];
    let clean_end = slice
        .rfind(|c: char| c.is_whitespace())
        .filter(|&pos| pos >= slice.len() / 2)
        .unwrap_or(slice.len());
    Some(text[..clean_end].trim_end())
}

#[derive(Debug, Clone)]
enum InteractiveTarget {
    Url(String),
    Mention { jid: String, display: String },
}

fn spans_to_layout_job(
    ctx: &egui::Context,
    spans: &[InlineSpan],
    colors: &FormattedColors,
    font_size: f32,
    max_width: f32,
) -> (LayoutJob, Vec<(Range<usize>, InteractiveTarget)>) {
    let mut job = LayoutJob::default();
    job.wrap.max_width = max_width.max(40.0);
    let line_h = Some((font_size * 1.40).round());
    let mut interactive_ranges = Vec::new();
    let mut char_cursor = 0usize;

    for span in spans {
        match span {
            InlineSpan::Text { text, style } => {
                if text.is_empty() {
                    continue;
                }
                let mut fmt = TextFormat {
                    font_id: wa_font_id(ctx, font_size, style.bold, style.italic, style.code),
                    color: colors.text,
                    line_height: line_h,
                    ..Default::default()
                };
                if style.strike {
                    fmt.strikethrough = Stroke::new(1.1, colors.text);
                }
                if style.code {
                    fmt.background = colors.code_bg;
                }
                char_cursor += text.chars().count();
                job.append(text, 0.0, fmt);
            }
            InlineSpan::Mention {
                text,
                target_jid,
                style,
            } => {
                if text.is_empty() {
                    continue;
                }
                let len = text.chars().count();
                let is_tag_all = crate::model::is_mention_all_token(text);
                let color = if target_jid.is_some() || is_tag_all {
                    colors.link
                } else {
                    colors.text
                };
                if let Some(jid) = target_jid {
                    interactive_ranges.push((
                        char_cursor..(char_cursor + len),
                        InteractiveTarget::Mention {
                            jid: jid.clone(),
                            display: text.trim_start_matches('@').to_string(),
                        },
                    ));
                }
                let mut fmt = TextFormat {
                    font_id: wa_font_id(ctx, font_size, true, style.italic, false),
                    color,
                    line_height: line_h,
                    ..Default::default()
                };
                if style.strike {
                    fmt.strikethrough = Stroke::new(1.1, color);
                }
                char_cursor += len;
                job.append(text, 0.0, fmt);
            }
            InlineSpan::Link {
                display,
                url,
                style,
            } => {
                if display.is_empty() {
                    continue;
                }
                let len = display.chars().count();
                let range = char_cursor..(char_cursor + len);
                interactive_ranges.push((range, InteractiveTarget::Url(url.clone())));
                char_cursor += len;
                let mut fmt = TextFormat {
                    font_id: wa_font_id(ctx, font_size, style.bold, style.italic, style.code),
                    color: colors.link,
                    underline: Stroke::new(1.0, colors.link),
                    line_height: line_h,
                    ..Default::default()
                };
                if style.strike {
                    fmt.strikethrough = Stroke::new(1.1, colors.link);
                }
                job.append(display, 0.0, fmt);
            }
        }
    }

    (job, interactive_ranges)
}

fn hit_test_interactive_in_galley(
    galley: &egui::Galley,
    galley_pos: Pos2,
    pointer_pos: Pos2,
    targets: &[(Range<usize>, InteractiveTarget)],
) -> Option<(InteractiveTarget, Vec<Rect>)> {
    if targets.is_empty() {
        return None;
    }
    let mut row_char_start = 0usize;
    let mut hovered_range_idx: Option<usize> = None;

    for placed_row in &galley.rows {
        let row_rect = placed_row.rect().translate(galley_pos.to_vec2());
        if pointer_pos.y >= row_rect.top() && pointer_pos.y <= row_rect.bottom() {
            let local_x = pointer_pos.x - galley_pos.x - placed_row.pos.x;
            for (g_off, glyph) in placed_row.row.glyphs.iter().enumerate() {
                let g_left = glyph.pos.x;
                let g_right = glyph.pos.x + glyph.advance_width;
                if local_x >= g_left && local_x <= g_right {
                    let abs_char = row_char_start + g_off;
                    hovered_range_idx = targets
                        .iter()
                        .position(|(range, _)| abs_char >= range.start && abs_char < range.end);
                    break;
                }
            }
            break;
        }
        row_char_start += placed_row.row.glyphs.len() + usize::from(placed_row.ends_with_newline);
    }

    let idx = hovered_range_idx?;
    let (target_range, target) = &targets[idx];
    let mut rects = Vec::new();
    let mut r_char_start = 0usize;
    for placed_row in &galley.rows {
        let glyphs_len = placed_row.row.glyphs.len();
        let row_end = r_char_start + glyphs_len;
        let ov_start = target_range.start.max(r_char_start);
        let ov_end = target_range.end.min(row_end);
        if ov_start < ov_end {
            let first_g = &placed_row.row.glyphs[ov_start - r_char_start];
            let last_g = &placed_row.row.glyphs[ov_end - r_char_start - 1];
            let min_x = galley_pos.x + placed_row.pos.x + first_g.pos.x;
            let max_x = galley_pos.x + placed_row.pos.x + last_g.pos.x + last_g.advance_width;
            let row_rect = placed_row.rect().translate(galley_pos.to_vec2());
            rects.push(Rect::from_min_max(
                pos2(min_x, row_rect.top()),
                pos2(max_x, row_rect.bottom()),
            ));
        }
        r_char_start += glyphs_len + usize::from(placed_row.ends_with_newline);
    }
    Some((target.clone(), rects))
}

fn render_interactive_spans(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    spans: &[InlineSpan],
    colors: &FormattedColors,
    font_size: f32,
    link_hovered: &mut bool,
    clicked_out: &mut Option<FormattedClick>,
) {
    let max_w = ui.available_width().max(40.0);
    let (job, interactive_ranges) = spans_to_layout_job(ctx, spans, colors, font_size, max_w);
    let galley: Arc<egui::Galley> = ui.fonts_mut(|f| f.layout_job(job));
    let mut resp = ui.add(egui::Label::new(Arc::clone(&galley)).selectable(true));

    if !interactive_ranges.is_empty()
        && let Some(ptr) = ctx.input(|i| i.pointer.latest_pos().or(i.pointer.interact_pos()))
        && resp.rect.contains(ptr)
        && let Some((target, link_rects)) =
            hit_test_interactive_in_galley(&galley, resp.rect.min, ptr, &interactive_ranges)
    {
        *link_hovered = true;
        ctx.set_cursor_icon(CursorIcon::PointingHand);
        for lr in link_rects {
            let y = (lr.bottom() - 1.0).max(lr.top());
            ui.painter().line_segment(
                [pos2(lr.left(), y), pos2(lr.right(), y)],
                Stroke::new(1.25, colors.link),
            );
        }
        match target {
            InteractiveTarget::Url(url) => {
                let wa_target = parse_whatsapp_link(&url);
                let tip = match &wa_target {
                    Some(WaLinkTarget::GroupInvite { .. }) => "Click to join WhatsApp group",
                    Some(WaLinkTarget::Chat { .. }) => "Click to open WhatsApp chat",
                    None => url.as_str(),
                };
                if resp.clicked() && !resp.dragged() {
                    *clicked_out = Some(match wa_target {
                        Some(t) => FormattedClick::WaLink(t),
                        None => FormattedClick::OpenUrl(url.clone()),
                    });
                }
                resp = resp.on_hover_text(tip);
            }
            InteractiveTarget::Mention { jid, display } => {
                let tip = format!("Open chat with {display}");
                if resp.clicked() && !resp.dragged() {
                    *clicked_out = Some(FormattedClick::OpenMention(jid));
                }
                resp = resp.on_hover_text(tip);
            }
        }
    }
    let _ = resp;
}

/// Renders rich WhatsApp formatted message/caption text with inline directly clickable links, mentions, and Read more collapsing.
#[allow(clippy::too_many_arguments)]
pub fn render_formatted_message_text(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    msg_id_salt: &str,
    text: &str,
    colors: &FormattedColors,
    font_size: f32,
    mention_resolver: Option<&MentionResolver<'_>>,
    link_hovered: &mut bool,
) -> Option<FormattedClick> {
    let expand_id = ui.make_persistent_id(("wa_msg_expanded", msg_id_salt));
    let expanded = ctx.data(|d| d.get_temp::<bool>(expand_id).unwrap_or(false));
    let truncated_opt = (!expanded).then(|| truncate_for_preview(text)).flatten();
    let can_collapse = expanded && truncate_for_preview(text).is_some();
    let visible_text = truncated_opt.unwrap_or(text);

    let blocks = parse_blocks_with_mentions(visible_text, mention_resolver);
    let mut clicked_out = None;

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        for block in &blocks {
            match block {
                WaBlock::EmptyLine => {
                    ui.add_space(6.0);
                }
                WaBlock::Paragraph(spans) => {
                    render_interactive_spans(
                        ui,
                        ctx,
                        spans,
                        colors,
                        font_size,
                        link_hovered,
                        &mut clicked_out,
                    );
                }
                WaBlock::BulletItem(spans) => {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let (dot_r, _) =
                            ui.allocate_exact_size(Vec2::new(10.0, font_size * 1.25), Sense::hover());
                        ui.painter().text(
                            pos2(dot_r.center().x, dot_r.top() + 0.5),
                            egui::Align2::CENTER_TOP,
                            "\u{2022}",
                            wa_font_id(ctx, font_size, true, false, false),
                            colors.text,
                        );
                        ui.vertical(|ui| {
                            render_interactive_spans(
                                ui,
                                ctx,
                                spans,
                                colors,
                                font_size,
                                link_hovered,
                                &mut clicked_out,
                            );
                        });
                    });
                }
                WaBlock::NumberedItem { number, spans } => {
                    let prefix = format!("{number}.");
                    let num_font = wa_font_id(ctx, font_size, false, false, false);
                    let num_w = ui
                        .painter()
                        .layout_no_wrap(prefix.clone(), num_font.clone(), colors.text)
                        .size()
                        .x
                        .max(14.0);
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        let (num_r, _) =
                            ui.allocate_exact_size(Vec2::new(num_w, font_size * 1.25), Sense::hover());
                        ui.painter().text(
                            pos2(num_r.right(), num_r.top()),
                            egui::Align2::RIGHT_TOP,
                            &prefix,
                            num_font,
                            colors.text,
                        );
                        ui.vertical(|ui| {
                            render_interactive_spans(
                                ui,
                                ctx,
                                spans,
                                colors,
                                font_size,
                                link_hovered,
                                &mut clicked_out,
                            );
                        });
                    });
                }
                WaBlock::Blockquote(lines) => {
                    let q_resp = egui::Frame::new()
                        .fill(colors.quote_bg)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(egui::Margin {
                            left: 11,
                            right: 8,
                            top: 4,
                            bottom: 4,
                        })
                        .show(ui, |ui| {
                            ui.with_layout(Layout::top_down(Align::LEFT), |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                for line_spans in lines {
                                    render_interactive_spans(
                                        ui,
                                        ctx,
                                        line_spans,
                                        colors,
                                        (font_size - 0.5).max(11.5),
                                        link_hovered,
                                        &mut clicked_out,
                                    );
                                }
                            });
                        })
                        .response;
                    let qrect = q_resp.rect;
                    let bar = Rect::from_min_max(
                        pos2(qrect.left() + 3.0, qrect.top() + 3.0),
                        pos2(qrect.left() + 6.0, qrect.bottom() - 3.0),
                    );
                    ui.painter().rect_filled(bar, CornerRadius::same(2), colors.quote_bar);
                }
                WaBlock::CodeBlock(code) => {
                    egui::Frame::new()
                        .fill(colors.code_bg)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(egui::Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            let mut job = LayoutJob::default();
                            job.wrap.max_width = ui.available_width().max(40.0);
                            job.append(
                                code,
                                0.0,
                                TextFormat {
                                    font_id: wa_font_id(ctx, font_size, false, false, true),
                                    color: colors.text,
                                    line_height: Some((font_size * 1.40).round()),
                                    ..Default::default()
                                },
                            );
                            let galley = ui.fonts_mut(|f| f.layout_job(job));
                            ui.add(egui::Label::new(galley).selectable(true));
                        });
                }
            }
        }

        if truncated_opt.is_some() || can_collapse {
            let toggle_label = if truncated_opt.is_some() {
                "Read more"
            } else {
                "Show less"
            };
            ui.add_space(2.0);
            let mut job = LayoutJob::default();
            job.append(
                toggle_label,
                0.0,
                TextFormat {
                    font_id: wa_font_id(ctx, (font_size - 0.5).max(12.0), true, false, false),
                    color: colors.link,
                    underline: Stroke::new(1.0, colors.link),
                    ..Default::default()
                },
            );
            let galley = ui.fonts_mut(|f| f.layout_job(job));
            let resp = ui
                .add(egui::Label::new(galley).sense(Sense::click()).selectable(false))
                .on_hover_cursor(CursorIcon::PointingHand);
            if resp.hovered() {
                *link_hovered = true;
            }
            if resp.clicked() {
                ctx.data_mut(|d| d.insert_temp(expand_id, truncated_opt.is_some()));
            }
        }
    });

    clicked_out
}

/// Estimates content width needed for formatted text so tight outgoing bubbles wrap cleanly without extra blank margin.
pub fn estimate_formatted_width(
    ctx: &egui::Context,
    painter: &egui::Painter,
    text: &str,
    font_size: f32,
    mention_resolver: Option<&MentionResolver<'_>>,
    max_width: f32,
) -> f32 {
    let dummy = FormattedColors {
        text: Color32::WHITE,
        link: Color32::WHITE,
        code_bg: Color32::TRANSPARENT,
        quote_bg: Color32::TRANSPARENT,
        quote_bar: Color32::WHITE,
    };
    let preview_slice = truncate_for_preview(text).unwrap_or(text);
    let blocks = parse_blocks_with_mentions(preview_slice, mention_resolver);
    let mut max_w = 0.0_f32;
    for block in &blocks {
        match block {
            WaBlock::EmptyLine => {}
            WaBlock::Paragraph(spans) => {
                let (job, _) = spans_to_layout_job(ctx, spans, &dummy, font_size, max_width);
                let g = painter.layout_job(job);
                max_w = max_w.max(g.size().x + 1.0);
            }
            WaBlock::BulletItem(spans) => {
                let avail = (max_width - 14.0).max(40.0);
                let (job, _) = spans_to_layout_job(ctx, spans, &dummy, font_size, avail);
                let g = painter.layout_job(job);
                max_w = max_w.max(g.size().x + 15.0);
            }
            WaBlock::NumberedItem { number, spans } => {
                let prefix = format!("{number}.");
                let num_w = painter
                    .layout_no_wrap(
                        prefix,
                        wa_font_id(ctx, font_size, false, false, false),
                        Color32::WHITE,
                    )
                    .size()
                    .x
                    .max(14.0)
                    + 5.0;
                let avail = (max_width - num_w).max(40.0);
                let (job, _) = spans_to_layout_job(ctx, spans, &dummy, font_size, avail);
                let g = painter.layout_job(job);
                max_w = max_w.max(g.size().x + num_w + 1.0);
            }
            WaBlock::Blockquote(lines) => {
                let avail = (max_width - 20.0).max(40.0);
                for line_spans in lines {
                    let (job, _) = spans_to_layout_job(
                        ctx,
                        line_spans,
                        &dummy,
                        (font_size - 0.5).max(11.5),
                        avail,
                    );
                    let g = painter.layout_job(job);
                    max_w = max_w.max(g.size().x + 20.0);
                }
            }
            WaBlock::CodeBlock(code) => {
                let mut job = LayoutJob::default();
                job.wrap.max_width = (max_width - 18.0).max(40.0);
                job.append(
                    code,
                    0.0,
                    TextFormat {
                        font_id: wa_font_id(ctx, font_size, false, false, true),
                        color: Color32::WHITE,
                        ..Default::default()
                    },
                );
                let g = painter.layout_job(job);
                max_w = max_w.max(g.size().x + 18.0);
            }
        }
    }
    max_w.min(max_width)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_whatsapp_blocks_styles_and_preserves_snake_case() {
        let msg = "Permisi *kakak* _seru_ ~lama~ *_combo_*:\n\n- Tautan zoom : https://example.zoom.us/j/12345678901?pwd=ExamplePasswordToken123\n- Format nama: Divisi_Nama\n1. Pertama `cargo test`!\n> Catatan penting\n```\nlet x = 2*3*4;\n```";
        let blocks = parse_blocks(msg);
        assert!(matches!(&blocks[0], WaBlock::Paragraph(_)));
        assert_eq!(blocks[1], WaBlock::EmptyLine);
        assert!(matches!(&blocks[2], WaBlock::BulletItem(_)));
        assert!(matches!(&blocks[3], WaBlock::BulletItem(_)));
        assert!(matches!(
            &blocks[4],
            WaBlock::NumberedItem { number, .. } if number == "1"
        ));
        assert!(matches!(&blocks[5], WaBlock::Blockquote(_)));
        assert_eq!(blocks[6], WaBlock::CodeBlock("let x = 2*3*4;".to_string()));

        if let WaBlock::Paragraph(spans) = &blocks[0] {
            assert!(spans.iter().any(|s| matches!(
                s,
                InlineSpan::Text { text, style } if text == "kakak" && style.bold && !style.italic
            )));
            assert!(spans.iter().any(|s| matches!(
                s,
                InlineSpan::Text { text, style } if text == "seru" && style.italic
            )));
            assert!(spans.iter().any(|s| matches!(
                s,
                InlineSpan::Text { text, style } if text == "lama" && style.strike
            )));
            assert!(spans.iter().any(|s| matches!(
                s,
                InlineSpan::Text { text, style } if text == "combo" && style.bold && style.italic
            )));
        } else {
            panic!("expected paragraph");
        }

        if let WaBlock::BulletItem(spans) = &blocks[2] {
            assert!(spans.iter().any(|s| matches!(
                s,
                InlineSpan::Link { url, .. } if url == "https://example.zoom.us/j/12345678901?pwd=ExamplePasswordToken123"
            )));
        } else {
            panic!("expected bullet item");
        }

        if let WaBlock::BulletItem(spans) = &blocks[3] {
            assert_eq!(
                spans,
                &vec![InlineSpan::Text {
                    text: "Format nama: Divisi_Nama".to_string(),
                    style: InlineStyle::default(),
                }]
            );
        } else {
            panic!("expected bullet item");
        }

        if let WaBlock::NumberedItem { spans, .. } = &blocks[4] {
            assert!(spans.iter().any(|s| matches!(
                s,
                InlineSpan::Text { text, style } if text == "cargo test" && style.code
            )));
        } else {
            panic!("expected numbered item");
        }
    }

    #[test]
    fn url_tokenizer_handles_trailing_punctuation_parentheses_and_plain_hosts() {
        let spans = parse_inline_spans(
            "Buka (https://en.wikipedia.org/wiki/Rust_(programming_language)), lalu wa.me/628123456789?text=halo!",
        );
        let urls: Vec<&str> = spans
            .iter()
            .filter_map(|s| match s {
                InlineSpan::Link { url, .. } => Some(url.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            urls,
            vec![
                "https://en.wikipedia.org/wiki/Rust_(programming_language)",
                "https://wa.me/628123456789?text=halo",
            ]
        );
    }

    #[test]
    fn inline_url_click_hits_link_glyphs_but_ignores_blank_margin() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let colors = FormattedColors::for_bubble(&pal, false);
        let sample = "Link zoom: https://example.zoom.us/j/12345678901\nBaris pendek";
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(420.0, 300.0));

        // Frame 1: find exact screen coordinates of link text and blank margin on the short second line.
        let mut link_target_pos = Pos2::ZERO;
        let mut blank_margin_pos = Pos2::ZERO;
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                ui.set_max_width(360.0);
                let mut hovered = false;
                let _ = render_formatted_message_text(
                    ui,
                    &c,
                    "test_hit",
                    sample,
                    &colors,
                    13.5,
                    None,
                    &mut hovered,
                );
            },
        );
        for clipped in &out.shapes {
            if let egui::epaint::Shape::Text(t) = &clipped.shape {
                if t.galley.text().contains("example.zoom.us")
                    && let Some(first_row) = t.galley.rows.first()
                    && let Some(last_g) = first_row.row.glyphs.last()
                {
                    link_target_pos = pos2(
                        t.pos.x + first_row.pos.x + last_g.pos.x,
                        t.pos.y + first_row.pos.y + first_row.row.size.y * 0.5,
                    );
                } else if t.galley.text() == "Baris pendek"
                    && let Some(row) = t.galley.rows.first()
                {
                    blank_margin_pos = pos2(
                        t.pos.x + row.pos.x + row.row.size.x + 40.0,
                        t.pos.y + row.pos.y + row.row.size.y * 0.5,
                    );
                }
            }
        }
        assert_ne!(link_target_pos, Pos2::ZERO);
        assert_ne!(blank_margin_pos, Pos2::ZERO);

        // Simulate press + release directly on the URL glyph
        let mut click_result = None;
        for pressed in [true, false] {
            let _ = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(link_target_pos),
                        egui::Event::PointerButton {
                            pos: link_target_pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    ui.set_max_width(360.0);
                    let mut hovered = false;
                    if let Some(c) = render_formatted_message_text(
                        ui,
                        &c,
                        "test_hit",
                        sample,
                        &colors,
                        13.5,
                        None,
                        &mut hovered,
                    ) {
                        click_result = Some(c);
                    }
                },
            );
        }
        assert_eq!(
            click_result,
            Some(FormattedClick::OpenUrl(
                "https://example.zoom.us/j/12345678901".to_string()
            ))
        );

        // Simulate click on blank margin right of short second line -> must NOT trigger link
        let mut blank_click_result = None;
        for pressed in [true, false] {
            let _ = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(blank_margin_pos),
                        egui::Event::PointerButton {
                            pos: blank_margin_pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    ui.set_max_width(360.0);
                    let mut hovered = false;
                    if let Some(c) = render_formatted_message_text(
                        ui,
                        &c,
                        "test_hit",
                        sample,
                        &colors,
                        13.5,
                        None,
                        &mut hovered,
                    ) {
                        blank_click_result = Some(c);
                    }
                },
            );
        }
        assert_eq!(blank_click_result, None);
    }

    #[test]
    fn whatsapp_group_invite_url_dispatches_wa_link_target() {
        let ctx = egui::Context::default();
        let pal = WaPalette::dark();
        let colors = FormattedColors::for_bubble(&pal, true);
        let sample = "Gabung grup https://chat.whatsapp.com/AbCdEf12345 sekarang";
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(420.0, 300.0));
        let mut link_pos = Pos2::ZERO;

        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                ui.set_max_width(360.0);
                let mut hovered = false;
                let _ = render_formatted_message_text(
                    ui,
                    &c,
                    "wa_grp",
                    sample,
                    &colors,
                    13.5,
                    None,
                    &mut hovered,
                );
            },
        );
        for clipped in &out.shapes {
            if let egui::epaint::Shape::Text(t) = &clipped.shape
                && t.galley.text().contains("chat.whatsapp.com")
                && let Some(row) = t.galley.rows.first()
                && let Some(char_pos) = t.galley.text().find("chat.whatsapp.com")
            {
                let g_idx = t.galley.text()[..char_pos].chars().count() + 4;
                if let Some(g) = row.row.glyphs.get(g_idx) {
                    link_pos = pos2(
                        t.pos.x + row.pos.x + g.pos.x + 2.0,
                        t.pos.y + row.pos.y + row.row.size.y * 0.5,
                    );
                }
            }
        }
        assert_ne!(link_pos, Pos2::ZERO);

        let mut click_result = None;
        for pressed in [true, false] {
            let _ = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(link_pos),
                        egui::Event::PointerButton {
                            pos: link_pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    ui.set_max_width(360.0);
                    let mut hovered = false;
                    if let Some(c) = render_formatted_message_text(
                        ui,
                        &c,
                        "wa_grp",
                        sample,
                        &colors,
                        13.5,
                        None,
                        &mut hovered,
                    ) {
                        click_result = Some(c);
                    }
                },
            );
        }
        assert_eq!(
            click_result,
            Some(FormattedClick::WaLink(WaLinkTarget::GroupInvite {
                code: "AbCdEf12345".to_string()
            }))
        );
    }

    #[test]
    fn clickable_multiword_mention_dispatches_open_mention_on_click() {
        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let colors = FormattedColors::for_bubble(&pal, false);
        let resolver = |digits: &str| -> Option<(String, String)> {
            (digits == "100000000000099").then(|| {
                (
                    "alice example".to_string(),
                    "628111000099@s.whatsapp.net".to_string(),
                )
            })
        };
        let sample = "Halo @100000000000099 tolong cek ya";
        let screen = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(420.0, 300.0));
        let mut second_word_pos = Pos2::ZERO;

        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                ui.set_max_width(360.0);
                let mut hovered = false;
                let _ = render_formatted_message_text(
                    ui,
                    &c,
                    "mention_click",
                    sample,
                    &colors,
                    13.5,
                    Some(&resolver),
                    &mut hovered,
                );
            },
        );
        for clipped in &out.shapes {
            if let egui::epaint::Shape::Text(t) = &clipped.shape
                && t.galley.text().contains("@alice example")
                && let Some(row) = t.galley.rows.first()
                && let Some(char_pos) = t.galley.text().find("example")
            {
                let g_idx = t.galley.text()[..char_pos].chars().count() + 2;
                if let Some(g) = row.row.glyphs.get(g_idx) {
                    second_word_pos = pos2(
                        t.pos.x + row.pos.x + g.pos.x + 2.0,
                        t.pos.y + row.pos.y + row.row.size.y * 0.5,
                    );
                }
            }
        }
        assert_ne!(
            second_word_pos, Pos2::ZERO,
            "Resolved multi-word mention should render cleanly"
        );

        let mut click_result = None;
        for pressed in [true, false] {
            let _ = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(second_word_pos),
                        egui::Event::PointerButton {
                            pos: second_word_pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    let c = ui.ctx().clone();
                    ui.set_max_width(360.0);
                    let mut hovered = false;
                    if let Some(c) = render_formatted_message_text(
                        ui,
                        &c,
                        "mention_click",
                        sample,
                        &colors,
                        13.5,
                        Some(&resolver),
                        &mut hovered,
                    ) {
                        click_result = Some(c);
                    }
                },
            );
        }
        assert_eq!(
            click_result,
            Some(FormattedClick::OpenMention(
                "628111000099@s.whatsapp.net".to_string()
            ))
        );
    }

    #[test]
    fn mention_all_token_renders_in_accent_color_without_contact_target() {
        let blocks = parse_blocks("Halo @all dan @semua besok libur");
        match &blocks[0] {
            WaBlock::Paragraph(spans) => {
                assert!(spans.iter().any(|s| matches!(
                    s,
                    InlineSpan::Mention { text, target_jid: None, .. } if text == "@all"
                )));
                assert!(spans.iter().any(|s| matches!(
                    s,
                    InlineSpan::Mention { text, target_jid: None, .. } if text == "@semua"
                )));
            }
            other => panic!("Expected paragraph, got {other:?}"),
        }

        let ctx = egui::Context::default();
        let pal = WaPalette::light();
        let colors = FormattedColors::for_bubble(&pal, false);
        let mut clicked = false;
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(400.0, 120.0))),
                ..Default::default()
            },
            |ui| {
                let c = ui.ctx().clone();
                ui.set_max_width(360.0);
                let mut hovered = false;
                if render_formatted_message_text(
                    ui,
                    &c,
                    "mention_all_style",
                    "Halo @all dan @semua",
                    &colors,
                    13.5,
                    None,
                    &mut hovered,
                )
                .is_some()
                {
                    clicked = true;
                }
            },
        );
        assert!(!clicked);
    }
}
