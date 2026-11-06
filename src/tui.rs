use crate::app::{AppState, InspectorTab, TimelineEntry, mask_sensitive_command};
use crate::gates::CacheState;
use crate::graphics::render_torus_idle_frame;
use crate::markdown::{render_collapsible_diff_lines, render_diff_lines, render_markdown_lines};
use crate::spatial::SpatialPaneKind;
use crate::types::{
    AgentRole, MessageRole, OperatingMode, ProviderKind, SandboxPolicy, SwarmWorkerState,
};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use std::time::Instant;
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

    let mut pty_claimed_cursor = false;
    if app.spatial.is_overview() {
        draw_spatial_overview(frame, app, vertical[1]);
    } else if app.spatial.is_multi_column_active() {
        pty_claimed_cursor = draw_spatial_strip(frame, app, vertical[1]);
    } else {
        let show_sidebar = app.show_inspector && vertical[1].width >= 92;
        if show_sidebar {
            let main_split = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(70), Constraint::Percentage(30)])
                .split(vertical[1]);
            draw_timeline_pane(frame, app, main_split[0], true);
            draw_inspector_pane(frame, app, main_split[1]);
        } else {
            draw_timeline_pane(frame, app, vertical[1], true);
        }
    }

    draw_input_box(
        frame,
        app,
        vertical[2],
        !pty_claimed_cursor && app.resume_modal.is_none(),
    );
    draw_footer_strip(frame, app, vertical[3]);

    // Floating Zen info cards (`Alt+I` / `F4` / `/zen`)
    if app.show_zen_widgets && vertical[1].width >= 36 && vertical[1].height >= 8 {
        draw_zen_widgets_overlay(frame, app, vertical[1]);
    }

    // Floating slash-command autocomplete menu directly above input composer
    if app.approval_queue.is_empty() && app.resume_modal.is_none() {
        draw_slash_popup(frame, app, vertical[2], area);
    }

    // Two-column interactive `/resume` session picker modal (`Alt+R` / `/resume`)
    if app.resume_modal.is_some() {
        draw_resume_modal(frame, app, area);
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
            " 🐺 KORKUT v2 ",
            Style::default()
                .fg(Color::Rgb(15, 20, 31))
                .bg(ACCENT_GOLD)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            format!(" {} {} ", app.session_emoji, app.session_codename),
            Style::default()
                .fg(FG_PRIMARY)
                .bg(Color::Rgb(28, 38, 56))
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

    if app.spatial.is_multi_column_active() {
        let ws = app.spatial.active_workspace();
        let badge = if app.spatial.is_overview() {
            format!(" 🗺 Kuş Bakışı ({} sütun) ", app.spatial.total_columns())
        } else {
            format!(
                " ⊞ {} [{}/{}] ",
                ws.name,
                ws.focused_idx + 1,
                ws.columns.len().max(1)
            )
        };
        row1.push(Span::styled(" │ ", Style::default().fg(BORDER_SUBTLE)));
        row1.push(Span::styled(
            badge,
            Style::default()
                .fg(Color::Rgb(11, 15, 23))
                .bg(ACCENT_VIOLET)
                .add_modifier(Modifier::BOLD),
        ));
    }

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

    let (cache_label, cache_color) = match app.prompt_cache.state(app.config.active_provider) {
        CacheState::Empty => ("Önbellek:—".to_string(), FG_DIM),
        CacheState::Warm { remaining_secs, .. } => {
            (format!("🔥Önbellek:{}sn", remaining_secs), ACCENT_EMERALD)
        }
        CacheState::ExpiringSoon { remaining_secs, .. } => {
            (format!("⏳Önbellek:{}sn", remaining_secs), ACCENT_GOLD)
        }
        CacheState::Cold { .. } => ("🧊Önbellek:Soğuk".to_string(), ACCENT_CORAL),
    };

    let bg_running = app.bg_tasks.active_count();
    let bg_tag = if bg_running > 0 {
        format!(" │ ⚙Bg:{bg_running}")
    } else {
        String::new()
    };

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
            format!("⚡-%{:.0} şema", app.last_schema_diet.savings_pct),
            Style::default()
                .fg(ACCENT_EMERALD)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" │ ", Style::default().fg(BORDER_SUBTLE)),
        Span::styled(cache_label, Style::default().fg(cache_color)),
        Span::styled(" │ ", Style::default().fg(BORDER_SUBTLE)),
        Span::styled(
            format!(
                "${:.4} ({}↓/{}↑){}",
                app.total_usage.estimated_cost_usd,
                app.total_usage.input_tokens,
                app.total_usage.output_tokens,
                bg_tag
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
            "Alt+;:PTY  Alt+O:Tuval  Alt+I:Zen  Alt+R:Oturum  Ctrl+F:Doktor",
            Style::default().fg(FG_DIM),
        ),
    ];

    let header = Paragraph::new(vec![Line::from(row1), Line::from(row2)])
        .style(Style::default().bg(BG_HEADER));
    frame.render_widget(header, area);
}

fn draw_timeline_pane(frame: &mut Frame, app: &mut AppState, area: Rect, is_focused: bool) {
    let accent = mode_accent(app.mode);
    let border_col = if is_focused && app.spatial.is_multi_column_active() {
        ACCENT_GOLD
    } else {
        BORDER_SUBTLE
    };
    let mut title_spans = vec![Span::styled(
        " ◈ ZAMAN TÜNELİ & ETKİLEŞİMLİ KABUK ",
        Style::default().fg(accent).add_modifier(Modifier::BOLD),
    )];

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
        .border_style(Style::default().fg(border_col))
        .style(Style::default().bg(BG_CANVAS));

    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width < 8 || inner.height < 2 {
        return;
    }

    let content_width = inner.width.saturating_sub(2) as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    let torus_time_opt = if app.show_idle_torus && app.timeline.len() <= 1 && !app.is_busy() {
        Some(app.started_at.elapsed().as_secs_f64())
    } else {
        None
    };

    for entry in &app.timeline {
        render_timeline_entry(
            entry,
            content_width,
            app.diffs_collapsed,
            torus_time_opt,
            &mut lines,
        );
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
    diffs_collapsed: bool,
    torus_time_opt: Option<f64>,
    out: &mut Vec<Line<'static>>,
) {
    match entry {
        TimelineEntry::WelcomeBanner => {
            let rule_w = width.saturating_sub(4).min(72).max(20);
            out.push(Line::from(vec![Span::styled(
                format!("╭{}╮", "─".repeat(rule_w)),
                Style::default().fg(ACCENT_GOLD),
            )]));
            out.push(Line::from(vec![
                Span::styled("│ ", Style::default().fg(ACCENT_GOLD)),
                Span::styled(
                    "🐺 KORKUT TERMİNAL v2.0",
                    Style::default()
                        .fg(ACCENT_GOLD)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    " — 120 FPS Mekansal Kabuk, Gömülü PTY & Çoklu Ajan Üssü",
                    Style::default().fg(FG_PRIMARY),
                ),
            ]));
            out.push(Line::from(vec![Span::styled(
                format!("╰{}╯", "─".repeat(rule_w)),
                Style::default().fg(ACCENT_GOLD),
            )]));

            if let Some(t_secs) = torus_time_opt
                && width >= 38
            {
                let torus_w = width.min(48);
                let torus_lines = render_torus_idle_frame(t_secs, torus_w, 8);
                for mut tl in torus_lines {
                    tl.spans.insert(0, Span::raw("  "));
                    out.push(tl);
                }
            }

            let shortcuts = [
                ("Tab / Ctrl+T", "Mod değiştir: [TERMİNAL $] ⇄ [AJAN ⚡] ⇄ [SWARM 🐝]"),
                ("Alt+; / F5", "120 FPS Mekansal şeritte canlı gömülü PTY terminali aç (`Alt+H/L` odak)"),
                ("Alt+O / F3", "2B Kuş Bakışı Mekansal Tuval (Overview) · `Alt+1..4` sütun genişliği"),
                ("Alt+I · Alt+R", "Yüzen Zen kartları (`F4`) · İki sütunlu canlı `/resume` seçici (`Alt+R`)"),
                ("Ctrl+F (/fix)", "Son hatalı kabuk komutunu veya odaklı PTY çıktısını AI Doktor ile çöz"),
                ("/self-build", "APFS CoW hızıyla derle + `/reload` ile sıfır kesintili `execvp` yenile"),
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
                    Span::styled(
                        format!(" {}", clip_width(desc, width.saturating_sub(20))),
                        Style::default().fg(FG_MUTED),
                    ),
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
                let rail_lines = render_collapsible_diff_lines(
                    diff,
                    width.saturating_sub(4),
                    diffs_collapsed,
                    10,
                );
                for mut dl in rail_lines {
                    dl.spans.insert(
                        0,
                        Span::styled("  │ ", Style::default().fg(BORDER_SUBTLE)),
                    );
                    out.push(dl);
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
            out.extend(render_collapsible_diff_lines(
                diff,
                width.saturating_sub(2),
                diffs_collapsed,
                14,
            ));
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

fn draw_spatial_strip(frame: &mut Frame, app: &mut AppState, area: Rect) -> bool {
    let slices = app.spatial.compute_strip_layout(area);
    if slices.is_empty() {
        let block = Block::default()
            .title(Line::from(vec![Span::styled(
                format!(
                    " ⊞ {} — Sütun Yok (`Alt+;` yeni PTY · `Alt+K` Ana Üs) ",
                    app.spatial.active_workspace().name
                ),
                Style::default()
                    .fg(ACCENT_GOLD)
                    .add_modifier(Modifier::BOLD),
            )]))
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(BORDER_SUBTLE))
            .style(Style::default().bg(BG_CANVAS));
        frame.render_widget(block, area);
        return false;
    }

    let mut pty_claimed_cursor = false;

    for slice in slices {
        let Some((col_kind, col_width, col_status)) = app
            .spatial
            .active_workspace()
            .columns
            .get(slice.col_idx)
            .map(|c| (c.kind.clone(), c.width, c.status_line.clone()))
        else {
            continue;
        };

        match col_kind {
            SpatialPaneKind::PrimarySession => {
                draw_timeline_pane(frame, app, slice.rect, slice.is_focused);
            }
            SpatialPaneKind::PtyColumn {
                pane_id,
                title,
                ..
            } => {
                let border_col = if slice.is_focused {
                    ACCENT_GOLD
                } else {
                    BORDER_SUBTLE
                };
                let left_arrow = if slice.clipped_left { "◀ " } else { "" };
                let right_arrow = if slice.clipped_right { " ▶" } else { "" };
                let mut alive = false;
                if let Some(pty) = app.pty_panes.get_mut(&pane_id) {
                    alive = pty.is_alive();
                }
                let state_tag = if alive { "CANLI" } else { "SONLANDI" };

                let block = Block::default()
                    .title(Line::from(vec![
                        Span::styled(
                            format!(" {left_arrow}$ {title} [{}] ", col_width.label()),
                            Style::default()
                                .fg(if slice.is_focused {
                                    ACCENT_EMERALD
                                } else {
                                    FG_MUTED
                                })
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("({state_tag}){right_arrow} "),
                            Style::default().fg(if alive { ACCENT_CYAN } else { ACCENT_CORAL }),
                        ),
                    ]))
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::default().fg(border_col))
                    .style(Style::default().bg(BG_CANVAS));

                let inner = block.inner(slice.rect);
                frame.render_widget(block, slice.rect);

                if inner.width >= 4
                    && inner.height >= 2
                    && let Some(pty) = app.pty_panes.get_mut(&pane_id)
                {
                    if pty.screen().size() != (inner.width, inner.height) {
                        let _ = pty.resize(inner.width, inner.height);
                    }
                    let _ = pty.poll_output();
                    let pty_lines = pty.screen().render_lines(0);
                    frame.render_widget(
                        Paragraph::new(pty_lines).style(Style::default().bg(BG_CANVAS)),
                        inner,
                    );

                    if slice.is_focused
                        && alive
                        && app.input.is_empty()
                        && app.approval_queue.is_empty()
                        && app.resume_modal.is_none()
                    {
                        let (cx, cy) = pty.screen().cursor_pos();
                        let abs_x = inner
                            .x
                            .saturating_add(cx)
                            .min(inner.x + inner.width.saturating_sub(1));
                        let abs_y = inner
                            .y
                            .saturating_add(cy)
                            .min(inner.y + inner.height.saturating_sub(1));
                        frame.set_cursor_position(Position::new(abs_x, abs_y));
                        pty_claimed_cursor = true;
                    }
                }
            }
            SpatialPaneKind::AgentColumn {
                codename,
                emoji,
                role,
                ..
            } => {
                let border_col = if slice.is_focused {
                    ACCENT_GOLD
                } else {
                    BORDER_SUBTLE
                };
                let block = Block::default()
                    .title(Line::from(vec![Span::styled(
                        format!(
                            " {emoji} {codename} · {} [{}] ",
                            role.title_tr(),
                            col_width.label()
                        ),
                        Style::default()
                            .fg(ACCENT_CYAN)
                            .add_modifier(Modifier::BOLD),
                    )]))
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::default().fg(border_col))
                    .style(Style::default().bg(BG_PANEL));

                let inner = block.inner(slice.rect);
                frame.render_widget(block, slice.rect);

                if inner.width >= 8 && inner.height >= 2 {
                    let mut lines = vec![
                        Line::from(vec![
                            Span::styled("Durum: ", Style::default().fg(FG_MUTED)),
                            Span::styled(col_status, Style::default().fg(ACCENT_EMERALD)),
                        ]),
                        Line::raw(""),
                    ];
                    let board_lines = app.todo_board.read().render_card_lines();
                    for bl in board_lines {
                        lines.push(Line::from(Span::styled(
                            clip_width(&bl, inner.width.saturating_sub(2) as usize),
                            Style::default().fg(FG_PRIMARY),
                        )));
                    }
                    lines.push(Line::raw(""));
                    lines.push(Line::from(Span::styled(
                        "`Alt+H/L`: Odak  ·  `Alt+1..4`: Boyut  ·  `Alt+W`: Kapat",
                        Style::default().fg(FG_DIM),
                    )));
                    frame.render_widget(Paragraph::new(lines), inner);
                }
            }
        }
    }

    pty_claimed_cursor
}

fn draw_spatial_overview(frame: &mut Frame, app: &AppState, area: Rect) {
    let outer = Block::default()
        .title(Line::from(vec![
            Span::styled(
                " 🗺 2B KUŞ BAKIŞI MEKANSAL TUVAL ",
                Style::default()
                    .fg(Color::Rgb(11, 15, 23))
                    .bg(ACCENT_GOLD)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                " (←/→ Sütun · ↑/↓ Çalışma Alanı · Enter/Esc Odaklan · Alt+; Yeni PTY) ",
                Style::default().fg(FG_MUTED),
            ),
        ]))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT_GOLD))
        .style(Style::default().bg(BG_CANVAS));

    let inner = outer.inner(area);
    frame.render_widget(outer, area);
    if inner.width < 12 || inner.height < 4 {
        return;
    }

    let cards = app.spatial.compute_overview_layout(inner);
    for card in cards {
        let Some(ws) = app.spatial.workspaces.get(card.workspace_idx) else {
            continue;
        };
        let Some(col) = ws.columns.get(card.col_idx) else {
            continue;
        };

        let border_col = if card.is_focused {
            ACCENT_GOLD
        } else {
            BORDER_SUBTLE
        };
        let card_block = Block::default()
            .title(Line::from(vec![
                Span::styled(
                    format!(" [{}] ", ws.name),
                    Style::default().fg(ACCENT_VIOLET),
                ),
                Span::styled(
                    format!("{} ({}) ", col.title(), col.width.label()),
                    Style::default()
                        .fg(if card.is_focused {
                            ACCENT_GOLD
                        } else {
                            FG_PRIMARY
                        })
                        .add_modifier(Modifier::BOLD),
                ),
            ]))
            .borders(Borders::ALL)
            .border_type(if card.is_focused {
                BorderType::Double
            } else {
                BorderType::Rounded
            })
            .border_style(Style::default().fg(border_col))
            .style(Style::default().bg(BG_PANEL));

        let c_inner = card_block.inner(card.rect);
        frame.render_widget(card_block, card.rect);
        if c_inner.width < 4 || c_inner.height == 0 {
            continue;
        }

        let mut body = vec![Line::from(Span::styled(
            clip_width(&col.status_line, c_inner.width as usize),
            Style::default().fg(ACCENT_EMERALD),
        ))];
        if col.preview_lines.is_empty() {
            if col.kind.is_primary() {
                body.push(Line::from(Span::styled(
                    format!(
                        "{} {} · {} kayıt",
                        app.session_emoji,
                        app.session_codename,
                        app.timeline.len()
                    ),
                    Style::default().fg(FG_MUTED),
                )));
            }
        } else {
            for pl in col.preview_lines.iter().take(c_inner.height.saturating_sub(1) as usize) {
                body.push(Line::from(Span::styled(
                    clip_width(pl, c_inner.width as usize),
                    Style::default().fg(FG_MUTED),
                )));
            }
        }
        frame.render_widget(Paragraph::new(body), c_inner);
    }
}

fn draw_zen_widgets_overlay(frame: &mut Frame, app: &AppState, area: Rect) {
    let card_w = 44u16.min(area.width.saturating_sub(2));
    let card_h = 12u16.min(area.height.saturating_sub(1));
    if card_w < 24 || card_h < 6 {
        return;
    }

    let rect = Rect {
        x: area.x + area.width.saturating_sub(card_w + 1),
        y: area.y + 1,
        width: card_w,
        height: card_h,
    };
    frame.render_widget(Clear, rect);

    let block = Block::default()
        .title(Line::from(vec![Span::styled(
            " 🧘 ZEN BİLGİ KARTLARI (`Alt+I` / `F4`) ",
            Style::default()
                .fg(Color::Rgb(11, 15, 23))
                .bg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        )]))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT_CYAN))
        .style(Style::default().bg(BG_POPUP));

    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let w = inner.width as usize;

    let cache_desc = match app.prompt_cache.state(app.config.active_provider) {
        CacheState::Empty => "Henüz tur yok".to_string(),
        CacheState::Warm {
            remaining_secs,
            cached_tokens,
        } => format!("🔥 Sıcak ({remaining_secs}sn · {cached_tokens} tok)"),
        CacheState::ExpiringSoon {
            remaining_secs,
            cached_tokens,
        } => format!("⏳ Azaldı ({remaining_secs}sn · {cached_tokens} tok)"),
        CacheState::Cold { resend_tokens, .. } => {
            format!("🧊 Soğuk (~{} tok)", resend_tokens)
        }
    };

    let todo_guard = app.todo_board.read();
    let todo_total = todo_guard.items().len();
    let todo_open = todo_guard.incomplete_count();
    drop(todo_guard);

    let bg_all = app.bg_tasks.list();
    let bg_running = bg_all
        .iter()
        .filter(|b| b.state == crate::bg_tasks::BgTaskState::Running)
        .count();

    let lines = vec![
        Line::from(vec![
            Span::styled("📊 Oturum: ", Style::default().fg(ACCENT_GOLD)),
            Span::styled(
                clip_width(
                    &format!(
                        "{} {} · #{} tur",
                        app.session_emoji, app.session_codename, app.turn_counter
                    ),
                    w.saturating_sub(11),
                ),
                Style::default().fg(FG_PRIMARY),
            ),
        ]),
        Line::from(vec![
            Span::styled("🔥 KV Önbellek: ", Style::default().fg(ACCENT_EMERALD)),
            Span::styled(
                clip_width(&cache_desc, w.saturating_sub(16)),
                Style::default().fg(FG_PRIMARY),
            ),
        ]),
        Line::from(vec![
            Span::styled("⚡ Şema Diyeti: ", Style::default().fg(ACCENT_CYAN)),
            Span::styled(
                format!(
                    "{}/{} araç (-%{:.0} · ~{} tok)",
                    app.last_schema_diet.active_tool_count,
                    app.last_schema_diet.full_catalog_count,
                    app.last_schema_diet.savings_pct,
                    app.last_schema_diet.active_schema_tokens
                ),
                Style::default().fg(FG_PRIMARY),
            ),
        ]),
        Line::from(vec![
            Span::styled("📋 Güven Todo: ", Style::default().fg(ACCENT_VIOLET)),
            Span::styled(
                format!(
                    "{} tamam / {} açık",
                    todo_total.saturating_sub(todo_open),
                    todo_open
                ),
                Style::default().fg(FG_PRIMARY),
            ),
        ]),
        Line::from(vec![
            Span::styled("⚙ Arka Plan : ", Style::default().fg(ACCENT_GOLD)),
            Span::styled(
                format!("{bg_running} çalışan / {} toplam (`/bg`)", bg_all.len()),
                Style::default().fg(FG_PRIMARY),
            ),
        ]),
        Line::from(vec![
            Span::styled("⊞ Mekansal   : ", Style::default().fg(ACCENT_CYAN)),
            Span::styled(
                format!(
                    "{} sütun · Diff: {}",
                    app.spatial.total_columns(),
                    if app.diffs_collapsed {
                        "Dar (`Alt+E`)"
                    } else {
                        "Açık"
                    }
                ),
                Style::default().fg(FG_MUTED),
            ),
        ]),
    ];

    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_resume_modal(frame: &mut Frame, app: &AppState, area: Rect) {
    let Some(modal) = app.resume_modal.as_ref() else {
        return;
    };

    let modal_w = area.width.saturating_sub(6).min(108).max(40);
    let modal_h = area.height.saturating_sub(4).min(28).max(10);
    let modal_rect = Rect {
        x: area.x + area.width.saturating_sub(modal_w) / 2,
        y: area.y + area.height.saturating_sub(modal_h) / 2,
        width: modal_w,
        height: modal_h,
    };

    frame.render_widget(Clear, modal_rect);

    let outer = Block::default()
        .title(Line::from(vec![
            Span::styled(
                " ♻ OTURUM SEÇİCİ & CANLI ÖNİZLEME (`/resume` · `Alt+R`) ",
                Style::default()
                    .fg(Color::Rgb(11, 15, 23))
                    .bg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                " (↑/↓ Seç · Yazarak Ara · Enter Yükle · Esc Kapat) ",
                Style::default().fg(FG_MUTED),
            ),
        ]))
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(ACCENT_CYAN))
        .style(Style::default().bg(BG_MODAL));

    let inner = outer.inner(modal_rect);
    frame.render_widget(outer, modal_rect);
    if inner.width < 20 || inner.height < 4 {
        return;
    }

    let vsplit = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Min(2)])
        .split(inner);

    let filter_prefix = " 🔍 FTS5 Ara: ";
    let filter_line = Line::from(vec![
        Span::styled(
            filter_prefix,
            Style::default()
                .fg(ACCENT_GOLD)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(modal.filter.clone(), Style::default().fg(FG_PRIMARY)),
        Span::styled(
            format!("  ({} oturum)", modal.sessions.len()),
            Style::default().fg(FG_DIM),
        ),
    ]);
    frame.render_widget(Paragraph::new(filter_line), vsplit[0]);

    let cursor_x = vsplit[0]
        .x
        .saturating_add((UnicodeWidthStr::width(filter_prefix) + UnicodeWidthStr::width(modal.filter.as_str())) as u16)
        .min(vsplit[0].x + vsplit[0].width.saturating_sub(1));
    frame.set_cursor_position(Position::new(cursor_x, vsplit[0].y));

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(45), Constraint::Percentage(55)])
        .split(vsplit[1]);

    // Left column: session catalog list
    let left_block = Block::default()
        .title(Span::styled(
            " Kayıtlı Oturumlar ",
            Style::default()
                .fg(ACCENT_GOLD)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BORDER_SUBTLE));
    let left_inner = left_block.inner(cols[0]);
    frame.render_widget(left_block, cols[0]);

    let mut list_lines = Vec::new();
    if modal.sessions.is_empty() {
        list_lines.push(Line::from(Span::styled(
            "Kayıtlı veya eşleşen oturum bulunamadı.",
            Style::default().fg(FG_DIM),
        )));
    } else {
        let max_rows = left_inner.height as usize;
        let sel = modal.selected.min(modal.sessions.len() - 1);
        let start = if sel >= max_rows && max_rows > 0 {
            sel + 1 - max_rows
        } else {
            0
        };
        for (off, s) in modal.sessions.iter().skip(start).take(max_rows).enumerate() {
            let idx = start + off;
            let is_sel = idx == sel;
            let bg = if is_sel {
                Color::Rgb(32, 48, 76)
            } else {
                BG_MODAL
            };
            let health = if s.clean_exit { "✓" } else { "⚡" };
            let row_txt = format!(
                "{}{} {} · {} ({}t)",
                if is_sel { "▸ " } else { "  " },
                s.emoji,
                s.codename,
                s.title,
                s.user_turns + s.assistant_turns
            );
            list_lines.push(Line::from(vec![
                Span::styled(
                    clip_width(&row_txt, left_inner.width.saturating_sub(3) as usize),
                    Style::default()
                        .fg(if is_sel { ACCENT_CYAN } else { FG_PRIMARY })
                        .bg(bg)
                        .add_modifier(if is_sel {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
                Span::styled(
                    format!(" {health}"),
                    Style::default()
                        .fg(if s.clean_exit {
                            ACCENT_EMERALD
                        } else {
                            ACCENT_GOLD
                        })
                        .bg(bg),
                ),
            ]));
        }
    }
    frame.render_widget(Paragraph::new(list_lines), left_inner);

    // Right column: live Markdown transcript preview
    let right_block = Block::default()
        .title(Span::styled(
            " Canlı Transkript Önizleme ",
            Style::default()
                .fg(ACCENT_EMERALD)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BORDER_SUBTLE));
    let right_inner = right_block.inner(cols[1]);
    frame.render_widget(right_block, cols[1]);

    let mut preview_lines = Vec::new();
    let pw = right_inner.width.saturating_sub(2) as usize;
    if modal.preview_messages.is_empty() {
        preview_lines.push(Line::from(Span::styled(
            "Önizlenecek mesaj yok.",
            Style::default().fg(FG_DIM),
        )));
    } else {
        for msg in modal.preview_messages.iter().take(12) {
            let (tag, col) = match msg.role {
                MessageRole::User => ("SEN:", ACCENT_GOLD),
                MessageRole::Assistant => ("AJAN:", ACCENT_CYAN),
                MessageRole::Tool => ("ARAÇ:", ACCENT_VIOLET),
                MessageRole::System => ("SİSTEM:", FG_DIM),
            };
            preview_lines.push(Line::from(Span::styled(
                tag,
                Style::default().fg(col).add_modifier(Modifier::BOLD),
            )));
            preview_lines.extend(
                render_markdown_lines(&msg.content, pw.max(12))
                    .into_iter()
                    .take(5),
            );
            preview_lines.push(Line::raw(""));
        }
    }
    frame.render_widget(Paragraph::new(preview_lines), right_inner);
}

fn draw_input_box(frame: &mut Frame, app: &AppState, area: Rect, claim_cursor: bool) {
    let accent = mode_accent(app.mode);
    let pty_focused = !app.spatial.is_overview()
        && matches!(
            app.spatial.focused_column().map(|c| &c.kind),
            Some(SpatialPaneKind::PtyColumn { .. })
        );

    let title_line = if app.reverse_search.is_some() {
        Line::from(vec![Span::styled(
            " 🔍 GEÇMİŞTE CANLI ARAMA (Enter: Çalıştır | Tab/→: Düzenle | Ctrl+R: Eski | Esc: İptal) ",
            Style::default().fg(ACCENT_GOLD).add_modifier(Modifier::BOLD),
        )])
    } else if pty_focused && app.input.is_empty() {
        Line::from(vec![Span::styled(
            " 🖥 GÖMÜLÜ PTY ODAKLI — Doğrudan terminale yazıyorsunuz (`Alt+H`: Ana Oturum · `Alt+W`: Kapat · `Ctrl+F`: AI Doktor) ",
            Style::default()
                .fg(ACCENT_EMERALD)
                .add_modifier(Modifier::BOLD),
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

    if claim_cursor && app.approval_queue.is_empty() {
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
    } else if let Some(cold_warn) = app
        .prompt_cache
        .cold_warning_banner_tr(app.config.active_provider, Instant::now())
    {
        Span::styled(
            format!(" {cold_warn} "),
            Style::default()
                .fg(ACCENT_CORAL)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(
            " Hazır · `Alt+;` PTY · `Alt+O` Kuş Bakışı · `Alt+I` Zen · `Alt+R` Oturum · `/help` Komutlar · `/quit` Çıkış",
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

    #[test]
    fn renders_v2_spatial_strip_overview_zen_resume_and_cold_cache() {
        let backend = TestBackend::new(132, 40);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut app = AppState::new(std::env::temp_dir(), KorkutConfig::default(), false);

        // 1. Spawn specialist agent column + Zen widgets + collapsible diff card
        app.spawn_agent_column(AgentRole::Coder);
        app.show_zen_widgets = true;
        app.timeline.push(TimelineEntry::DiffCard {
            title: "src/main.rs".to_string(),
            diff: "--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1,2 +1,3 @@\n fn main() {\n+    println!(\"v2\");\n }\n".to_string(),
        });
        terminal
            .draw(|frame| {
                draw(frame, &mut app);
            })
            .unwrap();

        // 2. Render 2D Bird's-Eye Spatial Overview (`Alt+O`)
        app.spatial.toggle_overview();
        terminal
            .draw(|frame| {
                draw(frame, &mut app);
            })
            .unwrap();
        app.spatial.toggle_overview();

        // 3. Render two-column `/resume` picker modal
        app.open_resume_modal("");
        terminal
            .draw(|frame| {
                draw(frame, &mut app);
            })
            .unwrap();
        app.resume_modal = None;

        // 4. Render Cold Prompt Cache warning banner in footer
        app.prompt_cache.last_request_at =
            Some(Instant::now() - std::time::Duration::from_secs(950));
        app.prompt_cache.cached_prompt_tokens = 12_400;
        let rendered = terminal
            .draw(|frame| {
                draw(frame, &mut app);
            })
            .unwrap();
        let mut buf_text = String::new();
        for y in 0..rendered.area.height {
            for x in 0..rendered.area.width {
                buf_text.push_str(rendered.buffer[(x, y)].symbol());
            }
            buf_text.push('\n');
        }
        assert!(
            buf_text.contains("Prompt önbelleği soğudu"),
            "expected cold prompt cache warning in footer"
        );
    }
}
