//! When to reindent: 'cinkeys'.
//!
//! [`Scan::reindents`] answers whether a typed character should trigger a
//! reindent, which is the whole of 'cinkeys': a comma-separated list of keys,
//! each optionally prefixed by `*` (reindent *before* inserting), `!` (never
//! insert, just reindent) or `0` (only when it is the first thing on the
//! line), plus the `o`/`O`/`e`/`=` word forms.

#![forbid(unsafe_code)]

use core::ops::Deref;

use unicode::arabic::is_lam_alef;
use unicode::char_at;
use unicode::strnicmp_in;
use unicode::text::head_off_in;

use super::*;

/// Which prefix of a 'cinkeys' item is asked about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum When {
    /// `*`: reindent before the key is inserted.
    Before,
    /// `!`: reindent, and do not insert the key.
    Instead,
    /// Reindent once the key is inserted: any item without a `*`.
    After,
}

impl When {
    /// Whether an item starting with `first` is asked about.
    fn wants(self, first: u8) -> bool {
        match self {
            When::Before => first == b'*',
            When::Instead => first == b'!',
            When::After => first != b'*',
        }
    }
}

impl<'a, T: Text + ?Sized> Scan<'a, T> {
    /// Whether 'cinkeys' (or 'indentkeys', with 'indentexpr' set) asks for a
    /// reindent on `keytyped`.
    ///
    /// `keytyped` is normally the character just typed, but may also be one of
    /// the pseudo-keys [`Key::OPEN_FORWARD`]/[`Key::OPEN_BACKWARD`] (the `o`/`O`
    /// commands) or [`Key::COMPLETED`] (a completion just finished).  `when`
    /// selects the prefix class -- see [`When`].  `line_is_empty` allows the `0`
    /// forms.
    pub fn reindents(&mut self, keytyped: Key, when: When, line_is_empty: bool) -> bool {
        if keytyped.is_nul() {
            // Can happen with CTRL-Y and CTRL-E on a short line.
            return false;
        }

        let look = self.rules.keys;
        // Past the end reads the NUL a C string has there.
        let at = |i: usize| byte_at(look, i);

        let mut i = 0;
        loop {
            let mut c = at(i);
            if c == 0 {
                break;
            }
            let mut try_match = when.wants(c);
            if c == b'*' || c == b'!' {
                i += 1;
                c = at(i);
            }

            // A '0' means "only when the line is empty" -- but the word forms
            // below may still match on the last character of the word.
            let try_match_word = if c == b'0' {
                let word = try_match;
                try_match &= line_is_empty;
                i += 1;
                c = at(i);
                word
            } else {
                false
            };

            if c == b'^' && (b'?'..=b'_').contains(&at(i + 1)) {
                // A control character, spelled `^X`.
                // `CTRL_CHR(x)` is `TOUPPER_ASC(x) ^ 0x40`; the guarded range
                // holds no lower-case letter, so the fold is a no-op there.
                let ctrl = at(i + 1).to_ascii_uppercase() ^ 0x40;
                if try_match && keytyped == Key::byte(ctrl) {
                    return true;
                }
                i += 2;
            } else if c == b'o' {
                // The "o" command: open a line forward.
                if try_match && keytyped == Key::OPEN_FORWARD {
                    return true;
                }
                i += 1;
            } else if c == b'O' {
                // The "O" command: open a line backward.
                if try_match && keytyped == Key::OPEN_BACKWARD {
                    return true;
                }
                i += 1;
            } else if c == b'e' {
                // Check for "else" at the start of the line and just before
                // the cursor.
                if try_match && keytyped.is('e') && self.cursor.col >= ColNr::new(4) {
                    let back = usize::try_from(self.cursor.col - 4).unwrap_or(0);
                    let cursor_lnum = self.cursor.lnum;
                    let text = self.line(cursor_lnum);
                    let is_else =
                        white(&text) == back && text[back.min(text.len())..].starts_with(b"else");
                    drop(text);
                    if is_else {
                        return true;
                    }
                }
                i += 1;
            } else if c == b':' {
                // The two cheap tests are kept in front of the line read.
                if try_match && keytyped.is(':') && self.colon_reindents() {
                    return true;
                }
                i += 1;
            } else if c == b'<' {
                if try_match {
                    // Some made-up named keys -- <o>, <O>, <e>, <0>, <>>,
                    // <<>, <*>, <:> and <!> -- so that o, O, e, 0, <, >, *, :
                    // and ! can be re-indent keys for anyone who wants them.
                    let named = at(i + 1);
                    if b"<>!*oOe0:".contains(&named) && keytyped == Key::byte(named) {
                        return true;
                    }
                    if keytyped == Key::from_name(&look[i + 1..]).unwrap_or(Key::NUL) {
                        return true;
                    }
                }
                while at(i) != 0 && at(i) != b'>' {
                    i += 1;
                }
                while at(i) == b'>' {
                    i += 1;
                }
            } else if c == b'=' && at(i + 1) != b',' && at(i + 1) != 0 {
                // "=word": the key is the last character of a word.
                i += 1;
                let icase = at(i) == b'~';
                if icase {
                    i += 1;
                }
                let end = look[i..]
                    .iter()
                    .position(|&b| b == b',')
                    .map_or(look.len(), |comma| i + comma);
                let len = end - i;
                if (try_match || try_match_word)
                    && self.cursor.col >= ColNr::try_from(len).unwrap_or(ColNr::MAX)
                    && self.word_matches(keytyped, look, i..end, icase, try_match, try_match_word)
                {
                    return true;
                }
                i = end;
            } else {
                // A boring generic character.
                if try_match && Key::byte(c) == keytyped {
                    return true;
                }
                if c != 0 {
                    i += 1;
                }
            }

            // Past the separator, and the spaces after it.
            i += usize::from(at(i) == b',');
            while at(i) == b' ' {
                i += 1;
            }
        }
        false
    }

    /// Whether a typed `:` ends a label, a `case` or a scope declaration --
    /// the `:` item of 'cinkeys'.
    ///
    /// `class::method` is the shape this must not fire on, so when the two
    /// characters before the cursor are `::` the test is repeated with the
    /// first of them blanked out: a line that looks like a label without it
    /// is one.
    fn colon_reindents(&mut self) -> bool {
        if self.is_label() {
            return true;
        }
        let lnum = self.cursor.lnum;
        let col = self.cursor.col.as_usize();
        let mut line = self.line(lnum).to_vec();
        if col <= 2 || byte_at(&line, col - 1) != b':' || byte_at(&line, col - 2) != b':' {
            return false;
        }
        line[col - 1] = b' ';
        let patched = Patched {
            text: self.text,
            lnum,
            line,
        };
        Scan::new(&patched, self.rules, self.cursor).is_label()
    }

    /// Whether the cursor's line is a label of any kind.
    fn is_label(&mut self) -> bool {
        let claimed = {
            let line = self.line(self.cursor.lnum);
            self.rules.is_case_label(&line, 0, false) || self.rules.is_scope_decl(&line, 0)
        };
        claimed || self.is_jump_label()
    }

    /// Whether the `=word` form of a 'cinkeys' item matches what was just typed:
    /// the word is `look[word]`.
    ///
    /// There are two ways in: [`Key::COMPLETED`], where a whole word was just
    /// completed and the check is on the word behind the cursor, and an ordinary
    /// key, where the typed character must be the word's *last* one and the text
    /// before the cursor must be the rest of it.
    ///
    /// The caller has established that the cursor column is at least the word's
    /// length.
    fn word_matches(
        &self,
        keytyped: Key,
        look: &[u8],
        word: core::ops::Range<usize>,
        icase: bool,
        try_match: bool,
        try_match_word: bool,
    ) -> bool {
        let end = word.end;
        let word = &look[word];
        let len = word.len();
        // Whether `text` starts with the word; `text` has at least `len` bytes.
        let same = |text: &[u8]| {
            let text = &text[..len.min(text.len())];
            if icase {
                strnicmp_in(text, word) == 0
            } else {
                text == word
            }
        };
        let cursor = self.cursor;
        let col = usize::try_from(cursor.col).unwrap_or(0);

        let matched = if keytyped == Key::COMPLETED {
            // A word was just completed: search back for its start and check
            // that it begins with `word`.
            let line = self.line(cursor.lnum);
            let col = col.min(line.len());
            let mut s = col;
            while s > 0 {
                let n = s - 1 - head_off_in(&*line, s - 1, is_lam_alef);
                if !self.rules.word.contains(char_at(&line[n..])) {
                    break;
                }
                s = n;
            }
            s + len <= col && same(&line[s..])
        } else {
            // TODO(@brammool): multi-byte.
            // `look[end - 1]` is upstream's `p[-1]`, read off the *end* of
            // the item: with `cinkeys==~,` the word is empty and that byte is
            // the `~` in front of it, which is still inside the option.
            let last = look[end - 1];
            let mismatch = keytyped != Key::byte(last)
                && !(icase
                    && keytyped
                        .as_byte()
                        .is_some_and(|b| b.eq_ignore_ascii_case(&last)));
            if mismatch {
                return false;
            }
            // The caller has established `col >= len`, so the `len + 1` bytes
            // behind the cursor are on its line -- except when `col == len`,
            // which the `||` keeps in front of the read.
            let line = self.line(cursor.lnum);
            (col == len || !self.rules.is_word(byte_at(&line, col - len - 1)))
                && same(line.get(col - len..).unwrap_or_default())
        };

        // "0=word" also requires that only blanks precede the word.
        if matched && try_match_word && !try_match {
            let white = white(&self.line(self.cursor.lnum));
            return self.cursor.col.as_usize().checked_sub(len) == Some(white);
        }
        matched
    }
}

/// Another text, one line of it changed.
struct Patched<'a, T: ?Sized> {
    text: &'a T,
    lnum: LineNr,
    line: Vec<u8>,
}

/// A line of [`Patched`].
enum PatchedLine<'a, L> {
    Own(&'a [u8]),
    Lent(L),
}

impl<L: Deref<Target = [u8]>> Deref for PatchedLine<'_, L> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            PatchedLine::Own(line) => line,
            PatchedLine::Lent(line) => line,
        }
    }
}

impl<T: Text + ?Sized> bracket::Text for Patched<'_, T> {
    fn line(&self, lnum: LineNr) -> impl Deref<Target = [u8]> {
        if lnum == self.lnum {
            PatchedLine::Own(&self.line)
        } else {
            PatchedLine::Lent(self.text.line(lnum))
        }
    }

    fn line_count(&self) -> LineNr {
        self.text.line_count()
    }

    fn interrupted(&self) -> bool {
        self.text.interrupted()
    }

    fn poll(&self) -> bool {
        self.text.poll()
    }
}

/// On the screen it is still the text it was.
impl<T: Text + ?Sized> Text for Patched<'_, T> {
    fn column(&self, lnum: LineNr, col: ColNr) -> i32 {
        self.text.column(lnum, col)
    }

    fn indent(&self, lnum: LineNr) -> i32 {
        self.text.indent(lnum)
    }

    fn width(&self, text: &[u8]) -> i32 {
        self.text.width(text)
    }
}
