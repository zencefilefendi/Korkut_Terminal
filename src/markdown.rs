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
const COLOR_INLINE_MATH_FG: Color = Color::Rgb(165, 243, 252);
const COLOR_CODE_PANEL_BG: Color = Color::Rgb(19, 24, 34);
const COLOR_CODE_BORDER: Color = Color::Rgb(71, 92, 126);
const COLOR_QUOTE_BAR: Color = Color::Rgb(96, 165, 250);
const COLOR_QUOTE_TEXT: Color = Color::Rgb(186, 204, 228);
const COLOR_LINK: Color = Color::Rgb(56, 189, 248);
const COLOR_BULLET: Color = Color::Rgb(251, 191, 36);
const COLOR_MERMAID_BOX: Color = Color::Rgb(56, 189, 248);
const COLOR_MERMAID_ARROW: Color = Color::Rgb(251, 191, 36);
const COLOR_MERMAID_HEADER: Color = Color::Rgb(167, 139, 250);

#[derive(Clone, Debug)]
struct StyledPiece {
    text: String,
    style: Style,
}

#[derive(Clone, Debug)]
struct ListState {
    next_index: Option<u64>,
}

const SENTINEL_DOLLAR: char = '\u{E010}';
const SENTINEL_MATH_START: char = '\u{E011}';
const SENTINEL_MATH_END: char = '\u{E012}';

/// Renders Markdown into styled, Unicode-width-wrapped `ratatui` lines, including
/// native Mermaid diagrams (`flowchart LR/TD`, `sequenceDiagram`) and Dual-Tier LaTeX (`$...$`, `$$...$$`).
pub fn render_markdown_lines(text: &str, max_width: usize) -> Vec<Line<'static>> {
    if text.is_empty() {
        return Vec::new();
    }

    let (preprocessed, math_slots) = preprocess_markdown_math(text);
    let target_width = max_width.max(16);
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);

    let parser = Parser::new_ext(&preprocessed, opts);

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
                    if code_block_lang.eq_ignore_ascii_case("mermaid") {
                        let avail = target_width.saturating_sub(quote_depth * 2).max(16);
                        let diagram = render_mermaid_lines(&code_block_buf, avail);
                        for mut line in diagram {
                            if quote_depth > 0 {
                                let mut prefixed = build_quote_prefix(quote_depth);
                                prefixed.extend(line.spans);
                                line = Line::from(prefixed);
                            }
                            out.push(line);
                        }
                        out.push(Line::raw(""));
                    } else {
                        let panel = render_code_panel(
                            &code_block_lang,
                            &code_block_buf,
                            target_width,
                            quote_depth,
                        );
                        out.extend(panel);
                    }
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
                Event::Text(t) => {
                    current_cell.push_str(&expand_plain_math_sentinels(&t, &math_slots));
                }
                Event::Code(t) => {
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
                    if list_stack.is_empty()
                        && quote_depth == 0
                        && !out.last().is_some_and(line_is_blank)
                    {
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
                let mut rest = t.as_ref();
                while let Some(start_pos) = rest.find(SENTINEL_MATH_START) {
                    let before = &rest[..start_pos];
                    if !before.is_empty() {
                        inline_buf.push(StyledPiece {
                            text: before.replace(SENTINEL_DOLLAR, "$"),
                            style,
                        });
                    }
                    let after_start = &rest[start_pos + SENTINEL_MATH_START.len_utf8()..];
                    let Some(end_rel) = after_start.find(SENTINEL_MATH_END) else {
                        inline_buf.push(StyledPiece {
                            text: after_start.replace(SENTINEL_DOLLAR, "$"),
                            style,
                        });
                        rest = "";
                        break;
                    };
                    let idx_str = &after_start[..end_rel];
                    rest = &after_start[end_rel + SENTINEL_MATH_END.len_utf8()..];

                    if let Ok(slot_idx) = idx_str.parse::<usize>() {
                        if let Some((is_display, raw_tex)) = math_slots.get(slot_idx) {
                            if *is_display {
                                flush_inline(
                                    &mut inline_buf,
                                    &mut out,
                                    quote_depth,
                                    &mut item_prefix_pending,
                                    item_hanging_indent,
                                    heading_level,
                                );
                                let avail = target_width.saturating_sub(quote_depth * 2).max(16);
                                let math_lines =
                                    crate::graphics::render_display_latex_lines(raw_tex, avail);
                                for mut mline in math_lines {
                                    if quote_depth > 0 {
                                        let mut prefixed = build_quote_prefix(quote_depth);
                                        prefixed.extend(mline.spans);
                                        mline = Line::from(prefixed);
                                    }
                                    out.push(mline);
                                }
                            } else {
                                let rendered = crate::graphics::render_inline_latex(raw_tex);
                                inline_buf.push(StyledPiece {
                                    text: rendered,
                                    style: Style::default()
                                        .fg(COLOR_INLINE_MATH_FG)
                                        .add_modifier(Modifier::ITALIC),
                                });
                            }
                        }
                    }
                }
                if !rest.is_empty() {
                    inline_buf.push(StyledPiece {
                        text: rest.replace(SENTINEL_DOLLAR, "$"),
                        style,
                    });
                }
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
                    text: crate::graphics::render_inline_latex(&m),
                    style: Style::default()
                        .fg(COLOR_INLINE_MATH_FG)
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

/// Extracts `$$...$$` display math and Pandoc-tight `$...$` inline math outside fenced code blocks
/// and inline backtick code spans, while converting escaped `\$` into `SENTINEL_DOLLAR`.
/// Returns `(processed_markdown, Vec<(is_display, raw_tex)>)`.
fn preprocess_markdown_math(text: &str) -> (String, Vec<(bool, String)>) {
    if !text.contains('$') {
        return (text.to_string(), Vec::new());
    }

    let mut out = String::with_capacity(text.len());
    let mut slots: Vec<(bool, String)> = Vec::new();
    let mut non_fenced_buf = String::new();
    let mut active_fence: Option<(char, usize)> = None;

    for (line_idx, line) in text.split('\n').enumerate() {
        let stripped = line
            .trim_start()
            .trim_start_matches(|c: char| c == '>' || c == ' ');

        if let Some((f_ch, f_len)) = active_fence {
            if !non_fenced_buf.is_empty() {
                out.push_str(&scan_inline_and_display_math(&non_fenced_buf, &mut slots));
                non_fenced_buf.clear();
            }
            if line_idx > 0 {
                out.push('\n');
            }
            out.push_str(line);
            let run = stripped.chars().take_while(|&c| c == f_ch).count();
            if run >= f_len && stripped[run..].trim().is_empty() {
                active_fence = None;
            }
            continue;
        }

        let tick_run = stripped.chars().take_while(|&c| c == '`').count();
        let tilde_run = stripped.chars().take_while(|&c| c == '~').count();
        if (tick_run >= 3 && !stripped[tick_run..].contains('`')) || tilde_run >= 3 {
            if !non_fenced_buf.is_empty() {
                out.push_str(&scan_inline_and_display_math(&non_fenced_buf, &mut slots));
                non_fenced_buf.clear();
            }
            if line_idx > 0 {
                out.push('\n');
            }
            out.push_str(line);
            active_fence = if tick_run >= 3 {
                Some(('`', tick_run))
            } else {
                Some(('~', tilde_run))
            };
            continue;
        }

        if line_idx > 0 {
            non_fenced_buf.push('\n');
        }
        non_fenced_buf.push_str(line);
    }

    if !non_fenced_buf.is_empty() {
        out.push_str(&scan_inline_and_display_math(&non_fenced_buf, &mut slots));
    }

    (out, slots)
}

fn scan_inline_and_display_math(chunk: &str, slots: &mut Vec<(bool, String)>) -> String {
    let chars: Vec<char> = chunk.chars().collect();
    let mut out = String::with_capacity(chunk.len());
    let mut i = 0usize;

    while i < chars.len() {
        // 1. Inline code spans (`...`, ``...``): preserve verbatim
        if chars[i] == '`' {
            let mut tick_len = 0usize;
            while i + tick_len < chars.len() && chars[i + tick_len] == '`' {
                tick_len += 1;
            }
            let mut probe = i + tick_len;
            let mut found_end = None;
            while probe < chars.len() {
                if chars[probe] == '\n' && probe + 1 < chars.len() && chars[probe + 1] == '\n' {
                    break;
                }
                if chars[probe] == '`' {
                    let mut close_len = 0usize;
                    while probe + close_len < chars.len() && chars[probe + close_len] == '`' {
                        close_len += 1;
                    }
                    if close_len == tick_len {
                        found_end = Some(probe + close_len);
                        break;
                    }
                    probe += close_len;
                    continue;
                }
                probe += 1;
            }
            let stop = found_end.unwrap_or(i + tick_len);
            for &ch in &chars[i..stop] {
                out.push(ch);
            }
            i = stop;
            continue;
        }

        // 2. Backslash escapes: `\$` -> literal dollar sentinel
        if chars[i] == '\\' && i + 1 < chars.len() {
            if chars[i + 1] == '$' {
                out.push(SENTINEL_DOLLAR);
            } else {
                out.push('\\');
                out.push(chars[i + 1]);
            }
            i += 2;
            continue;
        }

        // 3. Display math `$$ ... $$`
        if chars[i] == '$' && i + 1 < chars.len() && chars[i + 1] == '$' {
            let mut k = i + 2;
            let mut close_dd = None;
            while k + 1 < chars.len() {
                if chars[k] == '\\' {
                    k += 2;
                    continue;
                }
                if chars[k] == '$' && chars[k + 1] == '$' {
                    close_dd = Some(k);
                    break;
                }
                k += 1;
            }
            if let Some(end_idx) = close_dd {
                let raw_tex: String = chars[i + 2..end_idx].iter().collect();
                let slot_id = slots.len();
                slots.push((true, raw_tex));
                let _ = std::fmt::Write::write_fmt(
                    &mut out,
                    format_args!("{SENTINEL_MATH_START}{slot_id}{SENTINEL_MATH_END}"),
                );
                i = end_idx + 2;
                continue;
            } else {
                out.push_str("$$");
                i += 2;
                continue;
            }
        }

        // 4. Pandoc/KaTeX-tight inline math `$ ... $`
        if chars[i] == '$' {
            let prev_ok = i == 0 || (!chars[i - 1].is_ascii_alphanumeric() && chars[i - 1] != '$');
            let next_ok = i + 1 < chars.len()
                && !chars[i + 1].is_whitespace()
                && chars[i + 1] != '$'
                && chars[i + 1] != '`';

            if prev_ok && next_ok {
                let mut k = i + 1;
                let mut matched_end = None;
                while k < chars.len() {
                    if chars[k] == '\\' && k + 1 < chars.len() {
                        k += 2;
                        continue;
                    }
                    if chars[k] == '\n' || chars[k] == '`' {
                        break;
                    }
                    if chars[k] == '$' {
                        let before_ok = !chars[k - 1].is_whitespace();
                        let after_ok = !chars
                            .get(k + 1)
                            .is_some_and(|c| c.is_ascii_digit() || *c == '$');
                        if before_ok && after_ok {
                            matched_end = Some(k);
                        }
                        // Always stop at the first unescaped `$` so `$100 and $200` never skips across `$200`
                        break;
                    }
                    k += 1;
                }

                if let Some(end_idx) = matched_end {
                    let raw_tex: String = chars[i + 1..end_idx].iter().collect();
                    let slot_id = slots.len();
                    slots.push((false, raw_tex));
                    let _ = std::fmt::Write::write_fmt(
                        &mut out,
                        format_args!("{SENTINEL_MATH_START}{slot_id}{SENTINEL_MATH_END}"),
                    );
                    i = end_idx + 1;
                    continue;
                }
            }
        }

        out.push(chars[i]);
        i += 1;
    }

    out
}

fn expand_plain_math_sentinels(text: &str, slots: &[(bool, String)]) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(s_idx) = rest.find(SENTINEL_MATH_START) {
        out.push_str(&rest[..s_idx].replace(SENTINEL_DOLLAR, "$"));
        let after = &rest[s_idx + SENTINEL_MATH_START.len_utf8()..];
        let Some(e_idx) = after.find(SENTINEL_MATH_END) else {
            out.push_str(&after.replace(SENTINEL_DOLLAR, "$"));
            return out;
        };
        if let Ok(id) = after[..e_idx].parse::<usize>() {
            if let Some((_, raw_tex)) = slots.get(id) {
                out.push_str(&crate::graphics::render_inline_latex(raw_tex));
            }
        }
        rest = &after[e_idx + SENTINEL_MATH_END.len_utf8()..];
    }
    out.push_str(&rest.replace(SENTINEL_DOLLAR, "$"));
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
            let style = diff_line_style(&line);
            Line::from(Span::styled(line, style))
        })
        .collect()
}

fn diff_line_style(line: &str) -> Style {
    if line.starts_with("diff --git")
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
    }
}

/// Renders a collapsible rounded-rail unified diff (`╭─ diff · (+A -B)` ... `╰─ (+A -B toplam)`).
pub fn render_collapsible_diff_lines(
    diff_text: &str,
    max_width: usize,
    collapsed: bool,
    preview_limit: usize,
) -> Vec<Line<'static>> {
    if diff_text.is_empty() {
        return Vec::new();
    }

    let safe_w = max_width.max(20);
    let body_max = safe_w.saturating_sub(2).max(8);

    let raw_lines: Vec<&str> = diff_text.lines().collect();
    let total_lines = raw_lines.len();

    let mut added = 0usize;
    let mut removed = 0usize;
    for l in &raw_lines {
        if l.starts_with('+') && !l.starts_with("+++") {
            added += 1;
        } else if l.starts_with('-') && !l.starts_with("---") {
            removed += 1;
        }
    }

    let rail_style = Style::default()
        .fg(COLOR_CODE_BORDER)
        .add_modifier(Modifier::BOLD);
    let add_badge_style = Style::default()
        .fg(Color::Rgb(110, 235, 148))
        .add_modifier(Modifier::BOLD);
    let del_badge_style = Style::default()
        .fg(Color::Rgb(255, 122, 133))
        .add_modifier(Modifier::BOLD);
    let muted_style = Style::default()
        .fg(COLOR_MUTED)
        .add_modifier(Modifier::ITALIC);

    let mut out = Vec::new();

    // Header: ╭─ diff · (+A -B)
    let header_plain = format!("╭─ diff · (+{added} -{removed})");
    if UnicodeWidthStr::width(header_plain.as_str()) <= safe_w {
        out.push(Line::from(vec![
            Span::styled("╭─ diff · (", rail_style),
            Span::styled(format!("+{added}"), add_badge_style),
            Span::styled(" ", rail_style),
            Span::styled(format!("-{removed}"), del_badge_style),
            Span::styled(")", rail_style),
        ]));
    } else {
        out.push(Line::from(Span::styled(
            truncate_to_width(&header_plain, safe_w),
            rail_style,
        )));
    }

    let visible_slice = if collapsed && total_lines > preview_limit {
        &raw_lines[..preview_limit]
    } else {
        &raw_lines[..]
    };

    for raw in visible_slice {
        let expanded = raw.replace('\t', "    ");
        let fitted = truncate_to_width(&expanded, body_max);
        let st = diff_line_style(raw);
        out.push(Line::from(vec![
            Span::styled("│ ", rail_style),
            Span::styled(fitted, st),
        ]));
    }

    if collapsed && total_lines > preview_limit {
        let hidden = total_lines - preview_limit;
        let msg = format!("... {hidden} satır gizlendi (Option+E ile genişlet) ...");
        let fitted_msg = truncate_to_width(&msg, body_max);
        out.push(Line::from(vec![
            Span::styled("│ ", rail_style),
            Span::styled(fitted_msg, muted_style),
        ]));
    }

    // Footer: ╰─ (+A -B toplam)
    let footer_plain = format!("╰─ (+{added} -{removed} toplam)");
    if UnicodeWidthStr::width(footer_plain.as_str()) <= safe_w {
        out.push(Line::from(vec![
            Span::styled("╰─ (", rail_style),
            Span::styled(format!("+{added}"), add_badge_style),
            Span::styled(" ", rail_style),
            Span::styled(format!("-{removed}"), del_badge_style),
            Span::styled(" toplam)", rail_style),
        ]));
    } else {
        out.push(Line::from(Span::styled(
            truncate_to_width(&footer_plain, safe_w),
            rail_style,
        )));
    }

    out
}

// ============================================================================
// Native Terminal Mermaid Diagram Engine (`flowchart LR/TD`, `sequenceDiagram`)
// ============================================================================

#[derive(Debug, Clone)]
struct MermaidNode {
    id: String,
    label: String,
}

#[derive(Debug, Clone)]
struct MermaidEdge {
    from: usize,
    to: usize,
    label: Option<String>,
}

#[derive(Debug, Clone)]
struct SeqMessage {
    from: usize,
    to: usize,
    dashed: bool,
    label: String,
}

/// Renders Mermaid diagram source (`flowchart LR/TD`, `graph LR/TD`, `sequenceDiagram`, plus
/// graceful rounded-panel fallback) into Unicode-width-safe `ratatui` lines.
pub fn render_mermaid_lines(source: &str, max_width: usize) -> Vec<Line<'static>> {
    let safe_w = max_width.max(16);
    let cleaned_lines: Vec<&str> = source
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("%%"))
        .collect();

    if cleaned_lines.is_empty() {
        return render_mermaid_fallback("mermaid", source, safe_w);
    }

    let first = cleaned_lines[0];
    let first_lc = first.to_ascii_lowercase();

    if first_lc.starts_with("sequencediagram") {
        if let Some(lines) = render_sequence_diagram(&cleaned_lines[1..], safe_w) {
            return lines;
        }
        return render_mermaid_fallback("sequenceDiagram", source, safe_w);
    }

    if first_lc.starts_with("flowchart") || first_lc.starts_with("graph") {
        let dir = first
            .split_whitespace()
            .nth(1)
            .unwrap_or("TD")
            .trim_end_matches(';')
            .to_ascii_uppercase();
        let (nodes, edges) = parse_flowchart(&cleaned_lines[1..]);
        if !nodes.is_empty() {
            return match dir.as_str() {
                "LR" | "RL" => render_flowchart_lr(&nodes, &edges, dir == "RL", safe_w),
                _ => render_flowchart_td(&nodes, &edges, safe_w),
            };
        }
        return render_mermaid_fallback(first, source, safe_w);
    }

    render_mermaid_fallback(first.split_whitespace().next().unwrap_or("mermaid"), source, safe_w)
}

fn parse_flowchart(lines: &[&str]) -> (Vec<MermaidNode>, Vec<MermaidEdge>) {
    let mut nodes: Vec<MermaidNode> = Vec::new();
    let mut edges: Vec<MermaidEdge> = Vec::new();

    let upsert_node = |nodes: &mut Vec<MermaidNode>, id: String, label: Option<String>| -> usize {
        if let Some(pos) = nodes.iter().position(|n| n.id == id) {
            if let Some(lbl) = label.filter(|s| !s.trim().is_empty()) {
                nodes[pos].label = lbl;
            }
            pos
        } else {
            let idx = nodes.len();
            let lbl = label.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| id.clone());
            nodes.push(MermaidNode { id, label: lbl });
            idx
        }
    };

    for raw_line in lines {
        for stmt in split_outside_delims(raw_line, ';') {
            let s = stmt.trim();
            if s.is_empty() || s.starts_with("%%") {
                continue;
            }
            let kw = s.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
            if matches!(
                kw.as_str(),
                "subgraph" | "end" | "direction" | "classdef" | "class" | "style" | "linkstyle" | "click"
            ) {
                continue;
            }

            let chain = split_flowchart_chain(s);
            if chain.is_empty() {
                continue;
            }

            if chain.len() == 1 && chain[0].1.is_none() {
                for tok in split_outside_delims(&chain[0].0, '&') {
                    if let Some((id, lbl)) = parse_node_spec(tok) {
                        upsert_node(&mut nodes, id, lbl);
                    }
                }
                continue;
            }

            let mut prev_indices: Vec<usize> = Vec::new();
            let mut pending_edge_label: Option<String> = None;

            for (seg_idx, (node_part, next_edge_lbl)) in chain.into_iter().enumerate() {
                let mut cur_indices = Vec::new();
                for tok in split_outside_delims(&node_part, '&') {
                    if let Some((id, lbl)) = parse_node_spec(tok) {
                        cur_indices.push(upsert_node(&mut nodes, id, lbl));
                    }
                }
                if seg_idx > 0 {
                    for &u in &prev_indices {
                        for &v in &cur_indices {
                            edges.push(MermaidEdge {
                                from: u,
                                to: v,
                                label: pending_edge_label.clone(),
                            });
                        }
                    }
                }
                prev_indices = cur_indices;
                pending_edge_label = next_edge_lbl.and_then(|l| {
                    let clean = clean_mermaid_text(&l);
                    (!clean.is_empty()).then_some(clean)
                });
            }
        }
    }

    (nodes, edges)
}

/// Splits a single flowchart statement like `A[Giriş] -->|Doğrula| B{Kontrol} -- Evet --> C[Tamam]`
/// into `[(node_expr, outgoing_edge_label), ...]`.
fn split_flowchart_chain(stmt: &str) -> Vec<(String, Option<String>)> {
    let chars: Vec<char> = stmt.chars().collect();
    let mut out: Vec<(String, Option<String>)> = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut in_quote: Option<char> = None;
    let mut i = 0usize;

    while i < chars.len() {
        let ch = chars[i];
        if let Some(q) = in_quote {
            if ch == q {
                in_quote = None;
            }
            cur.push(ch);
            i += 1;
            continue;
        }
        match ch {
            '"' | '\'' => {
                in_quote = Some(ch);
                cur.push(ch);
                i += 1;
                continue;
            }
            '[' | '(' | '{' => {
                depth += 1;
                cur.push(ch);
                i += 1;
                continue;
            }
            ']' | ')' | '}' => {
                depth = (depth - 1).max(0);
                cur.push(ch);
                i += 1;
                continue;
            }
            _ => {}
        }

        if depth == 0 {
            if let Some((edge_lbl, consumed)) = match_flowchart_arrow(&chars[i..]) {
                out.push((std::mem::take(&mut cur), edge_lbl));
                i += consumed;
                continue;
            }
        }

        cur.push(ch);
        i += 1;
    }

    if !cur.trim().is_empty() {
        out.push((cur, None));
    }
    out
}

fn match_flowchart_arrow(slice: &[char]) -> Option<(Option<String>, usize)> {
    // 1. Direct arrows: <--> , -.-> , -.- , ==> , === , --> , --- , ->
    const ARROWS: &[&str] = &["<-->", "-.->", "-.-", "==>", "===", "-->", "---", "->"];
    for pat in ARROWS {
        let pat_chars: Vec<char> = pat.chars().collect();
        if slice.starts_with(&pat_chars) {
            let mut adv = pat_chars.len();
            while adv < slice.len() && slice[adv] == ' ' {
                adv += 1;
            }
            if adv < slice.len() && slice[adv] == '|' {
                adv += 1;
                let start_lbl = adv;
                while adv < slice.len() && slice[adv] != '|' {
                    adv += 1;
                }
                let lbl: String = slice[start_lbl..adv].iter().collect();
                if adv < slice.len() && slice[adv] == '|' {
                    adv += 1;
                }
                return Some((Some(lbl), adv));
            }
            return Some((None, pat_chars.len()));
        }
    }

    // 2. Inline labeled arrows: `-- label -->`, `-. label .->`, `== label ==>`
    let inline_forms: &[(&str, &str)] = &[("--", "-->"), ("--", "---"), ("-.", ".->"), ("==", "==>")];
    for &(open_s, close_s) in inline_forms {
        let open_c: Vec<char> = open_s.chars().collect();
        let close_c: Vec<char> = close_s.chars().collect();
        if slice.starts_with(&open_c) {
            let mut k = open_c.len();
            // Ensure `--` is followed by space or quote/text and eventually `close_c` on this line
            while k < slice.len() {
                if slice[k..].starts_with(&close_c) {
                    let mid: String = slice[open_c.len()..k].iter().collect();
                    if !mid.trim().is_empty() {
                        return Some((Some(mid), k + close_c.len()));
                    }
                    break;
                }
                if matches!(slice[k], '[' | '{') {
                    break;
                }
                k += 1;
            }
        }
    }

    None
}

fn split_outside_delims<'a>(s: &'a str, sep: char) -> Vec<&'a str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut in_quote: Option<char> = None;
    let mut start = 0usize;

    for (idx, ch) in s.char_indices() {
        if let Some(q) = in_quote {
            if ch == q {
                in_quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => in_quote = Some(ch),
            '[' | '(' | '{' => depth += 1,
            ']' | ')' | '}' => depth = (depth - 1).max(0),
            c if c == sep && depth == 0 => {
                parts.push(&s[start..idx]);
                start = idx + ch.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    parts
}

fn parse_node_spec(raw: &str) -> Option<(String, Option<String>)> {
    let mut trimmed = raw.trim();
    if let Some((before_class, _)) = trimmed.split_once(":::") {
        trimmed = before_class.trim();
    }
    if trimmed.is_empty() {
        return None;
    }

    let mut id_end = trimmed.len();
    for (idx, ch) in trimmed.char_indices() {
        if matches!(ch, '[' | '(' | '{' | '>') {
            id_end = idx;
            break;
        }
    }

    let id = trimmed[..id_end].trim().trim_matches('"').to_string();
    if id.is_empty() {
        return None;
    }

    let rest = trimmed[id_end..].trim();
    if rest.is_empty() {
        return Some((id, None));
    }

    let unwrapped = strip_node_brackets(rest);
    let cleaned = clean_mermaid_text(unwrapped);
    Some((id, (!cleaned.is_empty()).then_some(cleaned)))
}

fn strip_node_brackets(s: &str) -> &str {
    const PAIRS: &[(&str, &str)] = &[
        ("([", "])"),
        ("[[", "]]"),
        ("[(", ")]"),
        ("((", "))"),
        ("{{", "}}"),
        ("[/", "/]"),
        ("[\\", "\\]"),
        ("[", "]"),
        ("(", ")"),
        ("{", "}"),
        (">", "]"),
    ];
    for &(open, close) in PAIRS {
        if let Some(inner) = s.strip_prefix(open).and_then(|r| r.strip_suffix(close)) {
            return inner.trim();
        }
    }
    s.trim()
}

fn clean_mermaid_text(s: &str) -> String {
    let unquoted = s.trim().trim_matches('"').trim_matches('\'').trim();
    unquoted
        .replace("<br/>", " ")
        .replace("<br>", " ")
        .replace("<br />", " ")
}

fn build_rounded_box(label: &str, max_box_w: usize) -> ([String; 3], usize) {
    let capped_max = max_box_w.max(6);
    let inner_limit = capped_max.saturating_sub(4).max(2);
    let fitted = truncate_to_width(label, inner_limit);
    let text_w = UnicodeWidthStr::width(fitted.as_str()).max(2);
    let box_w = text_w + 4;
    let pad = text_w.saturating_sub(UnicodeWidthStr::width(fitted.as_str()));

    let top = format!("╭{}╮", "─".repeat(text_w + 2));
    let mid = format!("│ {fitted}{} │", " ".repeat(pad));
    let bot = format!("╰{}╯", "─".repeat(text_w + 2));
    ([top, mid, bot], box_w)
}

fn style_diagram_line(raw: &str) -> Line<'static> {
    let box_style = Style::default().fg(COLOR_MERMAID_BOX);
    let arrow_style = Style::default()
        .fg(COLOR_MERMAID_ARROW)
        .add_modifier(Modifier::BOLD);
    let text_style = Style::default()
        .fg(COLOR_BOLD)
        .add_modifier(Modifier::BOLD);

    let mut spans = Vec::new();
    for ch in raw.chars() {
        let st = match ch {
            '╭' | '╮' | '╰' | '╯' | '┌' | '┐' | '└' | '┘' | '├' | '┤' | '┬' | '┴' | '┼' | '│' => {
                box_style
            }
            '▶' | '◀' | '▼' | '▲' | '─' | '╌' | '↳' | '↺' => {
                // Distinguish box horizontal border vs arrow shaft happens naturally; highlight arrowheads brightly
                if matches!(ch, '▶' | '◀' | '▼' | '▲' | '╌' | '↳' | '↺') {
                    arrow_style
                } else {
                    box_style
                }
            }
            _ => text_style,
        };
        append_merged_span(&mut spans, ch.to_string(), st);
    }
    Line::from(spans)
}

fn render_flowchart_lr(
    nodes: &[MermaidNode],
    edges: &[MermaidEdge],
    right_to_left: bool,
    max_width: usize,
) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let header_tag = if right_to_left {
        "  ◇ mermaid · flowchart RL"
    } else {
        "  ◇ mermaid · flowchart LR"
    };
    out.push(Line::from(Span::styled(
        truncate_to_width(header_tag, max_width),
        Style::default()
            .fg(COLOR_MERMAID_HEADER)
            .add_modifier(Modifier::BOLD),
    )));

    // Decompose directed edges into greedy chains so branches become clean stacked horizontal strips
    let chains = extract_edge_chains(nodes.len(), edges);

    for (c_idx, chain) in chains.iter().enumerate() {
        if c_idx > 0 {
            out.push(Line::raw(""));
        }

        let first_node = chain.first;
        let max_single_box = max_width.saturating_sub(2).max(6);
        let (first_box, first_w) = build_rounded_box(&nodes[first_node].label, max_single_box);

        let mut row = first_box;
        let mut cur_w = first_w;

        for (edge_lbl_ref, target_idx) in &chain.steps {
            let target_idx = *target_idx;
            let arrow_mid = format_lr_arrow(edge_lbl_ref.as_deref(), right_to_left, max_width / 2);
            let arrow_w = UnicodeWidthStr::width(arrow_mid.as_str());
            let arrow_blank = " ".repeat(arrow_w);

            let max_next_box = max_width.saturating_sub(arrow_w.min(max_width / 2) + 3).max(6);
            let (nbox, nw) = build_rounded_box(&nodes[target_idx].label, max_next_box);

            if cur_w + arrow_w + nw <= max_width {
                row[0].push_str(&arrow_blank);
                row[0].push_str(&nbox[0]);
                row[1].push_str(&arrow_mid);
                row[1].push_str(&nbox[1]);
                row[2].push_str(&arrow_blank);
                row[2].push_str(&nbox[2]);
                cur_w += arrow_w + nw;
            } else {
                for r in &row {
                    out.push(style_diagram_line(&truncate_to_width(r.trim_end(), max_width)));
                }
                let cont_arrow = format_lr_arrow(
                    edge_lbl_ref.as_deref(),
                    right_to_left,
                    max_width.saturating_sub(nw + 2),
                );
                let cont_prefix_1 = format!("↳{}", cont_arrow.trim_start());
                let cont_w = UnicodeWidthStr::width(cont_prefix_1.as_str());
                let fit_box_max = max_width.saturating_sub(cont_w).max(6);
                let (wrapped_box, wb_w) = build_rounded_box(&nodes[target_idx].label, fit_box_max);
                let pad_sp = " ".repeat(cont_w);

                row = [
                    format!("{pad_sp}{}", wrapped_box[0]),
                    format!("{cont_prefix_1}{}", wrapped_box[1]),
                    format!("{pad_sp}{}", wrapped_box[2]),
                ];
                cur_w = cont_w + wb_w;
            }
        }

        for r in &row {
            out.push(style_diagram_line(&truncate_to_width(r.trim_end(), max_width)));
        }
    }

    out
}

fn format_lr_arrow(label: Option<&str>, right_to_left: bool, max_arrow_w: usize) -> String {
    let cap = max_arrow_w.max(5);
    match label.filter(|s| !s.is_empty()) {
        Some(lbl) => {
            let lbl_fit = truncate_to_width(lbl, cap.saturating_sub(7).max(1));
            if right_to_left {
                format!(" ◀──{lbl_fit}── ")
            } else {
                format!(" ──{lbl_fit}──▶ ")
            }
        }
        None => {
            if right_to_left {
                " ◀── ".to_string()
            } else {
                " ──▶ ".to_string()
            }
        }
    }
}

struct EdgeChain {
    first: usize,
    steps: Vec<(Option<String>, usize)>,
}

fn extract_edge_chains(node_count: usize, edges: &[MermaidEdge]) -> Vec<EdgeChain> {
    if node_count == 0 {
        return Vec::new();
    }
    if edges.is_empty() {
        return (0..node_count)
            .map(|first| EdgeChain {
                first,
                steps: Vec::new(),
            })
            .collect();
    }

    let mut used_edge = vec![false; edges.len()];
    let mut node_seen = vec![false; node_count];
    let mut in_deg = vec![0usize; node_count];
    for e in edges {
        in_deg[e.to] += 1;
    }

    let mut chains = Vec::new();

    loop {
        // Prefer starting from an unused edge whose source has in_deg == 0
        let start_edge_idx = (0..edges.len())
            .find(|&ei| !used_edge[ei] && in_deg[edges[ei].from] == 0)
            .or_else(|| (0..edges.len()).find(|&ei| !used_edge[ei]));

        let Some(mut ei) = start_edge_idx else {
            break;
        };

        let first = edges[ei].from;
        node_seen[first] = true;
        let mut steps = Vec::new();

        loop {
            used_edge[ei] = true;
            let target = edges[ei].to;
            node_seen[target] = true;
            steps.push((edges[ei].label.clone(), target));

            if let Some(next_ei) = (0..edges.len()).find(|&k| !used_edge[k] && edges[k].from == target)
            {
                ei = next_ei;
            } else {
                break;
            }
        }

        chains.push(EdgeChain { first, steps });
    }

    for (idx, &seen) in node_seen.iter().enumerate() {
        if !seen {
            chains.push(EdgeChain {
                first: idx,
                steps: Vec::new(),
            });
        }
    }

    chains
}

fn render_flowchart_td(
    nodes: &[MermaidNode],
    edges: &[MermaidEdge],
    max_width: usize,
) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    out.push(Line::from(Span::styled(
        truncate_to_width("  ◇ mermaid · flowchart TD", max_width),
        Style::default()
            .fg(COLOR_MERMAID_HEADER)
            .add_modifier(Modifier::BOLD),
    )));

    let layers = assign_td_layers(nodes.len(), edges);
    let max_layer = layers.iter().copied().max().unwrap_or(0);
    let mut layer_groups: Vec<Vec<usize>> = vec![Vec::new(); max_layer + 1];
    for (nid, &ly) in layers.iter().enumerate() {
        layer_groups[ly].push(nid);
    }
    layer_groups.retain(|g| !g.is_empty());

    // Precompute horizontal box layouts for every layer so parent connectors align with child centers
    struct LayerVisual {
        lines: Vec<String>,
        centers: Vec<(usize, usize)>, // (node_id, center_col)
    }

    let mut visuals: Vec<LayerVisual> = Vec::with_capacity(layer_groups.len());
    for group in &layer_groups {
        let count = group.len();
        let gap = 2usize;
        let per_box_budget = if count <= 1 {
            max_width.saturating_sub(4).max(6)
        } else {
            max_width
                .saturating_sub(gap * (count - 1))
                .checked_div(count)
                .unwrap_or(6)
                .max(6)
        };

        let mut built: Vec<(usize, [String; 3], usize)> = group
            .iter()
            .map(|&nid| {
                let (b, w) = build_rounded_box(&nodes[nid].label, per_box_budget);
                (nid, b, w)
            })
            .collect();

        // Pack into horizontal sub-rows bounded by `max_width`
        let mut all_lines = Vec::new();
        let mut first_row_centers = Vec::new();
        let mut cursor = 0usize;

        while cursor < built.len() {
            let mut row_items = Vec::new();
            let mut row_w = 0usize;
            while cursor < built.len() {
                let item_w = built[cursor].2;
                let extra = if row_items.is_empty() { 0 } else { gap };
                if !row_items.is_empty() && row_w + extra + item_w > max_width {
                    break;
                }
                row_w += extra + item_w;
                row_items.push(built[cursor].clone());
                cursor += 1;
            }

            let indent = if row_items.len() == 1 && max_width >= row_w + 4 {
                2
            } else {
                0
            };

            let mut r0 = " ".repeat(indent);
            let mut r1 = " ".repeat(indent);
            let mut r2 = " ".repeat(indent);
            let mut x = indent;

            for (i, (nid, bx, bw)) in row_items.iter().enumerate() {
                if i > 0 {
                    r0.push_str("  ");
                    r1.push_str("  ");
                    r2.push_str("  ");
                    x += 2;
                }
                if all_lines.is_empty() {
                    first_row_centers.push((*nid, x + bw / 2));
                }
                r0.push_str(&bx[0]);
                r1.push_str(&bx[1]);
                r2.push_str(&bx[2]);
                x += bw;
            }

            all_lines.push(truncate_to_width(&r0, max_width));
            all_lines.push(truncate_to_width(&r1, max_width));
            all_lines.push(truncate_to_width(&r2, max_width));
        }

        // Suppress unused-mut warning cleanly
        let _ = &mut built;
        visuals.push(LayerVisual {
            lines: all_lines,
            centers: first_row_centers,
        });
    }

    for (l_idx, vis) in visuals.iter().enumerate() {
        for line_s in &vis.lines {
            out.push(style_diagram_line(line_s));
        }

        if l_idx + 1 < visuals.len() {
            let cur_nodes = &layer_groups[l_idx];
            let next_nodes = &layer_groups[l_idx + 1];
            let span_edges: Vec<&MermaidEdge> = edges
                .iter()
                .filter(|e| cur_nodes.contains(&e.from) && next_nodes.contains(&e.to))
                .collect();

            let parent_cx = vis.centers.first().map(|c| c.1).unwrap_or(4);
            let next_centers = &visuals[l_idx + 1].centers;

            if next_centers.len() >= 2 && span_edges.len() >= 2 {
                // Multi-branch fan-out connector (`┌────┴────┐` -> `▼         ▼`)
                let min_cx = next_centers
                    .iter()
                    .map(|c| c.1)
                    .min()
                    .unwrap_or(parent_cx)
                    .min(parent_cx);
                let max_cx = next_centers
                    .iter()
                    .map(|c| c.1)
                    .max()
                    .unwrap_or(parent_cx)
                    .max(parent_cx)
                    .min(max_width.saturating_sub(1));

                let mut bar = vec![' '; max_cx + 1];
                for (x, slot) in bar.iter_mut().enumerate().take(max_cx + 1).skip(min_cx) {
                    let is_child = next_centers.iter().any(|c| c.1 == x);
                    let is_parent = x == parent_cx;
                    *slot = if x == min_cx && x == max_cx {
                        '│'
                    } else if x == min_cx {
                        if is_parent { '├' } else { '┌' }
                    } else if x == max_cx {
                        if is_parent { '┤' } else { '┐' }
                    } else if is_child && is_parent {
                        '┼'
                    } else if is_child {
                        '┬'
                    } else if is_parent {
                        '┴'
                    } else {
                        '─'
                    };
                }
                let bar_str: String = bar.into_iter().collect();
                out.push(style_diagram_line(&truncate_to_width(&bar_str, max_width)));

                // Optional branch labels row
                if span_edges.iter().any(|e| e.label.is_some()) {
                    let mut lbl_row = vec![' '; max_width];
                    for &(_, cx) in next_centers {
                        if cx < max_width {
                            lbl_row[cx] = '│';
                        }
                    }
                    for &(child_id, cx) in next_centers {
                        if let Some(lbl) = span_edges
                            .iter()
                            .find(|e| e.to == child_id)
                            .and_then(|e| e.label.as_deref())
                        {
                            write_canvas_text(&mut lbl_row, cx + 2, max_width, lbl);
                        }
                    }
                    let lbl_s = collect_canvas_row(&lbl_row);
                    out.push(style_diagram_line(lbl_s.trim_end()));
                }

                let mut arrows = vec![' '; max_cx + 1];
                for &(_, cx) in next_centers {
                    if cx < arrows.len() {
                        arrows[cx] = '▼';
                    }
                }
                let arrows_s: String = arrows.into_iter().collect();
                out.push(style_diagram_line(&truncate_to_width(&arrows_s, max_width)));
            } else {
                let target_cx = next_centers.first().map(|c| c.1).unwrap_or(parent_cx);
                let rail_x = target_cx.min(max_width.saturating_sub(2));
                let pad = " ".repeat(rail_x);
                let edge_lbl = span_edges.first().and_then(|e| e.label.as_deref());
                if let Some(lbl) = edge_lbl {
                    let line1 = truncate_to_width(&format!("{pad}│ {lbl}"), max_width);
                    out.push(style_diagram_line(&line1));
                } else {
                    out.push(style_diagram_line(&format!("{pad}│")));
                }
                out.push(style_diagram_line(&format!("{pad}▼")));
            }
        }
    }

    // Render any back/skip edges so loops (e.g. C -->|Tekrar| A) remain explicitly visible
    for e in edges {
        let lu = layers[e.from];
        let lv = layers[e.to];
        if lv <= lu || lv > lu + 1 {
            let arrow_txt = match e.label.as_deref() {
                Some(lbl) => format!(
                    "  ↺ {} ──{lbl}──▶ {}",
                    nodes[e.from].label, nodes[e.to].label
                ),
                None => format!("  ↺ {} ──▶ {}", nodes[e.from].label, nodes[e.to].label),
            };
            out.push(style_diagram_line(&truncate_to_width(&arrow_txt, max_width)));
        }
    }

    out
}

fn assign_td_layers(node_count: usize, edges: &[MermaidEdge]) -> Vec<usize> {
    let mut layer = vec![0usize; node_count];
    if node_count <= 1 || edges.is_empty() {
        return layer;
    }

    // Bounded Bellman-Ford relaxation ignoring back-edges discovered in DFS order
    let mut back_edge = vec![false; edges.len()];
    let mut state = vec![0u8; node_count]; // 0 = unvisited, 1 = active, 2 = done

    fn dfs(u: usize, edges: &[MermaidEdge], state: &mut [u8], back_edge: &mut [bool]) {
        state[u] = 1;
        for (ei, e) in edges.iter().enumerate() {
            if e.from != u {
                continue;
            }
            if state[e.to] == 1 {
                back_edge[ei] = true;
            } else if state[e.to] == 0 {
                dfs(e.to, edges, state, back_edge);
            }
        }
        state[u] = 2;
    }

    for start in 0..node_count {
        if state[start] == 0 {
            dfs(start, edges, &mut state, &mut back_edge);
        }
    }

    for _ in 0..node_count {
        let mut changed = false;
        for (ei, e) in edges.iter().enumerate() {
            if back_edge[ei] || e.from == e.to {
                continue;
            }
            if layer[e.to] < layer[e.from] + 1 {
                layer[e.to] = layer[e.from] + 1;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    layer
}

fn render_sequence_diagram(lines: &[&str], max_width: usize) -> Option<Vec<Line<'static>>> {
    let mut participants: Vec<(String, String)> = Vec::new(); // (id, display_name)
    let mut messages: Vec<SeqMessage> = Vec::new();

    let upsert_participant =
        |participants: &mut Vec<(String, String)>, id: &str, alias: Option<&str>| -> usize {
            let clean_id = id.trim().trim_matches('"');
            if let Some(pos) = participants.iter().position(|(pid, _)| pid == clean_id) {
                if let Some(al) = alias.map(clean_mermaid_text).filter(|s| !s.is_empty()) {
                    participants[pos].1 = al;
                }
                pos
            } else {
                let idx = participants.len();
                let name = alias
                    .map(clean_mermaid_text)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| clean_id.to_string());
                participants.push((clean_id.to_string(), name));
                idx
            }
        };

    for &raw in lines {
        let s = raw.trim();
        if s.is_empty() || s.starts_with("%%") {
            continue;
        }
        let lower = s.to_ascii_lowercase();
        if lower.starts_with("participant ") || lower.starts_with("actor ") {
            let rest = s.split_once(char::is_whitespace).map(|x| x.1).unwrap_or("").trim();
            if let Some((id_part, alias_part)) = split_case_insensitive_as(rest) {
                upsert_participant(&mut participants, id_part, Some(alias_part));
            } else {
                upsert_participant(&mut participants, rest, None);
            }
            continue;
        }

        if let Some((lhs, dashed, rhs_and_msg)) = parse_seq_arrow_line(s) {
            let (rhs, msg) = match rhs_and_msg.split_once(':') {
                Some((r, m)) => (r.trim(), clean_mermaid_text(m)),
                None => (rhs_and_msg.trim(), String::new()),
            };
            let rhs_clean = rhs.trim_start_matches(['+', '-']).trim();
            let lhs_clean = lhs.trim_end_matches(['+', '-']).trim();
            if !lhs_clean.is_empty() && !rhs_clean.is_empty() {
                let u = upsert_participant(&mut participants, lhs_clean, None);
                let v = upsert_participant(&mut participants, rhs_clean, None);
                messages.push(SeqMessage {
                    from: u,
                    to: v,
                    dashed,
                    label: msg,
                });
            }
        }
    }

    if participants.is_empty() {
        return None;
    }

    let p_count = participants.len();
    let mut out = Vec::new();
    out.push(Line::from(Span::styled(
        truncate_to_width("  ◇ mermaid · sequenceDiagram", max_width),
        Style::default()
            .fg(COLOR_MERMAID_HEADER)
            .add_modifier(Modifier::BOLD),
    )));

    // Compute participant box widths so all lifelines fit cleanly inside `max_width`
    let gap = if p_count > 1 { 3usize } else { 0 };
    let min_needed = p_count * 6 + gap * p_count.saturating_sub(1);
    if min_needed > max_width {
        // Ultra-narrow terminal fallback: compact sequential list with arrows
        for m in &messages {
            let arrow = if m.dashed { "╌╌╌╌▶" } else { "────▶" };
            let row = format!(
                "│ {} {arrow} {}: {}",
                participants[m.from].1, participants[m.to].1, m.label
            );
            out.push(style_diagram_line(&truncate_to_width(&row, max_width)));
        }
        return Some(out);
    }

    let max_box_w = (max_width.saturating_sub(gap * p_count.saturating_sub(1))) / p_count;
    let mut box_widths = Vec::with_capacity(p_count);
    for (_, name) in &participants {
        let natural = (UnicodeWidthStr::width(name.as_str()) + 4).max(8);
        box_widths.push(natural.min(max_box_w).max(6));
    }

    // Header boxes + lifeline centers
    let mut top_row = String::new();
    let mut mid_row = String::new();
    let mut bot_row = String::new();
    let mut centers = Vec::with_capacity(p_count);
    let mut cur_x = 0usize;

    for (idx, (_, name)) in participants.iter().enumerate() {
        if idx > 0 {
            let sp = " ".repeat(gap);
            top_row.push_str(&sp);
            mid_row.push_str(&sp);
            bot_row.push_str(&sp);
            cur_x += gap;
        }
        let bw = box_widths[idx];
        let inner_w = bw - 4;
        let fitted = truncate_to_width(name, inner_w);
        let pad = inner_w.saturating_sub(UnicodeWidthStr::width(fitted.as_str()));

        let tee_offset = bw / 2;
        centers.push(cur_x + tee_offset);

        top_row.push_str(&format!("╭{}╮", "─".repeat(bw - 2)));
        mid_row.push_str(&format!("│ {fitted}{} │", " ".repeat(pad)));

        let left_dashes = tee_offset.saturating_sub(1);
        let right_dashes = (bw - 2).saturating_sub(left_dashes + 1);
        bot_row.push_str(&format!(
            "╰{}┬{}╯",
            "─".repeat(left_dashes),
            "─".repeat(right_dashes)
        ));

        cur_x += bw;
    }

    let canvas_w = cur_x.min(max_width);
    out.push(style_diagram_line(&truncate_to_width(&top_row, max_width)));
    out.push(style_diagram_line(&truncate_to_width(&mid_row, max_width)));
    out.push(style_diagram_line(&truncate_to_width(&bot_row, max_width)));

    let make_lifeline_canvas = |w: usize| -> Vec<char> {
        let mut row = vec![' '; w];
        for &cx in &centers {
            if cx < w {
                row[cx] = '│';
            }
        }
        row
    };

    for msg in &messages {
        let u_cx = centers[msg.from];
        let v_cx = centers[msg.to];

        if msg.from == msg.to {
            // Self-call loop on lifeline `u_cx`
            let mut r1 = make_lifeline_canvas(max_width);
            if u_cx + 3 < max_width {
                r1[u_cx] = '├';
                r1[u_cx + 1] = '─';
                r1[u_cx + 2] = '─';
                r1[u_cx + 3] = '┐';
                write_canvas_text(&mut r1, u_cx + 5, max_width, &msg.label);
            }
            let mut r2 = make_lifeline_canvas(max_width);
            if u_cx + 3 < max_width {
                r2[u_cx + 1] = '◀';
                r2[u_cx + 2] = '─';
                r2[u_cx + 3] = '┘';
            }
            let s1 = collect_canvas_row(&r1);
            let s2 = collect_canvas_row(&r2);
            out.push(style_diagram_line(s1.trim_end()));
            out.push(style_diagram_line(s2.trim_end()));
            continue;
        }

        let left_cx = u_cx.min(v_cx);
        let right_cx = u_cx.max(v_cx);

        // Label row above the horizontal message arrow
        if !msg.label.is_empty() {
            let mut lrow = make_lifeline_canvas(canvas_w.max(right_cx + 1));
            let span_avail = right_cx.saturating_sub(left_cx + 2).max(1);
            let fitted_lbl = truncate_to_width(&msg.label, span_avail);
            write_canvas_text(&mut lrow, left_cx + 2, right_cx, &fitted_lbl);
            let ls = collect_canvas_row(&lrow);
            out.push(style_diagram_line(&truncate_to_width(ls.trim_end(), max_width)));
        }

        // Horizontal shaft row (`├──────▶│` / `├╌╌╌╌╌╌▶│` / `│◀──────┤` / `│◀╌╌╌╌╌╌┤`)
        let mut arow = make_lifeline_canvas(canvas_w.max(right_cx + 1));
        let shaft = if msg.dashed { '╌' } else { '─' };
        if u_cx < v_cx {
            arow[u_cx] = '├';
            for cell in arow.iter_mut().take(v_cx.saturating_sub(1)).skip(u_cx + 1) {
                *cell = shaft;
            }
            if v_cx > u_cx {
                arow[v_cx - 1] = '▶';
            }
        } else {
            arow[u_cx] = '┤';
            for cell in arow.iter_mut().take(u_cx).skip(v_cx + 2) {
                *cell = shaft;
            }
            if v_cx + 1 < u_cx {
                arow[v_cx + 1] = '◀';
            }
        }
        let as_str: String = arow.into_iter().collect();
        out.push(style_diagram_line(&truncate_to_width(as_str.trim_end(), max_width)));
    }

    // Lifeline footers (`┴`)
    let mut foot = vec![' '; canvas_w];
    for &cx in &centers {
        if cx < foot.len() {
            foot[cx] = '┴';
        }
    }
    let foot_s: String = foot.into_iter().collect();
    out.push(style_diagram_line(&truncate_to_width(foot_s.trim_end(), max_width)));

    Some(out)
}

fn write_canvas_text(row: &mut [char], start_col: usize, limit_col: usize, text: &str) {
    let bound = limit_col.min(row.len());
    let mut col = start_col;
    for ch in text.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if cw == 0 {
            continue;
        }
        if col + cw > bound {
            break;
        }
        if cw == 1 {
            if row[col] == ' ' {
                row[col] = ch;
            }
            col += 1;
        } else if cw == 2 {
            if row[col] == ' ' && row[col + 1] == ' ' {
                row[col] = ch;
                row[col + 1] = '\0';
            }
            col += 2;
        }
    }
}

fn collect_canvas_row(row: &[char]) -> String {
    row.iter().copied().filter(|&c| c != '\0').collect()
}

fn split_case_insensitive_as(s: &str) -> Option<(&str, &str)> {
    let lower = s.to_ascii_lowercase();
    let idx = lower.find(" as ")?;
    Some((s[..idx].trim(), s[idx + 4..].trim()))
}

fn parse_seq_arrow_line(line: &str) -> Option<(&str, bool, &str)> {
    // Longest arrow tokens first so `-->>` matches before `->`
    const SEQ_ARROWS: &[(&str, bool)] = &[
        ("-->>", true),
        ("-->", true),
        ("--x", true),
        ("--)", true),
        ("->>", false),
        ("->", false),
        ("-x", false),
        ("-)", false),
    ];
    for &(tok, dashed) in SEQ_ARROWS {
        if let Some((l, r)) = line.split_once(tok) {
            return Some((l.trim(), dashed, r.trim()));
        }
    }
    None
}

fn render_mermaid_fallback(kind: &str, source: &str, max_width: usize) -> Vec<Line<'static>> {
    let panel_w = max_width.max(16);
    let inner_w = panel_w.saturating_sub(4).max(8);
    let border_style = Style::default()
        .fg(COLOR_MERMAID_BOX)
        .bg(COLOR_CODE_PANEL_BG);
    let title_style = Style::default()
        .fg(COLOR_MERMAID_HEADER)
        .bg(COLOR_CODE_PANEL_BG)
        .add_modifier(Modifier::BOLD);
    let body_style = Style::default().fg(COLOR_TEXT).bg(COLOR_CODE_PANEL_BG);

    let badge = truncate_to_width(&format!(" ◇ {kind} "), panel_w.saturating_sub(4));
    let badge_w = UnicodeWidthStr::width(badge.as_str());
    let dashes = panel_w.saturating_sub(3 + badge_w);

    let mut out = Vec::new();
    out.push(Line::from(vec![
        Span::styled("╭─", border_style),
        Span::styled(badge, title_style),
        Span::styled(format!("{}╮", "─".repeat(dashes)), border_style),
    ]));

    let content_lines: Vec<&str> = source
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .collect();
    let iter_lines = if content_lines.is_empty() {
        vec!["(boş diyagram)"]
    } else {
        content_lines
    };

    for raw in iter_lines {
        for seg in split_str_by_width(raw, inner_w) {
            let sw = UnicodeWidthStr::width(seg.as_str());
            let pad = inner_w.saturating_sub(sw);
            out.push(Line::from(vec![
                Span::styled("│ ", border_style),
                Span::styled(seg, body_style),
                Span::styled(format!("{} │", " ".repeat(pad)), border_style),
            ]));
        }
    }

    out.push(Line::from(Span::styled(
        format!("╰{}╯", "─".repeat(panel_w.saturating_sub(2))),
        border_style,
    )));
    out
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

    #[test]
    fn renders_mermaid_flowchart_lr_with_wrapping() {
        let md = "\
```mermaid
flowchart LR
    A[\"Kullanıcı Girişi\"] -->|Doğrula| B[\"Seatbelt Denetimi\"] --> C[\"Çoklu Ajan Çekirdeği\"] --> D[\"Tamamlandı\"]
```";
        let max_w = 52;
        let lines = render_markdown_lines(md, max_w);
        let text: Vec<String> = lines.iter().map(plain_text).collect();

        assert!(text.iter().any(|l| l.contains("flowchart LR")));
        assert!(text.iter().any(|l| l.contains("Kullanıcı Girişi")));
        assert!(text.iter().any(|l| l.contains("──Doğrula──▶") || l.contains("──▶")));
        assert!(text.iter().any(|l| l.contains('╭') && l.contains('╮')));
        assert!(text.iter().any(|l| l.contains('╰') && l.contains('╯')));
        for l in &text {
            assert!(
                UnicodeWidthStr::width(l.as_str()) <= max_w,
                "LR mermaid line overflowed {max_w}: {l:?}"
            );
        }
    }

    #[test]
    fn renders_mermaid_flowchart_td_with_fanout() {
        let md = "\
```mermaid
flowchart TD
    A[\"İstek Geldi\"] --> B{\"Güvenli mi?\"}
    B -->|Evet| C[\"Çalıştır\"]
    B -->|Hayır| D[\"Onay İste\"]
```";
        let lines = render_markdown_lines(md, 76);
        let text: Vec<String> = lines.iter().map(plain_text).collect();

        assert!(text.iter().any(|l| l.contains("flowchart TD")));
        assert!(text.iter().any(|l| l.contains("İstek Geldi")));
        assert!(text.iter().any(|l| l.contains("Güvenli mi?")));
        assert!(text.iter().any(|l| l.contains("Çalıştır") && l.contains("Onay İste")));
        assert!(text.iter().any(|l| l.contains('┌') && l.contains('┐')));
        assert!(text.iter().any(|l| l.contains('▼')));
    }

    #[test]
    fn renders_mermaid_sequence_diagram_and_fallback() {
        let seq = "\
sequenceDiagram
    participant U as Kullanıcı
    participant K as 🐺 Korkut
    U->>K: Görev gönder (ğüşiöçİ)
    U-->>K: Önbellek sinyali
    K-->>U: Sonuç hazır";
        let lines = render_mermaid_lines(seq, 72);
        let text: Vec<String> = lines.iter().map(plain_text).collect();

        assert!(text.iter().any(|l| l.contains("sequenceDiagram")));
        assert!(text.iter().any(|l| l.contains("Kullanıcı") && l.contains("Korkut")));
        assert!(text.iter().any(|l| l.contains("────▶")));
        assert!(text.iter().any(|l| l.contains("╌╌╌╌▶")));
        assert!(text.iter().any(|l| l.contains('╌') && l.contains('◀')));
        for l in &text {
            assert!(UnicodeWidthStr::width(l.as_str()) <= 72);
        }

        // Exotic diagram fallback never panics or drops content
        let pie = "pie title Görev Dağılımı\n    \"Kodlama\" : 70\n    \"Denetim\" : 30";
        let fb = render_mermaid_lines(pie, 60);
        let fb_text: Vec<String> = fb.iter().map(plain_text).collect();
        assert!(fb_text.iter().any(|l| l.contains("Kodlama")));
    }

    #[test]
    fn renders_inline_and_display_latex_preserving_escaped_dollars_and_currency() {
        let md = "\
Euler özdeşliği $e^{i\\pi} + 1 = 0$ ve maliyet \\$100 veya $100 and $200 ve kod içi `$\\alpha$`:

$$
\\begin{pmatrix}
1 & \\alpha \\\\
0 & 1
\\end{pmatrix}
$$";
        let lines = render_markdown_lines(md, 80);
        let full = lines.iter().map(plain_text).collect::<Vec<_>>().join("\n");

        assert!(full.contains("e^(iπ) + 1 = 0"), "missing inline euler: {full}");
        assert!(full.contains("$100"), "escaped \\$100 must render as $100: {full}");
        assert!(!full.contains("\\$100"), "backslash must be unescaped: {full}");
        assert!(full.contains("$100 and $200"), "currency must stay intact: {full}");
        assert!(full.contains("`$\\alpha$`"), "inline code math must stay literal: {full}");
        assert!(full.contains("math · LaTeX"), "display math header missing: {full}");
        assert!(full.contains('⎛') && full.contains('⎠'), "pmatrix brackets missing: {full}");
    }

    #[test]
    fn renders_collapsible_diff_lines_collapsed_and_expanded() {
        let diff = "\
--- a/src/spatial.rs
+++ b/src/spatial.rs
@@ -1,4 +1,5 @@
 pub struct SpatialCanvas;
-let eski = 1;
+let yeni = 2;
+let ekstra = 3;";

        let collapsed = render_collapsible_diff_lines(diff, 72, true, 3);
        let c_text: Vec<String> = collapsed.iter().map(plain_text).collect();
        assert_eq!(c_text.first().unwrap(), "╭─ diff · (+2 -1)");
        assert!(c_text
            .iter()
            .any(|l| l.contains("4 satır gizlendi (Option+E ile genişlet)")));
        assert_eq!(c_text.last().unwrap(), "╰─ (+2 -1 toplam)");

        let expanded = render_collapsible_diff_lines(diff, 72, false, 3);
        let e_text: Vec<String> = expanded.iter().map(plain_text).collect();
        assert!(!e_text.iter().any(|l| l.contains("satır gizlendi")));
        assert!(e_text.iter().any(|l| l.contains("+let ekstra = 3;")));
    }
}
