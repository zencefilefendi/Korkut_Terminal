use crate::app::{AppState, InspectorTab, TimelineEntry, mask_sensitive_command};
use crate::markdown::{render_diff_lines, render_markdown_lines};
use crate::types::{AgentRole, OperatingMode, ProviderKind, SandboxPolicy, SwarmWorkerState};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

const BG_CANVAS: Color = Color::Rgb(11, 15, 23);
const BG_PANEL: Color = Color::Rgb(15, 20, 31);
const BG_HEADER: Color = Color::Rgb(17, 24, 39);
const BG_MODAL: Color = Color::Rgb(20, 18, 29);
const BG_POPUP: Color = Color::Rgb(18, 25, 38);

const FG_PRIMARY: Color = Color::Rgb(226, 232, 240);
const FG_MUTED: Color = Color::Rgb(136, 150, 173);
const FG_DIM: Color = Color::Rgb(92, 107, 130);
const BORDER_SUBTLE: Color = Color::Rgb(49, 65, 92);

const ACCENT_EMERALD: Color = Color::Rgb(52, 211, 153);
const ACCENT_CYAN: Color = Color::Rgb(56, 189, 248);
const ACCENT_GOLD: Color = Color::Rgb(251, 191, 36);
const ACCENT_CORAL: Color = Color::Rgb(251, 113, 133);
const ACCENT_VIOLET: Color = Color::Rgb(167, 139, 250);

/// Backwards-compatible placeholder entrypoint.
pub fn draw_placeholder(_frame: &mut Frame) {}

/// Renders the complete Korkut Cyber-Anatolian Hybrid Shell + AI Agent + Swarm TUI.
pub fn draw(frame: &mut Frame, app: &mut AppState) {
    let area = frame.area();
    if area.width < 10 || area.height < 5 {
        return;
    }

    frame.render_widget(
        Block::default().style(Style::default().bg(BG_CANVAS).fg(FG_PRIMARY)),
        area,
    );

    let header_h = if area.height >= 16 { 2 } else { 1 };
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(header_h),
            Constraint::Min(3),
            Constraint::Length(3),
            Constraint::Length(1),
        ])
        .split(area);

    draw_header_bar(frame, app, vertical[0]);

    let show_sidebar = app.show_inspector && vertical[1].width >= 92;
    if show_sidebar {
        let main_split = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(70), Constraint::Percentage(30)])
            .split(vertical[1]);
        draw_timeline_pane(frame, app, main_split[0]);
        draw_inspector_pane(frame, app, main_split[1]);
    } else {
        draw_timeline_pane(frame, app, vertical[1]);
    }

    draw_input_box(frame, app, vertical[2]);
    draw_footer_strip(frame, app, vertical[3]);

    // Floating slash-command autocomplete menu directly above input composer
    if app.approval_queue.is_empty() {
        draw_slash_popup(frame, app, vertical[2], area);
    }

    // High-contrast centered Human Security Approval Modal overlay
    if !app.approval_queue.is_empty() {
        draw_approval_modal(frame, app, area);
    }
}

fn mode_accent(mode: OperatingMode) -> Color {
    match mode {
        OperatingMode::Terminal => ACCENT_EMERALD,
        OperatingMode::Agent => ACCENT_CYAN,
        OperatingMode::Swarm => ACCENT_GOLD,
    }
}

fn mode_short_badge(mode: OperatingMode) -> &'static str {
    match mode {
        OperatingMode::Terminal => "[TERMİNAL $]",
        OperatingMode::Agent => "[AJAN ⚡]",
        OperatingMode::Swarm => "[SWARM 🐝]",
    }
}

fn draw_header_bar(frame: &mut Frame, app: &AppState, area: Rect) {
    let accent = mode_accent(app.mode);
    let sandbox_color = match app.config.sandbox_policy {
        SandboxPolicy::StrictSeatbelt => ACCENT_EMERALD,
        SandboxPolicy::WorkspaceNetwork => ACCENT_CYAN,
        SandboxPolicy::TrustedHost => ACCENT_CORAL,
    };

    let active_model = app
        .last_model_used
        .as_deref()
        .unwrap_or(&app.config.frontier_model);
    let router_tag = if app.config.smart_routing {
        " ⚡oto"
    } else {
        ""
    };

    let mut row1 = vec![
        Span::styled(
            " 🐺 KORKUT ",
            Style::default()
                .fg(Color::Rgb(15, 20, 31))
                .bg(ACCENT_GOLD)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            format!(" {} ", mode_short_badge(app.mode)),
            Style::default()
                .fg(Color::Rgb(11, 15, 23))
                .bg(accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" │ ", Style::default().fg(BORDER_SUBTLE)),
        Span::styled(
            app.shortened_cwd(),
            Style::default()
                .fg(FG_PRIMARY)
                .add_modifier(Modifier::BOLD),
        ),
    ];

    if let Some(git) = &app.git_badge {
        row1.push(Span::raw(" "));
        row1.push(Span::styled(
            git.clone(),
            Style::default()
                .fg(ACCENT_VIOLET)
                .add_modifier(Modifier::BOLD),
        ));
    }

    row1.extend([
        Span::styled(" │ ", Style::default().fg(BORDER_SUBTLE)),
        Span::styled("Rol: ", Style::default().fg(FG_MUTED)),
        Span::styled(
            app.active_role.title_tr(),
            Style::default()
                .fg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        ),
    ]);

    if area.height == 1 {
        row1.extend([
            Span::styled(" │ ", Style::default().fg(BORDER_SUBTLE)),
            Span::styled(
                format!("{}/{active_model}", app.config.active_provider.as_str()),
                Style::default().fg(FG_MUTED),
            ),
            Span::styled(" │ ", Style::default().fg(BORDER_SUBTLE)),
            Span::styled(
                app.config.sandbox_policy.badge_tr(),
                Style::default()
                    .fg(sandbox_color)
                    .add_modifier(Modifier::BOLD),
            ),
        ]);
        let bar = Paragraph::new(Line::from(row1)).style(Style::default().bg(BG_HEADER));
        frame.render_widget(bar, area);
        return;
    }

    let row2 = vec![
        Span::styled(" Model: ", Style::default().fg(FG_MUTED)),
        Span::styled(
            format!(
                "{}/{}{}",
                app.config.active_provider.as_str(),
                active_model,
                router_tag
            ),
            Style::default().fg(FG_PRIMARY),
        ),
        Span::styled(" │ ", Style::default().fg(BORDER_SUBTLE)),
        Span::styled(
            format!(
                "${:.4} ({}↓/{}↑ tok)",
                app.total_usage.estimated_cost_usd,
                app.total_usage.input_tokens,
                app.total_usage.output_tokens
            ),
            Style::default().fg(ACCENT_GOLD),
        ),
        Span::styled(" │ ", Style::default().fg(BORDER_SUBTLE)),
        Span::styled(
            app.config.sandbox_policy.badge_tr(),
            Style::default()
                .fg(sandbox_color)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" │ ", Style::default().fg(BORDER_SUBTLE)),
        Span::styled(
            "Tab:Mod  Ctrl+B:Panel  F2:Sekme  Ctrl+A:Rol  Ctrl+F:Doktor",
            Style::default().fg(FG_DIM),
        ),
    ];

    let header = Paragraph::new(vec![Line::from(row1), Line::from(row2)])
        .style(Style::default().bg(BG_HEADER));
    frame.render_widget(header, area);
}

fn draw_timeline_pane(frame: &mut Frame, app: &mut AppState, area: Rect) {
    let accent = mode_accent(app.mode);
    let mut title_spans = vec![
        Span::styled(
            " ◈ ZAMAN TÜNELİ & ETKİLEŞİMLİ KABUK ",
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ),
    ];

    if app.scroll_from_bottom > 0 {
        title_spans.push(Span::styled(
            format!(" [↑ +{} satır — Sona dön: End] ", app.scroll_from_bottom),
            Style::default()
                .fg(Color::Rgb(11, 15, 23))
                .bg(ACCENT_GOLD)
                .add_modifier(Modifier::BOLD),
        ));
    }

    let block = Block::default()
        .title(Line::from(title_spans))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BORDER_SUBTLE))
        .style(Style::default().bg(BG_CANVAS));

    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width < 8 || inner.height < 2 {
        return;
    }

    let content_width = inner.width.saturating_sub(2) as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();

    for entry in &app.timeline {
        render_timeline_entry(entry, content_width, &mut lines);
    }

    // Live reasoning + streaming markdown card while an AI turn is in flight
    if app.agent_busy
        || !app.live_stream_text.is_empty()
        || !app.live_reasoning_text.is_empty()
        || !app.stream_buffer.is_empty()
    {
        lines.push(Line::from(vec![
            Span::styled(
                format!("⚡ {} ", app.active_role.title_tr()),
                Style::default()
                    .fg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "(canlı akış…)",
                Style::default()
                    .fg(FG_MUTED)
                    .add_modifier(Modifier::ITALIC),
            ),
        ]));

        if !app.live_reasoning_text.trim().is_empty() {
            let reason_tail: Vec<&str> = app.live_reasoning_text.lines().rev().take(3).collect();
            for rline in reason_tail.into_iter().rev() {
                let clipped = clip_width(rline.trim(), content_width.saturating_sub(6));
                lines.push(Line::from(vec![
                    Span::styled("  💭 ", Style::default().fg(ACCENT_VIOLET)),
                    Span::styled(
                        clipped,
                        Style::default()
                            .fg(FG_MUTED)
                            .add_modifier(Modifier::ITALIC),
                    ),
                ]));
            }
        }

        if !app.live_stream_text.is_empty() {
            let mut md_lines = render_markdown_lines(&app.live_stream_text, content_width);
            if let Some(last) = md_lines.last_mut() {
                last.spans.push(Span::styled(
                    "▍",
                    Style::default()
                        .fg(ACCENT_CYAN)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            lines.extend(md_lines);
        } else {
            lines.push(Line::from(vec![Span::styled(
                "  ▍",
                Style::default().fg(ACCENT_CYAN),
            )]));
        }
        lines.push(Line::raw(""));
    }

    let total_lines = lines.len();
    let viewport_h = inner.height as usize;
    let max_scroll = total_lines.saturating_sub(viewport_h).min(u16::MAX as usize) as u16;

    app.last_viewport_height = inner.height;
    app.last_timeline_max_scroll = max_scroll;
    app.scroll_from_bottom = app.scroll_from_bottom.min(max_scroll);

    let top_offset = max_scroll.saturating_sub(app.scroll_from_bottom) as usize;
    let visible_slice: Vec<Line<'static>> = lines
        .into_iter()
        .skip(top_offset)
        .take(viewport_h)
        .collect();

    let paragraph = Paragraph::new(visible_slice).style(Style::default().bg(BG_CANVAS));
    frame.render_widget(paragraph, inner);
}

fn render_timeline_entry(
    entry: &TimelineEntry,
    width: usize,
    out: &mut Vec<Line<'static>>,
) {
    match entry {
        TimelineEntry::WelcomeBanner => {
            let rule_w = width.saturating_sub(4).min(68).max(20);
            out.push(Line::from(vec![Span::styled(
                format!("╭{}╮", "─".repeat(rule_w)),
                Style::default().fg(ACCENT_GOLD),
            )]));
            out.push(Line::from(vec![
                Span::styled("│ ", Style::default().fg(ACCENT_GOLD)),
                Span::styled(
                    "🐺 KORKUT TERMİNAL",
                    Style::default()
                        .fg(ACCENT_GOLD)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    " — Çekirdek Korumalı Günlük Kabuk & Çoklu Ajan Üssü",
                    Style::default().fg(FG_PRIMARY),
                ),
            ]));
            out.push(Line::from(vec![Span::styled(
                format!("╰{}╯", "─".repeat(rule_w)),
                Style::default().fg(ACCENT_GOLD),
            )]));
            let shortcuts = [
                ("Tab / Ctrl+T", "Mod değiştir: [TERMİNAL $] ⇄ [AJAN ⚡] ⇄ [SWARM 🐝]"),
                ("Doğrudan Kabuk", "`cd`, `git`, `cargo`, `vim`, `ssh`, `htop` anında çalışır (`!komut` her modda)"),
                ("Ctrl+F (/fix)", "Son hatalı kabuk komutunu AI Doktor ile anında teşhis et ve çöz"),
                ("Ctrl+B / F2", "Sağ Denetçi Panelini aç-kapat / Ajan·Harita·Hafıza·Sistem sekmeleri"),
                ("/key · /reload", "API anahtarını kaydet (`0600`), `/self-build` + sıfır kesintili `execvp` yenile"),
            ];
            for (k, desc) in shortcuts {
                out.push(Line::from(vec![
                    Span::styled("  • ", Style::default().fg(ACCENT_CYAN)),
                    Span::styled(
                        format!("{k:<15}"),
                        Style::default()
                            .fg(ACCENT_EMERALD)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!(" {}", clip_width(desc, width.saturating_sub(20))), Style::default().fg(FG_MUTED)),
                ]));
            }
            out.push(Line::raw(""));
        }
        TimelineEntry::ShellBlock {
            command,
            cwd_display,
            lines: cmd_lines,
            running,
            exit_code,
            duration_ms,
            sandboxed,
        } => {
            let masked_cmd = mask_sensitive_command(command);
            let mut header = vec![
                Span::styled(
                    " $ ",
                    Style::default()
                        .fg(Color::Rgb(11, 15, 23))
                        .bg(ACCENT_EMERALD)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(" "),
                Span::styled(
                    masked_cmd,
                    Style::default()
                        .fg(FG_PRIMARY)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("  ({cwd_display})"), Style::default().fg(FG_DIM)),
            ];
            if *sandboxed {
                header.push(Span::styled(
                    " [🛡 Seatbelt]",
                    Style::default().fg(ACCENT_CYAN),
                ));
            }
            out.push(Line::from(header));

            for (is_err, line_text) in cmd_lines {
                let st = if *is_err {
                    Style::default().fg(ACCENT_CORAL)
                } else {
                    Style::default().fg(Color::Rgb(203, 213, 225))
                };
                for seg in wrap_plain_line(line_text, width.saturating_sub(3).max(12)) {
                    out.push(Line::from(vec![
                        Span::styled("  │ ", Style::default().fg(BORDER_SUBTLE)),
                        Span::styled(seg, st),
                    ]));
                }
            }

            if *running {
                out.push(Line::from(vec![Span::styled(
                    "  ╰─ ⠋ çalışıyor…",
                    Style::default().fg(ACCENT_CYAN),
                )]));
            } else if let Some(code) = exit_code {
                let dur_str = duration_ms
                    .map(|ms| format!(" ({ms}ms)"))
                    .unwrap_or_default();
                if *code == 0 {
                    out.push(Line::from(vec![
                        Span::styled("  ╰─ ", Style::default().fg(BORDER_SUBTLE)),
                        Span::styled(
                            "✓ 0",
                            Style::default()
                                .fg(ACCENT_EMERALD)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(dur_str, Style::default().fg(FG_DIM)),
                    ]));
                } else {
                    out.push(Line::from(vec![
                        Span::styled("  ╰─ ", Style::default().fg(BORDER_SUBTLE)),
                        Span::styled(
                            format!("✗ {code}"),
                            Style::default()
                                .fg(ACCENT_CORAL)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(dur_str, Style::default().fg(FG_DIM)),
                        Span::raw("  "),
                        Span::styled(
                            " Ctrl+F: Hatayı AI ile Çöz ",
                            Style::default()
                                .fg(Color::Rgb(15, 20, 31))
                                .bg(ACCENT_GOLD)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ]));
                }
            }
            out.push(Line::raw(""));
        }
        TimelineEntry::UserPrompt { mode, role, text } => {
            let (badge, color) = if *mode == OperatingMode::Swarm {
                (" 🐝 SWARM HEDEFİ ".to_string(), ACCENT_GOLD)
            } else {
                (format!(" ⚡ SEN → {} ", role.title_tr()), ACCENT_CYAN)
            };
            out.push(Line::from(vec![Span::styled(
                badge,
                Style::default()
                    .fg(Color::Rgb(11, 15, 23))
                    .bg(color)
                    .add_modifier(Modifier::BOLD),
            )]));
            let masked = mask_sensitive_command(text);
            for l in masked.lines() {
                for seg in wrap_plain_line(l, width.saturating_sub(2).max(12)) {
                    out.push(Line::from(vec![
                        Span::styled("  ", Style::default()),
                        Span::styled(
                            seg,
                            Style::default()
                                .fg(FG_PRIMARY)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ]));
                }
            }
            out.push(Line::raw(""));
        }
        TimelineEntry::AssistantTurn {
            role,
            model,
            markdown,
            ..
        } => {
            out.push(Line::from(vec![
                Span::styled(
                    format!("◈ {} ", role.title_tr()),
                    Style::default()
                        .fg(ACCENT_CYAN)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("· {model}"), Style::default().fg(FG_DIM)),
            ]));
            out.extend(render_markdown_lines(markdown, width));
            out.push(Line::raw(""));
        }
        TimelineEntry::ToolCard {
            agent,
            tool_name,
            summary,
            running,
            is_error,
            output_preview,
            diff_preview,
        } => {
            let status_span = if *running {
                Span::styled(" ⠋ Çalışıyor ", Style::default().fg(ACCENT_GOLD))
            } else if *is_error {
                Span::styled(
                    " ✗ Hata ",
                    Style::default()
                        .fg(ACCENT_CORAL)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                Span::styled(
                    " ✓ Tamam ",
                    Style::default()
                        .fg(ACCENT_EMERALD)
                        .add_modifier(Modifier::BOLD),
                )
            };

            out.push(Line::from(vec![
                Span::styled("  ╭─ ⚙ ", Style::default().fg(BORDER_SUBTLE)),
                Span::styled(
                    format!("[{}] ", agent.title_tr()),
                    Style::default().fg(ACCENT_VIOLET),
                ),
                Span::styled(
                    tool_name.clone(),
                    Style::default()
                        .fg(ACCENT_GOLD)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" — {}", clip_width(summary, width.saturating_sub(36))),
                    Style::default().fg(FG_MUTED),
                ),
                status_span,
            ]));

            if !output_preview.trim().is_empty() {
                for l in output_preview.lines().take(5) {
                    out.push(Line::from(vec![
                        Span::styled("  │ ", Style::default().fg(BORDER_SUBTLE)),
                        Span::styled(
                            clip_width(l, width.saturating_sub(5)),
                            Style::default().fg(FG_MUTED),
                        ),
                    ]));
                }
            }

            if let Some(diff) = diff_preview.as_deref().filter(|d| !d.trim().is_empty()) {
                let diff_lines = render_diff_lines(diff);
                let total_d = diff_lines.len();
                for mut dl in diff_lines.into_iter().take(32) {
                    dl.spans.insert(
                        0,
                        Span::styled("  │ ", Style::default().fg(BORDER_SUBTLE)),
                    );
                    out.push(dl);
                }
                if total_d > 32 {
                    out.push(Line::from(vec![
                        Span::styled("  │ ", Style::default().fg(BORDER_SUBTLE)),
                        Span::styled(
                            format!("… (+{} diff satırı)", total_d - 32),
                            Style::default().fg(FG_DIM),
                        ),
                    ]));
                }
            }

            out.push(Line::from(vec![Span::styled(
                "  ╰────────────────────────────",
                Style::default().fg(BORDER_SUBTLE),
            )]));
            out.push(Line::raw(""));
        }
        TimelineEntry::SwarmReport { summary, outcomes } => {
            out.push(Line::from(vec![Span::styled(
                " 🐝 SWARM PARALEL KOORDİNASYON RAPORU ",
                Style::default()
                    .fg(Color::Rgb(11, 15, 23))
                    .bg(ACCENT_GOLD)
                    .add_modifier(Modifier::BOLD),
            )]));
            if !summary.trim().is_empty() {
                out.extend(render_markdown_lines(summary, width));
            }
            for item in outcomes {
                let badge = if item.succeeded {
                    Span::styled(
                        "✓ Başarılı",
                        Style::default()
                            .fg(ACCENT_EMERALD)
                            .add_modifier(Modifier::BOLD),
                    )
                } else {
                    Span::styled(
                        "✗ Başarısız",
                        Style::default()
                            .fg(ACCENT_CORAL)
                            .add_modifier(Modifier::BOLD),
                    )
                };
                let merge_note = if item.merged { " [Birleştirildi]" } else { "" };
                out.push(Line::from(vec![
                    Span::styled("  • ", Style::default().fg(ACCENT_GOLD)),
                    badge,
                    Span::styled(
                        format!(" [{}] {}{merge_note}", item.role.title_tr(), item.title),
                        Style::default()
                            .fg(FG_PRIMARY)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]));
                if !item.summary.trim().is_empty() {
                    for seg in wrap_plain_line(&item.summary, width.saturating_sub(4).max(12)) {
                        out.push(Line::from(vec![
                            Span::raw("    "),
                            Span::styled(seg, Style::default().fg(FG_MUTED)),
                        ]));
                    }
                }
                if let Some(diff) = item.diff.as_deref().filter(|d| !d.trim().is_empty()) {
                    for mut dl in render_diff_lines(diff).into_iter().take(16) {
                        dl.spans.insert(0, Span::raw("    "));
                        out.push(dl);
                    }
                }
            }
            out.push(Line::raw(""));
        }
        TimelineEntry::SelfBuildCard {
            lines: build_lines,
            ready_binary,
            failed,
        } => {
            out.push(Line::from(vec![Span::styled(
                " 🔨 KENDİ KENDİNİ DERLEME & ATOMİK KURULUM (`/self-build`) ",
                Style::default()
                    .fg(Color::Rgb(11, 15, 23))
                    .bg(ACCENT_GOLD)
                    .add_modifier(Modifier::BOLD),
            )]));
            let start = build_lines.len().saturating_sub(18);
            for l in &build_lines[start..] {
                out.push(Line::from(vec![
                    Span::styled("  │ ", Style::default().fg(BORDER_SUBTLE)),
                    Span::styled(
                        clip_width(l, width.saturating_sub(5)),
                        Style::default().fg(FG_MUTED),
                    ),
                ]));
            }
            if let Some(bin) = ready_binary {
                out.push(Line::from(vec![
                    Span::styled("  ╰─ ", Style::default().fg(BORDER_SUBTLE)),
                    Span::styled(
                        format!(
                            "✅ Kuruldu: {} — Sıfır kesintiyle geçmek için `/reload` yazın!",
                            bin.display()
                        ),
                        Style::default()
                            .fg(ACCENT_EMERALD)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]));
            } else if *failed {
                out.push(Line::from(vec![
                    Span::styled("  ╰─ ", Style::default().fg(BORDER_SUBTLE)),
                    Span::styled(
                        "✗ Derleme veya test aşaması başarısız oldu.",
                        Style::default()
                            .fg(ACCENT_CORAL)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]));
            }
            out.push(Line::raw(""));
        }
        TimelineEntry::DiffCard { title, diff } => {
            out.push(Line::from(vec![
                Span::styled(
                    " ± DIFF ",
                    Style::default()
                        .fg(Color::Rgb(11, 15, 23))
                        .bg(ACCENT_CYAN)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!(" {title}"), Style::default().fg(FG_PRIMARY)),
            ]));
            out.extend(render_diff_lines(diff));
            out.push(Line::raw(""));
        }
        TimelineEntry::Notice { is_error, text } => {
            let (icon, color) = if *is_error {
                ("⚠ ", ACCENT_CORAL)
            } else {
                ("ℹ ", ACCENT_CYAN)
            };
            for (idx, raw_line) in text.lines().enumerate() {
                let prefix = if idx == 0 { icon } else { "  " };
                for (w_idx, seg) in
                    wrap_plain_line(raw_line, width.saturating_sub(3).max(12)).into_iter().enumerate()
                {
                    let p = if idx == 0 && w_idx == 0 { prefix } else { "  " };
                    out.push(Line::from(vec![
                        Span::styled(
                            p.to_string(),
                            Style::default().fg(color).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            seg,
                            Style::default().fg(if *is_error { ACCENT_CORAL } else { FG_PRIMARY }),
                        ),
                    ]));
                }
            }
            out.push(Line::raw(""));
        }
    }
}

fn draw_inspector_pane(frame: &mut Frame, app: &AppState, area: Rect) {
    let mut tab_spans = Vec::new();
    for tab in InspectorTab::all() {
        let active = *tab == app.inspector_tab;
        if active {
            tab_spans.push(Span::styled(
                format!(" {} ", tab.short_label()),
                Style::default()
                    .fg(Color::Rgb(11, 15, 23))
                    .bg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            tab_spans.push(Span::styled(
                format!(" {} ", tab.short_label()),
                Style::default().fg(FG_MUTED),
            ));
        }
    }

    let block = Block::default()
        .title(Line::from(tab_spans))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BORDER_SUBTLE))
        .style(Style::default().bg(BG_PANEL));

    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width < 6 || inner.height < 2 {
        return;
    }

    let w = inner.width.saturating_sub(1) as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();

    lines.push(Line::from(vec![
        Span::styled(
            app.inspector_tab.title_tr(),
            Style::default()
                .fg(ACCENT_GOLD)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" (F2)", Style::default().fg(FG_DIM)),
    ]));
    lines.push(Line::from(Span::styled(
        "─".repeat(w.min(48)),
        Style::default().fg(BORDER_SUBTLE),
    )));

    match app.inspector_tab {
        InspectorTab::AgentsSwarm => {
            lines.push(Line::from(Span::styled(
                "Uzman Roller (Ctrl+A / /role):",
                Style::default().fg(FG_MUTED),
            )));
            for role in AgentRole::all() {
                let is_cur = *role == app.active_role;
                let marker = if is_cur { "▸ " } else { "  " };
                let style = if is_cur {
                    Style::default()
                        .fg(ACCENT_CYAN)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(FG_PRIMARY)
                };
                lines.push(Line::from(vec![
                    Span::styled(marker, style),
                    Span::styled(role.title_tr(), style),
                    Span::styled(
                        format!(" ({})", role.slug()),
                        Style::default().fg(FG_DIM),
                    ),
                ]));
            }

            lines.push(Line::raw(""));
            lines.push(Line::from(Span::styled(
                "Swarm İşçi Durumları:",
                Style::default()
                    .fg(ACCENT_GOLD)
                    .add_modifier(Modifier::BOLD),
            )));

            if app.swarm_workers.is_empty() {
                lines.push(Line::from(Span::styled(
                    "Aktif paralel işçi yok.",
                    Style::default().fg(FG_DIM),
                )));
                lines.push(Line::from(Span::styled(
                    "`/swarm <hedef>` ile başlatın.",
                    Style::default().fg(FG_DIM),
                )));
            } else {
                for worker in &app.swarm_workers {
                    let (icon, col) = match worker.state {
                        SwarmWorkerState::Queued => ("⏳ Sırada", FG_MUTED),
                        SwarmWorkerState::Running => ("⚡ Çalışıyor", ACCENT_CYAN),
                        SwarmWorkerState::Verifying => ("🔍 Doğrulama", ACCENT_GOLD),
                        SwarmWorkerState::Merged => ("✓ Birleşti", ACCENT_EMERALD),
                        SwarmWorkerState::Failed => ("✗ Hata", ACCENT_CORAL),
                    };
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("{icon} "),
                            Style::default().fg(col).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            clip_width(&worker.task_title, w.saturating_sub(13)),
                            Style::default().fg(FG_PRIMARY),
                        ),
                    ]));
                    lines.push(Line::from(vec![
                        Span::raw("  "),
                        Span::styled(
                            format!(
                                "[{}] {}",
                                worker.role.title_tr(),
                                clip_width(&worker.detail, w.saturating_sub(12))
                            ),
                            Style::default().fg(FG_MUTED),
                        ),
                    ]));
                }
            }
        }
        InspectorTab::CodeMap => {
            lines.push(Line::from(vec![
                Span::styled(
                    format!(
                        "Dosya: {} · Sembol: {}",
                        app.repo_map.files_scanned, app.repo_map.total_symbols
                    ),
                    Style::default().fg(ACCENT_EMERALD),
                ),
                Span::styled(" (`/map`)", Style::default().fg(FG_DIM)),
            ]));
            lines.push(Line::raw(""));

            if !app.repo_map.entries.is_empty() {
                for (file, syms) in app.repo_map.entries.iter().take(24) {
                    lines.push(Line::from(Span::styled(
                        format!("📄 {}", clip_width(file, w.saturating_sub(3))),
                        Style::default()
                            .fg(ACCENT_CYAN)
                            .add_modifier(Modifier::BOLD),
                    )));
                    for sym in syms.iter().take(4) {
                        lines.push(Line::from(Span::styled(
                            format!("   └ {}", clip_width(sym, w.saturating_sub(5))),
                            Style::default().fg(FG_MUTED),
                        )));
                    }
                }
            } else if !app.repo_map.formatted_map.trim().is_empty() {
                for raw in app.repo_map.formatted_map.lines().take(36) {
                    lines.push(Line::from(Span::styled(
                        clip_width(raw, w),
                        Style::default().fg(FG_MUTED),
                    )));
                }
            } else {
                lines.push(Line::from(Span::styled(
                    "Sembol haritası boş veya taranıyor…",
                    Style::default().fg(FG_DIM),
                )));
            }
        }
        InspectorTab::Memory => {
            lines.push(Line::from(Span::styled(
                "`/remember <not>` · `/memory <ara>`",
                Style::default().fg(FG_DIM),
            )));
            lines.push(Line::raw(""));

            if app.recent_memories.is_empty() {
                lines.push(Line::from(Span::styled(
                    "Bu dizin için henüz kayıt yok.",
                    Style::default().fg(FG_DIM),
                )));
            } else {
                for m in app.recent_memories.iter().take(12) {
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("[{}] ", m.category),
                            Style::default().fg(ACCENT_VIOLET),
                        ),
                        Span::styled(
                            clip_width(&m.title, w.saturating_sub(m.category.len() + 4)),
                            Style::default()
                                .fg(FG_PRIMARY)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ]));
                    lines.push(Line::from(Span::styled(
                        format!("  {}", clip_width(&m.content, w.saturating_sub(2))),
                        Style::default().fg(FG_MUTED),
                    )));
                }
            }
        }
        InspectorTab::WorktreesSystem => {
            lines.push(Line::from(vec![
                Span::styled("Seatbelt: ", Style::default().fg(FG_MUTED)),
                Span::styled(
                    if app.seatbelt_available {
                        "✓ Aktif"
                    } else {
                        "⚠ Yok"
                    },
                    Style::default().fg(if app.seatbelt_available {
                        ACCENT_EMERALD
                    } else {
                        ACCENT_CORAL
                    }),
                ),
            ]));
            lines.push(Line::from(vec![
                Span::styled("Politika: ", Style::default().fg(FG_MUTED)),
                Span::styled(
                    app.config.sandbox_policy.badge_tr(),
                    Style::default().fg(ACCENT_CYAN),
                ),
            ]));

            lines.push(Line::raw(""));
            lines.push(Line::from(Span::styled(
                "API Anahtarları (`/key`):",
                Style::default()
                    .fg(ACCENT_GOLD)
                    .add_modifier(Modifier::BOLD),
            )));
            for prov in ProviderKind::all() {
                if *prov == ProviderKind::Ollama {
                    continue;
                }
                let ok = app.config.has_configured_credentials(*prov);
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("  {:<11}: ", prov.as_str()),
                        Style::default().fg(FG_MUTED),
                    ),
                    Span::styled(
                        if ok { "✓ Tanımlı" } else { "— Yok" },
                        Style::default().fg(if ok { ACCENT_EMERALD } else { FG_DIM }),
                    ),
                ]));
            }

            lines.push(Line::raw(""));
            lines.push(Line::from(Span::styled(
                "Yerel Ollama Modelleri:",
                Style::default()
                    .fg(ACCENT_GOLD)
                    .add_modifier(Modifier::BOLD),
            )));
            if app.ollama_models.is_empty() {
                lines.push(Line::from(Span::styled(
                    "  Algılanan yerel model yok",
                    Style::default().fg(FG_DIM),
                )));
            } else {
                for m in app.ollama_models.iter().take(6) {
                    lines.push(Line::from(Span::styled(
                        format!("  • {}", clip_width(m, w.saturating_sub(4))),
                        Style::default().fg(ACCENT_EMERALD),
                    )));
                }
            }

            lines.push(Line::raw(""));
            lines.push(Line::from(Span::styled(
                format!("Git Worktrees ({}):", app.worktrees.len()),
                Style::default()
                    .fg(ACCENT_GOLD)
                    .add_modifier(Modifier::BOLD),
            )));
            if app.worktrees.is_empty() {
                lines.push(Line::from(Span::styled(
                    "  Aktif worktree yok",
                    Style::default().fg(FG_DIM),
                )));
            } else {
                for wt in app.worktrees.iter().take(6) {
                    lines.push(Line::from(Span::styled(
                        format!("  🌿 {} ({})", wt.branch, wt.task_title),
                        Style::default().fg(ACCENT_CYAN),
                    )));
                }
            }
        }
    }

    let p = Paragraph::new(lines)
        .style(Style::default().bg(BG_PANEL))
        .wrap(Wrap { trim: false });
    frame.render_widget(p, inner);
}

fn draw_input_box(frame: &mut Frame, app: &AppState, area: Rect) {
    let accent = mode_accent(app.mode);

    let title_line = if app.reverse_search.is_some() {
        Line::from(vec![Span::styled(
            " 🔍 GEÇMİŞTE CANLI ARAMA (Enter: Çalıştır | Tab/→: Düzenle | Ctrl+R: Eski | Esc: İptal) ",
            Style::default().fg(ACCENT_GOLD).add_modifier(Modifier::BOLD),
        )])
    } else {
        let mode_hint = match app.mode {
            OperatingMode::Terminal => {
                " Doğrudan Kabuk — Komut yazıp Enter'a basın (`/` ile Korkut komutları) "
            }
            OperatingMode::Agent => {
                " Ajan Modu — Doğal dil istemi veya `!komut` ile anında kabuk komutu "
            }
            OperatingMode::Swarm => {
                " Swarm Modu — Paralel uzman ajanlara dağıtılacak hedefi yazın "
            }
        };
        Line::from(vec![Span::styled(
            mode_hint,
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        )])
    };

    let block = Block::default()
        .title(title_line)
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(accent))
        .style(Style::default().bg(BG_PANEL));

    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width < 4 || inner.height == 0 {
        return;
    }

    if let Some(search) = &app.reverse_search {
        let matched = app.current_reverse_search_match().unwrap_or("(eşleşme yok)");
        let prefix = format!("(ters-ara) `{}` ▸ ", search.query);
        let prefix_w = UnicodeWidthStr::width(prefix.as_str());
        let line = Line::from(vec![
            Span::styled(
                prefix,
                Style::default()
                    .fg(ACCENT_GOLD)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                clip_width(matched, inner.width.saturating_sub(prefix_w as u16) as usize),
                Style::default().fg(FG_PRIMARY),
            ),
        ]);
        frame.render_widget(Paragraph::new(line), inner);
        let cx = inner
            .x
            .saturating_add((prefix_w as u16).min(inner.width.saturating_sub(1)));
        frame.set_cursor_position(Position::new(cx, inner.y));
        return;
    }

    let prompt_prefix = match app.mode {
        OperatingMode::Terminal => {
            if let Some(git) = &app.git_badge {
                format!("{} ({git}) $ ", app.shortened_cwd())
            } else {
                format!("{} $ ", app.shortened_cwd())
            }
        }
        OperatingMode::Agent => format!("[{} ⚡] › ", app.active_role.title_tr()),
        OperatingMode::Swarm => "[Swarm 🐝] › ".to_string(),
    };

    // Mask live secret value visually if typing `/key <prov> <secret>`? Keep editable length accurate by masking secret chars with `•`!
    let display_input = mask_live_input_preserving_chars(&app.input);

    let prefix_w = UnicodeWidthStr::width(prompt_prefix.as_str());
    let avail_input_w = (inner.width as usize).saturating_sub(prefix_w + 1).max(4);

    let before_cursor = &display_input[..app.cursor_byte.min(display_input.len())];
    let cursor_col_in_input = UnicodeWidthStr::width(before_cursor);

    let (visible_text, visible_cursor_offset) = if cursor_col_in_input < avail_input_w {
        (clip_width(&display_input, avail_input_w), cursor_col_in_input)
    } else {
        let skip_cols = cursor_col_in_input + 1 - avail_input_w;
        slice_from_display_col(&display_input, skip_cols, avail_input_w)
    };

    let line = Line::from(vec![
        Span::styled(
            prompt_prefix,
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ),
        Span::styled(visible_text, Style::default().fg(FG_PRIMARY)),
    ]);
    frame.render_widget(Paragraph::new(line), inner);

    if app.approval_queue.is_empty() {
        let cursor_x = inner
            .x
            .saturating_add((prefix_w + visible_cursor_offset) as u16)
            .min(inner.x + inner.width.saturating_sub(1));
        frame.set_cursor_position(Position::new(cursor_x, inner.y));
    }
}

fn draw_footer_strip(frame: &mut Frame, app: &AppState, area: Rect) {
    let left_span = if let Some(busy_text) = app.active_status_line() {
        Span::styled(
            format!(" {busy_text}"),
            Style::default()
                .fg(ACCENT_GOLD)
                .add_modifier(Modifier::BOLD),
        )
    } else if let Some(bin) = &app.ready_reload_binary {
        Span::styled(
            format!(
                " ✅ Yeni ikili hazır ({}) — Sıfır kesintili geçiş için `/reload` yazın!",
                bin.display()
            ),
            Style::default()
                .fg(ACCENT_EMERALD)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(
            " Hazır · `/help` Komutlar · `Ctrl+R` Geçmiş Ara · `PgUp/PgDn` Kaydır · `/quit` Çıkış",
            Style::default().fg(FG_DIM),
        )
    };

    frame.render_widget(
        Paragraph::new(Line::from(vec![left_span])).style(Style::default().bg(BG_HEADER)),
        area,
    );
}

fn draw_slash_popup(frame: &mut Frame, app: &AppState, input_area: Rect, full_area: Rect) {
    let matches = app.matching_slash_commands();
    if matches.is_empty() || input_area.y < 4 {
        return;
    }

    let max_visible = 8usize.min(matches.len()).min((input_area.y.saturating_sub(1)) as usize);
    if max_visible == 0 {
        return;
    }

    let selected = app.slash_selected.min(matches.len() - 1);
    let window_start = if selected >= max_visible {
        selected + 1 - max_visible
    } else {
        0
    };

    let popup_h = (max_visible as u16) + 2;
    let popup_w = full_area.width.saturating_sub(4).min(86).max(32);
    let popup_rect = Rect {
        x: input_area.x + 1,
        y: input_area.y.saturating_sub(popup_h),
        width: popup_w.min(full_area.width.saturating_sub(input_area.x + 1)),
        height: popup_h,
    };

    frame.render_widget(Clear, popup_rect);

    let block = Block::default()
        .title(Line::from(vec![Span::styled(
            " ⚡ Slash Komutları (Tab: Tamamla · ↑/↓: Seç) ",
            Style::default()
                .fg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        )]))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT_CYAN))
        .style(Style::default().bg(BG_POPUP));

    let inner = block.inner(popup_rect);
    frame.render_widget(block, popup_rect);

    let mut rows = Vec::with_capacity(max_visible);
    for (offset, cmd) in matches
        .iter()
        .skip(window_start)
        .take(max_visible)
        .enumerate()
    {
        let idx = window_start + offset;
        let is_sel = idx == selected;
        let row_bg = if is_sel {
            Color::Rgb(30, 48, 74)
        } else {
            BG_POPUP
        };
        let marker = if is_sel { "▸ " } else { "  " };
        let desc_max = (inner.width as usize).saturating_sub(32);
        rows.push(Line::from(vec![
            Span::styled(
                marker,
                Style::default()
                    .fg(ACCENT_GOLD)
                    .bg(row_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{:<26}", clip_width(cmd.usage, 26)),
                Style::default()
                    .fg(if is_sel { ACCENT_CYAN } else { FG_PRIMARY })
                    .bg(row_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" {}", clip_width(cmd.description, desc_max)),
                Style::default().fg(FG_MUTED).bg(row_bg),
            ),
        ]));
    }

    frame.render_widget(Paragraph::new(rows), inner);
}

fn draw_approval_modal(frame: &mut Frame, app: &AppState, area: Rect) {
    let Some(req) = app.approval_queue.front() else {
        return;
    };

    let modal_w = area.width.saturating_sub(6).min(78).max(36);
    let modal_h = 12u16.min(area.height.saturating_sub(2)).max(7);
    let modal_rect = Rect {
        x: area.x + area.width.saturating_sub(modal_w) / 2,
        y: area.y + area.height.saturating_sub(modal_h) / 2,
        width: modal_w,
        height: modal_h,
    };

    frame.render_widget(Clear, modal_rect);

    let queue_badge = if app.approval_queue.len() > 1 {
        format!(" (+{} sırada) ", app.approval_queue.len() - 1)
    } else {
        String::new()
    };

    let block = Block::default()
        .title(Line::from(vec![
            Span::styled(
                " 🛡 İNSAN GÜVENLİK KAPISI — ONAY GEREKLİ ",
                Style::default()
                    .fg(Color::Rgb(15, 20, 31))
                    .bg(ACCENT_CORAL)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(queue_badge, Style::default().fg(ACCENT_GOLD)),
        ]))
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(ACCENT_CORAL))
        .style(Style::default().bg(BG_MODAL));

    let inner = block.inner(modal_rect);
    frame.render_widget(block, modal_rect);

    let inner_w = inner.width.saturating_sub(2) as usize;
    let lines = vec![
        Line::from(vec![
            Span::styled("İşlem / Komut: ", Style::default().fg(FG_MUTED)),
            Span::styled(
                clip_width(&req.command_or_action, inner_w.saturating_sub(15)),
                Style::default()
                    .fg(ACCENT_GOLD)
                    .bg(Color::Rgb(35, 32, 48))
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::raw(""),
        Line::from(vec![
            Span::styled("Risk Gerekçesi: ", Style::default().fg(FG_MUTED)),
            Span::styled(
                clip_width(&req.reason, inner_w.saturating_sub(16)),
                Style::default().fg(ACCENT_CORAL),
            ),
        ]),
        Line::raw(""),
        Line::from(Span::styled(
            "Korkut hiçbir zaman yüksek riskli bir komutu LLM kendi başına onaylayamaz.",
            Style::default()
                .fg(FG_DIM)
                .add_modifier(Modifier::ITALIC),
        )),
        Line::raw(""),
        Line::from(vec![
            Span::styled(
                " [E / Y] Evet (Bir Kez) ",
                Style::default()
                    .fg(Color::Rgb(11, 15, 23))
                    .bg(ACCENT_EMERALD)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(
                " [O / D / A] Oturumda İzin Ver ",
                Style::default()
                    .fg(Color::Rgb(11, 15, 23))
                    .bg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(
                " [H / N / Esc] Reddet ",
                Style::default()
                    .fg(Color::Rgb(255, 255, 255))
                    .bg(ACCENT_CORAL)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
    ];

    let p = Paragraph::new(lines)
        .alignment(Alignment::Left)
        .wrap(Wrap { trim: false });
    frame.render_widget(p, inner);
}

fn mask_live_input_preserving_chars(input: &str) -> String {
    // Mask the API key characters with `*` while typing `/key <provider> <secret>` so shoulder-surfing is prevented too,
    // while keeping 1-to-1 ASCII byte alignment with `cursor_byte` when secret is ASCII!
    let Some(rest) = input.strip_prefix("/key ").or_else(|| input.strip_prefix("/KEY ")) else {
        return input.to_string();
    };
    let Some(space_in_rest) = rest.find(' ') else {
        return input.to_string();
    };
    let secret_start = 5 + space_in_rest + 1;
    if secret_start >= input.len() {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    out.push_str(&input[..secret_start]);
    for ch in input[secret_start..].chars() {
        if ch.is_whitespace() {
            out.push(ch);
        } else if ch.len_utf8() == 1 {
            out.push('*');
        } else {
            // Preserve exact UTF-8 byte length so cursor_byte indexing stays identical.
            out.push(ch);
        }
    }
    out
}

fn clip_width(s: &str, max_w: usize) -> String {
    if max_w == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(s) <= max_w {
        return s.to_string();
    }
    if max_w == 1 {
        return "…".to_string();
    }
    let mut out = String::new();
    let mut w = 0usize;
    for ch in s.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if w + cw + 1 > max_w {
            out.push('…');
            break;
        }
        out.push(ch);
        w += cw;
    }
    out
}

fn slice_from_display_col(s: &str, skip_cols: usize, max_cols: usize) -> (String, usize) {
    let mut skipped = 0usize;
    let mut out = String::new();
    let mut used = 0usize;
    for ch in s.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if skipped < skip_cols {
            skipped += cw;
            continue;
        }
        if used + cw > max_cols {
            break;
        }
        out.push(ch);
        used += cw;
    }
    (out, used)
}

fn wrap_plain_line(s: &str, max_w: usize) -> Vec<String> {
    if s.is_empty() {
        return vec![String::new()];
    }
    let limit = max_w.max(8);
    if UnicodeWidthStr::width(s) <= limit {
        return vec![s.to_string()];
    }
    let mut rows = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;
    for ch in s.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if cur_w + cw > limit && !cur.is_empty() {
            rows.push(std::mem::take(&mut cur));
            cur_w = 0;
        }
        cur.push(ch);
        cur_w += cw;
    }
    if !cur.is_empty() {
        rows.push(cur);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::KorkutConfig;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn renders_full_tui_layout_without_panicking() {
        let backend = TestBackend::new(120, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut app = AppState::new(
            std::env::temp_dir(),
            KorkutConfig::default(),
            false,
        );

        terminal
            .draw(|frame| {
                draw(frame, &mut app);
            })
            .unwrap();

        // Also verify slash popup + narrow viewport rendering
        app.input = "/se".to_string();
        app.cursor_byte = app.input.len();
        terminal
            .draw(|frame| {
                draw(frame, &mut app);
            })
            .unwrap();
    }

    #[test]
    fn live_input_masks_api_key_secret() {
        let masked = mask_live_input_preserving_chars("/key openrouter sk-secret-1234");
        assert_eq!(masked, "/key openrouter **************");
        assert_eq!(masked.len(), "/key openrouter sk-secret-1234".len());
    }
}
