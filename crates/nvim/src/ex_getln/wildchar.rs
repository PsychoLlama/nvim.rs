//! The wildcard key press.
//!
//! [`command_line_wildchar_complete`] is what `<Tab>` (and `'wildchar'`)
//! reaches: it drives `'wildmode'` through [`check_opt_wim`], calls
//! `nextwild` once per configured stage, and decides whether the popup menu
//! or the wildmenu comes up.

#![forbid(unsafe_code)]

use super::*;
use crate::cmdexpand::defs::ExpandContext;
use crate::cmdexpand::{WildMode, WildOpts};
use crate::cstr;
use crate::keycodes::SpecialKey;

use crate::types::Failed;

/// Whether stage `idx` of `'wildmode'` carries `flag` (a `kOptWimFlag*`).
///
/// `WIM_FLAGS` has four entries — `'wildmode'` takes at most four
/// comma-separated stages — and [`check_opt_wim`] fills the unused tail with
/// a copy of the last one, so every index answers something.
pub(crate) fn wim_has(idx: ::core::ffi::c_int, flag: OptWimFlags) -> bool {
    OptWimFlags::from(WIM_FLAGS.get()[usize::try_from(idx).unwrap_or(usize::MAX)]) & flag != 0
}

/// Stage `idx`'s `'wildmode'` flags as the menu reads them: none without
/// 'wildmenu'.
pub(crate) fn wim_menu_flags(idx: ::core::ffi::c_int) -> OptWimFlags {
    if p_wmnu() {
        OptWimFlags::from(WIM_FLAGS.get()[usize::try_from(idx).unwrap_or(usize::MAX)])
    } else {
        0
    }
}

/// One `'wildchar'` press: run the current `'wildmode'` stage.
pub(crate) fn command_line_wildchar_complete(s: &mut CommandLineState) -> KeyOutcome {
    let cc = Cc::current();
    let res;
    let mut options = WildOpts::NO_BEEP;
    let redraw_if_menu_empty = s.c == SpecialKey::Wild;
    let wim_noselect = p_wmnu() && wim_has(0, OPT_WIM_FLAG_NOSELECT);
    let wim_noinsert = p_wmnu() && wim_has(0, OPT_WIM_FLAG_NOINSERT);

    if wim_has(s.wim_index, OPT_WIM_FLAG_LASTUSED) {
        options |= WildOpts::BUFLASTUSED;
    }

    if match_count() > 0 {
        // Typed 'wildchar' at least twice. If "list" is present, list the
        // matches unless they are already listed.
        if match_count() > 1 && !s.did_wild_list && wim_has(s.wim_index, OPT_WIM_FLAG_LIST) {
            show_matches(false, true, wim_menu_flags(s.wim_index));
            redrawcmd();
            s.did_wild_list = true;
        }
        if wim_has(s.wim_index, OPT_WIM_FLAG_LONGEST) {
            res = s.next_wild(WildMode::Longest, options);
        } else if wim_has(s.wim_index, OPT_WIM_FLAG_FULL) {
            res = s.next_wild(WildMode::Next, options);
        } else {
            res = true; // don't insert 'wildchar' now
        }
    } else {
        // Typed 'wildchar' for the first time.
        let wim_longest = wim_has(0, OPT_WIM_FLAG_LONGEST);
        let wim_list = wim_has(0, OPT_WIM_FLAG_LIST);
        let wim_full = wim_has(0, OPT_WIM_FLAG_FULL);

        s.wim_index = 0;
        if s.c == wildchar() || is_wildcharm(s.c) || s.c == SpecialKey::Wild || s.c == Key::CTRL_Z {
            options |= WildOpts::MAY_EXPAND_PATTERN;
            if s.c == SpecialKey::Wild {
                options |= WildOpts::FUNC_TRIGGER;
            }
            let start = s.is_state.search_start;
            completion_mut(|xpc| xpc.pre_incsearch_pos = start);
        }
        let cmdpos_before = cc.cmdpos();

        // If 'wildmode' starts with "longest", get the longest common
        // part.
        if wim_longest {
            res = s.next_wild(WildMode::Longest, options);
        } else {
            // "list" alone only lists; with "full" in the same stage the
            // first match is completed as well.
            if wim_noselect || (wim_list && !wim_full) {
                options |= WildOpts::NOSELECT;
            }
            if wim_noinsert {
                options |= WildOpts::NOINSERT;
            }
            res = s.next_wild(WildMode::ExpandKeep, options);
        }

        // Remove the popup menu if no completion items are available.
        if redraw_if_menu_empty && match_count() <= 0 {
            pum_check_clear();
        }

        // If interrupted while completing, behave as if it failed.
        if GOT_INT.get() {
            GOT_INT.set(false); // don't abandon the command line
            expand_completion(WildOpts::NONE, WildMode::Free);
            completion_mut(|xpc| xpc.context = ExpandContext::Nothing);
            return KeyOutcome::Changed;
        }

        // Display the matches.
        if res && match_count() > if wim_noselect || wim_noinsert { 0 } else { 1 } {
            if wim_longest {
                let found_longest_prefix = cc.cmdpos() != cmdpos_before;
                let show_menu = p_wmnu() && (wim_full || wim_noselect || wim_noinsert);
                if wim_list || show_menu {
                    show_matches(show_menu, wim_list, OPT_WIM_FLAG_NOSELECT);
                } else if !found_longest_prefix {
                    // Nothing was inserted, so look at what the *next*
                    // 'wildmode' stage asks for and do that now.
                    let wim_list_next = wim_has(1, OPT_WIM_FLAG_LIST);
                    let wim_full_next = wim_has(1, OPT_WIM_FLAG_FULL);
                    let wim_noselect_next = wim_has(1, OPT_WIM_FLAG_NOSELECT);
                    let wim_noinsert_next = wim_has(1, OPT_WIM_FLAG_NOINSERT);
                    if wim_list_next
                        || (p_wmnu() && (wim_full_next || wim_noselect_next || wim_noinsert_next))
                    {
                        if wim_full_next && !wim_noselect_next && !wim_noinsert_next {
                            s.next_wild(WildMode::Next, options);
                        } else {
                            show_matches(
                                p_wmnu() && (wim_noselect_next || wim_noinsert_next),
                                wim_list_next,
                                wim_menu_flags(1),
                            );
                        }
                        if wim_list_next {
                            s.did_wild_list = true;
                        }
                    }
                }
            } else {
                let show_menu = p_wmnu() && (wim_full || wim_noselect || wim_noinsert);
                if wim_list || show_menu {
                    show_matches(show_menu, wim_list, wim_menu_flags(0));
                } else {
                    vim_beep(OPT_BO_FLAG_WILDMODE);
                }
            }

            redrawcmd();
            if wim_list {
                s.did_wild_list = true;
            }
        } else if match_count() == -1 {
            completion_mut(|xpc| xpc.context = ExpandContext::Nothing);
        }
    }

    if s.wim_index < 3 {
        s.wim_index += 1;
    }

    if s.c == Key::ESC {
        s.gotesc = true;
    }

    if res {
        KeyOutcome::Changed
    } else {
        KeyOutcome::NotChanged
    }
}

/// The `'wildmode'` words, in the order `check_opt_wim` tests them.  Keep in
/// sync with `OPT_WIM_VALUES`.
const WIM_WORDS: [(&[u8], OptWimFlags); 6] = [
    (b"longest", OPT_WIM_FLAG_LONGEST),
    (b"full", OPT_WIM_FLAG_FULL),
    (b"list", OPT_WIM_FLAG_LIST),
    (b"lastused", OPT_WIM_FLAG_LASTUSED),
    (b"noselect", OPT_WIM_FLAG_NOSELECT),
    (b"noinsert", OPT_WIM_FLAG_NOINSERT),
];

/// Read a `'wildmode'` value into the flags of its (at most four) stages.
/// `Err` on a malformed value.
pub fn check_opt_wim(wim: &[u8]) -> Result<[uint8_t; 4], Failed> {
    let mut new_wim_flags: [uint8_t; 4] = [0; 4];
    let mut idx = 0usize;

    let wim = cstr::until_nul(wim);
    let mut p = 0;
    while p < wim.len() {
        // The stage name runs to the first non-alphabetic byte, which has
        // to be one of the separators.
        let len = wim[p..]
            .iter()
            .take_while(|b| b.is_ascii_alphabetic())
            .count();
        let after = cstr::byte_at(wim, p + len);
        if !matches!(after, 0 | b',' | b':') {
            return Err(Failed);
        }

        let word = &wim[p..p + len];
        let Some(&(_, flag)) = WIM_WORDS.iter().find(|(name, _)| *name == word) else {
            return Err(Failed);
        };
        // Every 'wildmode' flag is a bit of the low byte.
        new_wim_flags[idx] |= uint8_t::try_from(flag).unwrap_or(0);

        p += len;
        if after == 0 {
            break;
        }
        if after == b',' {
            if idx == 3 {
                return Err(Failed);
            }
            idx += 1;
        }
        p += 1;
    }

    // Fill the remaining entries with the last flag.
    while idx < 3 {
        new_wim_flags[idx + 1] = new_wim_flags[idx];
        idx += 1;
    }
    Ok(new_wim_flags)
}
