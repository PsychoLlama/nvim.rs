//! `il` (the current line without its surrounding white space) and `al`
//! (every line of the buffer).

#![forbid(unsafe_code)]

use super::NoObject;
use crate::ascii::ascii_iswhite;
use crate::cursor::inc_cursor;
use crate::drawscreen::{UPD_INVERTED, redraw_curbuf_later, showmode};
use crate::mbyte::head_off;
use crate::memline::Lines;
use crate::normal::defs::{MotionType, OpArg};
use crate::normal::{VisualMode, set_visual_anchor, set_visual_mode, visual_active, visual_anchor};
use crate::option::vars::P_SEL;
use crate::pos::ltoreq;
use crate::types::{ColNr, LineNr, Pos};
use crate::winlayer::{Buf, Win};

/// Select the current line (`il`, `include` false) or all lines (`al`).
///
/// `il` fails on a blank or white-space-only line. Outside Visual mode it
/// fills in the pending operator `op`; in Visual mode it replaces the
/// selection (`al` linewise, `il` charwise).
pub(crate) fn current_line(op: &mut OpArg, include: bool) -> Result<(), NoObject> {
    let win = Win::current();
    if include {
        if visual_active() {
            set_visual_anchor(Pos {
                lnum: LineNr::ONE,
                ..Pos::NOWHERE
            });
            set_visual_mode(VisualMode::LINE);
            redraw_curbuf_later(UPD_INVERTED);
            showmode();
        } else {
            op.cursor_start = win.w_cursor();
            op.restore_cursor = true;
            op.start = Pos {
                lnum: LineNr::ONE,
                ..Pos::NOWHERE
            };
            op.motion_type = MotionType::LineWise;
        }
        win.set_w_cursor(Pos {
            lnum: Buf::current().line_count(),
            ..Pos::NOWHERE
        });
        return Ok(());
    }

    let cursor = win.w_cursor();
    let (start, last) = {
        let mut lines = Lines::current();
        let line = lines.line(cursor.lnum);
        let start = line.iter().take_while(|&&b| ascii_iswhite(b)).count();
        let mut end = line.len();
        while end > start {
            // The previous character's first byte.
            let prev = end - 1 - head_off(&line, end - 1);
            if !ascii_iswhite(line[prev]) {
                break;
            }
            end = prev;
        }
        let last = (start != end).then(|| end - 1 - head_off(&line, end - 1));
        drop(line);
        (start, last)
    };
    // A blank or white-space-only line has no inner line.
    let Some(last) = last else {
        return Err(NoObject);
    };

    let start_pos = Pos {
        col: ColNr::from_index(start),
        coladd: 0,
        ..cursor
    };
    let end_pos = Pos {
        col: ColNr::from_index(last),
        coladd: 0,
        ..cursor
    };
    if visual_active() {
        set_visual_anchor(start_pos);
        win.set_w_cursor(end_pos);
        if P_SEL.first_byte() == b'e' && ltoreq(visual_anchor(), win.w_cursor()) {
            inc_cursor();
        }
        set_visual_mode(VisualMode::CHAR);
        redraw_curbuf_later(UPD_INVERTED);
        showmode();
    } else {
        op.start = start_pos;
        op.motion_type = MotionType::CharWise;
        op.inclusive = true;
        win.set_w_cursor(end_pos);
    }
    Ok(())
}
