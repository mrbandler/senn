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
    /// What a tab becomes. A terminal moves a tab to its next tab stop, but the width of a
    /// line counts it as one column; the wider line wraps and breaks the redraw.
    pub const TAB: &str = "    ";

    /// A tail that keeps at most `cap` lines.
    pub fn new(cap: usize) -> Self {
        Self {
            lines: VecDeque::with_capacity(cap),
            cap,
        }
    }

    /// Adds `line`, cleaned by [`Tail::clean`], dropping the oldest line if full.
    pub fn push(&mut self, line: &str) {
        if self.lines.len() == self.cap {
            self.lines.pop_front();
        }

        self.lines.push_back(Self::clean(line));
    }

    /// The last `n` lines, oldest first.
    pub fn last(&self, n: usize) -> impl Iterator<Item = &str> {
        self.lines
            .iter()
            .skip(self.lines.len().saturating_sub(n))
            .map(String::as_str)
    }

    /// The last `n` lines, oldest first, each cut to `width` terminal columns.
    pub fn fitted(&self, n: usize, width: usize) -> impl Iterator<Item = String> {
        self.last(n).map(move |line| Self::fit(line, width))
    }

    /// Removes ANSI escape sequences (`ESC [ … final byte`), carriage returns, the emoji
    /// variation selectors and the zero-width joiner, and replaces each tab with
    /// [`Tail::TAB`]. Terminals disagree on the width of an emoji sequence such as `ℹ️`; a
    /// line wider than counted wraps and breaks the redraw of the live area. Without them,
    /// every character has one width everywhere.
    ///
    /// - `s`: a line of a tool.
    ///
    /// Returns the line as the tail shows it.
    fn clean(s: &str) -> String {
        let mut result = String::with_capacity(s.len());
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
                '\r' | '\u{fe0e}' | '\u{fe0f}' | '\u{200d}' => {},
                '\t' => result.push_str(Self::TAB),
                c => result.push(c),
            }
        }

        result
    }

    /// Cuts `s` to `width` terminal columns, ending with `…` if it was longer. Columns, not
    /// characters: an emoji such as `🚀` takes two, and a line wider than the terminal wraps
    /// and breaks the redraw of the live area.
    ///
    /// - `s`: the line, without ANSI codes.
    /// - `width`: the columns the line may take.
    ///
    /// Returns the line as it fits.
    fn fit(s: &str, width: usize) -> String {
        console::truncate_str(s, width, "…").into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_removes_colors_and_cursor_codes() {
        assert_eq!(Tail::clean("\u{1b}[1m\u{1b}[32mOpenTofu\u{1b}[0m ok"), "OpenTofu ok");
        assert_eq!(Tail::clean("\u{1b}[2Kprogress\r"), "progress");
    }

    #[test]
    fn clean_replaces_tabs_with_spaces() {
        assert_eq!(Tail::clean("\t// ],"), "    // ],");
    }

    #[test]
    fn fit_cuts_to_the_width_with_an_ellipsis() {
        assert_eq!(Tail::fit("short", 10), "short");
        assert_eq!(Tail::fit("copying path /nix/store/abc", 12), "copying pat…");
    }

    #[test]
    fn clean_drops_the_variation_selector_of_an_emoji() {
        assert_eq!(Tail::clean("🚀 ℹ\u{fe0f} [deploy]"), "🚀 ℹ [deploy]");
    }

    #[test]
    fn fit_counts_terminal_columns_not_characters() {
        let line = Tail::clean("🚀 ℹ️ [deploy] [INFO] Evaluating flake in /Users/me/infra");

        for width in [5, 12, 20, 40] {
            let fitted = Tail::fit(&line, width);
            assert!(console::measure_text_width(&fitted) <= width, "{width}: {fitted:?}");
        }
        assert!(
            console::measure_text_width(&line) > line.chars().count(),
            "the line needs wide characters"
        );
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
