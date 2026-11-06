//! Korkut v2.0 Terminal Graphics (Kitty/iTerm2/Half-Block), Dual-Tier LaTeX, OSC-8 Links & 3D Torus Animation.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use std::path::{Component, Path, PathBuf};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Inline terminal graphics protocol capability tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphicsProtocol {
    /// Kitty Graphics Protocol (`\x1b_G...`) — supported by Kitty & Ghostty.
    Kitty,
    /// iTerm2 OSC 1337 inline images — supported by iTerm2, WezTerm, Rio, Mintty, Warp.
    ITerm2,
    /// Universal 24-bit RGB Unicode `▀` upper-half-block fallback — works in 100% of terminals.
    UnicodeHalfBlock,
}

/// Pure, deterministic protocol detection from environment variable values.
pub fn detect_graphics_protocol_from_env(
    term: Option<&str>,
    term_program: Option<&str>,
    kitty_win: Option<&str>,
    ghostty: Option<&str>,
) -> GraphicsProtocol {
    if kitty_win.is_some_and(|v| !v.trim().is_empty())
        || ghostty.is_some_and(|v| !v.trim().is_empty())
    {
        return GraphicsProtocol::Kitty;
    }

    let term_lc = term.unwrap_or("").trim().to_ascii_lowercase();
    let prog_lc = term_program.unwrap_or("").trim().to_ascii_lowercase();

    if term_lc.contains("kitty")
        || term_lc.contains("ghostty")
        || prog_lc == "kitty"
        || prog_lc == "ghostty"
    {
        return GraphicsProtocol::Kitty;
    }

    if prog_lc.contains("iterm")
        || prog_lc.contains("wezterm")
        || prog_lc.contains("mintty")
        || prog_lc == "rio"
        || prog_lc == "hyper"
        || prog_lc == "tabby"
        || term_lc.contains("iterm")
        || term_lc.contains("wezterm")
    {
        return GraphicsProtocol::ITerm2;
    }

    GraphicsProtocol::UnicodeHalfBlock
}

/// Detects the active terminal's best inline graphics protocol from process environment variables.
pub fn detect_graphics_protocol() -> GraphicsProtocol {
    let term = std::env::var("TERM").ok();
    let term_program = std::env::var("TERM_PROGRAM").ok();
    let kitty_win = std::env::var("KITTY_WINDOW_ID").ok();
    let ghostty = std::env::var("GHOSTTY_RESOURCES_DIR").ok();
    detect_graphics_protocol_from_env(
        term.as_deref(),
        term_program.as_deref(),
        kitty_win.as_deref(),
        ghostty.as_deref(),
    )
}

/// Encodes PNG bytes into Kitty Graphics Protocol escape frames chunked into 4096-byte base64 payloads.
pub fn encode_kitty_png(png_bytes: &[u8], cols: u16, rows: u16) -> String {
    let b64 = BASE64_STANDARD.encode(png_bytes);
    if b64.is_empty() {
        return format!("\x1b_Ga=T,f=100,c={cols},r={rows},m=0;\x1b\\");
    }

    let chunks: Vec<&[u8]> = b64.as_bytes().chunks(4096).collect();
    let total = chunks.len();
    let mut out = String::with_capacity(b64.len() + total * 48);

    for (idx, raw_chunk) in chunks.into_iter().enumerate() {
        let chunk_str = std::str::from_utf8(raw_chunk).unwrap_or("");
        let more = u8::from(idx + 1 < total);
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!("\x1b_Ga=T,f=100,c={cols},r={rows},m={more};{chunk_str}\x1b\\"),
        );
    }

    out
}

/// Encodes image bytes into an iTerm2 OSC 1337 inline image escape sequence.
pub fn encode_iterm2_inline_image(img_bytes: &[u8], name: &str, cols: u16, rows: u16) -> String {
    let b64_name = BASE64_STANDARD.encode(name.as_bytes());
    let b64 = BASE64_STANDARD.encode(img_bytes);
    let len = img_bytes.len();
    format!(
        "\x1b]1337;File=name={b64_name};size={len};width={cols};height={rows};preserveAspectRatio=1;inline=1:{b64}\x07"
    )
}

/// Samples an RGBA8 pixel buffer into 24-bit RGB `▀` upper-half-block lines that work in 100% of terminals.
pub fn render_rgba_halfblocks(
    rgba: &[u8],
    img_w: usize,
    img_h: usize,
    max_cols: usize,
    max_rows: usize,
) -> Vec<Line<'static>> {
    if img_w == 0 || img_h == 0 || max_cols == 0 || max_rows == 0 {
        return Vec::new();
    }
    let expected = img_w.saturating_mul(img_h).saturating_mul(4);
    if rgba.len() < expected {
        return Vec::new();
    }

    let scale_x = (max_cols as f64) / (img_w as f64);
    let scale_y = ((max_rows.saturating_mul(2)) as f64) / (img_h as f64);
    let scale = scale_x.min(scale_y).min(1.0);

    let target_cols = ((img_w as f64 * scale).round() as usize)
        .max(1)
        .min(max_cols);
    let target_px_rows = ((img_h as f64 * scale).round() as usize)
        .max(1)
        .min(max_rows.saturating_mul(2));
    let out_rows = target_px_rows.div_ceil(2).min(max_rows);

    const CANVAS_BG: (u8, u8, u8) = (11, 15, 23);

    let sample_rgb = |sx: usize, sy: usize| -> (u8, u8, u8) {
        let px = ((sx * img_w) / target_cols).min(img_w - 1);
        let py = ((sy * img_h) / target_px_rows).min(img_h - 1);
        let base = (py * img_w + px) * 4;
        let r = rgba[base];
        let g = rgba[base + 1];
        let b = rgba[base + 2];
        let a = rgba[base + 3];
        if a == 255 {
            (r, g, b)
        } else if a == 0 {
            CANVAS_BG
        } else {
            let af = u16::from(a);
            let inv = 255 - af;
            (
                ((u16::from(r) * af + u16::from(CANVAS_BG.0) * inv) / 255) as u8,
                ((u16::from(g) * af + u16::from(CANVAS_BG.1) * inv) / 255) as u8,
                ((u16::from(b) * af + u16::from(CANVAS_BG.2) * inv) / 255) as u8,
            )
        }
    };

    let mut lines = Vec::with_capacity(out_rows);
    for row in 0..out_rows {
        let top_y = row * 2;
        let bot_y = top_y + 1;
        let mut spans = Vec::with_capacity(target_cols);

        for col in 0..target_cols {
            let (ur, ug, ub) = sample_rgb(col, top_y);
            let (lr, lg, lb) = if bot_y < target_px_rows {
                sample_rgb(col, bot_y)
            } else {
                CANVAS_BG
            };
            spans.push(Span::styled(
                "▀",
                Style::default()
                    .fg(Color::Rgb(ur, ug, ub))
                    .bg(Color::Rgb(lr, lg, lb)),
            ));
        }
        lines.push(Line::from(spans));
    }

    lines
}

/// Zero-dependency binary header parser for PNG, JPEG, GIF, and WebP (`VP8 `, `VP8L`, `VP8X`).
/// Returns `(width, height, format_label)` when recognized.
pub fn inspect_image_dimensions(bytes: &[u8]) -> Option<(u32, u32, &'static str)> {
    // 1. PNG: 8-byte signature + IHDR chunk
    if bytes.len() >= 24
        && bytes[0..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
        && &bytes[12..16] == b"IHDR"
    {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        if w > 0 && h > 0 {
            return Some((w, h, "PNG"));
        }
    }

    // 2. GIF: GIF87a / GIF89a logical screen descriptor
    if bytes.len() >= 10 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        let w = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
        let h = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
        if w > 0 && h > 0 {
            return Some((w, h, "GIF"));
        }
    }

    // 3. WebP: RIFF....WEBP container (`VP8X`, `VP8L`, `VP8 `)
    if bytes.len() >= 25 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        match &bytes[12..16] {
            b"VP8X" if bytes.len() >= 30 => {
                let w = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]) + 1;
                let h = u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]) + 1;
                if w > 0 && h > 0 {
                    return Some((w, h, "WebP"));
                }
            }
            b"VP8L" if bytes.len() >= 25 && bytes[20] == 0x2F => {
                let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
                let w = (bits & 0x3FFF) + 1;
                let h = ((bits >> 14) & 0x3FFF) + 1;
                return Some((w, h, "WebP"));
            }
            b"VP8 " if bytes.len() >= 30 && bytes[23..26] == [0x9D, 0x01, 0x2A] => {
                let w = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF);
                let h = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF);
                if w > 0 && h > 0 {
                    return Some((w, h, "WebP"));
                }
            }
            _ => {}
        }
    }

    // 4. JPEG: scan markers after SOI (0xFF 0xD8) for SOF0..SOF15
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut pos = 2usize;
        while pos + 1 < bytes.len() {
            if bytes[pos] != 0xFF {
                pos += 1;
                continue;
            }
            while pos < bytes.len() && bytes[pos] == 0xFF {
                pos += 1;
            }
            if pos >= bytes.len() {
                break;
            }
            let marker = bytes[pos];
            pos += 1;

            if marker == 0xD9 || marker == 0xDA {
                break;
            }
            if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
                continue;
            }
            if pos + 2 > bytes.len() {
                break;
            }
            let seg_len = usize::from(u16::from_be_bytes([bytes[pos], bytes[pos + 1]]));
            if seg_len < 2 || pos + seg_len > bytes.len() {
                break;
            }

            let is_sof = matches!(
                marker,
                0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
            );
            if is_sof && seg_len >= 7 {
                let h = u32::from(u16::from_be_bytes([bytes[pos + 3], bytes[pos + 4]]));
                let w = u32::from(u16::from_be_bytes([bytes[pos + 5], bytes[pos + 6]]));
                if w > 0 && h > 0 {
                    return Some((w, h, "JPEG"));
                }
            }
            pos += seg_len;
        }
    }

    None
}

/// Formats a Turkish inline image metadata badge (`[🖼 Görsel: 1440×1000 WebP · Option+Shift+I gizle]`).
pub fn format_image_badge(width: u32, height: u32, format: &str) -> String {
    format!("[🖼 Görsel: {width}×{height} {format} · Option+Shift+I gizle]")
}

// ============================================================================
// Dual-Tier LaTeX Math Engine (Inline Unicode + 2D Display Box Compositor)
// ============================================================================

/// Translates inline LaTeX math into crisp single-line Unicode math notation.
pub fn render_inline_latex(latex: &str) -> String {
    let trimmed = latex.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    render_tex_inline_slice(trimmed)
}

fn render_tex_inline_slice(src: &str) -> String {
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0usize;
    let mut out = String::new();

    while i < chars.len() {
        let ch = chars[i];
        match ch {
            '\\' => {
                i += 1;
                if i >= chars.len() {
                    break;
                }
                // Escaped punctuation / spacing commands
                if !chars[i].is_ascii_alphabetic() {
                    match chars[i] {
                        ',' | ';' | ':' => out.push(' '),
                        '!' => {}
                        '{' | '}' | '$' | '%' | '_' | '&' | '#' => out.push(chars[i]),
                        '\\' => out.push_str("  "),
                        ' ' => out.push(' '),
                        other => out.push(other),
                    }
                    i += 1;
                    continue;
                }

                let start = i;
                while i < chars.len() && chars[i].is_ascii_alphabetic() {
                    i += 1;
                }
                let cmd: String = chars[start..i].iter().collect();

                match cmd.as_str() {
                    "frac" | "dfrac" | "tfrac" => {
                        skip_ws(&chars, &mut i);
                        let num = read_tex_group(&chars, &mut i).unwrap_or_default();
                        skip_ws(&chars, &mut i);
                        let den = read_tex_group(&chars, &mut i).unwrap_or_default();
                        let rn = render_tex_inline_slice(&num);
                        let rd = render_tex_inline_slice(&den);
                        let lhs = if is_atomic_math(&rn) {
                            rn
                        } else {
                            format!("({rn})")
                        };
                        let rhs = if is_atomic_math(&rd) {
                            rd
                        } else {
                            format!("({rd})")
                        };
                        out.push_str(&lhs);
                        out.push('/');
                        out.push_str(&rhs);
                    }
                    "sqrt" => {
                        skip_ws(&chars, &mut i);
                        let root_deg = read_optional_bracket_group(&chars, &mut i);
                        skip_ws(&chars, &mut i);
                        let rad = read_tex_group(&chars, &mut i).unwrap_or_default();
                        let rr = render_tex_inline_slice(&rad);
                        match root_deg.as_deref().map(str::trim) {
                            Some("3") => out.push_str(&format!("∛({rr})")),
                            Some("4") => out.push_str(&format!("∜({rr})")),
                            Some(deg) if !deg.is_empty() => {
                                let d_sup = format_superscript(&render_tex_inline_slice(deg));
                                out.push_str(&format!("{d_sup}√({rr})"));
                            }
                            _ => out.push_str(&format!("√({rr})")),
                        }
                    }
                    "mathbb" => {
                        skip_ws(&chars, &mut i);
                        let arg = read_tex_group(&chars, &mut i).unwrap_or_default();
                        for c in arg.trim().chars() {
                            match c {
                                'R' => out.push_str("ℝ"),
                                'Z' => out.push_str("ℤ"),
                                'N' => out.push_str("ℕ"),
                                'C' => out.push_str("ℂ"),
                                'Q' => out.push_str("ℚ"),
                                'P' => out.push_str("ℙ"),
                                'E' => out.push_str("𝔼"),
                                'F' => out.push_str("𝔽"),
                                _ => out.push(c),
                            }
                        }
                    }
                    "text" | "textrm" | "textit" | "textbf" | "mathrm" | "operatorname" => {
                        skip_ws(&chars, &mut i);
                        if let Some(txt) = read_tex_group(&chars, &mut i) {
                            out.push_str(&unescape_tex_text(&txt));
                        }
                    }
                    "mathbf" | "boldsymbol" | "mathcal" | "mathfrak" | "hat" | "bar" | "tilde"
                    | "vec" | "overline" | "underline" => {
                        skip_ws(&chars, &mut i);
                        if let Some(inner) = read_tex_group(&chars, &mut i) {
                            let rendered = render_tex_inline_slice(&inner);
                            out.push_str(&rendered);
                            match cmd.as_str() {
                                "hat" => out.push('\u{0302}'),
                                "bar" | "overline" => out.push('\u{0304}'),
                                "tilde" => out.push('\u{0303}'),
                                "vec" => out.push('\u{20D7}'),
                                _ => {}
                            }
                        }
                    }
                    "left" | "right" => {
                        skip_ws(&chars, &mut i);
                        if i < chars.len() {
                            if chars[i] == '.' {
                                i += 1;
                            } else if chars[i] == '\\' && i + 1 < chars.len() {
                                if chars[i + 1] == '{' || chars[i + 1] == '}' {
                                    out.push(chars[i + 1]);
                                    i += 2;
                                }
                            } else {
                                out.push(chars[i]);
                                i += 1;
                            }
                        }
                    }
                    "quad" | "qquad" => out.push(' '),
                    other => {
                        if let Some(sym) = map_tex_symbol(other) {
                            out.push_str(sym);
                            if other == "partial" {
                                skip_ws(&chars, &mut i);
                            }
                        } else {
                            out.push_str(other);
                        }
                    }
                }
            }
            '^' => {
                i += 1;
                skip_ws(&chars, &mut i);
                if let Some(grp) = read_tex_group(&chars, &mut i) {
                    let rendered = render_tex_inline_slice(&grp);
                    out.push_str(&format_superscript(&rendered));
                }
            }
            '_' => {
                i += 1;
                skip_ws(&chars, &mut i);
                if let Some(grp) = read_tex_group(&chars, &mut i) {
                    let rendered = render_tex_inline_slice(&grp);
                    out.push_str(&format_subscript(&rendered));
                }
            }
            '{' | '}' => {
                i += 1;
            }
            '\n' | '\r' | '\t' => {
                if !out.ends_with(' ') && !out.is_empty() {
                    out.push(' ');
                }
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }

    collapse_redundant_spaces(&out)
}

fn skip_ws(chars: &[char], i: &mut usize) {
    while *i < chars.len() && chars[*i].is_whitespace() {
        *i += 1;
    }
}

fn read_optional_bracket_group(chars: &[char], i: &mut usize) -> Option<String> {
    if *i >= chars.len() || chars[*i] != '[' {
        return None;
    }
    *i += 1;
    let mut depth = 1usize;
    let mut buf = String::new();
    while *i < chars.len() && depth > 0 {
        let c = chars[*i];
        *i += 1;
        if c == '[' {
            depth += 1;
            buf.push(c);
        } else if c == ']' {
            depth -= 1;
            if depth > 0 {
                buf.push(c);
            }
        } else {
            buf.push(c);
        }
    }
    Some(buf)
}

/// Reads either a `{...}` balanced TeX group or a single TeX token (`\cmd` or single char).
fn read_tex_group(chars: &[char], i: &mut usize) -> Option<String> {
    if *i >= chars.len() {
        return None;
    }
    if chars[*i] == '{' {
        *i += 1;
        let mut depth = 1usize;
        let mut buf = String::new();
        while *i < chars.len() && depth > 0 {
            let c = chars[*i];
            *i += 1;
            if c == '\\' && *i < chars.len() {
                buf.push(c);
                buf.push(chars[*i]);
                *i += 1;
                continue;
            }
            if c == '{' {
                depth += 1;
                buf.push(c);
            } else if c == '}' {
                depth -= 1;
                if depth > 0 {
                    buf.push(c);
                }
            } else {
                buf.push(c);
            }
        }
        return Some(buf);
    }

    if chars[*i] == '\\' {
        let start = *i;
        *i += 1;
        if *i < chars.len() && chars[*i].is_ascii_alphabetic() {
            while *i < chars.len() && chars[*i].is_ascii_alphabetic() {
                *i += 1;
            }
        } else if *i < chars.len() {
            *i += 1;
        }
        return Some(chars[start..*i].iter().collect());
    }

    let ch = chars[*i];
    *i += 1;
    Some(ch.to_string())
}

fn unescape_tex_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(nc) = chars.next() {
                out.push(nc);
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn is_atomic_math(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return true;
    }
    let mut paren_depth = 0i32;
    for ch in t.chars() {
        match ch {
            '(' | '[' => paren_depth += 1,
            ')' | ']' => paren_depth -= 1,
            '+' | '-' | '=' | ' ' | '/' | '±' | '∓' if paren_depth == 0 => return false,
            _ => {}
        }
    }
    true
}

fn map_superscript_char(c: char) -> Option<char> {
    Some(match c {
        '0' => '⁰',
        '1' => '¹',
        '2' => '²',
        '3' => '³',
        '4' => '⁴',
        '5' => '⁵',
        '6' => '⁶',
        '7' => '⁷',
        '8' => '⁸',
        '9' => '⁹',
        '+' => '⁺',
        '-' => '⁻',
        '=' => '⁼',
        '(' => '⁽',
        ')' => '⁾',
        'a' => 'ᵃ',
        'b' => 'ᵇ',
        'c' => 'ᶜ',
        'd' => 'ᵈ',
        'e' => 'ᵉ',
        'f' => 'ᶠ',
        'g' => 'ᵍ',
        'h' => 'ʰ',
        'i' => 'ⁱ',
        'j' => 'ʲ',
        'k' => 'ᵏ',
        'l' => 'ˡ',
        'm' => 'ᵐ',
        'n' => 'ⁿ',
        'o' => 'ᵒ',
        'p' => 'ᵖ',
        'r' => 'ʳ',
        's' => 'ˢ',
        't' => 'ᵗ',
        'u' => 'ᵘ',
        'v' => 'ᵛ',
        'w' => 'ʷ',
        'x' => 'ˣ',
        'y' => 'ʸ',
        'z' => 'ᶻ',
        'T' => 'ᵀ',
        _ => return None,
    })
}

fn map_subscript_char(c: char) -> Option<char> {
    Some(match c {
        '0' => '₀',
        '1' => '₁',
        '2' => '₂',
        '3' => '₃',
        '4' => '₄',
        '5' => '₅',
        '6' => '₆',
        '7' => '₇',
        '8' => '₈',
        '9' => '₉',
        '+' => '₊',
        '-' => '₋',
        '=' => '₌',
        '(' => '₍',
        ')' => '₎',
        'a' => 'ₐ',
        'e' => 'ₑ',
        'h' => 'ₕ',
        'i' => 'ᵢ',
        'j' => 'ⱼ',
        'k' => 'ₖ',
        'l' => 'ₗ',
        'm' => 'ₘ',
        'n' => 'ₙ',
        'o' => 'ₒ',
        'p' => 'ₚ',
        'r' => 'ᵣ',
        's' => 'ₛ',
        't' => 'ₜ',
        'u' => 'ᵤ',
        'v' => 'ᵥ',
        'x' => 'ₓ',
        'β' => 'ᵦ',
        'γ' => 'ᵧ',
        'ρ' => 'ᵨ',
        'φ' => 'ᵩ',
        'χ' => 'ᵪ',
        _ => return None,
    })
}

fn format_superscript(rendered: &str) -> String {
    let clean = rendered.trim();
    if clean.is_empty() {
        return String::new();
    }
    let mut mapped = String::new();
    let mut all_ok = true;
    for c in clean.chars() {
        if c == ' ' {
            continue;
        }
        if let Some(sc) = map_superscript_char(c) {
            mapped.push(sc);
        } else {
            all_ok = false;
            break;
        }
    }
    if all_ok && !mapped.is_empty() {
        mapped
    } else if clean.chars().count() == 1 {
        format!("^{clean}")
    } else {
        format!("^({clean})")
    }
}

fn format_subscript(rendered: &str) -> String {
    let clean = rendered.trim();
    if clean.is_empty() {
        return String::new();
    }
    let mut mapped = String::new();
    let mut all_ok = true;
    for c in clean.chars() {
        if c == ' ' {
            continue;
        }
        if let Some(sc) = map_subscript_char(c) {
            mapped.push(sc);
        } else {
            all_ok = false;
            break;
        }
    }
    if all_ok && !mapped.is_empty() {
        mapped
    } else if clean.chars().count() == 1 {
        format!("_{clean}")
    } else {
        format!("_({clean})")
    }
}

fn map_tex_symbol(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        // Lowercase Greek
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" => "ϵ",
        "varepsilon" => "ε",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" => "θ",
        "vartheta" => "ϑ",
        "iota" => "ι",
        "kappa" => "κ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "pi" => "π",
        "varpi" => "ϖ",
        "rho" => "ρ",
        "varrho" => "ϱ",
        "sigma" => "σ",
        "varsigma" => "ς",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" => "ϕ",
        "varphi" => "φ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        // Uppercase Greek
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Xi" => "Ξ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Upsilon" => "Υ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        // Big operators & calculus
        "int" => "∫",
        "iint" => "∬",
        "iiint" => "∭",
        "oint" => "∮",
        "sum" => "∑",
        "prod" => "∏",
        "coprod" => "∐",
        "nabla" => "∇",
        "partial" => "∂",
        "infty" => "∞",
        "hbar" => "ℏ",
        "ell" => "ℓ",
        "emptyset" | "varnothing" => "∅",
        // Binary operators & relations
        "pm" => "±",
        "mp" => "∓",
        "times" => "×",
        "div" => "÷",
        "cdot" => "·",
        "circ" => "∘",
        "bullet" => "∙",
        "star" => "⋆",
        "oplus" => "⊕",
        "otimes" => "⊗",
        "leq" | "le" => "≤",
        "geq" | "ge" => "≥",
        "neq" | "ne" => "≠",
        "approx" => "≈",
        "equiv" => "≡",
        "sim" => "∼",
        "simeq" => "≃",
        "cong" => "≅",
        "propto" => "∝",
        "ll" => "≪",
        "gg" => "≫",
        "in" => "∈",
        "notin" => "∉",
        "ni" => "∋",
        "subset" => "⊂",
        "subseteq" => "⊆",
        "supset" => "⊃",
        "supseteq" => "⊇",
        "cup" => "∪",
        "cap" => "∩",
        "setminus" => "∖",
        "forall" => "∀",
        "exists" => "∃",
        "nexists" => "∄",
        "neg" | "lnot" => "¬",
        "land" | "wedge" => "∧",
        "lor" | "vee" => "∨",
        "vdash" => "⊢",
        "models" => "⊨",
        // Arrows
        "to" | "rightarrow" => "→",
        "leftarrow" => "←",
        "leftrightarrow" => "↔",
        "Rightarrow" | "implies" => "⇒",
        "Leftarrow" => "⇐",
        "Leftrightarrow" | "iff" => "⇔",
        "mapsto" => "↦",
        // Delimiters & dots
        "langle" => "⟨",
        "rangle" => "⟩",
        "dots" | "ldots" => "…",
        "cdots" => "⋯",
        "vdots" => "⋮",
        "ddots" => "⋱",
        // Standard functions
        "sin" => "sin",
        "cos" => "cos",
        "tan" => "tan",
        "cot" => "cot",
        "sec" => "sec",
        "csc" => "csc",
        "ln" => "ln",
        "log" => "log",
        "exp" => "exp",
        "lim" => "lim",
        "max" => "max",
        "min" => "min",
        "sup" => "sup",
        "inf" => "inf",
        "det" => "det",
        "dim" => "dim",
        "ker" => "ker",
        "arg" => "arg",
        _ => return None,
    })
}

fn collapse_redundant_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for ch in s.trim().chars() {
        if ch == ' ' {
            if !prev_space {
                out.push(' ');
            }
            prev_space = true;
        } else {
            prev_space = false;
            out.push(ch);
        }
    }
    out
}

/// 2D character box with an alignment baseline for vertical fractions, integrals, sums, and matrices.
#[derive(Debug, Clone)]
struct MathBox {
    rows: Vec<String>,
    width: usize,
    baseline: usize,
}

impl MathBox {
    fn from_single(text: String) -> Self {
        let w = UnicodeWidthStr::width(text.as_str());
        Self {
            rows: vec![text],
            width: w,
            baseline: 0,
        }
    }

    fn concat_horizontal(boxes: Vec<MathBox>) -> Self {
        let non_empty: Vec<MathBox> = boxes.into_iter().filter(|b| !b.rows.is_empty()).collect();
        if non_empty.is_empty() {
            return Self::from_single(String::new());
        }

        let max_above = non_empty.iter().map(|b| b.baseline).max().unwrap_or(0);
        let max_below = non_empty
            .iter()
            .map(|b| b.rows.len().saturating_sub(1 + b.baseline))
            .max()
            .unwrap_or(0);
        let total_rows = max_above + 1 + max_below;
        let mut merged_rows = vec![String::new(); total_rows];
        let mut total_w = 0usize;

        for b in non_empty {
            let top_pad = max_above - b.baseline;
            for (r, row_buf) in merged_rows.iter_mut().enumerate() {
                if r >= top_pad && r < top_pad + b.rows.len() {
                    let src = &b.rows[r - top_pad];
                    let sw = UnicodeWidthStr::width(src.as_str());
                    row_buf.push_str(src);
                    if sw < b.width {
                        row_buf.push_str(&" ".repeat(b.width - sw));
                    }
                } else {
                    row_buf.push_str(&" ".repeat(b.width));
                }
            }
            total_w += b.width;
        }

        Self {
            rows: merged_rows,
            width: total_w,
            baseline: max_above,
        }
    }
}

fn center_pad(s: &str, target_w: usize) -> String {
    let w = UnicodeWidthStr::width(s);
    if w >= target_w {
        return s.to_string();
    }
    let rem = target_w - w;
    let left = rem / 2;
    let right = rem - left;
    format!("{}{}{}", " ".repeat(left), s, " ".repeat(right))
}

/// Renders multi-line 2D display LaTeX (`$$...$$`) with aligned `pmatrix`/`bmatrix` matrices,
/// vertical 3-line fractions, stacked integral/sum bounds, and a `⎡ / ⎢ / ⎣` Cyber-Anatolian rail.
pub fn render_display_latex_lines(latex: &str, max_width: usize) -> Vec<Line<'static>> {
    let trimmed = latex.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let safe_max = max_width.max(16);
    let inner_max = safe_max.saturating_sub(5).max(8);

    // Unwrap outer \begin{aligned} / \begin{align} / \begin{align*} if present
    let unwrapped = unwrap_align_env(trimmed);
    let eq_segments = split_top_level_equations(&unwrapped);

    let mut content_rows: Vec<String> = Vec::new();
    for (idx, seg) in eq_segments.iter().enumerate() {
        if idx > 0 {
            content_rows.push(String::new());
        }
        let cleaned_seg = strip_top_level_alignment_ampersands(seg);
        let mbox = build_display_math_box(&cleaned_seg);
        for row in mbox.rows {
            content_rows.push(truncate_display_width(row.trim_end(), inner_max));
        }
    }

    // Ensure at least 3 rows so the `⎡ / ⎢ / ⎣` left bracket rail always renders cleanly
    if content_rows.is_empty() {
        content_rows.push(String::new());
    }
    if content_rows.len() == 1 {
        let only = content_rows.remove(0);
        content_rows.push(String::new());
        content_rows.push(only);
        content_rows.push(String::new());
    } else if content_rows.len() == 2 {
        content_rows.insert(0, String::new());
    }

    let header_style = Style::default()
        .fg(Color::Rgb(167, 139, 250))
        .add_modifier(Modifier::BOLD);
    let rail_style = Style::default()
        .fg(Color::Rgb(56, 189, 248))
        .add_modifier(Modifier::BOLD);
    let math_style = Style::default().fg(Color::Rgb(248, 250, 252));

    let mut lines = Vec::with_capacity(content_rows.len() + 2);
    lines.push(Line::from(vec![Span::styled("  math · LaTeX", header_style)]));

    let last_idx = content_rows.len() - 1;
    for (idx, row) in content_rows.into_iter().enumerate() {
        let bracket = if idx == 0 {
            "  ⎡ "
        } else if idx == last_idx {
            "  ⎣ "
        } else {
            "  ⎢ "
        };
        let mut spans = vec![Span::styled(bracket, rail_style)];
        if !row.is_empty() {
            spans.push(Span::styled(row, math_style));
        }
        lines.push(Line::from(spans));
    }

    lines
}

fn unwrap_align_env(s: &str) -> String {
    for env in ["aligned", "align*", "align", "gather*", "gather"] {
        let open = format!("\\begin{{{env}}}");
        let close = format!("\\end{{{env}}}");
        if let Some(rest) = s.strip_prefix(&open) {
            if let Some(inner) = rest.strip_suffix(&close) {
                return inner.trim().to_string();
            }
        }
    }
    s.to_string()
}

fn split_top_level_equations(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut env_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut i = 0usize;

    while i < chars.len() {
        if chars[i] == '{' {
            brace_depth += 1;
            cur.push('{');
            i += 1;
            continue;
        }
        if chars[i] == '}' {
            brace_depth = brace_depth.saturating_sub(1);
            cur.push('}');
            i += 1;
            continue;
        }
        if chars[i] == '\\' && i + 1 < chars.len() {
            if chars[i + 1] == '\\' && env_depth == 0 && brace_depth == 0 {
                parts.push(std::mem::take(&mut cur));
                i += 2;
                continue;
            }
            let rest: String = chars[i..].iter().take(12).collect();
            if rest.starts_with("\\begin{") {
                env_depth += 1;
            } else if rest.starts_with("\\end{") {
                env_depth = env_depth.saturating_sub(1);
            }
            cur.push(chars[i]);
            cur.push(chars[i + 1]);
            i += 2;
            continue;
        }
        cur.push(chars[i]);
        i += 1;
    }

    if !cur.trim().is_empty() || parts.is_empty() {
        parts.push(cur);
    }
    parts
}

fn strip_top_level_alignment_ampersands(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut env_depth = 0usize;
    let mut i = 0usize;

    while i < chars.len() {
        if chars[i] == '\\' {
            let rest: String = chars[i..].iter().take(12).collect();
            if rest.starts_with("\\begin{") {
                env_depth += 1;
            } else if rest.starts_with("\\end{") {
                env_depth = env_depth.saturating_sub(1);
            }
            out.push(chars[i]);
            i += 1;
            if i < chars.len() {
                out.push(chars[i]);
                i += 1;
            }
            continue;
        }
        if chars[i] == '&' && env_depth == 0 {
            i += 1;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn build_display_math_box(src: &str) -> MathBox {
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0usize;
    let mut boxes: Vec<MathBox> = Vec::new();
    let mut inline_chunk = String::new();

    let flush_chunk = |chunk: &mut String, boxes: &mut Vec<MathBox>| {
        if chunk.trim().is_empty() {
            chunk.clear();
            return;
        }
        let has_lead_sp = chunk.starts_with(char::is_whitespace) && !boxes.is_empty();
        let has_trail_sp = chunk.ends_with(char::is_whitespace);
        let mut rendered = render_inline_latex(chunk);
        chunk.clear();
        if rendered.is_empty() {
            return;
        }
        if has_lead_sp {
            rendered.insert(0, ' ');
        }
        if has_trail_sp {
            rendered.push(' ');
        }
        boxes.push(MathBox::from_single(rendered));
    };

    while i < chars.len() {
        if chars[i] == '\\' {
            let cmd_peek = peek_command(&chars, i);
            match cmd_peek.as_deref() {
                Some("begin") => {
                    let mut probe = i + 6; // after `\begin`
                    skip_ws(&chars, &mut probe);
                    if let Some(env_name) = read_tex_group(&chars, &mut probe) {
                        if let Some((body, after_idx)) = find_matching_end(&chars, probe, &env_name)
                        {
                            if matches!(
                                env_name.as_str(),
                                "pmatrix"
                                    | "bmatrix"
                                    | "Bmatrix"
                                    | "vmatrix"
                                    | "Vmatrix"
                                    | "matrix"
                                    | "cases"
                            ) {
                                flush_chunk(&mut inline_chunk, &mut boxes);
                                boxes.push(render_matrix_box(&env_name, &body));
                                i = after_idx;
                                continue;
                            }
                        }
                    }
                }
                Some(frac_cmd @ ("frac" | "dfrac" | "tfrac")) => {
                    flush_chunk(&mut inline_chunk, &mut boxes);
                    i += 1 + frac_cmd.len();
                    skip_ws(&chars, &mut i);
                    let num = read_tex_group(&chars, &mut i).unwrap_or_default();
                    skip_ws(&chars, &mut i);
                    let den = read_tex_group(&chars, &mut i).unwrap_or_default();
                    boxes.push(render_fraction_box(&num, &den));
                    continue;
                }
                Some(op_cmd @ ("int" | "iint" | "iiint" | "oint" | "sum" | "prod" | "lim")) => {
                    let mut probe = i + 1 + op_cmd.len();
                    let (sub, sup) = read_bounds(&chars, &mut probe);
                    if sub.is_some() || sup.is_some() {
                        flush_chunk(&mut inline_chunk, &mut boxes);
                        let sym = map_tex_symbol(op_cmd).unwrap_or(op_cmd);
                        boxes.push(render_big_operator_box(
                            sym,
                            sub.as_deref(),
                            sup.as_deref(),
                        ));
                        i = probe;
                        continue;
                    }
                }
                _ => {}
            }
        }

        inline_chunk.push(chars[i]);
        i += 1;
    }

    flush_chunk(&mut inline_chunk, &mut boxes);
    MathBox::concat_horizontal(boxes)
}

fn peek_command(chars: &[char], backslash_idx: usize) -> Option<String> {
    let mut k = backslash_idx + 1;
    if k >= chars.len() || !chars[k].is_ascii_alphabetic() {
        return None;
    }
    while k < chars.len() && chars[k].is_ascii_alphabetic() {
        k += 1;
    }
    Some(chars[backslash_idx + 1..k].iter().collect())
}

fn find_matching_end(chars: &[char], body_start: usize, env_name: &str) -> Option<(String, usize)> {
    let begin_pat: Vec<char> = format!("\\begin{{{env_name}}}").chars().collect();
    let end_pat: Vec<char> = format!("\\end{{{env_name}}}").chars().collect();
    let mut depth = 1usize;
    let mut pos = body_start;

    while pos < chars.len() {
        if chars[pos..].starts_with(&begin_pat) {
            depth += 1;
            pos += begin_pat.len();
            continue;
        }
        if chars[pos..].starts_with(&end_pat) {
            depth -= 1;
            if depth == 0 {
                let body: String = chars[body_start..pos].iter().collect();
                return Some((body, pos + end_pat.len()));
            }
            pos += end_pat.len();
            continue;
        }
        pos += 1;
    }
    None
}

fn read_bounds(chars: &[char], i: &mut usize) -> (Option<String>, Option<String>) {
    let mut sub = None;
    let mut sup = None;
    for _ in 0..2 {
        let saved = *i;
        skip_ws(chars, i);
        if *i < chars.len() && chars[*i] == '_' && sub.is_none() {
            *i += 1;
            skip_ws(chars, i);
            sub = read_tex_group(chars, i);
        } else if *i < chars.len() && chars[*i] == '^' && sup.is_none() {
            *i += 1;
            skip_ws(chars, i);
            sup = read_tex_group(chars, i);
        } else {
            *i = saved;
            break;
        }
    }
    (sub, sup)
}

fn render_fraction_box(num: &str, den: &str) -> MathBox {
    let n_str = render_inline_latex(num);
    let d_str = render_inline_latex(den);
    let w = UnicodeWidthStr::width(n_str.as_str())
        .max(UnicodeWidthStr::width(d_str.as_str()))
        .saturating_add(2)
        .max(3);
    let row0 = format!(" {} ", center_pad(&n_str, w));
    let row1 = format!(" {} ", "─".repeat(w));
    let row2 = format!(" {} ", center_pad(&d_str, w));
    MathBox {
        rows: vec![row0, row1, row2],
        width: w + 2,
        baseline: 1,
    }
}

fn render_big_operator_box(sym: &str, sub: Option<&str>, sup: Option<&str>) -> MathBox {
    let sup_s = sup.map(render_inline_latex).unwrap_or_default();
    let sub_s = sub.map(render_inline_latex).unwrap_or_default();
    let w = UnicodeWidthStr::width(sym)
        .max(UnicodeWidthStr::width(sup_s.as_str()))
        .max(UnicodeWidthStr::width(sub_s.as_str()))
        .max(1);

    let r0 = format!("{} ", center_pad(&sup_s, w));
    let r1 = format!("{} ", center_pad(sym, w));
    let r2 = format!("{} ", center_pad(&sub_s, w));
    MathBox {
        rows: vec![r0, r1, r2],
        width: w + 1,
        baseline: 1,
    }
}

fn render_matrix_box(env_name: &str, body: &str) -> MathBox {
    let raw_rows: Vec<&str> = body
        .split("\\\\")
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .collect();
    if raw_rows.is_empty() {
        return MathBox::from_single("[]".to_string());
    }

    let grid: Vec<Vec<String>> = raw_rows
        .iter()
        .map(|row| row.split('&').map(render_inline_latex).collect())
        .collect();

    let col_count = grid.iter().map(Vec::len).max().unwrap_or(1);
    let mut col_widths = vec![1usize; col_count];
    for row in &grid {
        for (c, cell) in row.iter().enumerate() {
            col_widths[c] = col_widths[c].max(UnicodeWidthStr::width(cell.as_str()));
        }
    }

    let nrows = grid.len();
    let mut out_rows = Vec::with_capacity(nrows);

    for (r_idx, row) in grid.iter().enumerate() {
        let mut inner = String::new();
        for (c_idx, &cw) in col_widths.iter().enumerate() {
            if c_idx > 0 {
                inner.push_str("  ");
            }
            let cell = row.get(c_idx).map(String::as_str).unwrap_or("");
            inner.push_str(&center_pad(cell, cw));
        }

        let (l_delim, r_delim) = matrix_delimiters(env_name, r_idx, nrows);
        out_rows.push(format!("{l_delim} {inner} {r_delim}"));
    }

    let box_w = out_rows
        .first()
        .map(|s| UnicodeWidthStr::width(s.as_str()))
        .unwrap_or(0);
    MathBox {
        rows: out_rows,
        width: box_w,
        baseline: (nrows - 1) / 2,
    }
}

fn matrix_delimiters(env_name: &str, r_idx: usize, nrows: usize) -> (&'static str, &'static str) {
    match env_name {
        "pmatrix" => {
            if nrows == 1 {
                ("(", ")")
            } else if r_idx == 0 {
                ("⎛", "⎞")
            } else if r_idx + 1 == nrows {
                ("⎝", "⎠")
            } else {
                ("⎜", "⎟")
            }
        }
        "bmatrix" => {
            if nrows == 1 {
                ("[", "]")
            } else if r_idx == 0 {
                ("⎡", "⎤")
            } else if r_idx + 1 == nrows {
                ("⎣", "⎦")
            } else {
                ("⎢", "⎥")
            }
        }
        "Bmatrix" => {
            if nrows == 1 {
                ("{", "}")
            } else if r_idx == 0 {
                ("⎧", "⎫")
            } else if r_idx + 1 == nrows {
                ("⎩", "⎭")
            } else {
                ("⎨", "⎬")
            }
        }
        "vmatrix" => ("│", "│"),
        "Vmatrix" => ("‖", "‖"),
        "cases" => {
            if nrows == 1 {
                ("{", "")
            } else if r_idx == 0 {
                ("⎧", "")
            } else if r_idx + 1 == nrows {
                ("⎩", "")
            } else {
                ("⎨", "")
            }
        }
        _ => (" ", " "),
    }
}

fn truncate_display_width(s: &str, max_w: usize) -> String {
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

// ============================================================================
// OSC-8 Clickable Terminal Hyperlinks
// ============================================================================

/// Formats an OSC-8 clickable terminal hyperlink (`\x1b]8;;{url}\x1b\\{text}\x1b]8;;\x1b\\`).
pub fn format_osc8_link(url: &str, text: &str) -> String {
    format!("\x1b]8;;{url}\x1b\\{text}\x1b]8;;\x1b\\")
}

/// Builds a normalized `file://` URI for `rel_path` inside `workspace`, with optional `#L{line}`.
pub fn file_line_uri(workspace: &Path, rel_path: &str, line: Option<usize>) -> String {
    let candidate = Path::new(rel_path);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        workspace.join(candidate)
    };

    let mut clean = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            other => clean.push(other.as_os_str()),
        }
    }

    let raw_str = clean.to_string_lossy().replace('\\', "/");
    let encoded_path = raw_str.replace(' ', "%20");
    let prefix = if encoded_path.starts_with('/') {
        "file://"
    } else {
        "file:///"
    };

    match line {
        Some(ln) => format!("{prefix}{encoded_path}#L{ln}"),
        None => format!("{prefix}{encoded_path}"),
    }
}

// ============================================================================
// Analytical 3D SDF Raymarched Torus Idle Animation (`donut.js`-inspired)
// ============================================================================

#[derive(Clone, Copy)]
struct Vec3 {
    x: f64,
    y: f64,
    z: f64,
}

impl Vec3 {
    fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    fn dot(self, rhs: Self) -> f64 {
        self.x * rhs.x + self.y * rhs.y + self.z * rhs.z
    }

    fn length(self) -> f64 {
        self.dot(self).sqrt()
    }

    fn normalize(self) -> Self {
        let len = self.length().max(1e-12);
        Self::new(self.x / len, self.y / len, self.z / len)
    }

    fn rotate_x(self, angle: f64) -> Self {
        let (s, c) = angle.sin_cos();
        Self::new(self.x, self.y * c - self.z * s, self.y * s + self.z * c)
    }

    fn rotate_z(self, angle: f64) -> Self {
        let (s, c) = angle.sin_cos();
        Self::new(self.x * c - self.y * s, self.x * s + self.y * c, self.z)
    }
}

/// Renders a deterministic, zero-shimmer 3D SDF raymarched torus frame (`R1 = 1.0`, `R2 = 2.0`),
/// aspect-corrected for 1:2 terminal character cells and shaded with the Cyber-Anatolian palette
/// (warm gold highlights -> electric cyan midtones -> deep violet shadows).
pub fn render_torus_idle_frame(t_secs: f64, width: usize, height: usize) -> Vec<Line<'static>> {
    if width == 0 || height == 0 {
        return Vec::new();
    }

    const R1: f64 = 1.0;
    const R2: f64 = 2.0;
    const BOUND_R2: f64 = (R1 + R2 + 0.15) * (R1 + R2 + 0.15);
    const LUM_RAMP: &[char] = &['.', ',', '-', '~', ':', ';', '=', '!', '*', '#', '$', '@'];

    // Deterministic rotation angles with initial perspective tilt so t=0 already shows the 3D ring
    let ang_x = 0.62 + t_secs * 0.95;
    let ang_z = 0.35 + t_secs * 0.52;

    let ro = Vec3::new(0.0, 0.0, -7.2);
    let light_dir = Vec3::new(-0.55, 0.70, -0.46).normalize();

    // Physical viewport normalization honoring 1:2 terminal character width:height ratio
    let phys_w = width as f64;
    let phys_h = (height as f64) * 2.0;
    let half_min = (phys_w.min(phys_h) * 0.5).max(1.0);

    let mut lines = Vec::with_capacity(height);

    for row in 0..height {
        let v = (phys_h * 0.5 - ((row as f64) + 0.5) * 2.0) / half_min;
        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut space_run = 0usize;

        for col in 0..width {
            let u = ((col as f64) + 0.5 - phys_w * 0.5) / half_min;
            let rd = Vec3::new(u, v, 1.85).normalize();

            // Ray vs bounding-sphere fast rejection
            let b = ro.dot(rd);
            let c = ro.dot(ro) - BOUND_R2;
            let disc = b * b - c;
            if disc <= 0.0 {
                space_run += 1;
                continue;
            }

            let sqrt_disc = disc.sqrt();
            let mut t = (-b - sqrt_disc).max(0.0);
            let t_max = -b + sqrt_disc;
            let mut hit_local: Option<Vec3> = None;

            for _ in 0..42 {
                if t > t_max {
                    break;
                }
                let p_world = Vec3::new(ro.x + rd.x * t, ro.y + rd.y * t, ro.z + rd.z * t);
                let p_local = p_world.rotate_z(-ang_z).rotate_x(-ang_x);

                let q_xy = (p_local.x * p_local.x + p_local.y * p_local.y).sqrt() - R2;
                let dist = (q_xy * q_xy + p_local.z * p_local.z).sqrt() - R1;

                if dist < 0.002 {
                    hit_local = Some(p_local);
                    break;
                }
                t += dist.max(0.01);
            }

            let Some(p_loc) = hit_local else {
                space_run += 1;
                continue;
            };

            if space_run > 0 {
                spans.push(Span::raw(" ".repeat(space_run)));
                space_run = 0;
            }

            // Exact analytical gradient of torus SDF in local space -> rotated back to world space
            let ring_r = (p_loc.x * p_loc.x + p_loc.y * p_loc.y).sqrt().max(1e-9);
            let factor = 1.0 - R2 / ring_r;
            let n_local = Vec3::new(p_loc.x * factor, p_loc.y * factor, p_loc.z).normalize();
            let n_world = n_local.rotate_x(ang_x).rotate_z(ang_z).normalize();

            let view_dir = Vec3::new(-rd.x, -rd.y, -rd.z);
            let half_vec = Vec3::new(
                light_dir.x + view_dir.x,
                light_dir.y + view_dir.y,
                light_dir.z + view_dir.z,
            )
            .normalize();

            let diff = n_world.dot(light_dir).max(0.0);
            let spec = n_world.dot(half_vec).max(0.0).powi(18);
            let rim = (1.0 - n_world.dot(view_dir).max(0.0)).powi(3) * 0.22;
            let lum = (0.10 + 0.68 * diff + 0.36 * spec + rim).clamp(0.0, 1.0);

            let glyph_idx = ((lum * ((LUM_RAMP.len() - 1) as f64)).round() as usize)
                .min(LUM_RAMP.len() - 1);
            let glyph = LUM_RAMP[glyph_idx];
            let color = torus_palette_color(lum);

            spans.push(Span::styled(glyph.to_string(), Style::default().fg(color)));
        }

        if space_run > 0 {
            spans.push(Span::raw(" ".repeat(space_run)));
        }

        lines.push(Line::from(spans));
    }

    lines
}

fn torus_palette_color(lum: f64) -> Color {
    // Deep Anatolian Violet (96, 62, 178) -> Electric Cyan (56, 189, 248) -> Warm Gold (253, 210, 72)
    let lerp = |a: u8, b: u8, t: f64| -> u8 {
        ((f64::from(a) + (f64::from(b) - f64::from(a)) * t).round()).clamp(0.0, 255.0) as u8
    };
    if lum < 0.48 {
        let t = (lum / 0.48).clamp(0.0, 1.0);
        Color::Rgb(lerp(96, 56, t), lerp(62, 189, t), lerp(178, 248, t))
    } else {
        let t = ((lum - 0.48) / 0.52).clamp(0.0, 1.0);
        Color::Rgb(lerp(56, 253, t), lerp(189, 210, t), lerp(248, 72, t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line_plain(line: &Line<'_>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn detects_graphics_protocols_accurately() {
        assert_eq!(
            detect_graphics_protocol_from_env(Some("xterm-kitty"), None, Some("1"), None),
            GraphicsProtocol::Kitty
        );
        assert_eq!(
            detect_graphics_protocol_from_env(Some("xterm-256color"), Some("ghostty"), None, Some("/Applications/Ghostty.app")),
            GraphicsProtocol::Kitty
        );
        assert_eq!(
            detect_graphics_protocol_from_env(Some("xterm-256color"), Some("iTerm.app"), None, None),
            GraphicsProtocol::ITerm2
        );
        assert_eq!(
            detect_graphics_protocol_from_env(Some("xterm-256color"), Some("WezTerm"), None, None),
            GraphicsProtocol::ITerm2
        );
        assert_eq!(
            detect_graphics_protocol_from_env(Some("xterm-256color"), Some("Apple_Terminal"), None, None),
            GraphicsProtocol::UnicodeHalfBlock
        );
        assert_eq!(
            detect_graphics_protocol_from_env(None, None, None, None),
            GraphicsProtocol::UnicodeHalfBlock
        );
    }

    #[test]
    fn encodes_kitty_multi_chunk_and_iterm2_inline_sequences() {
        let small = b"\x89PNG\r\n\x1a\ntiny";
        let single = encode_kitty_png(small, 40, 12);
        assert!(single.starts_with("\x1b_Ga=T,f=100,c=40,r=12,m=0;"));
        assert!(single.ends_with("\x1b\\"));

        // 4000 raw bytes -> 5336 base64 chars -> 2 chunks (m=1 then m=0)
        let large = vec![0xABu8; 4000];
        let multi = encode_kitty_png(&large, 80, 24);
        let frames: Vec<&str> = multi.split("\x1b\\").filter(|s| !s.is_empty()).collect();
        assert_eq!(frames.len(), 2);
        assert!(frames[0].starts_with("\x1b_Ga=T,f=100,c=80,r=24,m=1;"));
        assert!(frames[1].starts_with("\x1b_Ga=T,f=100,c=80,r=24,m=0;"));

        let iterm = encode_iterm2_inline_image(small, "mimari_şema.png", 60, 20);
        assert!(iterm.starts_with("\x1b]1337;File=name="));
        assert!(iterm.contains(";size=12;width=60;height=20;preserveAspectRatio=1;inline=1:"));
        assert!(iterm.ends_with('\x07'));
    }

    #[test]
    fn renders_rgba_halfblocks_with_exact_rgb_pairs() {
        // 2x2 RGBA image: top row Red, bottom row Blue -> 1 terminal row of 2 `▀` cells
        let rgba: [u8; 16] = [
            255, 0, 0, 255, 255, 0, 0, 255, // row 0
            0, 0, 255, 255, 0, 0, 255, 255, // row 1
        ];
        let lines = render_rgba_halfblocks(&rgba, 2, 2, 10, 10);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].spans.len(), 2);
        assert_eq!(lines[0].spans[0].content.as_ref(), "▀");
        assert_eq!(lines[0].spans[0].style.fg, Some(Color::Rgb(255, 0, 0)));
        assert_eq!(lines[0].spans[0].style.bg, Some(Color::Rgb(0, 0, 255)));
    }

    #[test]
    fn parses_png_jpeg_gif_and_webp_dimensions() {
        // PNG 1920x1080
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&1920u32.to_be_bytes());
        png.extend_from_slice(&1080u32.to_be_bytes());
        assert_eq!(inspect_image_dimensions(&png), Some((1920, 1080, "PNG")));

        // GIF 320x240
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&320u16.to_le_bytes());
        gif.extend_from_slice(&240u16.to_le_bytes());
        assert_eq!(inspect_image_dimensions(&gif), Some((320, 240, "GIF")));

        // WebP VP8X 1440x1000
        let mut webp_x = Vec::new();
        webp_x.extend_from_slice(b"RIFF");
        webp_x.extend_from_slice(&22u32.to_le_bytes());
        webp_x.extend_from_slice(b"WEBP");
        webp_x.extend_from_slice(b"VP8X");
        webp_x.extend_from_slice(&10u32.to_le_bytes());
        webp_x.extend_from_slice(&[0, 0, 0, 0]); // flags + reserved
        let w_minus_1 = 1439u32.to_le_bytes();
        let h_minus_1 = 999u32.to_le_bytes();
        webp_x.extend_from_slice(&w_minus_1[0..3]);
        webp_x.extend_from_slice(&h_minus_1[0..3]);
        assert_eq!(
            inspect_image_dimensions(&webp_x),
            Some((1440, 1000, "WebP"))
        );

        // WebP VP8L 800x600
        let mut webp_l = Vec::new();
        webp_l.extend_from_slice(b"RIFF");
        webp_l.extend_from_slice(&17u32.to_le_bytes());
        webp_l.extend_from_slice(b"WEBP");
        webp_l.extend_from_slice(b"VP8L");
        webp_l.extend_from_slice(&5u32.to_le_bytes());
        webp_l.push(0x2F);
        let packed = (800u32 - 1) | ((600u32 - 1) << 14);
        webp_l.extend_from_slice(&packed.to_le_bytes());
        assert_eq!(inspect_image_dimensions(&webp_l), Some((800, 600, "WebP")));

        // WebP VP8 (lossy) 640x480
        let mut webp_lossy = Vec::new();
        webp_lossy.extend_from_slice(b"RIFF");
        webp_lossy.extend_from_slice(&22u32.to_le_bytes());
        webp_lossy.extend_from_slice(b"WEBP");
        webp_lossy.extend_from_slice(b"VP8 ");
        webp_lossy.extend_from_slice(&10u32.to_le_bytes());
        webp_lossy.extend_from_slice(&[0x90, 0x01, 0x00]); // keyframe tag
        webp_lossy.extend_from_slice(&[0x9D, 0x01, 0x2A]); // VP8 start code
        webp_lossy.extend_from_slice(&640u16.to_le_bytes());
        webp_lossy.extend_from_slice(&480u16.to_le_bytes());
        assert_eq!(
            inspect_image_dimensions(&webp_lossy),
            Some((640, 480, "WebP"))
        );
        assert_eq!(
            format_image_badge(1440, 1000, "WebP"),
            "[🖼 Görsel: 1440×1000 WebP · Option+Shift+I gizle]"
        );

        // JPEG SOF0 1280x720
        let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xC0];
        jpg.extend_from_slice(&11u16.to_be_bytes());
        jpg.push(8); // precision
        jpg.extend_from_slice(&720u16.to_be_bytes());
        jpg.extend_from_slice(&1280u16.to_be_bytes());
        jpg.extend_from_slice(&[3, 0, 0, 0]);
        assert_eq!(inspect_image_dimensions(&jpg), Some((1280, 720, "JPEG")));
    }

    #[test]
    fn renders_inline_latex_euler_gaussian_and_maxwell() {
        // Euler's identity
        let euler = render_inline_latex(r"e^{i\pi} + 1 = 0");
        assert_eq!(euler, "e^(iπ) + 1 = 0");

        // Gaussian integral
        let gauss = render_inline_latex(r"\int_{-\infty}^{\infty} e^{-x^2} dx = \sqrt{\pi}");
        assert!(gauss.contains('∫'));
        assert!(gauss.contains("∞"));
        assert!(gauss.contains("√(π)"));

        // Fractions & blackboard bold & Maxwell divergence
        let maxwell = render_inline_latex(r"\nabla \cdot \mathbf{E} = \frac{\rho}{\varepsilon_0}, \quad x \in \mathbb{R}^n");
        assert!(maxwell.contains("∇ · E = ρ/ε₀"));
        assert!(maxwell.contains("x ∈ ℝⁿ"));

        let compound_frac = render_inline_latex(r"\frac{a + b}{c - d}");
        assert_eq!(compound_frac, "(a + b)/(c - d)");
    }

    #[test]
    fn renders_2d_display_latex_matrices_fractions_and_integrals() {
        let matrix_tex = r"A = \begin{pmatrix} \alpha & \beta \\ \gamma & \delta \end{pmatrix}, \quad B = \begin{bmatrix} 1 & 0 \\ 0 & 1 \end{bmatrix}";
        let lines = render_display_latex_lines(matrix_tex, 80);
        let text: Vec<String> = lines.iter().map(line_plain).collect();
        assert_eq!(text[0], "  math · LaTeX");
        assert!(text.iter().any(|l| l.contains('⎡')));
        assert!(text.iter().any(|l| l.contains('⎢')));
        assert!(text.iter().any(|l| l.contains('⎣')));
        assert!(text.iter().any(|l| l.contains('⎛') && l.contains('⎞')));
        assert!(text.iter().any(|l| l.contains('⎝') && l.contains('⎠')));

        let gauss_display = r"\int_{-\infty}^{\infty} e^{-x^2} dx = \frac{\sqrt{4\pi}}{2}";
        let glines = render_display_latex_lines(gauss_display, 80);
        let gtext: Vec<String> = glines.iter().map(line_plain).collect();
        assert!(gtext.iter().any(|l| l.contains('∫') && l.contains('─')));

        let maxwell_display = r"\sum_{k=1}^{n} k = \frac{n(n+1)}{2} \\ \nabla \times \mathbf{B} = \mu_0 \mathbf{J} + \mu_0 \varepsilon_0 \frac{\partial \mathbf{E}}{\partial t}";
        let mlines = render_display_latex_lines(maxwell_display, 80);
        let mtext: Vec<String> = mlines.iter().map(line_plain).collect();
        assert!(mtext.iter().any(|l| l.contains('∑')));
        assert!(mtext.iter().any(|l| l.contains("∇ × B")));
        assert!(mtext.iter().any(|l| l.contains("∂E")));
    }

    #[test]
    fn formats_osc8_hyperlinks_and_file_uris() {
        let link = format_osc8_link("https://korkut.dev", "Korkut Belgeleri");
        assert_eq!(
            link,
            "\x1b]8;;https://korkut.dev\x1b\\Korkut Belgeleri\x1b]8;;\x1b\\"
        );

        let uri = file_line_uri(
            Path::new("/Users/zencefilefendi/Korkut_Terminal"),
            "src/graphics.rs",
            Some(42),
        );
        assert_eq!(
            uri,
            "file:///Users/zencefilefendi/Korkut_Terminal/src/graphics.rs#L42"
        );
    }

    #[test]
    fn renders_deterministic_3d_torus_frames_within_bounds() {
        let f0 = render_torus_idle_frame(0.0, 48, 20);
        let f0_again = render_torus_idle_frame(0.0, 48, 20);
        let f1 = render_torus_idle_frame(1.2, 48, 20);

        assert_eq!(f0.len(), 20);
        for line in &f0 {
            let s = line_plain(line);
            assert_eq!(UnicodeWidthStr::width(s.as_str()), 48);
        }

        let dump0: Vec<String> = f0.iter().map(line_plain).collect();
        let dump0_b: Vec<String> = f0_again.iter().map(line_plain).collect();
        let dump1: Vec<String> = f1.iter().map(line_plain).collect();
        assert_eq!(dump0, dump0_b, "SDF raymarching must be 100% deterministic");
        assert_ne!(dump0, dump1, "Rotating torus must evolve over time");
        assert!(dump0.iter().any(|r| r.chars().any(|c| c != ' ')));
    }
}
