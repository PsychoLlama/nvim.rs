//! Lines as texts of one character or word a line, to compare these.

use crate::Rules;
use crate::rules::{CHAR_ROOM, byte_at, cluster_len, folded, is_white, white_len};
use unicode::{CLASS_WORD, WordSet, char_at};

/// What a line of such a text stands for.
#[derive(Copy, Clone, Debug)]
pub(crate) struct Token {
    /// The offset of the line in the block.
    pub(crate) line: i32,
    pub(crate) start: usize,
    pub(crate) len: usize,
}

impl Token {
    pub(crate) fn end(self) -> usize {
        self.start + self.len
    }
}

/// The length of the token for the end of a line. It is nothing that is there,
/// but it can be highlighted.
const LINE_END_LEN: usize = 4;

/// A text with a token on each line.
#[derive(Debug, Default)]
pub(crate) struct Tokens {
    pub(crate) text: Vec<u8>,
    pub(crate) list: Vec<Token>,
}

impl Tokens {
    /// Add the tokens of a line. With `words`, characters that make a word are
    /// one token.
    pub(crate) fn add(&mut self, line: &[u8], number: i32, rules: Rules, words: Option<&WordSet>) {
        let trims_end = rules.ignore_white_at_end || rules.ignore_white_amount;
        let mut is_in_word = false;
        // How much there was before the white space that this is in.
        let mut before_white = None;

        let mut at = 0;
        while at < line.len() {
            let rest = &line[at..];
            let is_word = words.is_some_and(|words| words.class_at(rest) == CLASS_WORD);
            if is_in_word && !is_word {
                self.text.push(b'\n');
            }

            let is_white = is_white(rest[0]);
            if is_white && rules.ignore_white {
                is_in_word = false;
                at += white_len(rest);
                continue;
            }
            if is_white {
                before_white.get_or_insert((self.text.len(), self.list.len()));
            } else {
                before_white = None;
            }

            let len = if is_white && rules.ignore_white_amount {
                white_len(rest)
            } else {
                cluster_len(rest).max(1)
            };
            self.push_text(&rest[..len], rules);
            match self.list.last_mut().filter(|_| is_word && is_in_word) {
                Some(word) => word.len += len,
                None => self.list.push(Token {
                    line: number,
                    start: at,
                    len,
                }),
            }
            if !is_word {
                self.text.push(b'\n');
            }
            is_in_word = is_word;
            at += len;
        }
        if is_in_word {
            self.text.push(b'\n');
        }
        if let Some((text, list)) = before_white.filter(|_| trims_end) {
            self.text.truncate(text);
            self.list.truncate(list);
        }
        if !rules.ignore_white {
            // Nothing, so that a line more or less is a difference.
            self.text.push(b'\n');
            self.list.push(Token {
                line: number,
                start: line.len(),
                len: LINE_END_LEN,
            });
        }
    }

    /// Add the text of a character, or of some white space.
    fn push_text(&mut self, text: &[u8], rules: Rules) {
        if byte_at(text, 0) == b'\n' {
            // This stands for a NUL.
            self.text.push(0);
            return;
        }
        let mut rest = text;
        if rules.ignore_case {
            let c = char_at(text);
            let mut room = [0; CHAR_ROOM];
            self.text.extend_from_slice(folded(c, &mut room));
            rest = text.get(c.utf8_len()..).unwrap_or(&[]);
        }
        self.text.extend_from_slice(rest);
    }
}
