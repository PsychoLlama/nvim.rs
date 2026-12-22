//! The compiled-in default highlighting, and colour schemes.
//!
//! [`init_highlight`] sources `g:colors_name` if one is set
//! ([`load_colors`]) and otherwise feeds `hlgroup::defaults` -- one
//! `:highlight` command per line -- straight to [`do_highlight`].

#![forbid(unsafe_code)]

use crate::autocmd::defs::AutoEvent;
use crate::memory::XString;
use crate::option::vars::P_BG;
use crate::winlayer::Buf;
use core::ffi::CStr;
use hlgroup::defaults;

use crate::autocmd::apply_autocmds;
use crate::eval::vars::var_string_value;
use crate::global_cell::GlobalCell;
use crate::highlight::RgbValue;
use crate::highlight::state::{
    CTERM_NORMAL_BG_COLOR, CTERM_NORMAL_FG_COLOR, NORMAL_BG, NORMAL_FG, NORMAL_SP,
};
use crate::runtime::{RuntimeOpts, source_runtime_vim_lua};

use super::do_highlight;

/// Defines the `Nvim*` command-line groups. `reset`/`init` mean what they do
/// for [`do_highlight`].
pub(crate) fn syn_init_cmdline_highlight(reset: bool, init: bool) {
    for line in &defaults::CMDLINE {
        // SAFETY: the caller's obligation; the strings are static.
        do_highlight(line, reset, init);
    }
}

/// Applies `g:colors_name` if one is set, and otherwise the compiled-in
/// defaults.
///
/// `both` includes the groups `'background'` does not affect;
/// `reset` clears each group first.
pub(crate) fn init_highlight(both: bool, reset: bool) {
    /// Whether the `both == true` call from `main()` has happened. Before it
    /// has, nothing else is set up and its own run would overrule this one
    /// anyway, so a `both == false` call is dropped.
    static HAD_BOTH: GlobalCell<bool> = GlobalCell::new(false);

    // A copy: `load_colors` can free the variable.
    if let Some(name) = var_string_value(b"g:colors_name") {
        let name = std::ffi::CString::new(name).expect("a value read up to its NUL");
        if load_colors(&name) {
            return;
        }
    }

    if both {
        HAD_BOTH.set(true);
        for line in &defaults::BOTH {
            do_highlight(line, reset, true);
        }
    } else if !HAD_BOTH.get() {
        return;
    }

    let table = if P_BG.first_byte() == b'l' {
        &defaults::LIGHT
    } else {
        &defaults::DARK
    };
    for line in table {
        do_highlight(line, reset, true);
    }

    syn_init_cmdline_highlight(false, false);
}

/// Sources the colour scheme `name`, answering whether it worked.
///
/// A recursive call answers `true` without doing anything: it means the scheme
/// being sourced set `'background'`, which reloaded the highlighting, which
/// is proof enough that it is working.
pub(crate) fn load_colors(name: &CStr) -> bool {
    static RECURSIVE: GlobalCell<bool> = GlobalCell::new(false);

    if RECURSIVE.get() {
        return true;
    }
    RECURSIVE.set(true);

    let buffer = Buf::current();
    let arg = buffer.read().name.shown().map(XString::from_cstr);
    apply_autocmds(
        AutoEvent::ColorSchemePre,
        Some(XString::from_cstr(name)),
        arg,
        false,
        Some(buffer),
    );
    let pattern = [b"colors/", name.to_bytes(), b".*"].concat();
    // A NUL-terminated pattern this frame owns.
    let pattern = crate::cstr::owned(&pattern);
    let found = source_runtime_vim_lua(&pattern, RuntimeOpts::START | RuntimeOpts::OPT);
    if found {
        // The scheme's own file may have changed the current buffer.
        let buffer = Buf::current();
        let arg = buffer.read().name.shown().map(XString::from_cstr);
        apply_autocmds(
            AutoEvent::ColorScheme,
            Some(XString::from_cstr(name)),
            arg,
            false,
            Some(buffer),
        );
    }

    RECURSIVE.set(false);
    found
}

/// Forgets the `Normal` colours, so that the next `:highlight` starts from
/// the terminal's own.
pub(crate) fn restore_cterm_colors() {
    NORMAL_FG.set(-1 as RgbValue);
    NORMAL_BG.set(-1 as RgbValue);
    NORMAL_SP.set(-1 as RgbValue);
    CTERM_NORMAL_FG_COLOR.set(0);
    CTERM_NORMAL_BG_COLOR.set(0);
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    /// The group a `:highlight` argument line defines: the new name of a
    /// `default link`, or the first word of a definition.
    fn defines(line: &CStr) -> &str {
        let text = line.to_str().expect("highlight lines are ASCII");
        text.strip_prefix("default link ")
            .unwrap_or(text)
            .split_whitespace()
            .next()
            .expect("a highlight line names a group")
    }

    /// Every group the expression parser can name, in both of its forms, is
    /// one this table defines: a chunk whose group is unknown would be
    /// drawn with no highlight at all, and nothing would say so.
    #[test]
    fn every_group_the_expression_parser_names_is_defined() {
        let defined: HashSet<&str> = defaults::CMDLINE.iter().map(|line| defines(line)).collect();
        for group in crate::viml::Group::ALL {
            for invalid in [false, true] {
                let name = group.name(invalid);
                assert!(defined.contains(name), "{name} is not defined");
            }
        }
    }
}
