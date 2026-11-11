//! The last lines of a step's output.

use std::collections::VecDeque;

/// The last lines of a step's output.
pub struct Tail {
    /// The kept lines, oldest first.
    lines: VecDeque<String>,

    /// How many lines to keep.
    cap: usize,
}

impl Tail {
    /// A tail that keeps at most `cap` lines.
    pub fn new(cap: usize) -> Self {
        Self {
            lines: VecDeque::with_capacity(cap),
            cap,
        }
    }

    /// Adds `line` without its ANSI codes, dropping the oldest line if full.
    pub fn push(&mut self, line: &str) {
        if self.lines.len() == self.cap {
            self.lines.pop_front();
        }
        self.lines.push_back(Self::strip_ansi(line));
    }

    /// The last `n` lines, oldest first.
    pub fn last(&self, n: usize) -> impl Iterator<Item = &str> {
        self.lines
            .iter()
            .skip(self.lines.len().saturating_sub(n))
            .map(String::as_str)
    }

    /// The last `n` lines, oldest first, each cut to `width` characters.
    pub fn fitted(&self, n: usize, width: usize) -> impl Iterator<Item = String> {
        self.last(n).map(move |line| Self::fit(line, width))
    }

    /// Removes ANSI escape sequences (`ESC [ … final byte`) and carriage returns.
    fn strip_ansi(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut chars = s.chars();
        while let Some(c) = chars.next() {
            match c {
                '\u{1b}' => {
                    if chars.next() == Some('[') {
                        // Parameters and intermediates end with a byte in '@'..='~'.
                        for c in chars.by_ref() {
                            if ('@'..='~').contains(&c) {
                                break;
                            }
                        }
                    }
                },
                '\r' => {},
                c => out.push(c),
            }
        }
        out
    }

    /// Cuts `s` to `width` characters, ending with `…` if it was longer.
    // ponytail: counts chars, not display width; wide characters can still wrap.
    fn fit(s: &str, width: usize) -> String {
        if s.chars().count() <= width {
            return s.to_owned();
        }
        let mut cut: String = s.chars().take(width.saturating_sub(1)).collect();
        cut.push('…');
        cut
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use super::*;

    #[test]
    fn strip_ansi_removes_colors_and_cursor_codes() {
        assert_eq!(
            Tail::strip_ansi("\u{1b}[1m\u{1b}[32mOpenTofu\u{1b}[0m ok"),
            "OpenTofu ok"
        );
        assert_eq!(Tail::strip_ansi("\u{1b}[2Kprogress\r"), "progress");
    }

    #[test]
    fn fit_cuts_to_the_width_with_an_ellipsis() {
        assert_eq!(Tail::fit("short", 10), "short");
        assert_eq!(Tail::fit("copying path /nix/store/abc", 12), "copying pat…");
    }

    #[test]
    fn tail_keeps_the_last_lines_without_ansi() {
        let mut tail = Tail::new(3);
        for line in ["a", "\u{1b}[1mb\u{1b}[0m", "c", "d"] {
            tail.push(line);
        }

        assert_eq!(tail.last(2).collect::<Vec<_>>(), ["c", "d"]);
        assert_eq!(tail.last(5).collect::<Vec<_>>(), ["b", "c", "d"]);
    }
}
