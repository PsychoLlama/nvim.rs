//! What a search is for, once the text at its start has been read, and the
//! search for a directive's partner, which goes by lines alone.

#![forbid(unsafe_code)]

use pos::{ColNr, LineNr, Pos};
use unicode::{Codepoint, char_at};

use crate::Text;
use crate::find::{Direction, Rules, Target, at_col, backslash_count, c_cluster_len, cluster_len};
use crate::lexical::{byte_at, white};

/// What the walk is looking for, once `initc` and the text under the
/// cursor have been interpreted.
#[derive(Debug)]
pub(crate) struct Goal {
    /// The character that opens; NUL when looking for a comment end.
    pub initc: Codepoint,
    /// The character that closes.
    pub findc: Codepoint,
    pub backwards: bool,
    /// Which way a comment end is being looked for; `None` when the goal
    /// is a bracket pair.
    pub comment_dir: Option<Direction>,
    /// Running backwards into a `*/` does not end the search: any comment
    /// will do.
    pub ignore_cend: bool,
    /// The goal is a raw-string start.
    pub raw_string: bool,
    /// Whether the bracket the walk started on was itself escaped; only a
    /// match with the same escaping counts.
    pub match_escaped: bool,
}

/// What interpreting `initc` decided to do.
#[derive(Debug)]
pub(crate) enum Plan {
    /// Walk the text looking for this.
    Walk(Goal),
    /// Walk lines looking for a `#if`/`#else`/`#endif` partner, in this
    /// direction.
    Directive(Direction),
    /// There is nothing to look for.
    Nothing,
}

/// Interpret `target` and, for [`Target::Here`], the text at `pos`.
///
/// May move `pos` — onto the other half of a `/*` or `*/`, or forward
/// along the line to the first bracket after it. `line` is the line `pos` is
/// on.
pub(crate) fn make_plan(
    target: Target,
    direction: Option<Direction>,
    pos: &mut Pos,
    line: &[u8],
    rules: &Rules<'_>,
) -> Plan {
    let mut goal = Goal {
        initc: Codepoint::NUL,
        findc: Codepoint::NUL,
        backwards: false,
        comment_dir: None,
        ignore_cend: false,
        raw_string: false,
        match_escaped: false,
    };

    match target {
        Target::Comment { .. } | Target::RawString => {
            let direction = direction.unwrap_or(Direction::Backward);
            goal.comment_dir = Some(direction);
            goal.ignore_cend = target == Target::Comment { past_others: true };
            goal.backwards = direction == Direction::Backward;
            goal.raw_string = target == Target::RawString;
            Plan::Walk(goal)
        }
        Target::Bracket(bracket) => {
            goal.initc = bracket;
            find_pair(&mut goal, rules.pairs, true);
            if let Some(direction) = direction {
                goal.backwards = direction == Direction::Backward;
            }
            if goal.findc == 0 {
                return Plan::Nothing;
            }
            Plan::Walk(goal)
        }
        Target::Directive => direction.map_or(Plan::Nothing, Plan::Directive),
        Target::Here => plan_here(goal, pos, line, rules),
    }
}

/// [`make_plan`] for what is at or after `pos` on its line.
fn plan_here(mut goal: Goal, pos: &mut Pos, line: &[u8], rules: &Rules<'_>) -> Plan {
    // Only check for the special things when 'cpo' has no '%'.
    if !rules.count_quoted {
        let white = white(line);
        let col = pos.col.as_usize();
        let at = |off: isize| at_col(line, col, off);
        if byte_at(line, white) == b'#' && pos.col <= ColNr::from_index(white) {
            // Are we before or at #if, #else etc.?
            if let Some(direction) = partner_direction(line) {
                return Plan::Directive(direction);
            }
        } else if at(0) == b'/' {
            // Are we on a comment?
            if at(1) == b'*' {
                goal.comment_dir = Some(Direction::Forward);
                pos.col += 1;
            } else if pos.col > ColNr::ZERO && at(-1) == b'*' {
                goal.comment_dir = Some(Direction::Backward);
                pos.col -= 1;
            }
        } else if at(0) == b'*' {
            if at(1) == b'/' {
                goal.comment_dir = Some(Direction::Backward);
            } else if pos.col > ColNr::ZERO && at(-1) == b'/' {
                goal.comment_dir = Some(Direction::Forward);
            }
        }
        goal.backwards = goal.comment_dir == Some(Direction::Backward);
    }
    if goal.comment_dir.is_some() {
        return Plan::Walk(goal);
    }

    // Not on a comment or on the # at the start of a line: look for a
    // brace anywhere on this line at or after the position. Beyond the end
    // of the line, use its last character.
    if pos.col.as_usize() >= line.len() && pos.col != ColNr::ZERO {
        pos.col -= 1;
    }
    loop {
        let rest = &line[pos.col.as_usize().min(line.len())..];
        goal.initc = char_at(rest);
        if goal.initc == 0 {
            break;
        }
        find_pair(&mut goal, rules.pairs, false);
        if goal.findc != 0 {
            if !rules.count_escaped {
                goal.match_escaped = backslash_count(line, pos.col.as_usize()) & 1 != 0;
            }
            return Plan::Walk(goal);
        }
        pos.col = ColNr::from_index(pos.col.as_usize() + cluster_len(rest));
    }
    // No brace in the line; maybe use "  #if" then.
    if !rules.count_quoted
        && byte_at(line, white(line)) == b'#'
        && let Some(direction) = partner_direction(line)
    {
        return Plan::Directive(direction);
    }
    Plan::Nothing
}

/// Look `goal.initc` up in `'matchpairs'`.
///
/// `'matchpairs'` is `"x:y,x:y"`. On a hit, `findc` becomes the opposite
/// character and `backwards` the direction to look in; with `switchit`
/// the roles are swapped, which is how `%` on a closing bracket comes to
/// look backwards for the opening one. Everything is left alone when the
/// character is not in the option.
fn find_pair(goal: &mut Goal, pairs: &[u8], switchit: bool) {
    let (initc, findc) = (&mut goal.initc, &mut goal.findc);
    let backwards = &mut goal.backwards;
    // The walk reads the value as the C string it is: the end is a NUL.
    let char_from = |i: usize| char_at(pairs.get(i..).unwrap_or_default());
    let len_from = |i: usize| c_cluster_len(pairs.get(i..).unwrap_or_default());
    let mut ptr = 0;
    while ptr < pairs.len() {
        // The opening half of this pair.
        if char_from(ptr).get() == (*initc).get() {
            let other = char_from(ptr + len_from(ptr) + 1);
            if switchit {
                *findc = *initc;
                *initc = other;
                *backwards = true;
            } else {
                *findc = other;
                *backwards = false;
            }
            return;
        }
        // The closing half.
        let prev = ptr;
        ptr += len_from(ptr) + 1;
        if char_from(ptr).get() == (*initc).get() {
            if switchit {
                *findc = *initc;
                *initc = char_from(prev);
                *backwards = false;
            } else {
                *findc = char_from(prev);
                *backwards = true;
            }
            return;
        }
        ptr += len_from(ptr);
        if byte_at(pairs, ptr) == b',' {
            ptr += 1;
        }
    }
}

/// Which way the directive on `line` has its partner, if it is one that has.
fn partner_direction(line: &[u8]) -> Option<Direction> {
    let word = after_hash(line, white(line));
    if word.starts_with(b"if") || word.starts_with(b"el") {
        Some(Direction::Forward)
    } else if word.starts_with(b"endif") {
        Some(Direction::Backward)
    } else {
        None
    }
}

/// The directive name after the `#` at `hash`: one byte on, then white
/// space skipped.
fn after_hash(line: &[u8], hash: usize) -> &[u8] {
    let rest = &line[(hash + 1).min(line.len())..];
    &rest[white(rest)..]
}

/// Walk lines looking for the `#if`/`#else`/`#endif` that partners the
/// one the cursor is on.
///
/// Looking back, an `#else` is only the answer when it `may_be_else`: from an
/// `#endif`, the partner is the `#if`.
pub(crate) fn find_directive<T: Text + ?Sized>(
    text: &T,
    mut pos: Pos,
    direction: Direction,
    may_be_else: bool,
) -> Option<Pos> {
    if text.interrupted() {
        return None;
    }
    let forward = direction == Direction::Forward;
    let mut count = 0;
    pos.col = ColNr::ZERO;
    loop {
        if forward {
            if pos.lnum == text.line_count() {
                break;
            }
        } else if pos.lnum == LineNr::ONE {
            break;
        }
        pos.lnum += if forward { 1 } else { -1 };
        if text.poll() {
            break;
        }
        let line = text.line(pos.lnum);
        let white = white(&line);
        if byte_at(&line, white) != b'#' {
            continue;
        }
        pos.col = ColNr::from_index(white);
        let word = after_hash(&line, white);
        if forward {
            if word.starts_with(b"if") {
                count += 1;
            } else if word.starts_with(b"el") {
                if count == 0 {
                    return Some(pos);
                }
            } else if word.starts_with(b"endif") {
                if count == 0 {
                    return Some(pos);
                }
                count -= 1;
            }
        } else if word.starts_with(b"if") {
            if count == 0 {
                return Some(pos);
            }
            count -= 1;
        } else if may_be_else && word.starts_with(b"el") {
            if count == 0 {
                return Some(pos);
            }
        } else if word.starts_with(b"endif") {
            count += 1;
        }
        drop(line);
    }
    None
}
