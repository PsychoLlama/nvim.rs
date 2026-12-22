//! `:syntax clear` and the teardown of a syntax block.
//!
//! [`syntax_clear`] empties a whole block — keywords, patterns, clusters, sync
//! settings and the cached states. [`syn_cmd_clear`] is the command, which with
//! no argument does that and with one clears named groups or empties named
//! clusters. Individual items go through [`syn_remove_pattern`], which is also
//! how `:syntax sync clear` drops the sync items.

#![forbid(unsafe_code)]

use crate::drawscreen::UPD_SOME_VALID;
use crate::drawscreen::redraw_curbuf_later;
use crate::eval::vars::do_unlet;
use crate::ex_docmd::ends_excmd;
use crate::highlight_group::syn_name2id_bytes;
use crate::message_fmt::msg_bytes;
use crate::semsg;
use crate::syntax::IdList;
use crate::syntax::KeywordTable;
use crate::syntax::ProgCell;
use crate::syntax::RUNNING_SYN_INC_TAG;
use crate::syntax::SYNFLD_START;
use crate::syntax::SYNID_CLUSTER;
use crate::syntax::SYNSPL_DEFAULT;
use crate::syntax::StateCache;
use crate::syntax::SynBlockRef;
use crate::syntax::SynFlags;
use crate::syntax::cur_syn_block;
use crate::syntax::invalidate_current_state;
use crate::syntax::syn_scl_namen2id;
use crate::syntax::syn_stack_free_all;
use crate::syntax::word_at;
use crate::types::ExArg;
use crate::types::SpellSettings;
use crate::types::SynBlock;
use crate::types::SynTime;
use crate::winlayer::Win;
use core::cell::Cell;
use core::ffi::c_int;

/// Clear all syntax info for one block.
pub(crate) fn syntax_clear(block: SynBlockRef) {
    block.edit().b_syn_error = false; // clear previous error
    block.edit().b_syn_slow = false; // clear previous timeout
    block.edit().b_syn_ic = 0; // Use case, by default
    block.edit().b_syn_foldlevel = SYNFLD_START;
    block.edit().b_syn_spell = SYNSPL_DEFAULT; // default spell checking
    block.edit().b_syn_containedin = 0;
    block.edit().b_syn_conceal = 0;

    block.edit().b_keywtab.clear();
    block.edit().b_keywtab_ic.clear();

    // Each pattern owns its own pattern text, compiled program and id
    // lists, so dropping the array is the whole of what upstream's
    // last-to-first `syn_clear_pattern` walk did.
    block.edit().patterns_mut().clear();
    block.edit().clusters_mut().clear();
    block.edit().b_spell_cluster_id = 0;
    block.edit().b_nospell_cluster_id = 0;

    block.edit().b_syn_sync_flags = 0;
    block.edit().b_syn_sync_minlines = 0;
    block.edit().b_syn_sync_maxlines = 0;
    block.edit().b_syn_sync_linebreaks = 0;

    block.edit().b_syn_linecont_prog.put(None);
    block.edit().b_syn_linecont_pat = None;
    block.edit().b_syn_folditems = 0;
    block.edit().b_syn_isk = None;

    syn_stack_free_all(block);
    invalidate_current_state();

    // Reset the counter for ":syntax include".
    RUNNING_SYN_INC_TAG.set(0);
}

impl SynBlock {
    /// An empty block with every setting at its default: what upstream's
    /// `xcalloc` gave a buffer and `:ownsyntax`, and what a zeroed block
    /// would be if all-zero bytes were a valid `Vec` and `Option`.
    pub(crate) fn new() -> SynBlock {
        let no_time = SynTime::default();
        SynBlock {
            b_keywtab: KeywordTable::new(),
            b_keywtab_ic: KeywordTable::new(),
            b_syn_error: false,
            b_syn_slow: false,
            b_syn_ic: 0,
            b_syn_foldlevel: 0,
            b_syn_spell: 0,
            b_syn_patterns: Vec::new(),
            b_syn_clusters: Vec::new(),
            b_spell_cluster_id: 0,
            b_nospell_cluster_id: 0,
            b_syn_containedin: 0,
            b_syn_sync_flags: 0,
            b_syn_sync_id: 0,
            b_syn_sync_minlines: 0,
            b_syn_sync_maxlines: 0,
            b_syn_sync_linebreaks: 0,
            b_syn_linecont_pat: None,
            b_syn_linecont_prog: ProgCell::new(None),
            b_syn_linecont_time: Cell::new(no_time),
            b_syn_linecont_ic: 0,
            b_syn_topgrp: 0,
            b_syn_conceal: 0,
            b_syn_folditems: 0,
            b_sst: StateCache::new(),
            b_sst_lasttick: 0,
            spell: SpellSettings::new(),
            b_syn_chartab: [0; 4],
            b_syn_isk: None,
        }
    }
}

/// Get rid of `:ownsyntax` for window `window`.
///
/// The window's own block is dropped even when `w_s` no longer points at
/// it -- a buffer switch re-points `w_s` without asking -- where upstream
/// lost track of it.
pub(crate) fn reset_synblock(window: Win) {
    let own = window.buffer().syntax_block();
    if window.w_s() != own {
        syntax_clear(window.syntax());
        window.set_w_s(own);
    }
    window.edit().w_own_syntax = None;
}

/// Clear the syncing info for the current window's block.
fn syntax_sync_clear() {
    let block = cur_syn_block();
    let mut i = block.read().patterns().len();
    while i > 0 {
        i -= 1;
        if block.read().patterns()[i].sp_syncing {
            syn_remove_pattern(block, i);
        }
    }

    block.edit().b_syn_sync_flags = 0;
    block.edit().b_syn_sync_minlines = 0;
    block.edit().b_syn_sync_maxlines = 0;
    block.edit().b_syn_sync_linebreaks = 0;

    block.edit().b_syn_linecont_prog.put(None);
    block.edit().b_syn_linecont_pat = None;
    block.edit().b_syn_isk = None;

    syn_stack_free_all(block); // Need to recompute all syntax.
}

/// Remove one pattern from a block's pattern list, closing the gap.
///
/// Dropping the entry releases its text, its compiled program and its id
/// lists; the items that borrow those lists are the cached states, which
/// every caller of this drops with `syn_stack_free_all`.
pub(crate) fn syn_remove_pattern(block: SynBlockRef, idx: usize) {
    if block.read().patterns()[idx].sp_flags.has(SynFlags::FOLD) {
        block.edit().b_syn_folditems -= 1;
    }
    block.edit().patterns_mut().remove(idx);
}

/// `:syntax clear [{group}|@{cluster}] ..` and `:syntax sync clear ..`.
pub(crate) fn syn_cmd_clear(args: &mut ExArg, syncing: c_int) {
    let mut at = args.line.arg;
    args.line.next = args.line.find_next(at);
    if args.skip {
        return;
    }

    // Disabled inside ":syntax include @group filename", because otherwise
    // @group would get deleted. Only Vim 5.x syntax files contain
    // ":syntax clear" at all.
    if cur_syn_block().read().b_syn_topgrp != 0 {
        return;
    }

    if ends_excmd(args.line.byte_at(at)) {
        // No argument: clear all syntax items.
        if syncing != 0 {
            syntax_sync_clear();
        } else {
            syntax_clear(cur_syn_block());
            if cur_syn_block().raw() == Win::current().buffer().syntax_block() {
                let _ = do_unlet(b"b:current_syntax", true);
            }
            let _ = do_unlet(b"w:current_syntax", true);
        }
    } else {
        // Clear the groups and clusters the argument names.
        while !ends_excmd(args.line.byte_at(at)) {
            let (word, word_len) = word_at(args.line.tail(at));
            if word.first() == Some(&b'@') {
                let id = syn_scl_namen2id(&word[1..]);
                if id == 0 {
                    let arg = msg_bytes(args.line.rest_of(at));
                    semsg!("E391: No such syntax cluster: {arg}");
                    break;
                }
                // A cluster cannot be deleted without changing the ids of
                // the ones after it, so the next best thing: empty it.
                let at = usize::try_from(id - SYNID_CLUSTER)
                    .expect("a non-zero cluster id is at least `SYNID_CLUSTER`");
                cur_syn_block().edit().clusters_mut()[at].scl_list = IdList::NONE;
            } else {
                let id = syn_name2id_bytes(word);
                if id == 0 {
                    let arg = msg_bytes(args.line.rest_of(at));
                    semsg!("E28: No such highlight group name: {arg}");
                    break;
                }
                syn_clear_one(id, syncing != 0);
            }
            at = args.line.skip_white(at + word_len);
        }
    }
    redraw_curbuf_later(UPD_SOME_VALID);
    syn_stack_free_all(cur_syn_block()); // Need to recompute all syntax.
}

/// Clear one syntax group for the current window's block.
fn syn_clear_one(id: c_int, syncing: bool) {
    // Keywords only when this is not ":syntax sync clear {group}".
    if !syncing {
        cur_syn_block().edit().b_keywtab.remove_group(id);
        cur_syn_block().edit().b_keywtab_ic.remove_group(id);
    }

    let block = cur_syn_block();
    let mut idx = block.read().patterns().len();
    while idx > 0 {
        idx -= 1;
        let held = block.read();
        let spp = &held.patterns()[idx];
        let found = c_int::from(spp.sp_syn.id) == id && spp.sp_syncing == syncing;
        drop(held);
        if found {
            syn_remove_pattern(block, idx);
        }
    }
}
