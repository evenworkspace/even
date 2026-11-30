//! The output side of a terminal pane: the replay ring a reattaching xterm
//! reads, and the UTF-8 framing of the live stream. Kept apart from the PTY
//! plumbing in lib.rs so its rules are unit tested without spawning a shell.

/// Recent output kept per pane so a reconnecting xterm can replay scrollback.
pub const PTY_BUFFER_CAP: usize = 512 * 1024;
/// The ring is trimmed only once it is this far past the cap. Trimming on
/// every read moved the whole 512 KiB ring per 8 KiB chunk, which made a
/// burst (an agent resuming a long conversation) quadratic.
const TRIM_SLACK: usize = 64 * 1024;
/// Most bytes one live message carries. Bursts are coalesced up to this so a
/// resume that prints megabytes goes out as a few large writes, not thousands
/// of tiny IPC messages.
pub const MAX_BATCH: usize = 256 * 1024;

/// Smallest PTY geometry worth applying. A hidden or mid-transition pane can
/// measure to a couple of columns; resizing a running TUI (claude, vim) to
/// that garbles its screen and the scrollback it leaves behind.
pub const MIN_COLS: u16 = 20;
pub const MIN_ROWS: u16 = 5;
/// Geometry for a pane that could not be measured when it spawned.
pub const DEFAULT_SIZE: (u16, u16) = (80, 24);

/// `(cols, rows)` when it is a usable terminal size, else `None`.
pub fn usable_size(cols: u16, rows: u16) -> Option<(u16, u16)> {
    (cols >= MIN_COLS && rows >= MIN_ROWS).then_some((cols, rows))
}

/// Length of the prefix of `bytes` that can be decoded now: everything up to
/// a truncated multi-byte tail (held back for the next read). Genuinely
/// invalid bytes are flushed lossily so the stream never stalls on them.
fn complete_prefix(bytes: &[u8]) -> usize {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.len(),
        Err(e) => match e.error_len() {
            None => e.valid_up_to(),
            Some(_) => bytes.len(),
        },
    }
}

#[derive(Default)]
pub struct OutRing {
    buf: Vec<u8>,
    /// Trailing bytes of a multi-byte UTF-8 sequence that straddled a read
    /// boundary, not yet sent live. Decoding them per chunk turned box-drawing
    /// and spinner glyphs into U+FFFD in TUIs like Claude Code.
    carry: Vec<u8>,
}

impl OutRing {
    /// Record raw PTY output. Returns the text that is now complete and should
    /// go to the live view, if any.
    pub fn push(&mut self, bytes: &[u8]) -> Option<String> {
        self.buf.extend_from_slice(bytes);
        self.trim();
        self.carry.extend_from_slice(bytes);
        let valid = complete_prefix(&self.carry);
        if valid == 0 {
            return None;
        }
        let text = String::from_utf8_lossy(&self.carry[..valid]).into_owned();
        self.carry.drain(..valid);
        Some(text)
    }

    /// The replay text for a reattaching view: everything buffered except a
    /// trailing partial character, which reaches the view live once complete.
    /// Taken under the same lock that swaps the live sink, so replay and live
    /// stream meet with no gap and no overlap.
    pub fn snapshot(&self) -> String {
        let end = self.buf.len().saturating_sub(self.carry.len());
        String::from_utf8_lossy(&self.buf[..end]).into_owned()
    }

    pub fn raw(&self) -> &[u8] {
        &self.buf
    }

    fn trim(&mut self) {
        let len = self.buf.len();
        if len <= PTY_BUFFER_CAP + TRIM_SLACK {
            return;
        }
        // Cut to a UTF-8 char boundary so replayed scrollback never begins
        // mid-character (continuation bytes are 0b10xxxxxx).
        let mut cut = len - PTY_BUFFER_CAP;
        while cut < len && (self.buf[cut] & 0xC0) == 0x80 {
            cut += 1;
        }
        self.buf.drain(..cut);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_multibyte_char_is_held_until_complete() {
        let mut r = OutRing::default();
        let box_char = "─".as_bytes(); // 3 bytes
        assert_eq!(r.push(&[b'a', box_char[0]]).as_deref(), Some("a"));
        // The partial char is buffered but not part of a snapshot yet.
        assert_eq!(r.snapshot(), "a");
        assert_eq!(r.push(&box_char[1..]).as_deref(), Some("─"));
        assert_eq!(r.snapshot(), "a─");
    }

    #[test]
    fn invalid_bytes_flush_instead_of_stalling() {
        let mut r = OutRing::default();
        let out = r.push(&[b'x', 0xFF, b'y']).unwrap();
        assert!(out.starts_with('x') && out.ends_with('y'), "{out:?}");
    }

    #[test]
    fn ring_stays_bounded_and_starts_on_a_char_boundary() {
        let mut r = OutRing::default();
        let line = "│ ✓ done ──────────────\n".repeat(400);
        for _ in 0..200 {
            r.push(line.as_bytes());
        }
        let len = r.raw().len();
        assert!(len <= PTY_BUFFER_CAP + TRIM_SLACK, "{len}");
        assert!(len >= PTY_BUFFER_CAP, "{len}");
        assert!(std::str::from_utf8(r.raw()).is_ok());
    }

    #[test]
    fn live_text_plus_snapshot_never_double_counts() {
        // Whatever was sent live before a snapshot is exactly the snapshot;
        // the next live message continues where it ended.
        let mut r = OutRing::default();
        let mut live = String::new();
        let text = "héllo ─ wörld ✓".as_bytes();
        for b in text.chunks(1) {
            if let Some(s) = r.push(b) {
                live.push_str(&s);
            }
            assert_eq!(r.snapshot(), live);
        }
        assert_eq!(live, "héllo ─ wörld ✓");
    }

    #[test]
    fn tiny_or_zero_sizes_are_rejected() {
        assert_eq!(usable_size(0, 0), None);
        assert_eq!(usable_size(2, 1), None);
        assert_eq!(usable_size(11, 6), None);
        assert_eq!(usable_size(80, 24), Some((80, 24)));
        assert_eq!(usable_size(MIN_COLS, MIN_ROWS), Some((MIN_COLS, MIN_ROWS)));
    }
}
