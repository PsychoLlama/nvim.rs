//! `J` and `gJ` -- joining lines.
//!
//! [`do_join`] is two passes. The first ([`measure_join`]) walks the lines
//! forwards, works out how much of each survives once [`skip_comment`] has
//! trimmed a comment leader and how many spaces go in each seam, and builds
//! the joined line as it goes, remembering where each line landed. Nothing
//! has changed by then, so it can be interrupted. The second ([`apply_join`])
//! puts the joined line in the place of them all, as one edit, and moves the
//! marks to where their lines landed.
//!
//! The seam width is the fiddly part: normally one space, two after `.`, `?`
//! or `!` under 'joinspaces', none before `)` or after a TAB, none at all for
//! `gJ`, and none between two multi-byte characters under the
//! 'formatoptions' `M`/`B` rules -- which exist because CJK text has no spaces
//! between words and a join must not invent one.

#![forbid(unsafe_code)]

use crate::change::{COM_FIRST, COM_MIDDLE, COM_START, Splice, write_lines};
use crate::extmark::{EXTMARK_NOOP, Extent};
use crate::mark::mark_adjust;
use crate::mbyte::Codepoint;
use crate::narrow::len_as_int;
use crate::winlayer::Win;
use core::ffi::c_int;

use super::*;
use crate::ex_docmd::cmdmod_has;
use crate::mbyte::char_at;
use crate::option::cpo_has;
use crate::option::defs::{CpoFlag, FoFlag};
use crate::pos::MAXLNUM;
use crate::types::Failed;

/// Where the text of `line` starts once its comment leader is skipped, and
/// whether the line ends *inside* an unclosed comment.
///
/// `process` false only answers the second question and leaves the start at
/// 0; that is how the caller decides whether the *next* line's leader may be
/// removed at all, since a leader is only noise when the line before it was a
/// comment too.
///
/// `skip_first` ignores a leader with the `f` flag (one that starts a new
/// item, like a list bullet) unless it is part of a three-piece comment,
/// both when asking about an unclosed comment and when removing it.
pub fn skip_comment(
    line: &[u8],
    process: bool,
    include_space: bool,
    skip_first: bool,
) -> (usize, bool) {
    let (leader_offset, comment_flags) = get_last_leader_offset(line, skip_first);
    // A flag string walked to its `COM_END`, its colon, or its end, whichever
    // comes first.
    let end_or_colon =
        |flags: Option<ComFlags>| flags.map_or(0, |flags| flags.first_of(&[COM_END, b':']));

    // Does the line end with an unclosed comment? It does unless the last
    // leader's flags carry COM_END.
    let is_comment = leader_offset != -1 && end_or_colon(comment_flags) != COM_END;
    if !process {
        return (0, is_comment);
    }

    let (lead_len, flags) = get_leader_len(line, false, include_space);
    if lead_len == 0 {
        return (0, is_comment);
    }

    // A colon means this is not the closing part of a three-part comment.
    // Those are left alone: removing them would be annoying. So is a leader
    // with the 'f' flag, which starts a new item, unless it is part of a
    // three-piece comment.
    let flags = flags.or(comment_flags);
    let flag = end_or_colon(flags);
    let (first, three_piece) = flags.map_or((false, false), |flags| {
        flags.with_rest(|rest| {
            let letters = rest.iter().take_while(|&&b| b != COM_END && b != b':');
            letters.fold((false, false), |(first, three), &b| {
                (
                    first || b == COM_FIRST,
                    three || b == COM_START || b == COM_MIDDLE,
                )
            })
        })
    });
    if (flag == b':' || flag == 0) && (!first || three_piece) {
        return (usize::try_from(lead_len).unwrap_or(0), is_comment);
    }
    (0, is_comment)
}

/// What [`measure_join`] worked out and [`apply_join`] does.
#[derive(Debug)]
struct JoinPlan {
    /// 'formatoptions' `j`: comment leaders are removed.
    remove_comments: bool,
    /// The joined line.
    joined: Vec<u8>,
    /// For line `t`, where the marks on it move: the column its text lands
    /// at less what was skipped of it, and the bytes skipped less the
    /// spaces put in front of it -- `mark_col_adjust`'s two amounts.
    landed: Vec<(ColNr, c_int)>,
    /// What each line break and the text skipped after it became.
    seams: Vec<Splice>,
    /// Length of the joined line, spaces included.
    sumsize: c_int,
    /// Length of the *last* line joined, after skipping.
    currsize: c_int,
    /// Length of the first line, which nothing is skipped of: the column of
    /// the first seam.
    first_size: c_int,
    /// Spaces put in front of the last line joined.
    last_spaces: c_int,
}

/// `J` and `gJ`: join `count` lines from the cursor.
///
/// `insert_space` is the difference between them: `J` puts a space in each
/// seam, `gJ` joins the text as it stands. `use_formatoptions` is false for
/// the callers -- backspace over a line break, and the charwise delete in
/// `op_delete` -- that must not have comment leaders removed underneath them.
/// `setmark` false leaves `'[`/`']` to the caller.
///
/// The cursor line plus `count - 1` must exist.
pub fn do_join(
    count: size_t,
    insert_space: bool,
    save_undo: bool,
    use_formatoptions: bool,
    setmark: bool,
) -> Result<(), Failed> {
    debug_assert!(count >= 1);
    let remove_comments = use_formatoptions && has_format_option(FoFlag::REMOVE_COMS);

    let above = Win::current().cursor().lnum() - 1;
    let past = Win::current().cursor().lnum() + len_as_int(count);
    if save_undo {
        u_save(above, past)?;
    }

    let mut plan = JoinPlan {
        remove_comments,
        joined: Vec::new(),
        landed: Vec::with_capacity(count),
        seams: Vec::with_capacity(count),
        sumsize: 0,
        currsize: 0,
        first_size: 0,
        last_spaces: 0,
    };

    measure_join(count, insert_space, setmark, &mut plan)?;
    apply_join(count, setmark, plan)
}

/// First pass: build the joined line without changing the buffer.
///
/// Answers `Err` when the user interrupted it, which is why the walk calls
/// `line_breakcheck` -- a join can be over a very large count.
///
/// The cursor line plus `count - 1` must exist.
fn measure_join(
    count: size_t,
    insert_space: bool,
    setmark: bool,
    plan: &mut JoinPlan,
) -> Result<(), Failed> {
    // The last character of the line before, and the one before it: the
    // seam rules below are all about those two.
    let mut endcurr1 = Codepoint::NUL;
    let mut endcurr2 = Codepoint::NUL;
    let mut prev_was_comment = false;

    for t in 0..count {
        let mut lines = Lines::current();
        let line = lines.line(Win::current().cursor().lnum() + len_as_int(t));
        let mut curr = 0;
        let mut spaces = 0;

        if t == 0 && setmark && !cmdmod_has(CmdModFlags::LOCKMARKS) {
            let buf = Win::current().buffer();
            buf.edit().b_op_start.lnum = Win::current().cursor().lnum();
            buf.edit().b_op_start.col = ColNr::from_index(line.len());
        }

        if plan.remove_comments {
            // The leader is only noise when the line before was a comment
            // too; otherwise just ask whether *this* line is one.
            if t > 0 && prev_was_comment {
                (curr, prev_was_comment) = skip_comment(&line, true, insert_space, true);
            } else {
                prev_was_comment = skip_comment(&line, false, insert_space, true).1;
            }
        }

        if insert_space && t > 0 {
            curr += skip::white(&line[curr..]);
            let at = c_int::from(byte_at(&line, curr));
            let first = || char_at(&line[curr..]);
            if at != 0
                && at != c_int::from(b')')
                && plan.sumsize != 0
                && endcurr1 != TAB
                // 'formatoptions' M: no space between two multi-byte
                // characters. B: no space if either side is a character
                // that eats one.
                && (!has_format_option(FoFlag::MBYTE_JOIN) || (first().get() < 0x100 && endcurr1.get() < 0x100))
                && (!has_format_option(FoFlag::MBYTE_JOIN2)
                    || (first().get() < 0x100 && !utf_eat_space(endcurr1.get()))
                    || (endcurr1.get() < 0x100 && !utf_eat_space(first().get())))
            {
                if endcurr1 == b' ' {
                    // The line already ends in a space; look one further
                    // back for the 'joinspaces' test below.
                    endcurr1 = endcurr2;
                } else {
                    spaces += 1;
                }
                // 'joinspaces': two spaces after the end of a sentence.
                if p_js() && (endcurr1 == b'.' || endcurr1 == b'?' || endcurr1 == b'!') {
                    spaces += 1;
                }
            }
        }

        let added = spaces;
        if t > 0 {
            let bytes = |n: usize| BCount::try_from(n).expect("a line's length");
            plan.seams.push(Splice {
                lnum: Win::current().cursor().lnum(),
                col: ColNr::new(plan.sumsize),
                old: Extent {
                    row: 1,
                    col: ColNr::from_index(curr),
                    byte: bytes(curr) + 1,
                },
                new: Extent {
                    row: 0,
                    col: ColNr::new(added),
                    byte: bytes(width(added)),
                },
            });
        }

        let text = &line[curr..];
        if t == 0 {
            // Sized as if every line were as long as the first, seams and
            // terminator included: one allocation for the usual join of
            // similar lines, and no growth step per line for `:%j`.
            plan.joined = Vec::with_capacity((text.len() + 2) * count + 1);
        }
        // Where this line's marks go: its spaces start at `sumsize`.
        let removed = len_as_int(curr) - added;
        plan.landed
            .push((ColNr::new(plan.sumsize - removed), removed));
        plan.joined.resize(plan.joined.len() + width(added), b' ');
        plan.joined.extend_from_slice(text);
        plan.currsize = len_as_int(text.len());
        if t == 0 {
            plan.first_size = plan.currsize;
        }
        plan.last_spaces = added;
        plan.sumsize += plan.currsize + added;

        endcurr1 = Codepoint::NUL;
        endcurr2 = Codepoint::NUL;
        if insert_space && !text.is_empty() {
            // The last two characters, stepping back over whole ones.
            let back = |end: usize| end - (head_off(text, end - 1) + 1);
            let mut cend = back(text.len());
            endcurr1 = char_at(&text[cend..]);
            if cend > 0 {
                cend = back(cend);
                endcurr2 = char_at(&text[cend..]);
            }
        }
        drop(line);

        line_breakcheck();
        if GOT_INT.get() {
            return Err(Failed);
        }
    }
    Ok(())
}

/// Second pass: put the joined line in the place of the `count` lines.
///
/// `plan` must be as [`measure_join`] left it.
fn apply_join(count: size_t, setmark: bool, mut plan: JoinPlan) -> Result<(), Failed> {
    // The column the last line starts at, for the cursor below.
    let col = plan.sumsize - plan.currsize - plan.last_spaces;
    let (win, buf) = (Win::current(), Win::current().buffer());
    let lnum = win.cursor().lnum();
    let gone = len_as_int(count) - 1;

    let mut joined = ::core::mem::take(&mut plan.joined);
    joined.push(0);
    write_lines(buf, lnum, count, &[joined], &plan.seams, || {
        // Marks move from each deleted line onto the joined one. Not Vi
        // compatible -- Vi deletes them -- but better. If more spaces are
        // deleted than added, a mark inside them moves no further than what
        // was added.
        for t in (0..count).rev() {
            let (at, spaces_removed) = plan.landed[t];
            let t = len_as_int(t);
            mark_col_adjust(lnum + t, ColNr::ZERO, -t, at.get(), spaces_removed);
        }
        mark_adjust(lnum + 1, lnum + gone, MAXLNUM.get(), -gone, EXTMARK_NOOP);
    })
    .map_err(|_| Failed)?;

    if setmark && !cmdmod_has(CmdModFlags::LOCKMARKS) {
        buf.edit().b_op_end.lnum = lnum;
        buf.edit().b_op_end.col = ColNr::new(plan.sumsize);
    }

    let first_size = ColNr::new(plan.first_size);
    changed_lines(buf, lnum, first_size, lnum + 1 + gone, -gone, true);

    // 'cpoptions' `q`: Vi puts the cursor at the column of the *first*
    // join, Vim at the column of the last.
    Win::current()
        .cursor()
        .set_col(if cpo_has(CpoFlag::JOINCOL) {
            ColNr::new(plan.first_size)
        } else {
            ColNr::new(col)
        });
    check_cursor_col(Win::current());
    Win::current().cursor().set_coladd(0);
    Win::current().set_w_set_curswant(true);
    Ok(())
}
