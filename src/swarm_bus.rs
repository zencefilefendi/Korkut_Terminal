//! Korkut v2.0 Peer-to-Peer Swarm Activity & Broadcast Bus.

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

const MAX_BUS_HISTORY: usize = 512;

/// Real-time file/symbol touch event published by a Swarm worker agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileActivityEvent {
    pub agent_codename: String,
    pub agent_emoji: String,
    pub rel_path: String,
    pub symbols: Vec<String>,
    pub intent: String,
    pub timestamp_utc: String,
}

/// Direct or broadcast peer coordination message between Swarm worker agents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerBroadcastMessage {
    pub from_codename: String,
    pub from_emoji: String,
    pub to_codename: Option<String>,
    pub message: String,
    pub timestamp_utc: String,
}

#[derive(Debug, Default)]
struct SwarmBusInner {
    next_seq: u64,
    activities: VecDeque<(u64, FileActivityEvent)>,
    broadcasts: VecDeque<(u64, PeerBroadcastMessage)>,
    inbox_cursors: HashMap<String, u64>,
}

/// Thread-safe, zero-broker in-memory coordination bus shared across concurrent Swarm agents.
#[derive(Debug, Clone, Default)]
pub struct SwarmBus {
    inner: Arc<RwLock<SwarmBusInner>>,
}

impl SwarmBus {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RwLock::new(SwarmBusInner::default())),
        }
    }

    /// Records that `agent_codename` is reading/editing `rel_path` (and optional `symbols`).
    pub fn record_file_activity(
        &self,
        agent_codename: impl Into<String>,
        agent_emoji: impl Into<String>,
        rel_path: impl Into<String>,
        symbols: Vec<String>,
        intent: impl Into<String>,
    ) {
        let ev = FileActivityEvent {
            agent_codename: agent_codename.into().trim().to_string(),
            agent_emoji: agent_emoji.into().trim().to_string(),
            rel_path: normalize_rel_path(&rel_path.into()),
            symbols: symbols
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            intent: intent.into().trim().to_string(),
            timestamp_utc: chrono::Utc::now().to_rfc3339(),
        };

        let mut guard = self.inner.write();
        guard.next_seq += 1;
        let seq = guard.next_seq;
        while guard.activities.len() >= MAX_BUS_HISTORY {
            guard.activities.pop_front();
        }
        guard.activities.push_back((seq, ev));
    }

    /// Publishes a broadcast (`to_codename == None`) or targeted (`Some(peer)`) coordination message.
    pub fn broadcast(
        &self,
        from_codename: impl Into<String>,
        from_emoji: impl Into<String>,
        to_codename: Option<String>,
        message: impl Into<String>,
    ) {
        let clean_to = to_codename
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());

        let msg = PeerBroadcastMessage {
            from_codename: from_codename.into().trim().to_string(),
            from_emoji: from_emoji.into().trim().to_string(),
            to_codename: clean_to,
            message: message.into().trim().to_string(),
            timestamp_utc: chrono::Utc::now().to_rfc3339(),
        };

        let mut guard = self.inner.write();
        guard.next_seq += 1;
        let seq = guard.next_seq;
        while guard.broadcasts.len() >= MAX_BUS_HISTORY {
            guard.broadcasts.pop_front();
        }
        guard.broadcasts.push_back((seq, msg));
    }

    /// Returns file activity events on `rel_path` recorded by peers other than `exclude_codename`.
    pub fn overlapping_activities(
        &self,
        exclude_codename: &str,
        rel_path: &str,
    ) -> Vec<FileActivityEvent> {
        let excl_key = normalize_agent_key(exclude_codename);
        let norm_path = normalize_rel_path(rel_path);

        let guard = self.inner.read();
        guard
            .activities
            .iter()
            .filter(|(_, ev)| {
                ev.rel_path == norm_path && normalize_agent_key(&ev.agent_codename) != excl_key
            })
            .map(|(_, ev)| ev.clone())
            .collect()
    }

    /// Drains unseen peer file-activity notices and broadcast/direct messages for `recipient_codename`,
    /// advancing only that recipient's cursor so sibling agents still receive their own notices.
    pub fn drain_inbox_notices_tr(&self, recipient_codename: &str) -> Vec<String> {
        let recipient_key = normalize_agent_key(recipient_codename);
        let mut guard = self.inner.write();
        let last_seen_seq = guard.inbox_cursors.get(&recipient_key).copied().unwrap_or(0);
        let latest_seq = guard.next_seq;

        let mut sequenced_notices: Vec<(u64, String)> = Vec::new();

        for (seq, ev) in &guard.activities {
            if *seq <= last_seen_seq {
                continue;
            }
            if normalize_agent_key(&ev.agent_codename) == recipient_key {
                continue;
            }
            sequenced_notices.push((*seq, format_activity_notice_tr(ev)));
        }

        for (seq, msg) in &guard.broadcasts {
            if *seq <= last_seen_seq {
                continue;
            }
            if normalize_agent_key(&msg.from_codename) == recipient_key {
                continue;
            }
            if let Some(target) = &msg.to_codename
                && normalize_agent_key(target) != recipient_key
            {
                continue;
            }
            sequenced_notices.push((*seq, format_broadcast_notice_tr(msg)));
        }

        guard.inbox_cursors.insert(recipient_key, latest_seq);

        sequenced_notices.sort_by_key(|(seq, _)| *seq);
        sequenced_notices.into_iter().map(|(_, text)| text).collect()
    }

    /// Returns up to `limit` most recent combined Swarm events formatted in chronological order.
    pub fn recent_digest(&self, limit: usize) -> Vec<String> {
        if limit == 0 {
            return Vec::new();
        }
        let guard = self.inner.read();
        let mut combined: Vec<(u64, String)> =
            Vec::with_capacity(guard.activities.len() + guard.broadcasts.len());

        for (seq, ev) in &guard.activities {
            combined.push((*seq, format_activity_notice_tr(ev)));
        }
        for (seq, msg) in &guard.broadcasts {
            combined.push((*seq, format_broadcast_notice_tr(msg)));
        }

        combined.sort_by_key(|(seq, _)| *seq);
        let skip = combined.len().saturating_sub(limit);
        combined.into_iter().skip(skip).map(|(_, s)| s).collect()
    }
}

fn format_activity_notice_tr(ev: &FileActivityEvent) -> String {
    let emoji_part = if ev.agent_emoji.is_empty() {
        String::new()
    } else {
        format!(" {}", ev.agent_emoji)
    };
    let symbols_part = if ev.symbols.is_empty() {
        String::new()
    } else {
        format!(" [{}]", ev.symbols.join(", "))
    };
    format!(
        "⚠ Dosya Etkinliği · {}{} — `{}`{}: {}",
        ev.agent_codename, emoji_part, ev.rel_path, symbols_part, ev.intent
    )
}

fn format_broadcast_notice_tr(msg: &PeerBroadcastMessage) -> String {
    let emoji_part = if msg.from_emoji.is_empty() {
        String::new()
    } else {
        format!(" {}", msg.from_emoji)
    };
    let target_part = match &msg.to_codename {
        Some(to) => format!(" -> @{to}"),
        None => String::new(),
    };
    format!(
        "📢 Sürü Mesajı · {}{}{}: {}",
        msg.from_codename, emoji_part, target_part, msg.message
    )
}

fn normalize_rel_path(raw: &str) -> String {
    let trimmed = raw.trim().replace('\\', "/");
    trimmed.trim_start_matches("./").to_string()
}

fn normalize_agent_key(raw: &str) -> String {
    raw.trim().to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_concurrent_file_overlap_while_excluding_self() {
        let bus = SwarmBus::new();
        bus.record_file_activity(
            "Tuğrul",
            "🦅",
            "./src/providers.rs",
            vec!["ProviderClient".to_string(), "complete_streaming".to_string()],
            "SSE hata işleme refaktörü",
        );

        // Self-check returns no conflict
        assert!(
            bus.overlapping_activities("Tuğrul", "src/providers.rs")
                .is_empty()
        );

        // Peer touching same normalized path sees overlap immediately
        let overlaps = bus.overlapping_activities("Bozkurt", "src/providers.rs");
        assert_eq!(overlaps.len(), 1);
        assert_eq!(overlaps[0].agent_codename, "Tuğrul");
        assert_eq!(overlaps[0].symbols, vec!["ProviderClient", "complete_streaming"]);

        // Unrelated file has no overlap
        assert!(
            bus.overlapping_activities("Bozkurt", "src/tui.rs")
                .is_empty()
        );
    }

    #[test]
    fn drains_per_recipient_broadcasts_direct_messages_and_activity_notices() {
        let bus = SwarmBus::new();

        // 1. Tuğrul touches src/router.rs
        bus.record_file_activity(
            "Tuğrul",
            "🦅",
            "src/router.rs",
            vec!["SmartRouter".to_string()],
            "Maliyet tablosu güncelleniyor",
        );

        // 2. Bozkurt sends a global broadcast to all peers
        bus.broadcast(
            "Bozkurt",
            "🐺",
            None,
            "Yeni hata tipleri `types.rs` içine eklendi.",
        );

        // 3. Bozkurt sends a targeted message ONLY to Alparslan
        bus.broadcast(
            "Bozkurt",
            "🐺",
            Some("Alparslan".to_string()),
            "Lütfen merge öncesi `cargo test` çalıştır.",
        );

        // Tuğrul drains inbox: sees Bozkurt's global broadcast, NOT own file activity, NOT Alparslan's direct msg
        let tugrul_inbox = bus.drain_inbox_notices_tr("Tuğrul");
        assert_eq!(tugrul_inbox.len(), 1);
        assert!(tugrul_inbox[0].contains("📢 Sürü Mesajı · Bozkurt"));

        // Second drain for Tuğrul is empty (cursor advanced)
        assert!(bus.drain_inbox_notices_tr("Tuğrul").is_empty());

        // Alparslan drains inbox: sees Tuğrul's file activity + Bozkurt's broadcast + Bozkurt's direct msg!
        let alparslan_inbox = bus.drain_inbox_notices_tr("Alparslan");
        assert_eq!(alparslan_inbox.len(), 3);
        assert!(alparslan_inbox[0].contains("⚠ Dosya Etkinliği · Tuğrul"));
        assert!(alparslan_inbox[1].contains("📢 Sürü Mesajı · Bozkurt"));
        assert!(alparslan_inbox[2].contains("-> @Alparslan"));

        // Recent digest returns latest items in order
        let digest = bus.recent_digest(2);
        assert_eq!(digest.len(), 2);
        assert!(digest[0].contains("📢 Sürü Mesajı · Bozkurt"));
        assert!(digest[1].contains("@Alparslan"));
    }
}
