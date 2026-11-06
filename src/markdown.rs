use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const COLOR_H1: Color = Color::Rgb(80, 220, 255);
const COLOR_H2: Color = Color::Rgb(255, 198, 88);
const COLOR_H3: Color = Color::Rgb(110, 231, 183);
const COLOR_TEXT: Color = Color::Rgb(226, 232, 240);
const COLOR_BOLD: Color = Color::Rgb(248, 250, 252);
const COLOR_ITALIC: Color = Color::Rgb(191, 219, 254);
const COLOR_MUTED: Color = Color::Rgb(148, 163, 184);
const COLOR_INLINE_CODE_FG: Color = Color::Rgb(253, 216, 114);
const COLOR_INLINE_CODE_BG: Color = Color::Rgb(36, 44, 60);
const COLOR_CODE_PANEL_BG: Color = Color::Rgb(19, 24, 34);
const COLOR_CODE_BORDER: Color = Color::Rgb(71, 92, 126);
const COLOR_QUOTE_BAR: Color = Color::Rgb(96, 165, 250);
const COLOR_QUOTE_TEXT: Color = Color::Rgb(186, 204, 228);
const COLOR_LINK: Color = Color::Rgb(56, 189, 248);
const COLOR_BULLET: Color = Color::Rgb(251, 191, 36);

#[derive(Clone, Debug)]
struct StyledPiece {
    text: String,
    style: Style,
}

#[derive(Clone, Debug)]
struct ListState {
    next_index: Option<u64>,
}

/// Renders Markdown into styled, Unicode-width-wrapped `ratatui` lines.
pub fn render_markdown_lines(text: &str, max_width: usize) -> Vec<Line<'static>> {
    if text.is_empty() {
        return Vec::new();
    }

    let target_width = max_width.max(16);
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);

    let parser = Parser::new_ext(text, opts);

    let mut out: Vec<Line<'static>> = Vec::new();
    let mut inline_buf: Vec<StyledPiece> = Vec::new();

    let mut heading_level: Option<HeadingLevel> = None;
    let mut quote_depth: usize = 0;
    let mut list_stack: Vec<ListState> = Vec::new();
    let mut item_prefix_pending: Option<Vec<Span<'static>>> = None;
    let mut item_hanging_indent: usize = 0;

    let mut bold_depth: usize = 0;
    let mut italic_depth: usize = 0;
    let mut strike_depth: usize = 0;
    let mut active_link_url: Option<String> = None;

    let mut in_code_block = false;
    let mut code_block_lang = String::new();
    let mut code_block_buf = String::new();

    // Table state
    let mut in_table = false;
    let mut in_table_head = false;
    let mut table_head_row: Vec<String> = Vec::new();
    let mut table_body_rows: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut current_cell = String::new();

    let current_style = |heading: Option<HeadingLevel>,
                         quote_depth: usize,
                         bold: usize,
                         italic: usize,
                         strike: usize,
                         in_link: bool|
     -> Style {
        let mut style = if let Some(level) = heading {
            let fg = match level {
                HeadingLevel::H1 => COLOR_H1,
                HeadingLevel::H2 => COLOR_H2,
                _ => COLOR_H3,
            };
            Style::default().fg(fg).add_modifier(Modifier::BOLD)
        } else if in_link {
            Style::default()
                .fg(COLOR_LINK)
                .add_modifier(Modifier::UNDERLINED)
        } else if quote_depth > 0 {
            Style::default()
                .fg(COLOR_QUOTE_TEXT)
                .add_modifier(Modifier::ITALIC)
        } else {
            Style::default().fg(COLOR_TEXT)
        };

        if bold > 0 {
            style = style.fg(COLOR_BOLD).add_modifier(Modifier::BOLD);
        }
        if italic > 0 {
            if heading.is_none() && bold == 0 && !in_link {
                style = style.fg(COLOR_ITALIC);
            }
            style = style.add_modifier(Modifier::ITALIC);
        }
        if strike > 0 {
            style = style.fg(COLOR_MUTED).add_modifier(Modifier::CROSSED_OUT);
        }
        style
    };

    let flush_inline = |inline_buf: &mut Vec<StyledPiece>,
                        out: &mut Vec<Line<'static>>,
                        quote_depth: usize,
                        first_prefix: &mut Option<Vec<Span<'static>>>,
                        hanging_indent: usize,
                        heading: Option<HeadingLevel>| {
        if inline_buf.is_empty() && first_prefix.is_none() {
            return;
        }

        let quote_spans = build_quote_prefix(quote_depth);
        let quote_width = quote_depth * 2;

        let mut line1_prefix = quote_spans.clone();
        if let Some(h) = heading {
            let marker = match h {
                HeadingLevel::H1 => Span::styled(
                    "▍ ",
                    Style::default().fg(COLOR_H1).add_modifier(Modifier::BOLD),
                ),
                HeadingLevel::H2 => Span::styled(
                    "▎ ",
                    Style::default().fg(COLOR_H2).add_modifier(Modifier::BOLD),
                ),
                _ => Span::styled(
                    "• ",
                    Style::default().fg(COLOR_H3).add_modifier(Modifier::BOLD),
                ),
            };
            line1_prefix.push(marker);
        } else if let Some(extra) = first_prefix.take() {
            line1_prefix.extend(extra);
        } else if hanging_indent > 0 {
            line1_prefix.push(Span::raw(" ".repeat(hanging_indent)));
        }

        let mut cont_prefix = quote_spans;
        if heading.is_some() {
            cont_prefix.push(Span::raw("  "));
        } else if hanging_indent > 0 {
            cont_prefix.push(Span::raw(" ".repeat(hanging_indent)));
        }

        let line1_prefix_width = spans_display_width(&line1_prefix).max(quote_width);
        let cont_prefix_width = spans_display_width(&cont_prefix).max(quote_width);

        let wrapped = wrap_styled_pieces(
            std::mem::take(inline_buf),
            target_width,
            line1_prefix,
            line1_prefix_width,
            cont_prefix,
            cont_prefix_width,
        );
        out.extend(wrapped);
    };

    for event in parser {
        if in_code_block {
            match event {
                Event::Text(t) => code_block_buf.push_str(&t),
                Event::End(TagEnd::CodeBlock) => {
                    in_code_block = false;
                    let panel = render_code_panel(
                        &code_block_lang,
                        &code_block_buf,
                        target_width,
                        quote_depth,
                    );
                    out.extend(panel);
                    code_block_lang.clear();
                    code_block_buf.clear();
                }
                _ => {}
            }
            continue;
        }

        if in_table {
            match event {
                Event::Start(Tag::TableHead) => {
                    in_table_head = true;
                    current_row.clear();
                }
                Event::End(TagEnd::TableHead) => {
                    in_table_head = false;
                    table_head_row = std::mem::take(&mut current_row);
                }
                Event::Start(Tag::TableRow) => {
                    current_row.clear();
                }
                Event::End(TagEnd::TableRow) => {
                    if !in_table_head {
                        table_body_rows.push(std::mem::take(&mut current_row));
                    }
                }
                Event::Start(Tag::TableCell) => {
                    current_cell.clear();
                }
                Event::End(TagEnd::TableCell) => {
                    current_row.push(std::mem::take(&mut current_cell).trim().to_string());
                }
                Event::Text(t) | Event::Code(t) => {
                    current_cell.push_str(&t);
                }
                Event::SoftBreak | Event::HardBreak => {
                    current_cell.push(' ');
                }
                Event::End(TagEnd::Table) => {
                    in_table = false;
                    let rendered = render_table(
                        &table_head_row,
                        &table_body_rows,
                        target_width,
                        quote_depth,
                    );
                    out.extend(rendered);
                    table_head_row.clear();
                    table_body_rows.clear();
                }
                _ => {}
            }
            continue;
        }

        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => {}
                Tag::Heading { level, .. } => {
                    flush_inline(
                        &mut inline_buf,
                        &mut out,
                        quote_depth,
                        &mut item_prefix_pending,
                        item_hanging_indent,
                        heading_level,
                    );
                    if !out.is_empty() && !line_is_blank(out.last().unwrap()) {
                        out.push(Line::raw(""));
                    }
                    heading_level = Some(level);
                }
                Tag::BlockQuote(_) => {
                    flush_inline(
                        &mut inline_buf,
                        &mut out,
                        quote_depth,
                        &mut item_prefix_pending,
                        item_hanging_indent,
                        heading_level,
                    );
                    quote_depth += 1;
                }
                Tag::CodeBlock(kind) => {
                    flush_inline(
                        &mut inline_buf,
                        &mut out,
                        quote_depth,
                        &mut item_prefix_pending,
                        item_hanging_indent,
                        heading_level,
                    );
                    in_code_block = true;
                    code_block_buf.clear();
                    code_block_lang = match kind {
                        CodeBlockKind::Fenced(lang) => {
                            lang.split_whitespace().next().unwrap_or("").to_string()
                        }
                        CodeBlockKind::Indented => String::new(),
                    };
                }
                Tag::List(start) => {
                    flush_inline(
                        &mut inline_buf,
                        &mut out,
                        quote_depth,
                        &mut item_prefix_pending,
                        item_hanging_indent,
                        heading_level,
                    );
                    list_stack.push(ListState { next_index: start });
                }
                Tag::Item => {
                    flush_inline(
                        &mut inline_buf,
                        &mut out,
                        quote_depth,
                        &mut item_prefix_pending,
                        item_hanging_indent,
                        heading_level,
                    );
                    let depth = list_stack.len().saturating_sub(1);
                    let indent_str = "  ".repeat(depth);
                    let mut prefix_spans = Vec::new();
                    if !indent_str.is_empty() {
                        prefix_spans.push(Span::raw(indent_str));
                    }
                    if let Some(top) = list_stack.last_mut() {
                        if let Some(idx) = top.next_index {
                            let label = format!("{idx}. ");
                            top.next_index = Some(idx + 1);
                            item_hanging_indent = depth * 2 + label.width();
                            prefix_spans.push(Span::styled(
                                label,
                                Style::default().fg(COLOR_H1).add_modifier(Modifier::BOLD),
                            ));
                        } else {
                            let bullet = if depth % 2 == 0 { "• " } else { "◦ " };
                            item_hanging_indent = depth * 2 + 2;
                            prefix_spans.push(Span::styled(
                                bullet.to_string(),
                                Style::default()
                                    .fg(COLOR_BULLET)
                                    .add_modifier(Modifier::BOLD),
                            ));
                        }
                    }
                    item_prefix_pending = Some(prefix_spans);
                }
                Tag::Table(_) => {
                    flush_inline(
                        &mut inline_buf,
                        &mut out,
                        quote_depth,
                        &mut item_prefix_pending,
                        item_hanging_indent,
                        heading_level,
                    );
                    in_table = true;
                    table_head_row.clear();
                    table_body_rows.clear();
                }
                Tag::Emphasis => italic_depth += 1,
                Tag::Strong => bold_depth += 1,
                Tag::Strikethrough => strike_depth += 1,
                Tag::Link { dest_url, .. } => {
                    active_link_url = Some(dest_url.to_string());
                }
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Paragraph => {
                    flush_inline(
                        &mut inline_buf,
                        &mut out,
                        quote_depth,
                        &mut item_prefix_pending,
                        item_hanging_indent,
                        heading_level,
                    );
                    if list_stack.is_empty() && quote_depth == 0 {
                        out.push(Line::raw(""));
                    }
                }
                TagEnd::Heading(_) => {
                    flush_inline(
                        &mut inline_buf,
                        &mut out,
                        quote_depth,
                        &mut item_prefix_pending,
                        item_hanging_indent,
                        heading_level,
                    );
                    heading_level = None;
                }
                TagEnd::BlockQuote(_) => {
                    flush_inline(
                        &mut inline_buf,
                        &mut out,
                        quote_depth,
                        &mut item_prefix_pending,
                        item_hanging_indent,
                        heading_level,
                    );
                    quote_depth = quote_depth.saturating_sub(1);
                    if quote_depth == 0 {
                        out.push(Line::raw(""));
                    }
                }
                TagEnd::Item => {
                    flush_inline(
                        &mut inline_buf,
                        &mut out,
                        quote_depth,
                        &mut item_prefix_pending,
                        item_hanging_indent,
                        heading_level,
                    );
                    item_prefix_pending = None;
                    item_hanging_indent = list_stack.len().saturating_sub(1) * 2;
                }
                TagEnd::List(_) => {
                    flush_inline(
                        &mut inline_buf,
                        &mut out,
                        quote_depth,
                        &mut item_prefix_pending,
                        item_hanging_indent,
                        heading_level,
                    );
                    list_stack.pop();
                    if list_stack.is_empty() {
                        item_hanging_indent = 0;
                        out.push(Line::raw(""));
                    }
                }
                TagEnd::Emphasis => italic_depth = italic_depth.saturating_sub(1),
                TagEnd::Strong => bold_depth = bold_depth.saturating_sub(1),
                TagEnd::Strikethrough => strike_depth = strike_depth.saturating_sub(1),
                TagEnd::Link => {
                    if let Some(url) = active_link_url.take() {
                        if !url.is_empty() && !url.starts_with('#') {
                            inline_buf.push(StyledPiece {
                                text: format!(" ({url})"),
                                style: Style::default().fg(COLOR_MUTED),
                            });
                        }
                    }
                }
                _ => {}
            },
            Event::TaskListMarker(checked) => {
                let badge = if checked {
                    Span::styled(
                        "☑ ",
                        Style::default()
                            .fg(Color::Rgb(52, 211, 153))
                            .add_modifier(Modifier::BOLD),
                    )
                } else {
                    Span::styled("☐ ", Style::default().fg(COLOR_MUTED))
                };
                if let Some(prefix) = item_prefix_pending.as_mut() {
                    // Replace bullet with checkbox while preserving list indentation.
                    if let Some(last) = prefix.last_mut() {
                        if last.content.trim() == "•" || last.content.trim() == "◦" {
                            *last = badge;
                        } else {
                            prefix.push(badge);
                        }
                    } else {
                        prefix.push(badge);
                    }
                } else {
                    inline_buf.push(StyledPiece {
                        text: if checked { "☑ ".into() } else { "☐ ".into() },
                        style: Style::default().fg(COLOR_H3),
                    });
                }
            }
            Event::Text(t) => {
                let style = current_style(
                    heading_level,
                    quote_depth,
                    bold_depth,
                    italic_depth,
                    strike_depth,
                    active_link_url.is_some(),
                );
                inline_buf.push(StyledPiece {
                    text: t.to_string(),
                    style,
                });
            }
            Event::Code(c) => {
                inline_buf.push(StyledPiece {
                    text: format!("`{c}`"),
                    style: Style::default()
                        .fg(COLOR_INLINE_CODE_FG)
                        .bg(COLOR_INLINE_CODE_BG)
                        .add_modifier(Modifier::BOLD),
                });
            }
            Event::InlineMath(m) | Event::DisplayMath(m) => {
                inline_buf.push(StyledPiece {
                    text: m.to_string(),
                    style: Style::default()
                        .fg(COLOR_INLINE_CODE_FG)
                        .add_modifier(Modifier::ITALIC),
                });
            }
            Event::Html(h) | Event::InlineHtml(h) => {
                inline_buf.push(StyledPiece {
                    text: h.to_string(),
                    style: Style::default().fg(COLOR_MUTED),
                });
            }
            Event::SoftBreak => {
                inline_buf.push(StyledPiece {
                    text: " ".to_string(),
                    style: current_style(
                        heading_level,
                        quote_depth,
                        bold_depth,
                        italic_depth,
                        strike_depth,
                        active_link_url.is_some(),
                    ),
                });
            }
            Event::HardBreak => {
                flush_inline(
                    &mut inline_buf,
                    &mut out,
                    quote_depth,
                    &mut item_prefix_pending,
                    item_hanging_indent,
                    heading_level,
                );
            }
            Event::Rule => {
                flush_inline(
                    &mut inline_buf,
                    &mut out,
                    quote_depth,
                    &mut item_prefix_pending,
                    item_hanging_indent,
                    heading_level,
                );
                let rule_width = target_width.saturating_sub(quote_depth * 2).min(72).max(8);
                let mut spans = build_quote_prefix(quote_depth);
                spans.push(Span::styled(
                    "─".repeat(rule_width),
                    Style::default().fg(COLOR_CODE_BORDER),
                ));
                out.push(Line::from(spans));
            }
            Event::FootnoteReference(r) => {
                inline_buf.push(StyledPiece {
                    text: format!("[^{r}]"),
                    style: Style::default().fg(COLOR_LINK),
                });
            }
        }
    }

    flush_inline(
        &mut inline_buf,
        &mut out,
        quote_depth,
        &mut item_prefix_pending,
        item_hanging_indent,
        heading_level,
    );

    // Trim trailing empty lines while keeping interior paragraph spacing intact.
    while out.last().is_some_and(line_is_blank) {
        out.pop();
    }

    out
}

/// Renders a unified diff (`git diff` / `ToolResult.diff_preview`) with semantic line coloring.
pub fn render_diff_lines(diff: &str) -> Vec<Line<'static>> {
    if diff.is_empty() {
        return Vec::new();
    }

    diff.lines()
        .map(|raw_line| {
            let line = raw_line.to_string();
            let style = if line.starts_with("diff --git")
                || line.starts_with("index ")
                || line.starts_with("--- ")
                || line.starts_with("+++ ")
            {
                Style::default()
                    .fg(Color::Rgb(248, 250, 252))
                    .add_modifier(Modifier::BOLD)
            } else if line.starts_with("@@") {
                Style::default()
                    .fg(Color::Rgb(86, 212, 245))
                    .bg(Color::Rgb(16, 40, 54))
                    .add_modifier(Modifier::BOLD)
            } else if line.starts_with('+') {
                Style::default()
                    .fg(Color::Rgb(110, 235, 148))
                    .bg(Color::Rgb(16, 44, 28))
            } else if line.starts_with('-') {
                Style::default()
                    .fg(Color::Rgb(255, 122, 133))
                    .bg(Color::Rgb(52, 20, 26))
            } else {
                Style::default().fg(Color::Rgb(180, 190, 205))
            };
            Line::from(Span::styled(line, style))
        })
        .collect()
}

fn line_is_blank(line: &Line<'_>) -> bool {
    line.spans.iter().all(|s| s.content.trim().is_empty())
}

fn build_quote_prefix(depth: usize) -> Vec<Span<'static>> {
    if depth == 0 {
        Vec::new()
    } else {
        vec![Span::styled(
            "│ ".repeat(depth),
            Style::default()
                .fg(COLOR_QUOTE_BAR)
                .add_modifier(Modifier::BOLD),
        )]
    }
}

fn spans_display_width(spans: &[Span<'_>]) -> usize {
    spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum()
}

/// Word-wraps styled inline fragments onto lines bounded by `max_width` terminal columns.
fn wrap_styled_pieces(
    pieces: Vec<StyledPiece>,
    max_width: usize,
    first_prefix: Vec<Span<'static>>,
    first_prefix_width: usize,
    cont_prefix: Vec<Span<'static>>,
    cont_prefix_width: usize,
) -> Vec<Line<'static>> {
    // Tokenize into whitespace vs non-whitespace runs while keeping per-token styles.
    let mut tokens: Vec<(String, Style, bool)> = Vec::new();
    for piece in pieces {
        let mut current = String::new();
        let mut current_ws: Option<bool> = None;
        for ch in piece.text.chars() {
            if ch == '\n' {
                if let Some(ws) = current_ws.take() {
                    tokens.push((std::mem::take(&mut current), piece.style, ws));
                }
                tokens.push(("\n".to_string(), piece.style, true));
                continue;
            }
            let is_ws = ch.is_whitespace();
            match current_ws {
                Some(prev_ws) if prev_ws == is_ws => current.push(ch),
                Some(prev_ws) => {
                    tokens.push((std::mem::take(&mut current), piece.style, prev_ws));
                    current.push(ch);
                    current_ws = Some(is_ws);
                }
                None => {
                    current.push(ch);
                    current_ws = Some(is_ws);
                }
            }
        }
        if let Some(ws) = current_ws {
            tokens.push((current, piece.style, ws));
        }
    }

    if tokens.is_empty() {
        return vec![Line::from(first_prefix)];
    }

    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut cur_spans = first_prefix;
    let mut cur_width = first_prefix_width;
    let mut at_line_start = true;

    let push_line = |lines: &mut Vec<Line<'static>>,
                     cur_spans: &mut Vec<Span<'static>>,
                     cur_width: &mut usize,
                     at_line_start: &mut bool| {
        lines.push(Line::from(std::mem::take(cur_spans)));
        *cur_spans = cont_prefix.clone();
        *cur_width = cont_prefix_width;
        *at_line_start = true;
    };

    for (tok, style, is_ws) in tokens {
        if tok == "\n" {
            push_line(&mut lines, &mut cur_spans, &mut cur_width, &mut at_line_start);
            continue;
        }

        if is_ws && at_line_start {
            continue;
        }

        let tok_w = UnicodeWidthStr::width(tok.as_str());
        if cur_width + tok_w <= max_width {
            append_merged_span(&mut cur_spans, tok, style);
            cur_width += tok_w;
            if !is_ws {
                at_line_start = false;
            }
            continue;
        }

        if is_ws {
            // Whitespace hit the right margin: wrap cleanly without trailing space.
            push_line(&mut lines, &mut cur_spans, &mut cur_width, &mut at_line_start);
            continue;
        }

        // Word exceeds remaining space on current line; move to fresh continuation line first.
        if !at_line_start {
            push_line(&mut lines, &mut cur_spans, &mut cur_width, &mut at_line_start);
        }

        // Check if word now fits on the continuation line; otherwise split safely by Unicode width.
        if cur_width + tok_w <= max_width {
            append_merged_span(&mut cur_spans, tok, style);
            cur_width += tok_w;
            at_line_start = false;
        } else {
            let mut chunk = String::new();
            let mut chunk_w = 0usize;
            for ch in tok.chars() {
                let cw = UnicodeWidthChar::width(ch).unwrap_or(0).max(1);
                let avail = max_width.saturating_sub(cur_width).max(1);
                if chunk_w + cw > avail && !chunk.is_empty() {
                    append_merged_span(&mut cur_spans, std::mem::take(&mut chunk), style);
                    cur_width += chunk_w;
                    chunk_w = 0;
                    push_line(&mut lines, &mut cur_spans, &mut cur_width, &mut at_line_start);
                }
                chunk.push(ch);
                chunk_w += cw;
            }
            if !chunk.is_empty() {
                append_merged_span(&mut cur_spans, chunk, style);
                cur_width += chunk_w;
                at_line_start = false;
            }
        }
    }

    if !cur_spans.is_empty() && (!at_line_start || lines.is_empty()) {
        lines.push(Line::from(cur_spans));
    }

    lines
}

fn append_merged_span(spans: &mut Vec<Span<'static>>, text: String, style: Style) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut() {
        if last.style == style {
            let mut combined = last.content.to_string();
            combined.push_str(&text);
            *last = Span::styled(combined, style);
            return;
        }
    }
    spans.push(Span::styled(text, style));
}

fn render_code_panel(
    lang: &str,
    code: &str,
    max_width: usize,
    quote_depth: usize,
) -> Vec<Line<'static>> {
    let quote_w = quote_depth * 2;
    let panel_width = max_width.saturating_sub(quote_w).max(16);
    let inner_width = panel_width.saturating_sub(4).max(8);

    let border_style = Style::default()
        .fg(COLOR_CODE_BORDER)
        .bg(COLOR_CODE_PANEL_BG);
    let badge_label = if lang.trim().is_empty() {
        "kod".to_string()
    } else {
        lang.trim().to_string()
    };

    let mut out = Vec::new();

    // Top border: ╭─ rust ─────────────────╮
    let title_str = format!(" {badge_label} ");
    let title_w = UnicodeWidthStr::width(title_str.as_str());
    let dashes = panel_width.saturating_sub(3 + title_w);
    let mut top_spans = build_quote_prefix(quote_depth);
    top_spans.push(Span::styled("╭─".to_string(), border_style));
    top_spans.push(Span::styled(
        title_str,
        Style::default()
            .fg(COLOR_H2)
            .bg(COLOR_CODE_PANEL_BG)
            .add_modifier(Modifier::BOLD),
    ));
    top_spans.push(Span::styled(format!("{}╮", "─".repeat(dashes)), border_style));
    out.push(Line::from(top_spans));

    let raw_lines: Vec<&str> = if code.is_empty() {
        vec![""]
    } else {
        code.trim_end_matches('\n').split('\n').collect()
    };

    for raw in raw_lines {
        let expanded = raw.replace('\t', "    ");
        for wrapped_seg in split_str_by_width(&expanded, inner_width) {
            let seg_w = UnicodeWidthStr::width(wrapped_seg.as_str());
            let pad = inner_width.saturating_sub(seg_w);

            let mut row_spans = build_quote_prefix(quote_depth);
            row_spans.push(Span::styled("│ ".to_string(), border_style));
            row_spans.extend(highlight_code_line(&wrapped_seg, lang));
            row_spans.push(Span::styled(
                format!("{} │", " ".repeat(pad)),
                border_style,
            ));
            out.push(Line::from(row_spans));
        }
    }

    // Bottom border: ╰────────────────────────╯
    let mut bot_spans = build_quote_prefix(quote_depth);
    bot_spans.push(Span::styled(
        format!("╰{}╯", "─".repeat(panel_width.saturating_sub(2))),
        border_style,
    ));
    out.push(Line::from(bot_spans));
    out.push(Line::raw(""));

    out
}

fn split_str_by_width(s: &str, max_cols: usize) -> Vec<String> {
    if s.is_empty() {
        return vec![String::new()];
    }
    let limit = max_cols.max(4);
    if UnicodeWidthStr::width(s) <= limit {
        return vec![s.to_string()];
    }

    let mut chunks = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;
    for ch in s.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if cur_w + cw > limit && !cur.is_empty() {
            chunks.push(std::mem::take(&mut cur));
            cur_w = 0;
        }
        cur.push(ch);
        cur_w += cw;
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    chunks
}

fn highlight_code_line(line: &str, lang: &str) -> Vec<Span<'static>> {
    let base_style = Style::default()
        .fg(Color::Rgb(226, 232, 240))
        .bg(COLOR_CODE_PANEL_BG);
    let comment_style = Style::default()
        .fg(Color::Rgb(115, 134, 160))
        .bg(COLOR_CODE_PANEL_BG)
        .add_modifier(Modifier::ITALIC);
    let kw_style = Style::default()
        .fg(Color::Rgb(125, 211, 252))
        .bg(COLOR_CODE_PANEL_BG)
        .add_modifier(Modifier::BOLD);
    let str_style = Style::default()
        .fg(Color::Rgb(167, 243, 208))
        .bg(COLOR_CODE_PANEL_BG);

    let trimmed = line.trim_start();
    let is_hash_comment_lang = matches!(
        lang.to_ascii_lowercase().as_str(),
        "sh" | "bash" | "zsh" | "shell" | "py" | "python" | "toml" | "yaml" | "yml"
    );
    if trimmed.starts_with("//") || (is_hash_comment_lang && trimmed.starts_with('#')) {
        return vec![Span::styled(line.to_string(), comment_style)];
    }

    const KEYWORDS: &[&str] = &[
        "fn", "pub", "let", "mut", "impl", "struct", "enum", "match", "if", "else", "for",
        "while", "loop", "return", "async", "await", "use", "mod", "const", "trait", "where",
        "def", "class", "import", "from", "function", "export", "sudo", "cargo", "git",
    ];

    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut chars = line.char_indices().peekable();
    let mut token_start: Option<usize> = None;

    while let Some((idx, ch)) = chars.next() {
        if ch == '"' || ch == '\'' {
            if let Some(start) = token_start.take() {
                let word = &line[start..idx];
                let st = if KEYWORDS.contains(&word) {
                    kw_style
                } else {
                    base_style
                };
                append_merged_span(&mut spans, word.to_string(), st);
            }
            let quote = ch;
            let mut end_idx = idx + ch.len_utf8();
            let mut escaped = false;
            while let Some(&(next_i, next_c)) = chars.peek() {
                chars.next();
                end_idx = next_i + next_c.len_utf8();
                if escaped {
                    escaped = false;
                    continue;
                }
                if next_c == '\\' {
                    escaped = true;
                } else if next_c == quote {
                    break;
                }
            }
            append_merged_span(&mut spans, line[idx..end_idx].to_string(), str_style);
        } else if ch.is_alphanumeric() || ch == '_' {
            if token_start.is_none() {
                token_start = Some(idx);
            }
        } else {
            if let Some(start) = token_start.take() {
                let word = &line[start..idx];
                let st = if KEYWORDS.contains(&word) {
                    kw_style
                } else {
                    base_style
                };
                append_merged_span(&mut spans, word.to_string(), st);
            }
            append_merged_span(&mut spans, ch.to_string(), base_style);
        }
    }

    if let Some(start) = token_start {
        let word = &line[start..];
        let st = if KEYWORDS.contains(&word) {
            kw_style
        } else {
            base_style
        };
        append_merged_span(&mut spans, word.to_string(), st);
    }

    if spans.is_empty() {
        spans.push(Span::styled(String::new(), base_style));
    }

    spans
}

fn render_table(
    head: &[String],
    rows: &[Vec<String>],
    max_width: usize,
    quote_depth: usize,
) -> Vec<Line<'static>> {
    let col_count = head
        .len()
        .max(rows.iter().map(|r| r.len()).max().unwrap_or(0));
    if col_count == 0 {
        return Vec::new();
    }

    let avail = max_width.saturating_sub(quote_depth * 2).max(16);
    let mut col_widths = vec![3usize; col_count];
    for (i, cell) in head.iter().enumerate() {
        col_widths[i] = col_widths[i].max(UnicodeWidthStr::width(cell.as_str()));
    }
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            col_widths[i] = col_widths[i].max(UnicodeWidthStr::width(cell.as_str()));
        }
    }

    // Clamp column widths proportionally if table exceeds available terminal width.
    let overhead = col_count * 3 + 1;
    let max_content = avail.saturating_sub(overhead).max(col_count * 3);
    let total_content: usize = col_widths.iter().sum();
    if total_content > max_content {
        for w in &mut col_widths {
            *w = ((*w * max_content) / total_content).max(3);
        }
    }

    let border_style = Style::default().fg(COLOR_CODE_BORDER);
    let head_style = Style::default().fg(COLOR_H1).add_modifier(Modifier::BOLD);
    let cell_style = Style::default().fg(COLOR_TEXT);

    let make_border = |left: &str, mid: &str, right: &str| -> Line<'static> {
        let mut spans = build_quote_prefix(quote_depth);
        let parts: Vec<String> = col_widths.iter().map(|w| "─".repeat(*w + 2)).collect();
        spans.push(Span::styled(
            format!("{left}{}{right}", parts.join(mid)),
            border_style,
        ));
        Line::from(spans)
    };

    let format_row = |cells: &[String], style: Style| -> Line<'static> {
        let mut spans = build_quote_prefix(quote_depth);
        spans.push(Span::styled("│", border_style));
        for (i, w) in col_widths.iter().enumerate() {
            let raw = cells.get(i).map(|s| s.as_str()).unwrap_or("");
            let fitted = truncate_to_width(raw, *w);
            let pad = w.saturating_sub(UnicodeWidthStr::width(fitted.as_str()));
            spans.push(Span::styled(format!(" {fitted}{} ", " ".repeat(pad)), style));
            spans.push(Span::styled("│", border_style));
        }
        Line::from(spans)
    };

    let mut out = Vec::new();
    out.push(make_border("┌", "┬", "┐"));
    if !head.is_empty() {
        out.push(format_row(head, head_style));
        out.push(make_border("├", "┼", "┤"));
    }
    for row in rows {
        out.push(format_row(row, cell_style));
    }
    out.push(make_border("└", "┴", "┘"));
    out.push(Line::raw(""));
    out
}

fn truncate_to_width(s: &str, max_w: usize) -> String {
    if UnicodeWidthStr::width(s) <= max_w {
        return s.to_string();
    }
    if max_w <= 1 {
        return "…".to_string();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for ch in s.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cw + 1 > max_w {
            out.push('…');
            break;
        }
        out.push(ch);
        used += cw;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain_text(line: &Line<'_>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn renders_headings_lists_quotes_and_code_blocks() {
        let md = "\
# Başlık Bir
## Alt Başlık

> Önemli bir **mimari** not ve `Seatbelt` koruması.

- [x] İlk görev tamamlandı
- [ ] İkinci görev sırada

```rust
pub fn selam() {
    println!(\"Merhaba Korkut!\");
}
```";

        let lines = render_markdown_lines(md, 72);
        let joined: Vec<String> = lines.iter().map(plain_text).collect();

        assert!(joined.iter().any(|l| l.contains("Başlık Bir")));
        assert!(joined.iter().any(|l| l.contains("Alt Başlık")));
        assert!(joined.iter().any(|l| l.starts_with("│ ") && l.contains("`Seatbelt`")));
        assert!(joined.iter().any(|l| l.contains("☑ ") && l.contains("İlk görev")));
        assert!(joined.iter().any(|l| l.contains("☐ ") && l.contains("İkinci görev")));
        assert!(joined.iter().any(|l| l.contains("╭─ rust ")));
        assert!(joined.iter().any(|l| l.contains("pub fn selam()")));
    }

    #[test]
    fn wraps_unicode_lines_within_max_width() {
        let md = "Korkut Terminal üzerinde çalışan çoklu ajan mimarisi, güvenlik duvarı ve sıfır gecikmeli akış testi ğüşiöçĞÜŞİÖÇ.";
        let max_w = 34;
        let lines = render_markdown_lines(md, max_w);
        assert!(lines.len() >= 3);
        for line in &lines {
            let text = plain_text(line);
            let width = UnicodeWidthStr::width(text.as_str());
            assert!(
                width <= max_w,
                "line exceeded max_width ({width} > {max_w}): {text:?}"
            );
        }
    }

    #[test]
    fn renders_tables_cleanly() {
        let md = "\
| Mod | Kısayol |
| --- | --- |
| Terminal | Ctrl+T |
| Swarm | F2 |";
        let lines = render_markdown_lines(md, 60);
        let joined: Vec<String> = lines.iter().map(plain_text).collect();
        assert!(joined.iter().any(|l| l.starts_with('┌')));
        assert!(joined.iter().any(|l| l.contains("Terminal") && l.contains("Ctrl+T")));
        assert!(joined.iter().any(|l| l.starts_with('└')));
    }

    #[test]
    fn styles_unified_diff_lines() {
        let diff = "\
diff --git a/src/main.rs b/src/main.rs
--- a/src/main.rs
+++ b/src/main.rs
@@ -1,3 +1,3 @@
 fn main() {
-    println!(\"eski\");
+    println!(\"yeni\");
 }";
        let rendered = render_diff_lines(diff);
        assert_eq!(rendered.len(), 8);
        // Header bold white
        assert!(rendered[0].spans[0].style.add_modifier.contains(Modifier::BOLD));
        // Hunk cyan
        assert_eq!(rendered[3].spans[0].style.fg, Some(Color::Rgb(86, 212, 245)));
        // Removed red
        assert_eq!(rendered[5].spans[0].style.fg, Some(Color::Rgb(255, 122, 133)));
        // Added green
        assert_eq!(rendered[6].spans[0].style.fg, Some(Color::Rgb(110, 235, 148)));
    }
}
