//! Indenting a line that is *inside* a comment.
//!
//! Two shapes.  A `//` comment lines up with the nearest `//` comment above
//! it ([`align_with_line_comment`](Scan::align_with_line_comment)).  A `/* */` comment is the interesting
//! one: 'comments' describes the three-part leader (`s:/*`, `m:*`, `e:*/`)
//! and [`align_in_comment`](Scan::align_in_comment) uses it to decide whether this line is a middle
//! or an end part and what it should line up with -- plus 'cinoptions' `c`
//! (how far from the opener, when there is nothing after it) and `C` (use `c`
//! even when there *is* something after it).

#![forbid(unsafe_code)]

use super::*;
use crate::rules::number;

/// How long a 'comments' leader part may be.
const MAX_LEADER: usize = 49;

impl<'a, T: Text + ?Sized> Scan<'a, T> {
    /// The column of the nearest `//` comment above the cursor, or `None`.
    ///
    /// Blank lines are skipped; if there is no such comment on its own line, the
    /// line directly above is searched for one starting *after* code.
    pub(crate) fn align_with_line_comment(&self) -> Option<i32> {
        let mut trypos = self.find_line_comment();
        if trypos.is_none() && self.cursor.lnum > LineNr::ONE {
            // There may be a statement before the comment; search from the
            // end of the line above for a comment start.
            let lnum = self.cursor.lnum - 1;
            if let Some(col) = self.rules.line_comment(&self.line(lnum)) {
                let lnum = self.cursor.lnum - 1;
                trypos = Some(Pos {
                    lnum,
                    col: ColNr::from_index(col),
                    coladd: 0,
                });
            }
        }
        trypos.map(|pos| self.text.column(pos.lnum, pos.col))
    }

    /// The indent for a line inside a `/* */` comment whose opener is at
    /// `comment`.
    pub(crate) fn align_in_comment(&self, line: &Line, comment: &mut Pos) -> i32 {
        // Start from how indented the line that opens the comment is.
        let mut amount = self.text.column(comment.lnum, comment.col);

        if self.align_with_comment_leader(line, comment, &mut amount) {
            return amount;
        }

        // A line starting with an asterisk lines up with the asterisk in the
        // opener; anything else with the first character of the comment text.
        if line.starts_with(b'*') {
            return amount + 1;
        }

        // More than one line below the opener: take the indent of the
        // previous non-empty line.
        for lnum in (comment.lnum + 1).up_to(line.cur_curpos.lnum).rev() {
            if !self.linewhite(lnum) {
                return self.text.indent(lnum);
            }
        }

        // Directly below the opener.  With 'cinoptions' `CO` -- or with
        // nothing after the opener -- add `c`; otherwise line up with the
        // text that follows the opener.
        let mut nothing_after_opener = true;
        if !self.rules.amounts.in_comment_always {
            // `comment` is the position of a `/*` in this buffer, so `col + 2`
            // is the byte after the `*` -- at worst one past the line's end,
            // which reads as the terminator.
            let start = self.line(comment.lnum);
            let look = usize::try_from(comment.col).unwrap_or(0) + 2; // skip / and *
            nothing_after_opener = byte_at(&start, look) == 0;
            if !nothing_after_opener {
                let at = white_from(&start, look);
                drop(start);
                comment.col = ColNr::try_from(at).expect("a column within a line fits a ColNr");
            }
        }
        amount = self.text.column(comment.lnum, comment.col);
        if self.rules.amounts.in_comment_always || nothing_after_opener {
            amount += self.rules.amounts.in_comment;
        }
        amount
    }

    /// Walk 'comments' looking for an item whose *end* part describes this
    /// line, writing the amount it implies into `amount`. Answers whether
    /// there is one.
    ///
    /// An item whose middle fits but whose start is not what the comment
    /// starts with is passed over, and still counts as one: the fallbacks in
    /// [`align_in_comment`](Self::align_in_comment) are not for such a line.
    fn align_with_comment_leader(&self, line: &Line, comment: &Pos, amount: &mut i32) -> bool {
        let text = line.theline();
        let mut start = Leader::default();
        let mut middle = Leader::default();
        let mut done = false;

        let mut rest = self.rules.comments;
        while !rest.is_empty() {
            let (part, flags, after) = Leader::parse(rest);
            rest = after;
            match part {
                Some(Part::Start) => {
                    start = flags;
                    continue;
                }
                Some(Part::Middle) => {
                    middle = flags;
                    continue;
                }
                Some(Part::End) => {}
                None => continue,
            }
            let end = flags;
            let width_past_middle =
                || self.text.width(start.bytes()) - self.text.width(middle.bytes());

            // Our line starts with the *middle* leader: line it up with the
            // comment opener, per this item.
            if middle.starts(text) && !end.starts(text) {
                done = true;
                if self.cursor.lnum > LineNr::ONE {
                    let prev = self.cursor.lnum - 1;
                    // The line above starting with the start leader: its
                    // indent plus the offset.  With the middle leader: its
                    // indent and nothing more.
                    let (above_starts, above_middles) = {
                        let above = self.line(prev);
                        let above = &above[white(&above)..];
                        (start.starts(above), middle.starts(above))
                    };
                    if above_starts {
                        *amount = self.text.indent(prev);
                    } else if above_middles {
                        *amount = self.text.indent(prev);
                        break;
                    } else {
                        let opener = self.line(comment.lnum);
                        let opener = opener.get(comment.col.as_usize()..);
                        if !start.starts(opener.unwrap_or_default()) {
                            continue;
                        }
                    }
                }
                if start.offset != 0 {
                    *amount += start.offset;
                } else if start.align_right {
                    *amount += width_past_middle();
                }
                break;
            }

            // Our line starts with the *end* leader: line it up with the
            // middle one.
            if !middle.starts(text) && end.starts(text) {
                *amount = self.text.indent(self.cursor.lnum - 1);
                if end.offset != 0 {
                    *amount += end.offset;
                } else if end.align_right {
                    *amount += width_past_middle();
                }
                done = true;
                break;
            }
        }
        done
    }
}

/// Which part of a three-part comment an item of 'comments' is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Part {
    Start,
    Middle,
    End,
}

/// One part of a three-part comment: what its lines start with.
#[derive(Default, Debug)]
struct Leader {
    /// `None` until an item says.
    text: Option<Vec<u8>>,
    /// The number among the flags.
    offset: i32,
    /// The `r` flag, with no `l` after it.
    align_right: bool,
}

impl Leader {
    /// The first item of 'comments', and the rest of the option.
    fn parse(option: &[u8]) -> (Option<Part>, Leader, &[u8]) {
        let mut leader = Leader::default();
        let mut part = None;
        let mut at = 0;
        loop {
            match byte_at(option, at) {
                0 => break,
                b':' => {
                    at += 1;
                    break;
                }
                b's' => part = Some(Part::Start),
                b'm' => part = Some(Part::Middle),
                b'e' => part = Some(Part::End),
                b'l' => leader.align_right = false,
                b'r' => leader.align_right = true,
                b'-' | b'0'..=b'9' => {
                    let (offset, used) = number(&option[at..]);
                    leader.offset = offset;
                    at += used.max(1);
                    continue;
                }
                _ => {}
            }
            at += 1;
        }
        let mut text = Vec::new();
        let rest = next_option_part(&option[at..], &mut text);
        text.truncate(MAX_LEADER);
        leader.text = Some(text);
        (part, leader, rest)
    }

    fn bytes(&self) -> &[u8] {
        self.text.as_deref().unwrap_or_default()
    }

    /// Whether `line` starts with it. No item yet is what an empty line
    /// starts with.
    fn starts(&self, line: &[u8]) -> bool {
        match &self.text {
            Some(text) => line.starts_with(text),
            None => line.is_empty(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_item_of_comments_is_flags_and_a_leader() {
        let (part, leader, rest) = Leader::parse(b"sr-2:/*,mb:*,ex:*/");
        assert_eq!(part, Some(Part::Start));
        assert_eq!((leader.offset, leader.align_right), (-2, true));
        assert_eq!(leader.bytes(), b"/*");
        assert!(leader.starts(b"/* a"));
        assert_eq!(rest, b"mb:*,ex:*/");
        let (part, leader, _) = Leader::parse(b"://");
        assert_eq!(part, None);
        assert_eq!(leader.bytes(), b"//");
    }

    #[test]
    fn only_an_empty_line_starts_with_no_leader() {
        assert!(Leader::default().starts(b""));
        assert!(!Leader::default().starts(b"x"));
    }
}
