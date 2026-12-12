//! Context: the editor's state as something to save, swap and put back.
//!
//! Two halves, which upstream keeps in one `context.c`:
//!
//! - `shada`: a [`Context`], a snapshot of registers, jumps, the buffer
//!   list, global variables and functions (`nvim_get_context`/
//!   `nvim_load_context`).
//! - `switch`: a `CtxSwitch`, the one way to make another window, tab
//!   page or buffer current for a while and put the old one back — what
//!   autocommands for a hidden buffer, `win_execute()`, `nvim_win_call()`,
//!   `nvim_buf_call()`, `vim._with()` and reading or writing another
//!   window's options all run inside. `ctxwin` is its pool of hidden
//!   windows, for a buffer no window shows; `dirs` the working-directory
//!   state it saves and puts back.
//!
//! Not every "make that window current" is a `CtxSwitch`: a stretch that
//! runs no user code and only needs `curwin`/`curbuf` to answer for another
//! window swaps the two globals (`winlayer::graph::switch_to`), as upstream
//! assigns them directly.

#![forbid(unsafe_code)]

pub(crate) mod ctxwin;
mod cursor;
mod dirs;
mod shada;
pub(crate) mod switch;

pub(crate) use self::ctxwin::is_ctx_win;
pub(crate) use self::ctxwin::{ctx_win_count, ctx_window, set_ctx_window};
pub use self::shada::*;
pub(crate) use self::switch::{CtxSwitch, CtxSwitchFlags, ctx_did_chdir};
