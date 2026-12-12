//! "DWIM yank": when a session ends, the registers written during it are
//! joined, in document order, from the primary's and every cursor's own
//! values into the primary's (upstream's `mc_reg_gather`).

#![forbid(unsafe_code)]

use super::{MC, mc_count};
use crate::clipboard::set_clipboard;
use crate::context::{CTX_REGS, Context, ctx_free, ctx_load, ctx_save};
use crate::normal::defs::MotionType;
use crate::register::{
    RegName, get_reg_contents_owned, get_unname_register, get_y_previous, get_y_register,
    op_reg_index, write_reg_contents_ex,
};
use crate::shada::shada_encode_regs;
use crate::startup::EXITING;
use crate::types::Pos;
use crate::winlayer::{Buf, Win};

/// The registers that can hold per-cursor values (not the read-only or
/// special ones).
const MC_REGS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789\"-";

/// Register `reg` as it is now, one trailing newline stripped; empty when
/// it is empty.
fn mc_reg_read(reg: u8) -> Vec<u8> {
    let mut text = get_reg_contents_owned(RegName::from_byte(reg), 0)
        .map(|s| s.to_vec())
        .unwrap_or_default();
    if text.last() == Some(&b'\n') {
        text.pop();
    }
    text
}

/// On a session's end: each register written during it is the
/// newline-joined (document order) values of the primary and the cursors,
/// written to the primary's register linewise.
pub(super) fn mc_reg_gather() {
    // Exiting: the windows are freed, the ShaDa file already written.
    if mc_count() == 0 || EXITING.get() {
        return;
    }
    let start = MC.with(|s| s.start_time);
    // Which registers this session wrote, decided before writing them back
    // (which stamps them).
    let gather: Vec<bool> = MC_REGS
        .iter()
        .map(|&r| {
            let idx = if r == b'"' {
                get_unname_register()
            } else {
                op_reg_index(RegName::from_byte(r))
            };
            idx.is_some_and(|i| get_y_register(i).read(|reg| reg.timestamp) >= start)
        })
        .collect();
    if !gather.contains(&true) {
        return;
    }

    // The primary and the cursors in document order: the join concatenates
    // in that order.
    let curbuf = Buf::current().id();
    let mut order: Vec<(Pos, Context)> = vec![(
        Win::current().w_cursor(),
        Context {
            regs: shada_encode_regs(false, start),
            ..Context::default()
        },
    )];
    MC.with(|s| {
        for c in &s.cursors {
            if !c.regs.is_empty() && c.buf == Some(curbuf) {
                let regs = Context {
                    regs: c.regs.clone(),
                    ..Context::default()
                };
                order.push((c.pos, regs));
            }
        }
    });
    if order.len() == 1 {
        // No cursor registers to join (their buffer went?).
        return;
    }
    order.sort_by_key(|(pos, _)| (pos.lnum, pos.col));
    let mut save = Context::default();
    ctx_save(&mut save, CTX_REGS); // The primary's, put back after the reads.

    // Join each gathered register's non-empty values.
    let mut joined: Vec<Vec<u8>> = vec![Vec::new(); MC_REGS.len()];
    for (_, regs) in &mut order {
        ctx_load(regs, CTX_REGS, 0); // Exactly, not merged.
        for (i, &r) in MC_REGS.iter().enumerate() {
            if !gather[i] {
                continue;
            }
            let text = mc_reg_read(r);
            if !text.is_empty() {
                if !joined[i].is_empty() {
                    joined[i].push(b'\n');
                }
                joined[i].extend_from_slice(&text);
            }
        }
    }
    drop(order);
    ctx_load(&mut save, CTX_REGS, 0);
    ctx_free(&mut save);

    // Each register back, linewise; not an empty join (every value empty).
    for (i, &r) in MC_REGS.iter().enumerate() {
        if gather[i] && !joined[i].is_empty() {
            let name = RegName::from_byte(r);
            write_reg_contents_ex(name, &joined[i], false, MotionType::LineWise, 0);
            if r == b'"'
                && let Some(reg) = get_y_previous()
            {
                // The implicit clipboard ('clipboard' unnamed[plus]) gets the
                // joined value.
                set_clipboard(RegName::UNNAMED, reg);
            }
        }
    }
}
