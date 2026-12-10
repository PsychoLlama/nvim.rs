//! `win_execute()`: running a command with another window current.

#![forbid(unsafe_code)]

use super::*;
use crate::context::{CtxSwitch, CtxSwitchFlags};
use crate::eval::funcs::builtin::EvalFuncData;
use crate::types::TypVal;

/// What a switch that runs user code in another window keeps and checks:
/// `win_execute()`, `nvim_win_call()` and `vim._with({win})`.
pub(crate) const RUN_IN_WIN: CtxSwitchFlags = CtxSwitchFlags::NO_DISPLAY
    .or(CtxSwitchFlags::KEEP_CWD)
    .or(CtxSwitchFlags::VALIDATE);

/// `win_execute({winid}, {command} [, {silent}])`.
pub fn f_win_execute(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    result.write_string(None);
    let id = number_as_int(arg_number(args, 0));
    let Some((wp, tp)) = win_and_tab_by_id(id) else {
        return;
    };
    let (switch, entered) = CtxSwitch::to_win(wp, Some(tp), RUN_IN_WIN);
    if entered {
        execute_common(args, result, 1);
    }
    switch.restore();
}
