//! `:diffget`, `:diffput`, `do` and `dp`.
//!
//! All three spellings end in `diffgetput`, which copies one diff block's lines
//! between two buffers.  The command forms accept a range, which is in *this*
//! buffer's line numbers and has to be mapped onto the block list before the
//! copy; `nv_diffgetput` is the Normal-mode form, where the range is the block
//! under the cursor.

#![forbid(unsafe_code)]

use super::*;
use crate::buffer::buflist_findpat_prefix;
use crate::bufwrite::E_BUFFER_CHANGED_UNEXPECTEDLY;
use crate::charset::skip;
use crate::extmark::EXTMARK_NOOP;
use crate::extmark::EXTMARK_UNDO;
use crate::message_fmt::msg_bytes;
use crate::narrow::as_index;
use crate::narrow::len_as_int;
use crate::narrow::number_as_int;
use crate::optionstr::OptString;
use crate::register::RegName;
use crate::semsg;
use crate::types::CmdIdx;
use crate::types::EcmdCmd;
use crate::types::Handle;
use crate::types::{CmdLine, ExArgt};
use crate::winlayer::{Buf, TabPage, Win, windows};
use core::ffi::{CStr, c_int};

/// `emsg(gettext(msg))`, the pair every error here is reported through.
fn emsg_gettext(msg: &'static CStr) {
    emsg(gettext(msg));
}

/// Whether `:diffput` may write into `buffer` -- or the command is not
/// `:diffput` at all, in which case nothing has to be modifiable.
fn writable_target(buffer: Buf, cmdidx: CmdIdx) -> bool {
    cmdidx != CmdIdx::diffput || buffer.b_p_ma() != 0
}

/// `do` and `dp`: get or put the diff block under the cursor.
///
/// With a count the block is named by *buffer number* rather than by
/// position, which is the only way to choose a side in a three-way diff.
pub fn nv_diffgetput(put: bool, count: size_t) {
    if buf_is_prompt(current_buf()) {
        vim_beep(OPT_BO_FLAG_OPERATOR);
        return;
    }
    let mut ea: ExArg = ExArg {
        line: CmdLine::EMPTY,
        cmdidx: if put {
            CmdIdx::diffput
        } else {
            CmdIdx::diffget
        },
        argt: ExArgt::NONE,
        skip: false,
        forceit: false,
        addr_count: 0,
        line1: LineNr::ZERO,
        line2: LineNr::ZERO,
        number1: 0,
        number2: 0,
        addr_type: CmdAddr::Lines,
        flags: 0,
        do_ecmd_cmd: EcmdCmd::None,
        do_ecmd_lnum: LineNr::ZERO,
        append: false,
        usefilter: false,
        amount: 0,
        regname: RegName::UNNAMED,
        force_bin: None,
        read_edit: false,
        mkdir_p: false,
        force_ff: None,
        force_enc: None,
        bad_char: 0,
        useridx: 0,
        errmsg: None,
        source: None,
        cond_stack: None,
    };
    if count != 0 as size_t {
        ea.set_arg_text(format!("{count}").as_bytes());
    }
    ea.line1 = Win::current().cursor().lnum();
    ea.line2 = Win::current().cursor().lnum();
    ex_diffgetput(&mut ea);
}

/// `:diffget` and `:diffput`, with their optional range and buffer argument.
///
/// Three things have to be resolved before the copy: which buffer is the
/// other side (the argument, or the only other buffer in the diff), which
/// line range in *this* buffer is meant, and -- for `:diffput` -- that the
/// destination is modifiable.
pub fn ex_diffgetput(excmd: &mut ExArg) {
    let tp = TabPage::current();
    let idx_cur = tp.diff_index(Buf::current());
    if idx_cur == DB_COUNT {
        emsg_gettext(c"E99: Current buffer is not in diff mode");
        return;
    }
    let cmdidx = excmd.cmdidx;
    let mut idx_other = 0;
    if excmd.line.byte_at(excmd.line.arg) == 0 {
        // No argument: the other side is the one other buffer in the diff,
        // and it is an error if there are two of them to choose from.
        let mut found_not_ma = false;
        while idx_other < DB_COUNT {
            if let Some(buf) = tp.diffbuf(as_index(idx_other)).filter(|b| !b.is_current()) {
                if writable_target(buf, cmdidx) {
                    break;
                }
                found_not_ma = true;
            }
            idx_other += 1;
        }
        if idx_other == DB_COUNT {
            if found_not_ma {
                emsg_gettext(c"E793: No other buffer in diff mode is modifiable");
            } else {
                emsg_gettext(c"E100: No other buffer in diff mode");
            }
            return;
        }
        for i in idx_other + 1..DB_COUNT {
            if let Some(buf) = tp.diffbuf(as_index(i)).filter(|b| !b.is_current())
                && writable_target(buf, cmdidx)
            {
                let msg = c"E101: More than two buffers in diff mode, don't know which one to use";
                emsg_gettext(msg);
                return;
            }
        }
    } else {
        // The argument names the other buffer, by number or by pattern,
        // its trailing white space dropped.
        let arg = excmd.line.arg;
        let mut end = excmd.line.end_of(arg);
        while end > arg && ascii_iswhite(c_int::from(excmd.line.byte_at(end - 1))) {
            end -= 1;
        }
        let digits = excmd
            .line
            .slice_at(arg, end - arg)
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        let nr = if arg + digits == end {
            // `atol`'s answer, cut to an `int` as upstream's cast cuts it.
            Handle::from_number(number_as_int(skip::decimal(excmd.line.rest_of(arg)).0))
        } else {
            let found =
                buflist_findpat_prefix(excmd.line.cstr_from(arg), end - arg, false, true, false);
            let Ok(found) = found else {
                return;
            };
            found
        };
        let Some(buf) = find_buf(nr) else {
            let arg = msg_bytes(excmd.line.arg());
            semsg!("E102: Can't find buffer \"{arg}\"");
            return;
        };
        if buf.raw() == Buf::current_raw() {
            return;
        }
        idx_other = tp.diff_index(buf);
        if idx_other == DB_COUNT {
            let arg = msg_bytes(excmd.line.arg());
            semsg!("E103: Buffer \"{arg}\" is not in diff mode");
            return;
        }
    }

    DIFF_BUSY.set(true);
    if excmd.addr_count == 0 {
        // Without a range the block *above* the cursor is meant, except at
        // the very end of the buffer where the filler below it is.
        let line1 = excmd.line1;
        // The short circuit is upstream's.
        let below_end = line1 == Buf::current().line_count()
            && diff_check_with_linestatus(Win::current(), line1) == (0, 0)
            && (line1 == LineNr::ONE || {
                let (fill, linestatus) = diff_check_with_linestatus(Win::current(), line1 - 1);
                fill >= 0 && linestatus == 0
            });
        if below_end {
            excmd.line2 += 1;
        } else if line1 > LineNr::ZERO {
            excmd.line1 -= 1;
        }
    }

    // `:diffput` writes into the *other* buffer, so the autocommand context
    // moves there for the copy.
    let put = cmdidx != CmdIdx::diffget;
    let switch =
        put.then(|| CtxSwitch::to_buf(tp.used_diffbuf(as_index(idx_other)), CtxSwitchFlags::NONE));
    let (idx_from, idx_to) = if put {
        (idx_cur, idx_other)
    } else {
        (idx_other, idx_cur)
    };
    let moved = if Buf::current().b_changed() == 0 {
        change_warning(Buf::current(), 0);
        // The warning can run autocommands, which can move us.
        tp.diff_index(Buf::current()) != idx_to
    } else {
        false
    };
    if moved {
        emsg_gettext(E_BUFFER_CHANGED_UNEXPECTEDLY);
        // Upstream 0f7bd6a3cd: the jump past the restore leaked the switch.
        drop(switch);
    } else {
        let (line1, line2) = (excmd.line1, excmd.line2);
        diffgetput(excmd.addr_count, idx_cur, idx_from, idx_to, line1, line2);
        // Syncing undo only works for the current buffer, but `:diffput`
        // changed another one: sync it if the command was typed.
        if put && KEY_TYPED.get() {
            u_sync(false);
        }
        drop(switch);
    }
    DIFF_BUSY.set(false);
    if DIFF_NEED_UPDATE.get() {
        diff_update(None);
    }
    check_cursor(Win::current());
    changed_line_abv_curs();
    if tp.diff_len() == 0 {
        // The last block went away: the diff folds have nothing left to
        // describe, so every window folding by `diff` is rebuilt.
        for wp in windows() {
            let by_diff = wp.read().w_onebuf_opt.wo_fdm.first_byte() == b'd';
            if wp.wo_diff() != 0 && by_diff && wp.wo_fen() != 0 {
                fold_update_all(wp);
            }
        }
    }
    if DIFF_NEED_UPDATE.get() {
        DIFF_NEED_UPDATE.set(false);
    } else {
        diff_redraw(false);
        let here = Buf::current_or_none();
        fire_diff_updated(here);
    }
}

/// Copy the lines of the blocks between `line1` and `line2` from one buffer
/// to the other.
///
/// The walk runs with `DIFF_BUSY` set, so `diff_mark_adjust_tp` only shifts
/// line numbers instead of rebuilding the block list underneath it; the
/// blocks are then patched up here as each one is copied. `start_skip` and
/// `end_skip` are how much of the first and last block the range cuts off.
///
/// The walk holds an index, never a block: `u_save` and `changed_lines` run
/// user code, and the list's generation says whether the index still means
/// what it did. Any change of shape stops the walk there.
fn diffgetput(
    addr_count: c_int,
    idx_cur: c_int,
    idx_from: c_int,
    idx_to: c_int,
    line1: LineNr,
    line2: LineNr,
) {
    let (idx_cur, idx_from, idx_to) = (as_index(idx_cur), as_index(idx_from), as_index(idx_to));
    let tp = TabPage::current();
    let mut off: i32 = 0;
    let mut at = 0;
    while at < tp.diff_len() {
        let (df_lnum, df_count) = {
            let tpr = tp.read();
            let blocks = &tpr.tp_diff;
            if addr_count == 0 {
                // Without a range, a run of blocks that touch is taken as one.
                while let Some(next) = blocks.get(at + 1)
                    && next.df_lnum[idx_cur] == blocks[at].end(idx_cur)
                    && next.df_lnum[idx_cur] == line1 + off + 1
                {
                    at += 1;
                }
            }
            let out = (blocks[at].df_lnum, blocks[at].df_count);
            drop(tpr);
            out
        };
        let end = |idx: usize| df_lnum[idx] + df_count[idx];
        if df_lnum[idx_cur] > line2 + off {
            break;
        }
        let mut freed = false;
        let mut lnum = df_lnum[idx_to];
        let mut count = df_count[idx_to];
        let generation = tp.tp_diff_gen();
        // The short circuit is upstream's.
        // The empty line of an empty buffer is deleted below: include it in
        // the undo information, or undo leaves a line behind.
        let undo_bot = lnum + count + i32::from(count == 0 && buf_is_empty(Buf::current()));
        let undoable = end(idx_cur) > line1 + off && u_save(lnum - 1, undo_bot).is_ok();
        // `u_save` can run `FileChangedRO`.
        if tp.tp_diff_gen() != generation {
            break;
        }
        if undoable {
            // With a range, the first and last block of it are only partly
            // copied; `start_skip`/`end_skip` are the parts left out.
            let mut start_skip = 0;
            let mut end_skip = 0;
            if addr_count > 0 {
                start_skip = line1 + off - df_lnum[idx_cur];
                if start_skip > 0 {
                    if start_skip > count {
                        lnum += count;
                        count = 0;
                    } else {
                        count -= start_skip;
                        lnum += start_skip;
                    }
                } else {
                    start_skip = 0;
                }
                end_skip = end(idx_cur) - 1 - (line2 + off);
                if end_skip > 0 {
                    if idx_cur == idx_from {
                        count = count.min(df_count[idx_cur] - start_skip - end_skip);
                    } else {
                        count -= end_skip;
                        end_skip = (df_count[idx_from] - start_skip - count).max(0);
                    }
                } else {
                    end_skip = 0;
                }
            }

            let mut buf_empty = buf_is_empty(Buf::current());
            let mut added: c_int = 0;
            for _ in 0..count {
                buf_empty = Buf::current().line_count() == LineNr::ONE;
                if ml_delete(lnum).is_ok() {
                    added -= 1;
                }
            }
            let mut i = 0;
            while i < df_count[idx_from] - start_skip - end_skip {
                let src = tp.used_diffbuf(idx_from);
                let nr = df_lnum[idx_from] + start_skip + i;
                if nr > src.line_count() {
                    break;
                }
                // A copy, because `ml_append` writes into the buffer this
                // line was read from. Its length counts the terminator,
                // which is why the copy keeps one.
                let text = Lines::in_buffer(src).line_copy(nr);
                let at = lnum + i - 1;
                let _ = ml_append_cstr(at, text.as_cstr());
                added += 1;
                if buf_empty && Buf::current().line_count() == LineNr::new(2) {
                    buf_empty = false;
                    let _ = ml_delete(LineNr::new(2));
                }
                i += 1;
            }
            let new_count = df_count[idx_to] + added;
            tp.edit().tp_diff[at].df_count[idx_to] = new_count;

            // A block that now reads the same in every buffer is not a
            // difference any more.
            let mut freed_ranges = None;
            if start_skip == 0 && end_skip == 0 {
                let slots = tp.tp_diffbuf();
                let tpr = tp.read();
                let dp = &tpr.tp_diff[at];
                let all_equal = (0..DB_COUNT as usize).all(|i| {
                    slots[i].is_none()
                        || i == idx_from
                        || i == idx_to
                        || diff_equal_entry(dp, &slots, idx_from, i)
                });
                drop(tpr);
                if all_equal {
                    // The ranges, kept for the fold update below; the block
                    // itself goes now.
                    let dp = tp.with_diff(|blocks| blocks.remove(at));
                    freed_ranges = Some((dp.df_lnum, dp.df_count));
                    freed = true;
                }
            }
            let generation = tp.tp_diff_gen();

            let last = lnum + count - 1;
            let max = MAXLNUM.get();
            let amount = added;
            if added != 0 {
                mark_adjust(lnum, last, max, amount, EXTMARK_NOOP);
                if Win::current().cursor().lnum() >= lnum {
                    if Win::current().cursor().lnum() >= lnum + count {
                        let moved = Win::current().cursor().lnum() + amount;
                        Win::current()
                            .cursor()
                            .set_lnum(moved.min(Buf::current().line_count()));
                    } else if added < 0 {
                        Win::current().cursor().set_lnum(lnum);
                    }
                }
            }
            let cb = Buf::current();
            extmark_adjust(cb, lnum, last, max, amount, EXTMARK_UNDO);
            changed_lines(cb, lnum, ColNr::ZERO, lnum + count, amount, true);
            if let Some((lnum, count)) = &freed_ranges {
                diff_fold_update(lnum, count, len_as_int(idx_to));
            }
            // `mark_adjust` may drop blocks, and `changed_lines` runs
            // autocommands and buffer-update callbacks: if either changed
            // the list's shape, the index no longer means this block.
            // Upstream re-checks only when lines were added or removed, and
            // otherwise writes through a block that may be gone.
            if tp.tp_diff_gen() != generation {
                break;
            }
            if !freed {
                // `mark_adjust` may have changed the count in a wrong way.
                tp.edit().tp_diff[at].df_count[idx_to] = new_count;
            }
            if idx_cur == idx_to {
                off += amount;
            }
        }
        if !freed {
            at += 1;
        }
    }
}
