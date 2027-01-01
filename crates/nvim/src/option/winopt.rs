//! A window's option values, [`WinOpt`]: one table of fields.
//!
//! The struct, the value a window starts with, the copy a split makes and the
//! release are all generated from it, so a new option is one row and cannot be
//! left out of one of the four.

#![forbid(unsafe_code)]

use crate::memory::XString;
use crate::options::WIN_OPT_COUNT;
use crate::os::libc::uint32_t;
use crate::types::{Callback, OptInt, ScriptCtx};
use core::mem;

/// What a field of [`WinOpt`] can do: the operations its table is run through.
trait Stored: Sized {
    /// A window with no value of its own.
    const UNSET: Self;
    /// Take over a duplicate of `from`.
    fn copy_from(&mut self, from: &Self);
    /// Release what the value owns. A plain number owns nothing and stays.
    fn release(&mut self) {}
}

macro_rules! plain_values {
    ($($ty:ty = $unset:expr),* $(,)?) => {$(
        impl Stored for $ty {
            const UNSET: Self = $unset;
            fn copy_from(&mut self, from: &Self) {
                *self = *from;
            }
        }
    )*};
}
plain_values! {
    bool = false,
    OptInt = 0,
    uint32_t = 0,
    [ScriptCtx; WIN_OPT_COUNT] = [ScriptCtx::NONE; WIN_OPT_COUNT],
}

impl Stored for Option<XString> {
    const UNSET: Self = None;
    fn copy_from(&mut self, from: &Self) {
        *self = from.clone();
    }
    fn release(&mut self) {
        *self = None;
    }
}

/// An "expr" option's callback is an expression or a Lua function, and
/// releasing either runs nothing, so that is done under the caller's borrow.
impl Stored for Callback {
    const UNSET: Self = Callback::None;
    fn copy_from(&mut self, from: &Self) {
        mem::replace(self, from.duplicate()).clear();
    }
    fn release(&mut self) {
        self.clear();
    }
}

/// `name: type` for an option a split copies, and with a rule for the rest:
///
/// - `not_copied`: about the window itself (its size, being the preview
///   window), so a window the values are copied to keeps its own.
/// - `while_diffed`: what `:diffthis` put aside, which means something only
///   while it is in effect and is unset in a copy otherwise.
macro_rules! window_options {
    (
        $(#[$struct_meta:meta])*
        pub struct WinOpt {
            $($(#[$meta:meta])* $name:ident: $ty:ty $(=> $rule:ident)?,)*
        }
    ) => {
        $(#[$struct_meta])*
        pub struct WinOpt {
            $($(#[$meta])* pub $name: $ty,)*
        }

        impl WinOpt {
            /// A window's option set with no value of its own anywhere: every
            /// number and flag zero and every string unset -- what a window
            /// allocated zeroed holds, except that all-zero bytes are not a
            /// valid `Option<XString>`, so a fresh allocation is given this.
            pub const UNSET: WinOpt = WinOpt {
                $($name: <$ty as Stored>::UNSET,)*
            };

            /// Take over a duplicate of every value in `from` a window copies,
            /// releasing what was held.
            pub(crate) fn copy_from(&mut self, from: &WinOpt) {
                $(window_options!(@copy self, from, $name $(, $rule)?);)*
            }

            /// Release every string and callback these values own.
            pub(crate) fn clear(&mut self) {
                $(self.$name.release();)*
            }
        }
    };
    (@copy $to:ident, $from:ident, $name:ident) => {
        $to.$name.copy_from(&$from.$name)
    };
    (@copy $to:ident, $from:ident, $name:ident, not_copied) => {};
    (@copy $to:ident, $from:ident, $name:ident, while_diffed) => {
        if $from.wo_diff_saved {
            $to.$name.copy_from(&$from.$name);
        } else {
            $to.$name.release();
        }
    };
}

window_options! {
    /// Neither `Copy` nor `Clone`: the string options in here own their bytes
    /// and 'foldexpr'/'foldtext' their `Callback`s, which only
    /// [`copy_from`](Self::copy_from) duplicates.
    ///
    /// `None` in a string field is upstream's shared empty string: the window
    /// has no value of its own there. A window is allocated zeroed and freed
    /// with `xfree`, so `window::alloc`'s `clear_options` is what releases
    /// these -- there is no destructor to lean on.
    #[derive(Debug)]
    pub struct WinOpt {
        wo_arab: bool,
        wo_bri: bool,
        wo_briopt: Option<XString>,
        wo_diff: bool,
        wo_fdc: Option<XString>,
        wo_eiw: Option<XString>,
        wo_fdc_save: Option<XString> => while_diffed,
        wo_fen: bool,
        wo_fen_save: bool,
        wo_fdi: Option<XString>,
        wo_fdl: OptInt,
        wo_fdl_save: OptInt,
        wo_fdm: Option<XString>,
        wo_fdm_save: Option<XString> => while_diffed,
        wo_fml: OptInt,
        wo_fdn: OptInt,
        /// 'foldexpr'.
        wo_fde: Callback,
        /// 'foldtext'.
        wo_fdt: Callback,
        wo_fmr: Option<XString>,
        wo_lbr: bool,
        wo_list: bool,
        wo_nu: bool,
        wo_rnu: bool,
        wo_ve: Option<XString>,
        wo_ve_flags: uint32_t,
        wo_nuw: OptInt,
        wo_wfb: bool => not_copied,
        /// 'winpinned': `:only` and `:fclose` pass the window by.
        wo_wp: bool => not_copied,
        wo_wfh: bool => not_copied,
        wo_wfw: bool => not_copied,
        wo_pvw: bool => not_copied,
        wo_lhi: OptInt,
        wo_rl: bool,
        wo_rlc: Option<XString>,
        wo_scr: OptInt => not_copied,
        wo_sms: bool,
        wo_spell: bool,
        wo_cuc: bool,
        wo_cul: bool,
        wo_culopt: Option<XString>,
        wo_cc: Option<XString>,
        wo_sbr: Option<XString>,
        wo_stc: Option<XString>,
        wo_stl: Option<XString>,
        wo_wbr: Option<XString>,
        wo_scb: bool,
        wo_diff_saved: bool,
        wo_scb_save: bool,
        wo_wrap: bool,
        wo_wrap_save: bool,
        wo_cocu: Option<XString>,
        wo_cole: OptInt,
        wo_crb: bool,
        wo_crb_save: bool,
        wo_scl: Option<XString>,
        wo_siso: OptInt,
        wo_so: OptInt,
        /// 'scrolloffpad', -1 when the window follows the global value.
        wo_sop: OptInt,
        wo_winhl: Option<XString>,
        wo_lcs: Option<XString>,
        wo_fcs: Option<XString>,
        wo_winbl: OptInt,
        wo_wrap_flags: uint32_t,
        wo_stl_flags: uint32_t,
        wo_wbr_flags: uint32_t,
        wo_fde_flags: uint32_t,
        wo_fdt_flags: uint32_t,
        wo_script_ctx: [ScriptCtx; WIN_OPT_COUNT],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &[u8]) -> Option<XString> {
        Some(XString::from_bytes(value))
    }

    #[test]
    fn a_copy_leaves_out_what_is_about_the_window() {
        let mut from = WinOpt::UNSET;
        from.wo_nu = true;
        from.wo_wfh = true;
        from.wo_pvw = true;
        from.wo_fdm = text(b"marker");
        let mut to = WinOpt::UNSET;
        to.wo_scr = 7;
        to.copy_from(&from);
        assert!(to.wo_nu);
        assert_eq!(to.wo_fdm, from.wo_fdm);
        assert!(!to.wo_wfh && !to.wo_pvw);
        assert_eq!(to.wo_scr, 7);
    }

    #[test]
    fn what_diff_mode_saved_is_copied_only_while_it_lasts() {
        let mut from = WinOpt::UNSET;
        from.wo_fdm_save = text(b"indent");
        let mut to = WinOpt::UNSET;
        to.wo_fdm_save = text(b"syntax");
        to.copy_from(&from);
        assert_eq!(to.wo_fdm_save, None);
        from.wo_diff_saved = true;
        to.copy_from(&from);
        assert_eq!(to.wo_fdm_save, text(b"indent"));
    }

    #[test]
    fn clearing_releases_strings_and_keeps_numbers() {
        let mut opts = WinOpt::UNSET;
        opts.wo_stl = text(b"%f");
        opts.wo_nuw = 4;
        opts.clear();
        assert_eq!(opts.wo_stl, None);
        assert_eq!(opts.wo_nuw, 4);
    }
}
