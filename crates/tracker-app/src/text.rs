//! Text that other people or devices wrote, made safe to print in a terminal
//! and short enough to read in a line. JSON keeps such text as it is.

/// `text` with control characters and bidirectional formatting characters
/// written as `\u{…}` escapes, so a value cannot move the cursor, change
/// colours or reorder the rest of the line.
pub fn for_terminal(text: &str) -> String {
    escape(text, |_| false)
}

/// One line of text output, escaped as [`for_terminal`] does except for
/// tabs, which are harmless and which notes use. A newline is escaped too:
/// a command prints multi-line text, such as notes, one line at a time.
pub fn line_for_terminal(text: &str) -> String {
    escape(text, |character| character == '\t')
}

fn escape(text: &str, keep: fn(char) -> bool) -> String {
    let mut safe = String::with_capacity(text.len());
    for character in text.chars() {
        if (character.is_control() || is_bidi_control(character)) && !keep(character) {
            safe.push_str(&format!("\\u{{{:x}}}", u32::from(character)));
        } else {
            safe.push(character);
        }
    }
    safe
}

/// A character that changes the direction of the text after it, which
/// terminals and the terminal UI would otherwise apply.
pub fn is_bidi_control(character: char) -> bool {
    matches!(
        character,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

/// The first `max` characters of `text`, and how many characters it has in
/// all when that is more.
pub fn clip(text: &str, max: usize) -> (&str, Option<usize>) {
    match text.char_indices().nth(max) {
        Some((end, _)) => (&text[..end], Some(text.chars().count())),
        None => (text, None),
    }
}

#[cfg(test)]
mod tests {
    use super::{clip, for_terminal, line_for_terminal};

    #[test]
    fn control_and_bidi_characters_are_escaped() {
        assert_eq!(
            for_terminal("a\u{1b}[31mred\u{7}\nnext\u{202e}txt"),
            "a\\u{1b}[31mred\\u{7}\\u{a}next\\u{202e}txt"
        );
        assert_eq!(for_terminal("plain, émoji 👍"), "plain, émoji 👍");
    }

    #[test]
    fn a_line_keeps_its_tabs_but_not_newlines() {
        assert_eq!(
            line_for_terminal("a\tb\nc\r\u{1b}[2J\u{9b}\u{8}\u{2067}"),
            "a\tb\\u{a}c\\u{d}\\u{1b}[2J\\u{9b}\\u{8}\\u{2067}"
        );
        assert_eq!(for_terminal("a\tb"), "a\\u{9}b");
    }

    #[test]
    fn clip_counts_characters_not_bytes() {
        assert_eq!(clip("ééé", 2), ("éé", Some(3)));
        assert_eq!(clip("ééé", 3), ("ééé", None));
    }
}
