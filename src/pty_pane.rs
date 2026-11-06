//! Korkut v2.0 Persistent Embedded PTY Terminal Emulator (`openpty` + VT100 Screen).

use crate::sandbox::scrub_env_vars;
use anstyle_parse::{ DefaultCharAccumulator, Params, Parser, Perform };
use anyhow::{ Context, Result, bail };
use crossterm::event::{ KeyCode, KeyEvent, KeyEventKind, KeyModifiers };
use ratatui::style::{ Color, Modifier, Style };
use ratatui::text::{ Line, Span };
use std::collections::VecDeque;
use std::fs::File;
use std::io::{ ErrorKind, Read, Write };
use std::os::fd::{ AsRawFd, FromRawFd, OwnedFd };
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{ Child, Command, Stdio };
use std::sync::mpsc::{ self, Receiver };
use std::thread::JoinHandle;
use std::time::{ Duration, Instant };
use unicode_width::UnicodeWidthChar;

const MAX_SCROLLBACK_LINES: usize = 2_000;
const WIDE_CONTINUATION_CHAR: char = '\0';

/// A single styled character cell inside `PtyScreen`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtyCell {
    pub ch: char,
    pub fg: Color,
    pub bg: Color,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub dim: bool,
}

impl Default for PtyCell {
    fn default() -> Self {
        Self {
            ch: ' ',
            fg: Color::Reset,
            bg: Color::Reset,
            bold: false,
            italic: false,
            underline: false,
            inverse: false,
            dim: false,
        }
    }
}

impl PtyCell {
    fn blank_with_bg(bg: Color) -> Self {
        Self {
            bg,
            ..Self::default()
        }
    }

    pub fn to_ratatui_style(&self) -> Style {
        let mut style = Style::default().fg(self.fg).bg(self.bg);
        let mut mods = Modifier::empty();
        if self.bold {
            mods |= Modifier::BOLD;
        }
        if self.dim {
            mods |= Modifier::DIM;
        }
        if self.italic {
            mods |= Modifier::ITALIC;
        }
        if self.underline {
            mods |= Modifier::UNDERLINED;
        }
        if self.inverse {
            mods |= Modifier::REVERSED;
        }
        if !mods.is_empty() {
            style = style.add_modifier(mods);
        }
        style
    }
}

#[derive(Debug, Clone, Copy)]
struct PenAttrs {
    fg: Color,
    bg: Color,
    bold: bool,
    italic: bool,
    underline: bool,
    inverse: bool,
    dim: bool,
}

impl Default for PenAttrs {
    fn default() -> Self {
        Self {
            fg: Color::Reset,
            bg: Color::Reset,
            bold: false,
            italic: false,
            underline: false,
            inverse: false,
            dim: false,
        }
    }
}

impl PenAttrs {
    fn into_cell(self, ch: char) -> PtyCell {
        PtyCell {
            ch,
            fg: self.fg,
            bg: self.bg,
            bold: self.bold,
            italic: self.italic,
            underline: self.underline,
            inverse: self.inverse,
            dim: self.dim,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct SavedCursor {
    col: u16,
    row: u16,
    attrs: PenAttrs,
    pending_wrap: bool,
}

struct ScreenState {
    cols: u16,
    rows: u16,
    primary_grid: Vec<Vec<PtyCell>>,
    alt_grid: Vec<Vec<PtyCell>>,
    scrollback: VecDeque<Vec<PtyCell>>,
    alt_active: bool,
    cursor_col: u16,
    cursor_row: u16,
    pending_wrap: bool,
    attrs: PenAttrs,
    saved_primary: SavedCursor,
    saved_alt: SavedCursor,
    scroll_top: u16,
    scroll_bottom: u16,
}

impl ScreenState {
    fn new(cols: u16, rows: u16) -> Self {
        let cols = cols.max(1);
        let rows = rows.max(1);
        Self {
            cols,
            rows,
            primary_grid: make_grid(cols, rows),
            alt_grid: make_grid(cols, rows),
            scrollback: VecDeque::new(),
            alt_active: false,
            cursor_col: 0,
            cursor_row: 0,
            pending_wrap: false,
            attrs: PenAttrs::default(),
            saved_primary: SavedCursor::default(),
            saved_alt: SavedCursor::default(),
            scroll_top: 0,
            scroll_bottom: rows - 1,
        }
    }

    fn active_grid(&self) -> &[Vec<PtyCell>] {
        if self.alt_active {
            &self.alt_grid
        } else {
            &self.primary_grid
        }
    }

    fn active_grid_mut(&mut self) -> &mut Vec<Vec<PtyCell>> {
        if self.alt_active {
            &mut self.alt_grid
        } else {
            &mut self.primary_grid
        }
    }

    fn push_scrollback(&mut self, line: Vec<PtyCell>) {
        if self.scrollback.len() >= MAX_SCROLLBACK_LINES {
            self.scrollback.pop_front();
        }
        self.scrollback.push_back(line);
    }

    fn scroll_up_region(&mut self, top: usize, bottom: usize, count: usize) {
        if top > bottom || bottom >= self.rows as usize {
            return;
        }
        let blank_bg = self.attrs.bg;
        let cols = self.cols as usize;

        for _ in 0..count {
            if self.alt_active {
                let _ = self.alt_grid.remove(top);
                self.alt_grid
                    .insert(bottom, vec![PtyCell::blank_with_bg(blank_bg); cols]);
            } else {
                let evicted = self.primary_grid.remove(top);
                if top == 0 {
                    self.push_scrollback(evicted);
                }
                self.primary_grid
                    .insert(bottom, vec![PtyCell::blank_with_bg(blank_bg); cols]);
            }
        }
    }

    fn scroll_down_region(&mut self, top: usize, bottom: usize, count: usize) {
        if top > bottom || bottom >= self.rows as usize {
            return;
        }
        let blank_bg = self.attrs.bg;
        let cols = self.cols as usize;
        let grid = self.active_grid_mut();

        for _ in 0..count {
            let _ = grid.remove(bottom);
            grid.insert(top, vec![PtyCell::blank_with_bg(blank_bg); cols]);
        }
    }

    fn linefeed(&mut self) {
        self.pending_wrap = false;
        if self.cursor_row == self.scroll_bottom {
            let top = self.scroll_top as usize;
            let bottom = self.scroll_bottom as usize;
            self.scroll_up_region(top, bottom, 1);
        } else if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
        }
    }

    fn reverse_index(&mut self) {
        self.pending_wrap = false;
        if self.cursor_row == self.scroll_top {
            let top = self.scroll_top as usize;
            let bottom = self.scroll_bottom as usize;
            self.scroll_down_region(top, bottom, 1);
        } else {
            self.cursor_row = self.cursor_row.saturating_sub(1);
        }
    }

    fn save_cursor(&mut self) {
        let saved = SavedCursor {
            col: self.cursor_col,
            row: self.cursor_row,
            attrs: self.attrs,
            pending_wrap: self.pending_wrap,
        };
        if self.alt_active {
            self.saved_alt = saved;
        } else {
            self.saved_primary = saved;
        }
    }

    fn restore_cursor(&mut self) {
        let saved = if self.alt_active {
            self.saved_alt
        } else {
            self.saved_primary
        };
        self.cursor_col = saved.col.min(self.cols.saturating_sub(1));
        self.cursor_row = saved.row.min(self.rows.saturating_sub(1));
        self.attrs = saved.attrs;
        self.pending_wrap = saved.pending_wrap;
    }

    fn enter_alt_screen(&mut self, save_cursor: bool) {
        if save_cursor && !self.alt_active {
            self.save_cursor();
        }
        self.alt_active = true;
        self.alt_grid = make_grid(self.cols, self.rows);
        self.cursor_col = 0;
        self.cursor_row = 0;
        self.pending_wrap = false;
        self.scroll_top = 0;
        self.scroll_bottom = self.rows.saturating_sub(1);
    }

    fn exit_alt_screen(&mut self, restore_cursor: bool) {
        if self.alt_active {
            self.alt_active = false;
            self.scroll_top = 0;
            self.scroll_bottom = self.rows.saturating_sub(1);
            if restore_cursor {
                self.restore_cursor();
            } else {
                self.cursor_col = self.cursor_col.min(self.cols.saturating_sub(1));
                self.cursor_row = self.cursor_row.min(self.rows.saturating_sub(1));
                self.pending_wrap = false;
            }
        }
    }

    fn clear_wide_neighbor_before_write(&mut self, row: usize, col: usize) {
        let cols = self.cols as usize;
        let grid = self.active_grid_mut();
        if row >= grid.len() || col >= cols {
            return;
        }
        // Overwriting the right half of a wide char blanks its left half.
        if grid[row][col].ch == WIDE_CONTINUATION_CHAR && col > 0 {
            grid[row][col - 1].ch = ' ';
        }
        // Overwriting the left half of a wide char blanks its right continuation cell.
        if col + 1 < cols && grid[row][col + 1].ch == WIDE_CONTINUATION_CHAR {
            grid[row][col + 1].ch = ' ';
        }
    }

    fn put_char(&mut self, c: char) {
        let width = UnicodeWidthChar::width(c).unwrap_or(0);
        if width == 0 {
            return;
        }

        if self.pending_wrap {
            self.cursor_col = 0;
            self.linefeed();
        }

        // If a 2-column glyph cannot fit on the last column, wrap first (if cols >= 2).
        if width == 2 && self.cols >= 2 && self.cursor_col + 1 >= self.cols {
            let r = self.cursor_row as usize;
            let last_col = self.cursor_col as usize;
            let bg = self.attrs.bg;
            self.clear_wide_neighbor_before_write(r, last_col);
            self.active_grid_mut()[r][last_col] = PtyCell::blank_with_bg(bg);
            self.cursor_col = 0;
            self.linefeed();
        }

        let r = self.cursor_row as usize;
        let col = self.cursor_col as usize;
        let attrs = self.attrs;

        self.clear_wide_neighbor_before_write(r, col);
        if width == 2 && col + 1 < self.cols as usize {
            self.clear_wide_neighbor_before_write(r, col + 1);
            let grid = self.active_grid_mut();
            grid[r][col] = attrs.into_cell(c);
            grid[r][col + 1] = attrs.into_cell(WIDE_CONTINUATION_CHAR);

            if self.cursor_col + 2 >= self.cols {
                self.cursor_col = self.cols - 1;
                self.pending_wrap = true;
            } else {
                self.cursor_col += 2;
            }
        } else {
            self.active_grid_mut()[r][col] = attrs.into_cell(c);
            if self.cursor_col + 1 >= self.cols {
                self.pending_wrap = true;
            } else {
                self.cursor_col += 1;
            }
        }
    }

    fn erase_in_display(&mut self, mode: u16) {
        let blank = PtyCell::blank_with_bg(self.attrs.bg);
        let rows = self.rows as usize;
        let cols = self.cols as usize;
        let cur_r = (self.cursor_row as usize).min(rows.saturating_sub(1));
        let cur_c = (self.cursor_col as usize).min(cols.saturating_sub(1));

        match mode {
            0 => {
                let grid = self.active_grid_mut();
                for cell in &mut grid[cur_r][cur_c..cols] {
                    *cell = blank;
                }
                for row in &mut grid[cur_r + 1..rows] {
                    row.fill(blank);
                }
            }
            1 => {
                let grid = self.active_grid_mut();
                for row in &mut grid[..cur_r] {
                    row.fill(blank);
                }
                for cell in &mut grid[cur_r][..=cur_c] {
                    *cell = blank;
                }
            }
            2 => {
                for row in self.active_grid_mut() {
                    row.fill(blank);
                }
            }
            3 => {
                for row in self.active_grid_mut() {
                    row.fill(blank);
                }
                if !self.alt_active {
                    self.scrollback.clear();
                }
            }
            _ => {}
        }
    }

    fn erase_in_line(&mut self, mode: u16) {
        let blank = PtyCell::blank_with_bg(self.attrs.bg);
        let cols = self.cols as usize;
        let cur_r = (self.cursor_row as usize).min((self.rows as usize).saturating_sub(1));
        let cur_c = (self.cursor_col as usize).min(cols.saturating_sub(1));
        let row = &mut self.active_grid_mut()[cur_r];

        match mode {
            0 => row[cur_c..cols].fill(blank),
            1 => row[..=cur_c].fill(blank),
            2 => row.fill(blank),
            _ => {}
        }
    }

    fn apply_sgr(&mut self, params: &Params) {
        if params.is_empty() {
            self.attrs = PenAttrs::default();
            return;
        }

        let subs: Vec<&[u16]> = params.iter().collect();
        let mut idx = 0;

        while idx < subs.len() {
            let sub = subs[idx];
            let code = sub.first().copied().unwrap_or(0);

            // Handle colon-delimited SGR subparameters (e.g. `38:5:n` or `38:2:r:g:b` or `38:2:cs:r:g:b`)
            if sub.len() > 1 && (code == 38 || code == 48) {
                if let Some(color) = parse_colon_extended_color(sub) {
                    if code == 38 {
                        self.attrs.fg = color;
                    } else {
                        self.attrs.bg = color;
                    }
                }
                idx += 1;
                continue;
            }

            match code {
                0 => self.attrs = PenAttrs::default(),
                1 => self.attrs.bold = true,
                2 => self.attrs.dim = true,
                3 => self.attrs.italic = true,
                4 => self.attrs.underline = true,
                7 => self.attrs.inverse = true,
                22 => {
                    self.attrs.bold = false;
                    self.attrs.dim = false;
                }
                23 => self.attrs.italic = false,
                24 => self.attrs.underline = false,
                27 => self.attrs.inverse = false,
                30..=37 => self.attrs.fg = ansi_basic_color(code - 30, false),
                39 => self.attrs.fg = Color::Reset,
                40..=47 => self.attrs.bg = ansi_basic_color(code - 40, false),
                49 => self.attrs.bg = Color::Reset,
                90..=97 => self.attrs.fg = ansi_basic_color(code - 90, true),
                100..=107 => self.attrs.bg = ansi_basic_color(code - 100, true),
                38 | 48 => {
                    let is_fg = code == 38;
                    let mode = subs.get(idx + 1).and_then(|s| s.first()).copied();
                    match mode {
                        Some(5) => {
                            if let Some(n) = subs.get(idx + 2).and_then(|s| s.first()).copied() {
                                let color = Color::Indexed(n.min(255) as u8);
                                if is_fg {
                                    self.attrs.fg = color;
                                } else {
                                    self.attrs.bg = color;
                                }
                                idx += 3;
                                continue;
                            }
                        }
                        Some(2) => {
                            if let (Some(r), Some(g), Some(b)) = (
                                subs.get(idx + 2).and_then(|s| s.first()).copied(),
                                subs.get(idx + 3).and_then(|s| s.first()).copied(),
                                subs.get(idx + 4).and_then(|s| s.first()).copied(),
                            ) {
                                let color = Color::Rgb(
                                    r.min(255) as u8,
                                    g.min(255) as u8,
                                    b.min(255) as u8,
                                );
                                if is_fg {
                                    self.attrs.fg = color;
                                } else {
                                    self.attrs.bg = color;
                                }
                                idx += 5;
                                continue;
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }

            idx += 1;
        }
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        let new_cols = cols.max(1);
        let new_rows = rows.max(1);
        if new_cols == self.cols && new_rows == self.rows {
            return;
        }

        // Preserve visible lines above cursor into scrollback when shrinking vertically.
        if !self.alt_active && new_rows < self.rows && self.cursor_row >= new_rows {
            let overflow = (self.cursor_row - new_rows + 1).min(self.rows - new_rows) as usize;
            for _ in 0..overflow {
                if !self.primary_grid.is_empty() {
                    let top_line = self.primary_grid.remove(0);
                    self.push_scrollback(top_line);
                    self.cursor_row = self.cursor_row.saturating_sub(1);
                }
            }
        }

        resize_grid_in_place(&mut self.primary_grid, new_cols, new_rows);
        resize_grid_in_place(&mut self.alt_grid, new_cols, new_rows);

        self.cols = new_cols;
        self.rows = new_rows;
        self.scroll_top = 0;
        self.scroll_bottom = new_rows - 1;
        self.cursor_col = self.cursor_col.min(new_cols - 1);
        self.cursor_row = self.cursor_row.min(new_rows - 1);
        self.pending_wrap = false;
    }
}

impl Perform for ScreenState {
    fn print(&mut self, c: char) {
        self.put_char(c);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            b'\r' => {
                self.cursor_col = 0;
                self.pending_wrap = false;
            }
            b'\n' | 0x0b | 0x0c => {
                self.linefeed();
            }
            0x08 => {
                self.pending_wrap = false;
                self.cursor_col = self.cursor_col.saturating_sub(1);
            }
            b'\t' => {
                self.pending_wrap = false;
                let next_stop = ((self.cursor_col / 8) + 1) * 8;
                self.cursor_col = next_stop.min(self.cols.saturating_sub(1));
            }
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], _ignore: bool, byte: u8) {
        if !intermediates.is_empty() {
            return;
        }
        match byte {
            b'7' => self.save_cursor(),
            b'8' => self.restore_cursor(),
            b'D' => self.linefeed(),
            b'E' => {
                self.cursor_col = 0;
                self.linefeed();
            }
            b'M' => self.reverse_index(),
            b'c' => {
                let cols = self.cols;
                let rows = self.rows;
                *self = ScreenState::new(cols, rows);
            }
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: u8) {
        if ignore {
            return;
        }

        // Private DEC modes (`CSI ? ... h` / `CSI ? ... l`)
        if intermediates == [b'?'] {
            let set_mode = match action {
                b'h' => true,
                b'l' => false,
                _ => return,
            };
            for sub in params.iter() {
                match sub.first().copied().unwrap_or(0) {
                    1049 => {
                        if set_mode {
                            self.enter_alt_screen(true);
                        } else {
                            self.exit_alt_screen(true);
                        }
                    }
                    47 | 1047 => {
                        if set_mode {
                            self.enter_alt_screen(false);
                        } else {
                            self.exit_alt_screen(false);
                        }
                    }
                    _ => {}
                }
            }
            return;
        }

        if !intermediates.is_empty() {
            return;
        }

        let p0 = param_at(params, 0);
        let p1 = param_at(params, 1);

        match action {
            b'm' => self.apply_sgr(params),
            b'A' => {
                self.pending_wrap = false;
                let n = p0.max(1);
                self.cursor_row = self.cursor_row.saturating_sub(n);
            }
            b'B' => {
                self.pending_wrap = false;
                let n = p0.max(1);
                self.cursor_row = self.cursor_row.saturating_add(n).min(self.rows - 1);
            }
            b'C' => {
                self.pending_wrap = false;
                let n = p0.max(1);
                self.cursor_col = self.cursor_col.saturating_add(n).min(self.cols - 1);
            }
            b'D' => {
                self.pending_wrap = false;
                let n = p0.max(1);
                self.cursor_col = self.cursor_col.saturating_sub(n);
            }
            b'E' => {
                self.pending_wrap = false;
                let n = p0.max(1);
                self.cursor_row = self.cursor_row.saturating_add(n).min(self.rows - 1);
                self.cursor_col = 0;
            }
            b'F' => {
                self.pending_wrap = false;
                let n = p0.max(1);
                self.cursor_row = self.cursor_row.saturating_sub(n);
                self.cursor_col = 0;
            }
            b'G' | b'`' => {
                self.pending_wrap = false;
                let col_1 = p0.max(1);
                self.cursor_col = (col_1 - 1).min(self.cols - 1);
            }
            b'd' => {
                self.pending_wrap = false;
                let row_1 = p0.max(1);
                self.cursor_row = (row_1 - 1).min(self.rows - 1);
            }
            b'H' | b'f' => {
                self.pending_wrap = false;
                let row_1 = p0.max(1);
                let col_1 = p1.max(1);
                self.cursor_row = (row_1 - 1).min(self.rows - 1);
                self.cursor_col = (col_1 - 1).min(self.cols - 1);
            }
            b'J' => {
                self.pending_wrap = false;
                self.erase_in_display(p0);
            }
            b'K' => {
                self.pending_wrap = false;
                self.erase_in_line(p0);
            }
            b'X' => {
                self.pending_wrap = false;
                let n = p0.max(1) as usize;
                let r = self.cursor_row as usize;
                let start = self.cursor_col as usize;
                let end = (start + n).min(self.cols as usize);
                let blank = PtyCell::blank_with_bg(self.attrs.bg);
                self.active_grid_mut()[r][start..end].fill(blank);
            }
            b'P' => {
                self.pending_wrap = false;
                let n = p0.max(1) as usize;
                let r = self.cursor_row as usize;
                let start = self.cursor_col as usize;
                let cols = self.cols as usize;
                let blank = PtyCell::blank_with_bg(self.attrs.bg);
                let row = &mut self.active_grid_mut()[r];
                let remove_cnt = n.min(cols.saturating_sub(start));
                for _ in 0..remove_cnt {
                    let _ = row.remove(start);
                    row.push(blank);
                }
            }
            b'@' => {
                self.pending_wrap = false;
                let n = p0.max(1) as usize;
                let r = self.cursor_row as usize;
                let start = self.cursor_col as usize;
                let cols = self.cols as usize;
                let blank = PtyCell::blank_with_bg(self.attrs.bg);
                let row = &mut self.active_grid_mut()[r];
                let insert_cnt = n.min(cols.saturating_sub(start));
                for _ in 0..insert_cnt {
                    row.insert(start, blank);
                    let _ = row.pop();
                }
            }
            b'L' => {
                self.pending_wrap = false;
                if self.cursor_row >= self.scroll_top && self.cursor_row <= self.scroll_bottom {
                    let n = p0.max(1) as usize;
                    let top = self.cursor_row as usize;
                    let bottom = self.scroll_bottom as usize;
                    self.scroll_down_region(top, bottom, n);
                }
            }
            b'M' => {
                self.pending_wrap = false;
                if self.cursor_row >= self.scroll_top && self.cursor_row <= self.scroll_bottom {
                    let n = p0.max(1) as usize;
                    let top = self.cursor_row as usize;
                    let bottom = self.scroll_bottom as usize;
                    self.scroll_up_region(top, bottom, n);
                }
            }
            b'S' => {
                let n = p0.max(1) as usize;
                let top = self.scroll_top as usize;
                let bottom = self.scroll_bottom as usize;
                self.scroll_up_region(top, bottom, n);
            }
            b'T' => {
                let n = p0.max(1) as usize;
                let top = self.scroll_top as usize;
                let bottom = self.scroll_bottom as usize;
                self.scroll_down_region(top, bottom, n);
            }
            b'r' => {
                let top_1 = p0.max(1);
                let bot_1 = if p1 == 0 { self.rows } else { p1.min(self.rows) };
                if top_1 < bot_1 {
                    self.scroll_top = top_1 - 1;
                    self.scroll_bottom = bot_1 - 1;
                    self.cursor_col = 0;
                    self.cursor_row = 0;
                    self.pending_wrap = false;
                }
            }
            b's' => self.save_cursor(),
            b'u' => self.restore_cursor(),
            _ => {}
        }
    }
}

fn make_grid(cols: u16, rows: u16) -> Vec<Vec<PtyCell>> {
    vec![vec![PtyCell::default(); cols as usize]; rows as usize]
}

fn resize_grid_in_place(grid: &mut Vec<Vec<PtyCell>>, cols: u16, rows: u16) {
    let cols_usize = cols as usize;
    let rows_usize = rows as usize;
    grid.resize_with(rows_usize, || vec![PtyCell::default(); cols_usize]);
    for row in grid.iter_mut() {
        row.resize(cols_usize, PtyCell::default());
        // If truncation split a 2-column glyph on the right edge, replace dangling wide half with space.
        if let Some(last) = row.last_mut()
            && last.ch != WIDE_CONTINUATION_CHAR
            && UnicodeWidthChar::width(last.ch) == Some(2)
        {
            last.ch = ' ';
        }
    }
}

fn param_at(params: &Params, idx: usize) -> u16 {
    params
        .iter()
        .nth(idx)
        .and_then(|sub| sub.first().copied())
        .unwrap_or(0)
}

fn ansi_basic_color(offset: u16, bright: bool) -> Color {
    match (offset, bright) {
        (0, false) => Color::Black,
        (1, false) => Color::Red,
        (2, false) => Color::Green,
        (3, false) => Color::Yellow,
        (4, false) => Color::Blue,
        (5, false) => Color::Magenta,
        (6, false) => Color::Cyan,
        (7, false) => Color::Gray,
        (0, true) => Color::DarkGray,
        (1, true) => Color::LightRed,
        (2, true) => Color::LightGreen,
        (3, true) => Color::LightYellow,
        (4, true) => Color::LightBlue,
        (5, true) => Color::LightMagenta,
        (6, true) => Color::LightCyan,
        _ => Color::White,
    }
}

fn parse_colon_extended_color(sub: &[u16]) -> Option<Color> {
    match sub.get(1).copied()? {
        5 => {
            let n = sub.get(2).copied()?;
            Some(Color::Indexed(n.min(255) as u8))
        }
        2 => {
            // Supports both `38:2:r:g:b` (len 5) and ITU-T T.416 `38:2:cs:r:g:b` (len >= 6)
            if sub.len() >= 6 {
                Some(Color::Rgb(
                    sub[3].min(255) as u8,
                    sub[4].min(255) as u8,
                    sub[5].min(255) as u8,
                ))
            } else if sub.len() == 5 {
                Some(Color::Rgb(
                    sub[2].min(255) as u8,
                    sub[3].min(255) as u8,
                    sub[4].min(255) as u8,
                ))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn coalesce_row_spans(cells: &[PtyCell]) -> Line<'static> {
    if cells.is_empty() {
        return Line::default();
    }

    let mut spans: Vec<Span<'static>> = Vec::with_capacity(4);
    let mut cur_style = cells[0].to_ratatui_style();
    let mut cur_text = String::with_capacity(cells.len());

    for cell in cells {
        if cell.ch == WIDE_CONTINUATION_CHAR {
            continue;
        }
        let style = cell.to_ratatui_style();
        if style == cur_style {
            cur_text.push(cell.ch);
        } else {
            if !cur_text.is_empty() {
                spans.push(Span::styled(std::mem::take(&mut cur_text), cur_style));
            }
            cur_style = style;
            cur_text.push(cell.ch);
        }
    }

    if !cur_text.is_empty() {
        spans.push(Span::styled(cur_text, cur_style));
    }

    Line::from(spans)
}

fn row_to_trimmed_plain_text(cells: &[PtyCell]) -> String {
    let mut s = String::with_capacity(cells.len());
    for cell in cells {
        if cell.ch != WIDE_CONTINUATION_CHAR {
            s.push(cell.ch);
        }
    }
    let trimmed_len = s.trim_end_matches(' ').len();
    s.truncate(trimmed_len);
    s
}

/// VT100 / xterm TrueColor virtual screen with scrollback and primary/alternate screen buffers.
pub struct PtyScreen {
    parser: Parser<DefaultCharAccumulator>,
    state: ScreenState,
}

impl PtyScreen {
    pub fn new(cols: u16, rows: u16) -> Self {
        Self {
            parser: Parser::<DefaultCharAccumulator>::new(),
            state: ScreenState::new(cols, rows),
        }
    }

    /// Feeds arbitrary raw PTY output bytes into the stateful UTF-8 + ANSI/VT100 parser.
    pub fn process_bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.parser.advance(&mut self.state, byte);
        }
    }

    /// Resizes the virtual screen viewport to `(cols, rows)`.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.state.resize(cols, rows);
    }

    /// Renders visible viewport rows (shifted up by `scroll_up` lines into scrollback on primary screen),
    /// coalescing adjacent cells with identical `ratatui::style::Style` into minimal `Span`s.
    pub fn render_lines(&self, scroll_up: usize) -> Vec<Line<'static>> {
        let rows = self.state.rows as usize;
        let mut lines = Vec::with_capacity(rows);

        if self.state.alt_active || scroll_up == 0 || self.state.scrollback.is_empty() {
            for row in self.state.active_grid() {
                lines.push(coalesce_row_spans(row));
            }
            return lines;
        }

        let sb_len = self.state.scrollback.len();
        let offset = scroll_up.min(sb_len);
        let start_idx = sb_len - offset;

        for idx in start_idx..(start_idx + rows) {
            if idx < sb_len {
                lines.push(coalesce_row_spans(&self.state.scrollback[idx]));
            } else {
                let grid_idx = idx - sb_len;
                if let Some(row) = self.state.primary_grid.get(grid_idx) {
                    lines.push(coalesce_row_spans(row));
                }
            }
        }

        lines
    }

    /// Returns 0-indexed `(col, row)` cursor position within the active viewport.
    pub fn cursor_pos(&self) -> (u16, u16) {
        (
            self.state.cursor_col.min(self.state.cols.saturating_sub(1)),
            self.state.cursor_row.min(self.state.rows.saturating_sub(1)),
        )
    }

    pub fn size(&self) -> (u16, u16) {
        (self.state.cols, self.state.rows)
    }

    pub fn is_alt_screen(&self) -> bool {
        self.state.alt_active
    }

    pub fn scrollback_len(&self) -> usize {
        self.state.scrollback.len()
    }

    /// Extracts up to `max_lines` of recent scrollback + visible screen plain text for `Ctrl+F` AI Doctor.
    pub fn plain_text_tail(&self, max_lines: usize) -> String {
        if max_lines == 0 {
            return String::new();
        }

        let mut extracted: Vec<String> = Vec::new();
        if !self.state.alt_active {
            for sb_row in &self.state.scrollback {
                extracted.push(row_to_trimmed_plain_text(sb_row));
            }
        }
        for grid_row in self.state.active_grid() {
            extracted.push(row_to_trimmed_plain_text(grid_row));
        }

        while extracted.last().is_some_and(|l| l.is_empty()) {
            extracted.pop();
        }

        if extracted.is_empty() {
            return String::new();
        }

        let start = extracted.len().saturating_sub(max_lines);
        extracted[start..].join("\n")
    }
}

/// Real persistent Unix PTY session (`openpty`) backed by `PtyScreen` and a non-blocking reader channel.
pub struct EmbeddedPty {
    master_writer: Option<File>,
    child: Child,
    rx: Receiver<Vec<u8>>,
    reader_handle: Option<JoinHandle<()>>,
    screen: PtyScreen,
}

impl EmbeddedPty {
    /// Spawns a persistent PTY in `cwd` with initial `(cols, rows)` dimensions.
    ///
    /// - `command == None`: launches interactive `/bin/zsh -i`
    /// - `command == Some(cmd)`: launches `/bin/zsh -lc <cmd>`
    pub fn spawn(cwd: &Path, cols: u16, rows: u16, command: Option<&str>) -> Result<Self> {
        let cols = cols.max(1);
        let rows = rows.max(1);

        let mut master_raw: libc::c_int = -1;
        let mut slave_raw: libc::c_int = -1;
        let mut ws = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };

        let rc = unsafe {
            libc::openpty(
                &mut master_raw,
                &mut slave_raw,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut ws,
            )
        };
        if rc != 0 {
            return Err(std::io::Error::last_os_error()).context("openpty() failed");
        }

        let master_fd = unsafe { OwnedFd::from_raw_fd(master_raw) };
        let slave_fd = unsafe { OwnedFd::from_raw_fd(slave_raw) };

        // Prevent child processes from inheriting the master side of the PTY.
        unsafe {
            let flags = libc::fcntl(master_fd.as_raw_fd(), libc::F_GETFD);
            if flags >= 0 {
                let _ = libc::fcntl(master_fd.as_raw_fd(), libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
        }

        let slave_in = slave_fd
            .try_clone()
            .context("Failed to clone PTY slave fd for stdin")?;
        let slave_out = slave_fd
            .try_clone()
            .context("Failed to clone PTY slave fd for stdout")?;
        let slave_err = slave_fd;

        let mut cmd = Command::new("/bin/zsh");
        match command {
            Some(c) => {
                cmd.args(["-lc", c]);
            }
            None => {
                cmd.arg("-i");
            }
        }

        cmd.current_dir(cwd)
            .env_clear()
            .envs(scrub_env_vars())
            .env("SHELL", "/bin/zsh")
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .stdin(Stdio::from(slave_in))
            .stdout(Stdio::from(slave_out))
            .stderr(Stdio::from(slave_err));

        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                #[allow(clippy::useless_conversion)]
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0 as libc::c_int) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let child = cmd
            .spawn()
            .with_context(|| format!("Failed to spawn PTY shell in {}", cwd.display()))?;
        // Dropping `cmd` closes all parent copies of `slave_fd`, guaranteeing clean EOF when child exits.
        drop(cmd);

        let reader_fd = master_fd
            .try_clone()
            .context("Failed to clone PTY master fd for reader thread")?;
        let mut reader_file = File::from(reader_fd);
        let writer_file = File::from(master_fd);

        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let reader_handle = std::thread::Builder::new()
            .name("korkut-pty-reader".to_string())
            .spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match reader_file.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if tx.send(buf[..n].to_vec()).is_err() {
                                break;
                            }
                        }
                        Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
            })
            .context("Failed to spawn PTY reader thread")?;

        Ok(Self {
            master_writer: Some(writer_file),
            child,
            rx,
            reader_handle: Some(reader_handle),
            screen: PtyScreen::new(cols, rows),
        })
    }

    /// Writes raw input bytes directly to the PTY master file descriptor.
    pub fn write_bytes(&mut self, data: &[u8]) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let Some(writer) = self.master_writer.as_mut() else {
            bail!("PTY master descriptor is closed");
        };
        writer
            .write_all(data)
            .context("Failed to write bytes to PTY master")?;
        writer.flush().context("Failed to flush PTY master")?;
        Ok(())
    }

    /// Translates a Crossterm `KeyEvent` into standard xterm/VT100 byte sequences and sends to the PTY.
    pub fn send_key_event(&mut self, key: KeyEvent) -> Result<()> {
        if key.kind == KeyEventKind::Release {
            return Ok(());
        }

        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);

        if ctrl && let KeyCode::Char(c) = key.code {
            let lower = c.to_ascii_lowercase();
            let ctrl_byte = match lower {
                'a'..='z' => Some((lower as u8) - b'a' + 1),
                ' ' | '@' | '2' => Some(0x00),
                '[' | '3' => Some(0x1b),
                '\\' | '4' => Some(0x1c),
                ']' | '5' => Some(0x1d),
                '^' | '6' => Some(0x1e),
                '_' | '/' | '7' => Some(0x1f),
                _ => None,
            };
            if let Some(b) = ctrl_byte {
                if alt {
                    return self.write_bytes(&[0x1b, b]);
                }
                return self.write_bytes(&[b]);
            }
        }

        match key.code {
            KeyCode::Char(c) => {
                let mut utf8_buf = [0u8; 4];
                let encoded = c.encode_utf8(&mut utf8_buf).as_bytes();
                if alt {
                    let mut seq = Vec::with_capacity(1 + encoded.len());
                    seq.push(0x1b);
                    seq.extend_from_slice(encoded);
                    self.write_bytes(&seq)
                } else {
                    self.write_bytes(encoded)
                }
            }
            KeyCode::Enter => self.write_bytes(b"\r"),
            KeyCode::Backspace => {
                if alt {
                    self.write_bytes(b"\x1b\x7f")
                } else {
                    self.write_bytes(b"\x7f")
                }
            }
            KeyCode::Tab => self.write_bytes(b"\t"),
            KeyCode::BackTab => self.write_bytes(b"\x1b[Z"),
            KeyCode::Esc => self.write_bytes(b"\x1b"),
            KeyCode::Up => self.write_bytes(b"\x1b[A"),
            KeyCode::Down => self.write_bytes(b"\x1b[B"),
            KeyCode::Right => self.write_bytes(b"\x1b[C"),
            KeyCode::Left => self.write_bytes(b"\x1b[D"),
            KeyCode::Home => self.write_bytes(b"\x1b[H"),
            KeyCode::End => self.write_bytes(b"\x1b[F"),
            KeyCode::PageUp => self.write_bytes(b"\x1b[5~"),
            KeyCode::PageDown => self.write_bytes(b"\x1b[6~"),
            KeyCode::Delete => self.write_bytes(b"\x1b[3~"),
            KeyCode::Insert => self.write_bytes(b"\x1b[2~"),
            KeyCode::F(n) => {
                let seq: &[u8] = match n {
                    1 => b"\x1bOP",
                    2 => b"\x1bOQ",
                    3 => b"\x1bOR",
                    4 => b"\x1bOS",
                    5 => b"\x1b[15~",
                    6 => b"\x1b[17~",
                    7 => b"\x1b[18~",
                    8 => b"\x1b[19~",
                    9 => b"\x1b[20~",
                    10 => b"\x1b[21~",
                    11 => b"\x1b[23~",
                    12 => b"\x1b[24~",
                    _ => return Ok(()),
                };
                self.write_bytes(seq)
            }
            _ => Ok(()),
        }
    }

    /// Resizes both the kernel PTY (`TIOCSWINSZ` -> `SIGWINCH`) and `PtyScreen`.
    pub fn resize(&mut self, cols: u16, rows: u16) -> Result<()> {
        let cols = cols.max(1);
        let rows = rows.max(1);

        if let Some(writer) = self.master_writer.as_ref() {
            let ws = libc::winsize {
                ws_row: rows,
                ws_col: cols,
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            let rc = unsafe { libc::ioctl(writer.as_raw_fd(), libc::TIOCSWINSZ, &ws) };
            if rc == -1 {
                return Err(std::io::Error::last_os_error())
                    .context("ioctl(TIOCSWINSZ) resize failed");
            }
        }

        self.screen.resize(cols, rows);
        Ok(())
    }

    /// Non-blockingly drains all pending output chunks from the reader channel into `PtyScreen`,
    /// returning the total byte count processed.
    pub fn poll_output(&mut self) -> usize {
        let mut total_bytes = 0usize;
        while let Ok(chunk) = self.rx.try_recv() {
            total_bytes += chunk.len();
            self.screen.process_bytes(&chunk);
        }
        total_bytes
    }

    pub fn screen(&self) -> &PtyScreen {
        &self.screen
    }

    pub fn screen_mut(&mut self) -> &mut PtyScreen {
        &mut self.screen
    }

    /// Checks whether the child process inside the PTY is still running.
    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for EmbeddedPty {
    fn drop(&mut self) {
        let pid = self.child.id() as libc::pid_t;

        if matches!(self.child.try_wait(), Ok(None)) && pid > 0 {
            unsafe {
                // Signal the session's foreground process group first, then direct child PID.
                let _ = libc::kill(-pid, libc::SIGHUP);
                let _ = libc::kill(pid, libc::SIGHUP);
            }
        }

        // Drop writer fd immediately; reader thread wakes on hangup/EOF once child closes slave fd.
        let _ = self.master_writer.take();

        let deadline = Instant::now() + Duration::from_millis(40);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        if matches!(self.child.try_wait(), Ok(None)) {
            if pid > 0 {
                unsafe {
                    let _ = libc::kill(-pid, libc::SIGKILL);
                }
            }
            let _ = self.child.kill();
        }
        let _ = self.child.wait();

        if let Some(handle) = self.reader_handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pty_screen_truecolor_sgr_coalescing_and_turkish_utf8_chunks() {
        let mut screen = PtyScreen::new(40, 6);

        // Feed TrueColor fg + 256-color bg + bold + Turkish UTF-8 split byte-by-byte across chunks!
        let payload = "\x1b[1;38;2;255;128;64;48;5;236mÇağdaş Şahin 🐺\x1b[0m OK";
        for single_byte in payload.as_bytes().chunks(1) {
            screen.process_bytes(single_byte);
        }

        let tail = screen.plain_text_tail(5);
        assert_eq!(tail, "Çağdaş Şahin 🐺 OK");

        let rendered = screen.render_lines(0);
        assert_eq!(rendered.len(), 6);
        let first_line = &rendered[0];
        // Adjacent styled cells ("Çağdaş Şahin 🐺") coalesce into 1 Span, and reset cells (" OK" + spaces) into 1 Span!
        assert_eq!(first_line.spans.len(), 2);
        assert_eq!(first_line.spans[0].content.as_ref(), "Çağdaş Şahin 🐺");
        assert_eq!(
            first_line.spans[0].style.fg,
            Some(Color::Rgb(255, 128, 64))
        );
        assert_eq!(first_line.spans[0].style.bg, Some(Color::Indexed(236)));
        assert!(
            first_line.spans[0]
                .style
                .add_modifier
                .contains(Modifier::BOLD)
        );
        assert!(first_line.spans[1].content.starts_with(" OK"));
    }

    #[test]
    fn test_pty_screen_cursor_motion_line_clear_and_alt_screen_restore() {
        let mut screen = PtyScreen::new(24, 5);
        screen.process_bytes(b"Birinci satir\r\nIkinci satir");
        assert_eq!(screen.cursor_pos(), (12, 1));

        // Move to row 2, col 1 (1-indexed: `\x1b[2;1H`), overwrite prefix, erase rest of line (`\x1b[0K`)
        screen.process_bytes(b"\x1b[2;1HTemiz\x1b[0K");
        assert_eq!(screen.plain_text_tail(10), "Birinci satir\nTemiz");

        // Enter alternate screen (`?1049h`), draw full-screen TUI text, verify primary isn't disturbed
        screen.process_bytes(b"\x1b[?1049h\x1b[1;1HALT EKRAN VIM");
        assert!(screen.is_alt_screen());
        assert_eq!(screen.plain_text_tail(10), "ALT EKRAN VIM");

        // Exit alternate screen (`?1049l`) -> primary buffer and cursor position restored intact!
        screen.process_bytes(b"\x1b[?1049l");
        assert!(!screen.is_alt_screen());
        assert_eq!(screen.plain_text_tail(10), "Birinci satir\nTemiz");
        assert_eq!(screen.cursor_pos(), (5, 1));
    }

    #[test]
    fn test_pty_screen_scrollback_and_resize() {
        let mut screen = PtyScreen::new(20, 3);
        screen.process_bytes(b"satir-1\r\nsatir-2\r\nsatir-3\r\nsatir-4\r\nsatir-5");
        assert_eq!(screen.scrollback_len(), 2);
        assert_eq!(
            screen.plain_text_tail(4),
            "satir-2\nsatir-3\nsatir-4\nsatir-5"
        );

        let scrolled_view = screen.render_lines(2);
        assert!(scrolled_view[0].spans[0].content.starts_with("satir-1"));

        screen.resize(30, 4);
        assert_eq!(screen.size(), (30, 4));
    }

    #[test]
    fn test_embedded_pty_spawn_colored_command_and_tail_extraction() {
        let mut pty = EmbeddedPty::spawn(
            Path::new("/tmp"),
            80,
            24,
            Some("printf '\\033[38;2;0;210;255mKORKUT_PTY_OK\\033[0m: Türkçe Çıktı\\n'"),
        )
        .expect("spawn EmbeddedPty in /tmp");

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let _ = pty.poll_output();
            if !pty.is_alive() {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        // Final drain after process exit
        std::thread::sleep(Duration::from_millis(25));
        let _ = pty.poll_output();

        let tail = pty.screen().plain_text_tail(10);
        assert!(
            tail.contains("KORKUT_PTY_OK: Türkçe Çıktı"),
            "unexpected PTY plain_text_tail: {tail:?}"
        );

        let lines = pty.screen().render_lines(0);
        let has_truecolor_span = lines.iter().flat_map(|l| &l.spans).any(|sp| {
            sp.content.contains("KORKUT_PTY_OK")
                && sp.style.fg == Some(Color::Rgb(0, 210, 255))
        });
        assert!(
            has_truecolor_span,
            "expected TrueColor Rgb(0, 210, 255) span in rendered PTY output"
        );
    }

    #[test]
    fn test_pty_screen_sgr_modifiers_save_restore_erase_and_scrollback_cap() {
        let mut screen = PtyScreen::new(32, 4);

        // Save cursor (`ESC 7`), move, apply 16-color + dim/italic/underline/inverse, restore (`ESC 8`)
        screen.process_bytes(b"AB\x1b7\x1b[3;5H\x1b[2;3;4;7;91;104mTEST\x1b[0m\x1b8C");
        let lines = screen.render_lines(0);
        assert!(lines[0].spans[0].content.starts_with("ABC"));

        let styled_span = lines[2]
            .spans
            .iter()
            .find(|s| s.content.contains("TEST"))
            .expect("styled TEST span");
        assert_eq!(styled_span.style.fg, Some(Color::LightRed));
        assert_eq!(styled_span.style.bg, Some(Color::LightBlue));
        assert!(styled_span.style.add_modifier.contains(
            Modifier::DIM | Modifier::ITALIC | Modifier::UNDERLINED | Modifier::REVERSED
        ));

        // Erase entire display (`CSI 2 J`) + cursor home (`CSI H`), test `\x08` + `CSI K` + `\t`
        screen.process_bytes(b"\x1b[2J\x1b[HYanlis\x08\x08\x08z\x1b[K\tSON");
        assert_eq!(screen.plain_text_tail(5), "Yanz    SON");

        // Verify 2,000-line scrollback cap never grows unbounded
        for i in 0..2_100 {
            screen.process_bytes(format!("satir-{i}\r\n").as_bytes());
        }
        assert_eq!(screen.scrollback_len(), MAX_SCROLLBACK_LINES);
    }

    #[test]
    fn test_embedded_pty_key_events_and_resize() {
        let mut pty = EmbeddedPty::spawn(
            Path::new("/tmp"),
            80,
            24,
            Some("IFS= read -r line && printf 'ECHO:%s\\n' \"$line\""),
        )
        .expect("spawn interactive read in PTY");

        pty.resize(100, 30).expect("resize PTY via TIOCSWINSZ");
        assert_eq!(pty.screen().size(), (100, 30));

        for ch in "KorkutX".chars() {
            pty.send_key_event(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
                .unwrap();
        }
        // Backspace removes 'X', then append '2' and Enter!
        pty.send_key_event(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE))
            .unwrap();
        pty.send_key_event(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE))
            .unwrap();
        pty.send_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let _ = pty.poll_output();
            if pty.screen().plain_text_tail(10).contains("ECHO:Korkut2") {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        let _ = pty.poll_output();

        let tail = pty.screen().plain_text_tail(10);
        assert!(
            tail.contains("ECHO:Korkut2"),
            "expected interactive key input roundtrip in PTY, got: {tail:?}"
        );
    }
}
