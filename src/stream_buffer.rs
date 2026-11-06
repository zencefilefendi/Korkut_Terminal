use std::time::Duration;

/// Maximum `dt` slice honored per tick so a transient UI stall never dumps an abrupt wall of text.
const MAX_TICK_DT: Duration = Duration::from_millis(50);

/// Baseline reveal speed in characters per second when backlog is tiny.
const BASE_CPS: f64 = 180.0;

/// Additional characters per second per queued character in the backlog.
const GAIN_PER_CHAR: f64 = 3.0;

/// Ceiling reveal speed in characters per second under heavy streaming bursts.
const MAX_CPS: f64 = 960.0;

/// Proportional Stream Pacer (adapted from `jcode`) that decouples erratic network SSE bursts
/// from smooth, tear-free 60fps terminal text reveal.
#[derive(Debug, Default)]
pub struct StreamBuffer {
    pending: String,
    char_budget: f64,
}

impl StreamBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a newly arrived network stream chunk into the pacer backlog.
    pub fn push(&mut self, chunk: &str) {
        if !chunk.is_empty() {
            self.pending.push_str(chunk);
        }
    }

    /// Advances the proportional pacer by `dt` (clamped to `<= 50ms`) and returns a UTF-8
    /// character-boundary-safe slice when at least 1 character is ready to reveal.
    pub fn tick(&mut self, dt: Duration) -> Option<String> {
        if self.pending.is_empty() {
            self.char_budget = 0.0;
            return None;
        }

        let clamped_dt = dt.min(MAX_TICK_DT);
        let backlog_chars = self.backlog_len();
        let rate_cps = (BASE_CPS + GAIN_PER_CHAR * backlog_chars as f64).min(MAX_CPS);

        self.char_budget += rate_cps * clamped_dt.as_secs_f64();
        let emit_chars = (self.char_budget.floor() as usize).min(backlog_chars);
        if emit_chars == 0 {
            return None;
        }

        self.char_budget -= emit_chars as f64;
        if emit_chars >= backlog_chars {
            self.char_budget = 0.0;
            return Some(std::mem::take(&mut self.pending));
        }

        // Locate the exact UTF-8 byte boundary after `emit_chars` scalar values.
        let split_byte = self
            .pending
            .char_indices()
            .nth(emit_chars)
            .map(|(idx, _)| idx)
            .unwrap_or(self.pending.len());

        let remainder = self.pending.split_off(split_byte);
        let emitted = std::mem::replace(&mut self.pending, remainder);
        Some(emitted)
    }

    /// Immediately drains and returns the entire queued backlog (e.g. on stream completion).
    pub fn flush_all(&mut self) -> String {
        self.char_budget = 0.0;
        std::mem::take(&mut self.pending)
    }

    /// Returns `true` when there are no buffered characters waiting to be revealed.
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Returns the number of Unicode scalar values (`char`s) currently queued in the backlog.
    pub fn backlog_len(&self) -> usize {
        self.pending.chars().count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_buffer_behaves_cleanly() {
        let mut buf = StreamBuffer::new();
        assert!(buf.is_empty());
        assert_eq!(buf.backlog_len(), 0);
        assert_eq!(buf.tick(Duration::from_millis(30)), None);
        assert_eq!(buf.flush_all(), "");
    }

    #[test]
    fn clamps_large_dt_to_50ms_ceiling() {
        let mut buf = StreamBuffer::new();
        let input = "a".repeat(1_000);
        buf.push(&input);

        // Even with a 10-second lag spike, dt is clamped to 50ms and rate_cps <= 960,
        // so at most 960 * 0.05 = 48 chars can be emitted in a single tick.
        let out = buf.tick(Duration::from_secs(10)).expect("should emit slice");
        assert_eq!(out.chars().count(), 48);
        assert_eq!(buf.backlog_len(), 952);
    }

    #[test]
    fn proportional_rate_accelerates_with_backlog() {
        let mut small = StreamBuffer::new();
        small.push(&"x".repeat(20));

        let mut large = StreamBuffer::new();
        large.push(&"x".repeat(400));

        let dt = Duration::from_millis(30);
        let small_out = small.tick(dt).expect("small emits");
        let large_out = large.tick(dt).expect("large emits");

        assert!(
            large_out.len() > small_out.len(),
            "expected large backlog ({}) to emit more than small backlog ({})",
            large_out.len(),
            small_out.len()
        );
    }

    #[test]
    fn preserves_utf8_boundaries_for_turkish_and_emoji() {
        let sample = "🐺 Korkut Terminal — Güvenlik Denetçisi çalışıyor! ğüşiöçĞÜŞİÖÇ ⚡🐝";
        let mut buf = StreamBuffer::new();
        buf.push(sample);

        let mut reconstructed = String::new();
        // Tick with tiny irregular intervals to exercise fractional accumulation & UTF-8 slicing.
        for ms in [3_u64, 7, 11, 16, 4, 25, 33, 50, 9, 19, 30, 30, 30, 30] {
            if let Some(piece) = buf.tick(Duration::from_millis(ms)) {
                reconstructed.push_str(&piece);
            }
        }
        reconstructed.push_str(&buf.flush_all());

        assert_eq!(reconstructed, sample);
        assert!(buf.is_empty());
        assert_eq!(buf.backlog_len(), 0);
    }
}
