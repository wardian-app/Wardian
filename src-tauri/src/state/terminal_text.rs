// Match the maximum desktop viewport width when a retained snapshot has no geometry.
const MAX_CURSOR_FORWARD_SPACES: usize = 500;

/// Extracts readable text from a retained terminal byte stream.
///
/// Cursor-forward CSI sequences (`C`) become spaces, with omitted and zero
/// counts treated as one. Each gap is capped at the maximum desktop width.
/// Extra padding beyond one space per move is limited to the larger of the
/// input length and that width, so repeated moves cannot balloon a snapshot.
/// Absolute column (`G`) and row/column (`H`) moves are stripped. A retained
/// tail can start mid-screen, so those coordinates cannot reliably identify
/// a gap in this approximation of terminal output.
pub fn strip_terminal_controls(input: &str) -> String {
    let normalized = input.replace("\r\n", "\n").replace('\r', "\n");
    let mut output = String::with_capacity(normalized.len());
    let mut chars = normalized.chars().peekable();
    let mut extra_padding = normalized.len().max(MAX_CURSOR_FORWARD_SPACES);

    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            output.push(ch);
            continue;
        }

        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                let mut forward_count = Some(0);
                for code in chars.by_ref() {
                    match code {
                        '0'..='9' => {
                            let digit = (code as u8 - b'0') as usize;
                            forward_count = forward_count
                                .map(|count| (count * 10 + digit).min(MAX_CURSOR_FORWARD_SPACES));
                        }
                        'C' => {
                            if let Some(count) = forward_count {
                                let padding = count.saturating_sub(1).min(extra_padding);
                                output.extend(std::iter::repeat_n(' ', 1 + padding));
                                extra_padding -= padding;
                            }
                            break;
                        }
                        '@'..='~' => break,
                        _ => forward_count = None,
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(code) = chars.next() {
                    if code == '\u{7}' {
                        break;
                    }
                    if code == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            Some('(' | ')' | '*' | '+' | '-' | '.' | '/') => {
                chars.next();
                let _ = chars.next();
            }
            Some(_) => {
                let _ = chars.next();
            }
            None => {}
        }
    }

    output
        .lines()
        .map(|line| line.trim_end_matches('\u{8}'))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_terminal_controls_removes_sgr_color() {
        assert_eq!(strip_terminal_controls("\u{1b}[31mred\u{1b}[0m"), "red");
    }

    #[test]
    fn strip_terminal_controls_removes_csi_cursor_and_clear_controls() {
        assert_eq!(
            strip_terminal_controls(
                "\x1b[2J\x1b[Hanswer\x1b[8G\x1b[1;9H\x1b[?2C\x1b[2;3C\x1b[2 C\x1b[K"
            ),
            "answer"
        );
    }

    #[test]
    fn strip_terminal_controls_preserves_cursor_forward_gaps_in_permission_prompt() {
        let prompt = concat!(
            "\x1b[1mgit\x1b[1Cstatus\x1b[C--short\x1b[1C|\x1b[1Chead\x1b[0C-3\x1b[0m\r\n",
            "Do\x1b[1Cyou\x1b[1Cwant\x1b[1Cto\x1b[1Cproceed?\r\n",
            "\x1b[2C1. Yes",
        );

        assert_eq!(
            strip_terminal_controls(prompt),
            "git status --short | head -3\nDo you want to proceed?\n  1. Yes"
        );
    }

    #[test]
    fn strip_terminal_controls_bounds_individual_gaps_and_total_padding() {
        assert_eq!(
            strip_terminal_controls("a\x1b[999999999999999999999999999999Cb"),
            format!("a{}b", " ".repeat(500))
        );

        let large_moves = "\x1b[500C".repeat(4);
        let prompt = format!("a{large_moves}b\x1b[3Cc");
        assert_eq!(
            strip_terminal_controls(&prompt),
            format!("a{}b c", " ".repeat(504))
        );
    }

    #[test]
    fn strip_terminal_controls_removes_osc_title() {
        assert_eq!(
            strip_terminal_controls("\u{1b}]0;Wardian\u{7}ready"),
            "ready"
        );
    }

    #[test]
    fn strip_terminal_controls_normalizes_crlf_and_cr() {
        assert_eq!(strip_terminal_controls("a\r\nb\rc"), "a\nb\nc");
    }

    #[test]
    fn strip_terminal_controls_makes_bibtex_sample_readable() {
        let sample = "\u{1b}[2J\u{1b}[H\u{1b}[1m@article{smith2026,\u{1b}[0m\r\n  title={Wardian},\u{1b}[K\r\n}";

        let cleaned = strip_terminal_controls(sample);

        assert!(!cleaned.contains('\u{1b}'));
        assert!(cleaned.contains("@article{smith2026,"));
        assert!(cleaned.contains("title={Wardian}"));
    }
}
