//! Korkut v2.0 120 FPS Built-In Scrolling Spatial Column Strip & 2D Overview Canvas.

use crate::types::AgentRole;
use ratatui::layout::Rect;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Proportional viewport width preset for a column in the Niri-style scrolling strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColumnWidth {
    Quarter,
    Half,
    ThreeQuarter,
    Full,
}

impl ColumnWidth {
    /// Width percentage relative to a single 100% terminal viewport (`25 | 50 | 75 | 100`).
    pub fn pct(&self) -> u16 {
        match self {
            Self::Quarter => 25,
            Self::Half => 50,
            Self::ThreeQuarter => 75,
            Self::Full => 100,
        }
    }

    /// Cycles cleanly through `25% -> 50% -> 75% -> 100% -> 25%`.
    pub fn next_cycle(&self) -> Self {
        match self {
            Self::Quarter => Self::Half,
            Self::Half => Self::ThreeQuarter,
            Self::ThreeQuarter => Self::Full,
            Self::Full => Self::Quarter,
        }
    }

    /// Maps numeric presets `1..=4` (`Option+1` .. `Option+4`) to column widths.
    pub fn from_preset(preset_1_to_4: u8) -> Option<Self> {
        match preset_1_to_4 {
            1 => Some(Self::Quarter),
            2 => Some(Self::Half),
            3 => Some(Self::ThreeQuarter),
            4 => Some(Self::Full),
            _ => None,
        }
    }

    /// Compact badge label for TUI headers.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Quarter => "25%",
            Self::Half => "50%",
            Self::ThreeQuarter => "75%",
            Self::Full => "100%",
        }
    }
}

/// Semantic payload hosted inside a spatial strip column.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpatialPaneKind {
    /// The indestructible main Korkut interactive session.
    PrimarySession,
    /// An isolated specialist sub-agent column.
    AgentColumn {
        session_id: String,
        codename: String,
        emoji: String,
        role: AgentRole,
    },
    /// A live interactive PTY terminal column.
    PtyColumn {
        pane_id: String,
        title: String,
        cwd: PathBuf,
    },
}

impl SpatialPaneKind {
    pub fn is_primary(&self) -> bool {
        matches!(self, Self::PrimarySession)
    }

    pub fn display_title(&self) -> String {
        match self {
            Self::PrimarySession => "🐺 Ana Oturum".to_string(),
            Self::AgentColumn {
                codename,
                emoji,
                role,
                ..
            } => format!("{emoji} {codename} · {}", role.title_tr()),
            Self::PtyColumn { title, .. } => format!("$ {title}"),
        }
    }
}

/// A single scrollable column inside a [`SpatialWorkspace`].
#[derive(Debug, Clone)]
pub struct SpatialColumn {
    pub id: String,
    pub kind: SpatialPaneKind,
    pub width: ColumnWidth,
    pub status_line: String,
    pub preview_lines: Vec<String>,
    pub busy: bool,
    pub unread: bool,
}

impl SpatialColumn {
    pub fn new(id: impl Into<String>, kind: SpatialPaneKind, width: ColumnWidth) -> Self {
        Self {
            id: id.into(),
            kind,
            width,
            status_line: "Hazır".to_string(),
            preview_lines: Vec::new(),
            busy: false,
            unread: false,
        }
    }

    pub fn title(&self) -> String {
        self.kind.display_title()
    }
}

/// A named horizontal strip of columns with an independent focus index and scroll offset.
#[derive(Debug, Clone)]
pub struct SpatialWorkspace {
    pub name: String,
    pub columns: Vec<SpatialColumn>,
    pub focused_idx: usize,
    pub viewport_offset_pct: u16,
}

impl SpatialWorkspace {
    pub fn new(name: impl Into<String>, columns: Vec<SpatialColumn>) -> Self {
        Self {
            name: name.into(),
            columns,
            focused_idx: 0,
            viewport_offset_pct: 0,
        }
    }

    /// Sum of all column percentages across the unbounded horizontal strip.
    pub fn total_width_pct(&self) -> u16 {
        self.columns
            .iter()
            .fold(0u16, |acc, col| acc.saturating_add(col.width.pct()))
    }

    pub fn focused_column(&self) -> Option<&SpatialColumn> {
        self.columns.get(self.focused_idx)
    }

    pub fn focused_column_mut(&mut self) -> Option<&mut SpatialColumn> {
        self.columns.get_mut(self.focused_idx)
    }

    /// Niri Scrolling Law: minimally pans `viewport_offset_pct` so the focused column
    /// is completely visible inside `[viewport_offset_pct, viewport_offset_pct + 100]`
    /// without ever shrinking neighbor columns.
    pub fn reveal_focused(&mut self) {
        if self.columns.is_empty() {
            self.focused_idx = 0;
            self.viewport_offset_pct = 0;
            return;
        }

        if self.focused_idx >= self.columns.len() {
            self.focused_idx = self.columns.len() - 1;
        }

        let mut col_start: u32 = 0;
        for col in &self.columns[..self.focused_idx] {
            col_start += u32::from(col.width.pct());
        }
        let col_w = u32::from(self.columns[self.focused_idx].width.pct());
        let col_end = col_start + col_w;

        let total_pct: u32 = self
            .columns
            .iter()
            .map(|c| u32::from(c.width.pct()))
            .sum();

        let mut vp = u32::from(self.viewport_offset_pct);

        if col_w >= 100 {
            vp = col_start;
        } else if col_start < vp {
            vp = col_start;
        } else if col_end > vp + 100 {
            vp = col_end - 100;
        }

        // Prevent dead empty trailing viewport space when strip shrinks or closes a rightmost column.
        let max_offset = total_pct.saturating_sub(100);
        if vp > max_offset {
            vp = max_offset;
        }

        self.viewport_offset_pct = vp.min(u32::from(u16::MAX)) as u16;
        if let Some(focused) = self.columns.get_mut(self.focused_idx) {
            focused.unread = false;
        }
    }
}

/// Pixel-snapped visible slice of a column in the active 1D horizontal strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleColumnLayout {
    pub col_idx: usize,
    pub rect: Rect,
    pub is_focused: bool,
    pub clipped_left: bool,
    pub clipped_right: bool,
}

/// Pixel-snapped miniature card in the `Option+O` 2D Bird's-Eye Overview grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverviewCardLayout {
    pub workspace_idx: usize,
    pub col_idx: usize,
    pub rect: Rect,
    pub is_focused: bool,
}

/// 120 FPS pure-Rust Niri-style Spatial Tiling & 2D Bird's-Eye Overview state machine.
#[derive(Debug, Clone)]
pub struct SpatialCanvas {
    pub workspaces: Vec<SpatialWorkspace>,
    pub active_workspace_idx: usize,
    pub overview_mode: bool,
    next_seq: u64,
}

impl Default for SpatialCanvas {
    fn default() -> Self {
        Self::new()
    }
}

impl SpatialCanvas {
    /// Initializes Korkut's default 2-workspace spatial canvas:
    /// - Workspace 0 (`"1:Ana Üs"`): starts with `PrimarySession` at `ColumnWidth::Full`.
    /// - Workspace 1 (`"2:Arka Plan"`): ready for background agents and build/log PTYs.
    pub fn new() -> Self {
        let primary = SpatialColumn::new(
            "primary",
            SpatialPaneKind::PrimarySession,
            ColumnWidth::Full,
        );
        let ws_main = SpatialWorkspace::new("1:Ana Üs", vec![primary]);
        let ws_bg = SpatialWorkspace::new("2:Arka Plan", Vec::new());

        Self {
            workspaces: vec![ws_main, ws_bg],
            active_workspace_idx: 0,
            overview_mode: false,
            next_seq: 1,
        }
    }

    pub fn active_workspace(&self) -> &SpatialWorkspace {
        &self.workspaces[self.active_workspace_idx]
    }

    pub fn active_workspace_mut(&mut self) -> &mut SpatialWorkspace {
        &mut self.workspaces[self.active_workspace_idx]
    }

    pub fn focused_column(&self) -> Option<&SpatialColumn> {
        self.active_workspace().focused_column()
    }

    pub fn focused_column_mut(&mut self) -> Option<&mut SpatialColumn> {
        self.active_workspace_mut().focused_column_mut()
    }

    /// Spawns a new column immediately to the right of the focused column in the active workspace,
    /// focuses it, and scrolls the viewport horizontally via [`SpatialWorkspace::reveal_focused`].
    ///
    /// First-split ergonomics: if `PrimarySession` was alone at `Full` and the new column spawns
    /// at `Half`, `PrimarySession` automatically transitions to `Half` so both sit 50%/50%.
    /// All subsequent spawns strictly preserve existing neighbor widths and scroll horizontally.
    pub fn spawn_beside(&mut self, kind: SpatialPaneKind, default_width: ColumnWidth) -> usize {
        let col_id = match &kind {
            SpatialPaneKind::PrimarySession => "primary".to_string(),
            SpatialPaneKind::AgentColumn { session_id, .. } => format!("agent:{session_id}"),
            SpatialPaneKind::PtyColumn { pane_id, .. } => format!("pty:{pane_id}"),
        };
        let unique_id = if self
            .workspaces
            .iter()
            .flat_map(|w| &w.columns)
            .any(|c| c.id == col_id)
        {
            let seq = self.next_seq;
            self.next_seq += 1;
            format!("{col_id}#{seq}")
        } else {
            self.next_seq += 1;
            col_id
        };

        let col = SpatialColumn::new(unique_id, kind, default_width);
        let ws = &mut self.workspaces[self.active_workspace_idx];

        if ws.columns.len() == 1
            && ws.columns[0].kind.is_primary()
            && ws.columns[0].width == ColumnWidth::Full
            && default_width == ColumnWidth::Half
        {
            ws.columns[0].width = ColumnWidth::Half;
        }

        let insert_idx = if ws.columns.is_empty() {
            0
        } else {
            (ws.focused_idx + 1).min(ws.columns.len())
        };

        ws.columns.insert(insert_idx, col);
        ws.focused_idx = insert_idx;
        ws.reveal_focused();
        insert_idx
    }

    pub fn focus_left(&mut self) {
        let ws = &mut self.workspaces[self.active_workspace_idx];
        if ws.focused_idx > 0 {
            ws.focused_idx -= 1;
            ws.reveal_focused();
        }
    }

    pub fn focus_right(&mut self) {
        let ws = &mut self.workspaces[self.active_workspace_idx];
        if ws.focused_idx + 1 < ws.columns.len() {
            ws.focused_idx += 1;
            ws.reveal_focused();
        }
    }

    pub fn focus_column(&mut self, col_idx: usize) {
        let ws = &mut self.workspaces[self.active_workspace_idx];
        if col_idx < ws.columns.len() {
            ws.focused_idx = col_idx;
            ws.reveal_focused();
        }
    }

    pub fn workspace_up(&mut self) {
        if self.active_workspace_idx > 0 {
            self.active_workspace_idx -= 1;
            self.workspaces[self.active_workspace_idx].reveal_focused();
        }
    }

    pub fn workspace_down(&mut self) {
        if self.active_workspace_idx + 1 < self.workspaces.len() {
            self.active_workspace_idx += 1;
            self.workspaces[self.active_workspace_idx].reveal_focused();
        }
    }

    pub fn switch_to(&mut self, workspace_idx: usize, col_idx: usize) {
        if workspace_idx < self.workspaces.len() {
            self.active_workspace_idx = workspace_idx;
            let ws = &mut self.workspaces[workspace_idx];
            if col_idx < ws.columns.len() {
                ws.focused_idx = col_idx;
            }
            ws.reveal_focused();
        }
    }

    pub fn set_focused_width(&mut self, w: ColumnWidth) {
        let ws = &mut self.workspaces[self.active_workspace_idx];
        if let Some(col) = ws.columns.get_mut(ws.focused_idx) {
            col.width = w;
            ws.reveal_focused();
        }
    }

    pub fn cycle_focused_width(&mut self) {
        let ws = &mut self.workspaces[self.active_workspace_idx];
        if let Some(col) = ws.columns.get_mut(ws.focused_idx) {
            col.width = col.width.next_cycle();
            ws.reveal_focused();
        }
    }

    /// Closes the focused column if and only if it is NOT `PrimarySession`.
    /// If `PrimarySession` becomes the sole remaining column on its workspace,
    /// it automatically expands back to `ColumnWidth::Full`.
    pub fn close_focused(&mut self) -> Option<SpatialColumn> {
        let ws = &mut self.workspaces[self.active_workspace_idx];
        let focused = ws.columns.get(ws.focused_idx)?;
        if focused.kind.is_primary() {
            return None;
        }

        let idx = ws.focused_idx;
        let removed = ws.columns.remove(idx);
        if ws.focused_idx >= ws.columns.len() && !ws.columns.is_empty() {
            ws.focused_idx = ws.columns.len() - 1;
        }
        if ws.columns.len() == 1 && ws.columns[0].kind.is_primary() {
            ws.columns[0].width = ColumnWidth::Full;
        }
        ws.reveal_focused();
        Some(removed)
    }

    /// Looks up a mutable column by `id` across all workspaces.
    pub fn column_by_id_mut(&mut self, id: &str) -> Option<&mut SpatialColumn> {
        self.workspaces
            .iter_mut()
            .flat_map(|w| &mut w.columns)
            .find(|c| c.id == id)
    }

    pub fn toggle_overview(&mut self) {
        self.overview_mode = !self.overview_mode;
    }

    pub fn is_overview(&self) -> bool {
        self.overview_mode
    }

    pub fn total_columns(&self) -> usize {
        self.workspaces.iter().map(|w| w.columns.len()).sum()
    }

    /// Returns `true` whenever spatial chrome should take over from single-pane mode:
    /// overview mode active, non-primary workspace active, multiple columns open, or
    /// the sole column resized narrower than `Full`.
    pub fn is_multi_column_active(&self) -> bool {
        if self.overview_mode || self.active_workspace_idx != 0 || self.total_columns() > 1 {
            return true;
        }
        let ws = self.active_workspace();
        match ws.columns.as_slice() {
            [] => false,
            [only] => !only.kind.is_primary() || only.width != ColumnWidth::Full,
            _ => true,
        }
    }

    /// Maps `[viewport_offset_pct, viewport_offset_pct + 100]` of the active workspace
    /// onto `[area.x, area.x + area.width)` using a monotonic integer boundary function
    /// so adjacent visible columns touch with zero pixel gaps and zero overlaps.
    pub fn compute_strip_layout(&self, area: Rect) -> Vec<VisibleColumnLayout> {
        if area.width == 0 || area.height == 0 {
            return Vec::new();
        }

        let ws = self.active_workspace();
        if ws.columns.is_empty() {
            return Vec::new();
        }

        let vp_start = u32::from(ws.viewport_offset_pct);
        let vp_end = vp_start + 100;
        let total_w = u32::from(area.width);

        // Monotonic rounded mapping from [0..=100] viewport percentage to [0..=area.width].
        // Because col[i].vis_end_pct == col[i+1].vis_start_pct at every interior boundary,
        // map_pct(end) == map_pct(next_start) holds identically: zero gaps, zero overlaps.
        let map_pct = |pct_in_vp: u32| -> u16 { ((pct_in_vp * total_w + 50) / 100) as u16 };

        let mut out = Vec::new();
        let mut cursor_pct: u32 = 0;

        for (col_idx, col) in ws.columns.iter().enumerate() {
            let col_start = cursor_pct;
            let col_end = col_start + u32::from(col.width.pct());
            cursor_pct = col_end;

            if col_end <= vp_start || col_start >= vp_end {
                continue;
            }

            let clipped_left = col_start < vp_start;
            let clipped_right = col_end > vp_end;

            let vis_start_pct = col_start.max(vp_start) - vp_start;
            let vis_end_pct = col_end.min(vp_end) - vp_start;

            let x0 = map_pct(vis_start_pct);
            let x1 = map_pct(vis_end_pct);
            if x1 <= x0 {
                continue;
            }

            out.push(VisibleColumnLayout {
                col_idx,
                rect: Rect {
                    x: area.x + x0,
                    y: area.y,
                    width: x1 - x0,
                    height: area.height,
                },
                is_focused: col_idx == ws.focused_idx,
                clipped_left,
                clipped_right,
            });
        }

        out
    }

    /// Computes the 2D Bird's-Eye Overview (`Option+O`) arranging all populated workspaces
    /// as vertically stacked rows of proportionally sized miniature session cards.
    pub fn compute_overview_layout(&self, area: Rect) -> Vec<OverviewCardLayout> {
        if area.width == 0 || area.height == 0 {
            return Vec::new();
        }

        let populated: Vec<(usize, &SpatialWorkspace)> = self
            .workspaces
            .iter()
            .enumerate()
            .filter(|(_, ws)| !ws.columns.is_empty())
            .collect();

        if populated.is_empty() {
            return Vec::new();
        }

        let row_count = populated.len();
        let row_gap: u16 = if row_count > 1 && area.height >= (row_count as u16) * 4 {
            1
        } else {
            0
        };
        let total_row_gaps = row_gap.saturating_mul(row_count.saturating_sub(1) as u16);
        let usable_h = area.height.saturating_sub(total_row_gaps);
        if usable_h == 0 {
            return Vec::new();
        }

        let mut cards = Vec::new();

        for (r_idx, &(ws_idx, ws)) in populated.iter().enumerate() {
            let y0_rel = ((r_idx as u32 * u32::from(usable_h)) / row_count as u32) as u16
                + (r_idx as u16) * row_gap;
            let y1_rel = (((r_idx + 1) as u32 * u32::from(usable_h)) / row_count as u32) as u16
                + (r_idx as u16) * row_gap;
            let row_h = y1_rel.saturating_sub(y0_rel);
            if row_h == 0 {
                continue;
            }
            let row_y = area.y + y0_rel;

            let col_count = ws.columns.len();
            let col_gap: u16 = if col_count > 1 && area.width >= (col_count as u16) * 6 {
                1
            } else {
                0
            };
            let total_col_gaps = col_gap.saturating_mul(col_count.saturating_sub(1) as u16);
            let usable_w = area.width.saturating_sub(total_col_gaps);
            if usable_w == 0 {
                continue;
            }

            let weight_sum: u32 = ws
                .columns
                .iter()
                .map(|c| u32::from(c.width.pct()))
                .sum::<u32>()
                .max(1);

            let mut acc_weight: u32 = 0;
            for (col_idx, col) in ws.columns.iter().enumerate() {
                let next_weight = acc_weight + u32::from(col.width.pct());
                let x0_base = ((acc_weight * u32::from(usable_w) + weight_sum / 2) / weight_sum) as u16;
                let x1_base = ((next_weight * u32::from(usable_w) + weight_sum / 2) / weight_sum) as u16;
                acc_weight = next_weight;

                let card_w = x1_base.saturating_sub(x0_base);
                if card_w == 0 {
                    continue;
                }
                let card_x = area.x + x0_base + (col_idx as u16) * col_gap;

                cards.push(OverviewCardLayout {
                    workspace_idx: ws_idx,
                    col_idx,
                    rect: Rect {
                        x: card_x,
                        y: row_y,
                        width: card_w,
                        height: row_h,
                    },
                    is_focused: ws_idx == self.active_workspace_idx && col_idx == ws.focused_idx,
                });
            }
        }

        cards
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_agent(n: usize) -> SpatialPaneKind {
        SpatialPaneKind::AgentColumn {
            session_id: format!("sess-{n}"),
            codename: format!("Bozkurt-{n}"),
            emoji: "🐺".to_string(),
            role: AgentRole::Coder,
        }
    }

    fn sample_pty(n: usize) -> SpatialPaneKind {
        SpatialPaneKind::PtyColumn {
            pane_id: format!("pty-{n}"),
            title: format!("zsh-{n}"),
            cwd: PathBuf::from("/tmp"),
        }
    }

    #[test]
    fn column_width_presets_and_cycle() {
        assert_eq!(ColumnWidth::from_preset(0), None);
        assert_eq!(ColumnWidth::from_preset(1), Some(ColumnWidth::Quarter));
        assert_eq!(ColumnWidth::from_preset(2), Some(ColumnWidth::Half));
        assert_eq!(ColumnWidth::from_preset(3), Some(ColumnWidth::ThreeQuarter));
        assert_eq!(ColumnWidth::from_preset(4), Some(ColumnWidth::Full));
        assert_eq!(ColumnWidth::from_preset(5), None);

        let w = ColumnWidth::Quarter;
        assert_eq!(w.pct(), 25);
        let w = w.next_cycle();
        assert_eq!(w.pct(), 50);
        let w = w.next_cycle();
        assert_eq!(w.pct(), 75);
        let w = w.next_cycle();
        assert_eq!(w.pct(), 100);
        assert_eq!(w.next_cycle(), ColumnWidth::Quarter);
    }

    #[test]
    fn niri_scrolling_with_six_columns_never_shrinks_neighbors() {
        let mut canvas = SpatialCanvas::new();
        assert!(!canvas.is_multi_column_active());
        assert_eq!(canvas.total_columns(), 1);
        assert_eq!(canvas.active_workspace().name, "1:Ana Üs");
        assert_eq!(canvas.workspaces[1].name, "2:Arka Plan");

        // 1st spawn beside PrimarySession (Full -> Half + Half = 100%, offset 0%)
        let idx1 = canvas.spawn_beside(sample_agent(1), ColumnWidth::Half);
        assert_eq!(idx1, 1);
        assert!(canvas.is_multi_column_active());
        assert_eq!(canvas.active_workspace().columns[0].width, ColumnWidth::Half);
        assert_eq!(canvas.active_workspace().columns[1].width, ColumnWidth::Half);
        assert_eq!(canvas.active_workspace().viewport_offset_pct, 0);

        // Spawn 4 more columns (total 6 columns, each remaining strictly at 50%)
        for i in 2..=5 {
            let idx = canvas.spawn_beside(sample_agent(i), ColumnWidth::Half);
            assert_eq!(idx, i);
        }

        let ws = canvas.active_workspace();
        assert_eq!(ws.columns.len(), 6);
        assert!(ws.columns.iter().all(|c| c.width == ColumnWidth::Half));
        assert_eq!(ws.total_width_pct(), 300);
        assert_eq!(ws.focused_idx, 5);
        // Column 5 spans [250%, 300%], so viewport [offset, offset+100] must end at 300% -> offset 200%
        assert_eq!(ws.viewport_offset_pct, 200);

        // Focus left step-by-step and verify minimal Niri viewport panning:
        // Col 4 spans [200%, 250%] -> already inside [200%, 300%], offset stays 200%!
        canvas.focus_left();
        assert_eq!(canvas.active_workspace().focused_idx, 4);
        assert_eq!(canvas.active_workspace().viewport_offset_pct, 200);

        // Col 3 spans [150%, 200%] -> pans left to 150%
        canvas.focus_left();
        assert_eq!(canvas.active_workspace().focused_idx, 3);
        assert_eq!(canvas.active_workspace().viewport_offset_pct, 150);

        // Walk all the way back to Col 0 ([0%, 50%]) -> offset reaches 0%
        canvas.focus_left();
        canvas.focus_left();
        canvas.focus_left();
        assert_eq!(canvas.active_workspace().focused_idx, 0);
        assert_eq!(canvas.active_workspace().viewport_offset_pct, 0);
    }

    #[test]
    fn strip_layout_pixel_snapping_has_zero_gaps_or_overlaps() {
        let mut canvas = SpatialCanvas::new();
        canvas.set_focused_width(ColumnWidth::Quarter);
        canvas.spawn_beside(sample_agent(1), ColumnWidth::Half);
        canvas.spawn_beside(sample_pty(2), ColumnWidth::Quarter);
        // Strip is 25% + 50% + 25% = 100%

        // Test across awkward odd/prime terminal widths (80, 99, 101, 137, 211)
        for term_w in [80u16, 99, 101, 137, 211] {
            let area = Rect::new(5, 2, term_w, 28);
            let vis = canvas.compute_strip_layout(area);
            assert_eq!(vis.len(), 3);
            assert_eq!(vis[0].rect.x, area.x);
            for pair in vis.windows(2) {
                assert_eq!(
                    pair[0].rect.x + pair[0].rect.width,
                    pair[1].rect.x,
                    "gap/overlap detected at width {term_w}"
                );
            }
            let last = vis.last().unwrap();
            assert_eq!(last.rect.x + last.rect.width, area.x + area.width);
            assert!(vis.iter().all(|v| !v.clipped_left && !v.clipped_right));
        }
    }

    #[test]
    fn strip_layout_marks_partially_clipped_columns() {
        let mut canvas = SpatialCanvas::new();
        // Col 0: Half [0..50], Col 1: ThreeQuarter [50..125]
        canvas.set_focused_width(ColumnWidth::Half);
        canvas.spawn_beside(sample_agent(1), ColumnWidth::ThreeQuarter);
        // Focusing Col 1 [50..125] pans viewport to [25..125]
        assert_eq!(canvas.active_workspace().viewport_offset_pct, 25);

        let vis = canvas.compute_strip_layout(Rect::new(0, 0, 120, 30));
        assert_eq!(vis.len(), 2);
        // Col 0 [0..50] clipped on left by viewport start 25
        assert_eq!(vis[0].col_idx, 0);
        assert!(vis[0].clipped_left);
        assert!(!vis[0].clipped_right);
        assert_eq!(vis[0].rect.width, 30); // 25% of 120

        // Col 1 [50..125] fully visible, focused
        assert_eq!(vis[1].col_idx, 1);
        assert!(vis[1].is_focused);
        assert!(!vis[1].clipped_left);
        assert!(!vis[1].clipped_right);
        assert_eq!(vis[1].rect.width, 90); // 75% of 120
        assert_eq!(vis[0].rect.x + vis[0].rect.width, vis[1].rect.x);
    }

    #[test]
    fn primary_session_is_protected_and_restores_full_width_when_alone() {
        let mut canvas = SpatialCanvas::new();
        // Cannot close PrimarySession when alone
        assert!(canvas.close_focused().is_none());
        assert_eq!(canvas.total_columns(), 1);

        // Spawn beside -> splits 50/50
        canvas.spawn_beside(sample_pty(1), ColumnWidth::Half);
        assert_eq!(canvas.active_workspace().columns[0].width, ColumnWidth::Half);

        // Focus PrimarySession -> still cannot close
        canvas.focus_left();
        assert!(canvas.close_focused().is_none());

        // Focus PTY column -> closes cleanly, PrimarySession returns to Full (100%)
        canvas.focus_right();
        let closed = canvas.close_focused().expect("PTY column should close");
        assert!(matches!(closed.kind, SpatialPaneKind::PtyColumn { .. }));
        assert_eq!(canvas.active_workspace().columns.len(), 1);
        assert_eq!(canvas.active_workspace().columns[0].width, ColumnWidth::Full);
        assert!(!canvas.is_multi_column_active());
    }

    #[test]
    fn workspace_switching_and_2d_overview_layout() {
        let mut canvas = SpatialCanvas::new();
        canvas.spawn_beside(sample_agent(1), ColumnWidth::Half);
        canvas.spawn_beside(sample_agent(2), ColumnWidth::Half);

        // Switch down to "2:Arka Plan" and spawn 2 PTY columns
        canvas.workspace_down();
        assert_eq!(canvas.active_workspace_idx, 1);
        canvas.spawn_beside(sample_pty(10), ColumnWidth::Half);
        canvas.spawn_beside(sample_pty(11), ColumnWidth::Half);
        assert_eq!(canvas.total_columns(), 5);

        canvas.toggle_overview();
        assert!(canvas.is_overview());

        let area = Rect::new(0, 0, 120, 40);
        let cards = canvas.compute_overview_layout(area);
        assert_eq!(cards.len(), 5);

        let row0: Vec<_> = cards.iter().filter(|c| c.workspace_idx == 0).collect();
        let row1: Vec<_> = cards.iter().filter(|c| c.workspace_idx == 1).collect();
        assert_eq!(row0.len(), 3);
        assert_eq!(row1.len(), 2);

        // Row 0 sits strictly above Row 1 with zero vertical overlap
        assert!(row0[0].rect.y + row0[0].rect.height <= row1[0].rect.y);

        // Exactly one card is marked focused (active workspace 1, col 1)
        let focused_cards: Vec<_> = cards.iter().filter(|c| c.is_focused).collect();
        assert_eq!(focused_cards.len(), 1);
        assert_eq!(focused_cards[0].workspace_idx, 1);
        assert_eq!(focused_cards[0].col_idx, 1);

        // Navigate back up to workspace 0
        canvas.workspace_up();
        assert_eq!(canvas.active_workspace_idx, 0);
    }

    #[test]
    fn cycle_focused_width_resizes_25_50_75_100_cleanly() {
        let mut canvas = SpatialCanvas::new();
        let area = Rect::new(0, 0, 200, 30);

        // Starts at 100% -> 200 cols
        assert_eq!(canvas.compute_strip_layout(area)[0].rect.width, 200);

        // Cycle -> Quarter (25%) -> 50 cols
        canvas.cycle_focused_width();
        assert_eq!(canvas.focused_column().unwrap().width, ColumnWidth::Quarter);
        assert_eq!(canvas.compute_strip_layout(area)[0].rect.width, 50);

        // Cycle -> Half (50%) -> 100 cols
        canvas.cycle_focused_width();
        assert_eq!(canvas.focused_column().unwrap().width, ColumnWidth::Half);
        assert_eq!(canvas.compute_strip_layout(area)[0].rect.width, 100);

        // Cycle -> ThreeQuarter (75%) -> 150 cols
        canvas.cycle_focused_width();
        assert_eq!(
            canvas.focused_column().unwrap().width,
            ColumnWidth::ThreeQuarter
        );
        assert_eq!(canvas.compute_strip_layout(area)[0].rect.width, 150);

        // Cycle -> Full (100%) -> 200 cols
        canvas.cycle_focused_width();
        assert_eq!(canvas.focused_column().unwrap().width, ColumnWidth::Full);
        assert_eq!(canvas.compute_strip_layout(area)[0].rect.width, 200);
    }
}
