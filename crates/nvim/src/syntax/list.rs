//! `:syntax list` — the report.
//!
//! [`syn_cmd_list`] with no argument lists every item, with one lists the items
//! of a group. [`syn_list_one`] renders one group's keyword, match and region
//! items, [`put_pattern`] one pattern with its offsets, [`put_id_list`] a
//! `contains=`/`nextgroup=` list, and [`syn_list_cluster`] a cluster.

#![forbid(unsafe_code)]

use crate::mbyte::Codepoint;
use crate::message_fmt::msg_bytes;
use crate::narrow::as_index;
use crate::narrow::len_as_int;
use crate::semsg;
use crate::winlayer::Win;
use core::ffi::{CStr, c_int};

use crate::ex_docmd::ends_excmd;
use crate::highlight_group::HLF_D;
use crate::highlight_group::highlight_link_id;
use crate::highlight_group::highlight_num_groups;
use crate::highlight_group::syn_id2name;
use crate::highlight_group::syn_list_header;
use crate::highlight_group::syn_name2id_bytes;
use crate::input::state::GOT_INT;
use crate::message::msg;
use crate::message::msg_advance;
use crate::message::msg_display;
use crate::message::msg_display_bytes;
use crate::message::msg_ext_set_kind;
use crate::message::msg_outnum;
use crate::message::msg_put_ascii;
use crate::message::msg_putchar;
use crate::message::msg_str;
use crate::message::msg_str_hl;
use crate::message::msg_title;
use crate::message::state::MSG_COL;
use crate::os::libc::int16_t;
use crate::pos::MAXLNUM;
use crate::syntax::IdList;
use crate::syntax::KeyEntry;
use crate::syntax::MSG_NO_ITEMS;
use crate::syntax::SF_CCOMMENT;
use crate::syntax::SF_MATCH;
use crate::syntax::SPO_COUNT;
use crate::syntax::SPO_LC_OFF;
use crate::syntax::SPO_NAME_TAB;
use crate::syntax::SPTYPE_END;
use crate::syntax::SPTYPE_MATCH;
use crate::syntax::SPTYPE_SKIP;
use crate::syntax::SPTYPE_START;
use crate::syntax::SYNID_ALLBUT;
use crate::syntax::SYNID_CLUSTER;
use crate::syntax::SYNID_CONTAINED;
use crate::syntax::SYNID_TOP;
use crate::syntax::SynFlags;
use crate::syntax::SynPat;
use crate::syntax::cur_cluster_count;
use crate::syntax::cur_syn_block;
use crate::syntax::syn_scl_namen2id;
use crate::syntax::syntax_present;
use crate::syntax::word_at;
use crate::types::ExArg;
use crate::ui::state::COLUMNS;
use i18n::gettext;

/// Everything is listed in the "directory" highlight, as `:highlight` does.
const LIST_HL: c_int = HLF_D;

/// `:syntax [list] [{group}|@{cluster}] ..` and `:syntax sync` with no
/// argument.
pub(crate) fn syn_cmd_list(args: &mut ExArg, syncing: c_int) {
    let mut at = args.line.arg;

    args.line.next = args.line.find_next(at);
    if args.skip {
        return;
    }

    msg_ext_set_kind(c"list_cmd");
    if !syntax_present(Win::current()) {
        msg(gettext(MSG_NO_ITEMS), 0);
        return;
    }

    if syncing != 0 {
        list_sync_items();
        return;
    }

    msg_title(gettext(c"\n--- Syntax items ---"));
    if ends_excmd(args.line.byte_at(at)) {
        // No argument: list every group id, then every cluster.
        let mut id = 1;
        while id <= highlight_num_groups() && !GOT_INT.get() {
            syn_list_one(id, false, false);
            id += 1;
        }
        let mut id = 0;
        while id < cur_cluster_count() && !GOT_INT.get() {
            syn_list_cluster(id);
            id += 1;
        }
    } else {
        // List the groups and clusters the argument names.
        while !ends_excmd(args.line.byte_at(at)) && !GOT_INT.get() {
            let (word, word_len) = word_at(args.line.tail(at));
            if word.first() == Some(&b'@') {
                let id = syn_scl_namen2id(&word[1..]);
                if id == 0 {
                    let arg = msg_bytes(args.line.rest_of(at));
                    semsg!("E392: No such syntax cluster: {arg}");
                } else {
                    syn_list_cluster(id - SYNID_CLUSTER);
                }
            } else {
                let id = syn_name2id_bytes(word);
                if id == 0 {
                    let arg = msg_bytes(args.line.rest_of(at));
                    semsg!("E28: No such highlight group name: {arg}");
                } else {
                    syn_list_one(id, false, true);
                }
            }
            at = args.line.skip_white(at + word_len);
        }
    }
    args.line.next = args.line.check_next(at);
}

/// The `:syntax sync` half of the listing: how this buffer synchronises.
fn list_sync_items() {
    let block = cur_syn_block();
    if block.read().syntax.b_syn_sync_flags & SF_CCOMMENT != 0 {
        msg_str(gettext(c"syncing on C-style comments"));
        syn_lines_msg();
        syn_match_msg();
    } else if block.read().syntax.b_syn_sync_flags & SF_MATCH != 0 {
        msg_title(gettext(c"\n--- Syntax sync items ---"));
        if block.read().syntax.b_syn_sync_minlines > 0
            || block.read().syntax.b_syn_sync_maxlines > 0
            || block.read().syntax.b_syn_sync_linebreaks > 0
        {
            msg_str(gettext(c"\nsyncing on items"));
            syn_lines_msg();
            syn_match_msg();
        }
        let mut id = 1;
        while id <= highlight_num_groups() && !GOT_INT.get() {
            syn_list_one(id, true, false);
            id += 1;
        }
    } else if block.read().syntax.b_syn_sync_minlines == 0 {
        msg_str(gettext(c"no syncing"));
    } else {
        if block.read().syntax.b_syn_sync_minlines == MAXLNUM.get() {
            msg_str(gettext(c"syncing starts at the first line"));
        } else {
            msg_str(gettext(c"syncing starts "));
            let arg = block.read().syntax.b_syn_sync_minlines;
            msg_outnum(arg);
            msg_str(gettext(c" lines before top line"));
        }
        syn_match_msg();
    }
}

/// "; minimal 5, maximal 10 lines before top line".
fn syn_lines_msg() {
    let block = cur_syn_block();
    if block.read().syntax.b_syn_sync_maxlines <= 0 && block.read().syntax.b_syn_sync_minlines <= 0
    {
        return;
    }
    msg_str(c"; ");
    if block.read().syntax.b_syn_sync_minlines == MAXLNUM.get() {
        msg_str(gettext(c"from the first line"));
        return;
    }
    if block.read().syntax.b_syn_sync_minlines > 0 {
        msg_str(gettext(c"minimal "));
        let arg = block.read().syntax.b_syn_sync_minlines;
        msg_outnum(arg);
        if block.read().syntax.b_syn_sync_maxlines != 0 {
            msg_str(c", ");
        }
    }
    if block.read().syntax.b_syn_sync_maxlines > 0 {
        msg_str(gettext(c"maximal "));
        let arg = block.read().syntax.b_syn_sync_maxlines;
        msg_outnum(arg);
    }
    msg_str(gettext(c" lines before top line"));
}

/// "; match 3 line breaks".
fn syn_match_msg() {
    let linebreaks = cur_syn_block().read().syntax.b_syn_sync_linebreaks;
    if linebreaks > 0 {
        msg_str(gettext(c"; match "));
        msg_outnum(linebreaks);
        msg_str(gettext(c" line breaks"));
    }
}

/// The item flags that are printed after the patterns.
const ITEM_FLAG_NAMES: [(SynFlags, &CStr); 10] = [
    (SynFlags::DISPLAY, c"display"),
    (SynFlags::CONTAINED, c"contained"),
    (SynFlags::ONELINE, c"oneline"),
    (SynFlags::KEEPEND, c"keepend"),
    (SynFlags::EXTEND, c"extend"),
    (SynFlags::EXCLUDENL, c"excludenl"),
    (SynFlags::TRANSP, c"transparent"),
    (SynFlags::FOLD, c"fold"),
    (SynFlags::CONCEAL, c"conceal"),
    (SynFlags::CONCEALENDS, c"concealends"),
];

/// The flags that are printed after a `nextgroup=` list.
const NEXTGROUP_FLAG_NAMES: [(SynFlags, &CStr); 3] = [
    (SynFlags::SKIPWHITE, c"skipwhite"),
    (SynFlags::SKIPNL, c"skipnl"),
    (SynFlags::SKIPEMPTY, c"skipempty"),
];

/// Print the names of every flag of `names` that `flags` has.
fn syn_list_flags(names: &[(SynFlags, &CStr)], flags: SynFlags, hl_id: c_int) {
    for (flag, name) in names {
        if flags.has(*flag) {
            msg_str_hl(name, hl_id, false);
            msg_put_ascii(b' ');
        }
    }
}

/// List one syntax group: its keywords, its items, and the group it links to.
///
/// `syncing` lists the `:syntax sync` items instead of the ordinary ones;
/// `link_only` prints a group that has nothing but a link.
fn syn_list_one(id: c_int, syncing: bool, link_only: bool) {
    let mut did_header = false;

    // The keywords of `id`, from both tables.
    if !syncing {
        did_header = syn_list_keywords(id, false, false);
        did_header = syn_list_keywords(id, true, did_header);
    }

    // The patterns of `id`. The item's options are read off its *first*
    // entry, which for a region is a START and so the one carrying the id
    // lists; `put_item_patterns` leaves `idx` on its last.
    let block = cur_syn_block();
    let mut idx = 0;
    while idx < block.read().syntax.patterns().len() && !GOT_INT.get() {
        let first = idx;
        let held = block.read();
        let spp = &held.syntax.patterns()[first];
        if c_int::from(spp.sp_syn.id) != id || spp.sp_syncing != syncing {
            idx += 1;
            continue;
        }
        drop(held);
        syn_list_header(did_header, 0, id, true);
        did_header = true;
        idx = put_item_patterns(first);

        // Copied out before printing, as everything this listing prints:
        // a message may prompt or redraw, and the block is not held
        // across it.
        let (flags, sync_idx, contains, contained_in, next) = {
            let held = block.read();
            let spp = &held.syntax.patterns()[first];
            let out = (
                spp.sp_flags,
                spp.sp_sync_idx,
                (!spp.sp_cont_list.is_none()).then(|| spp.sp_cont_list.ids().to_vec()),
                (!spp.sp_cont_in_list.is_none()).then(|| spp.sp_cont_in_list.ids().to_vec()),
                (!spp.sp_next_list.is_none()).then(|| spp.sp_next_list.ids().to_vec()),
            );
            drop(held);
            out
        };
        syn_list_flags(&ITEM_FLAG_NAMES, flags, LIST_HL);
        if let Some(ids) = contains {
            put_id_list(c"contains", &ids, LIST_HL);
        }
        if let Some(ids) = contained_in {
            put_id_list(c"containedin", &ids, LIST_HL);
        }
        if let Some(ids) = next {
            put_id_list(c"nextgroup", &ids, LIST_HL);
            syn_list_flags(&NEXTGROUP_FLAG_NAMES, flags, LIST_HL);
        }
        if flags.has(SynFlags::SYNC_HERE | SynFlags::SYNC_THERE) {
            put_sync_group(flags, sync_idx);
        }
        idx += 1;
    }

    // The link, if there is one.
    let link = highlight_link_id(id);
    if link != 0 && (did_header || link_only) && !GOT_INT.get() {
        syn_list_header(did_header, 0, id, true);
        msg_str_hl(c"links to", LIST_HL, false);
        msg_put_ascii(b' ');
        msg_display(syn_id2name(link), 0, false);
    }
}

/// Print the pattern(s) of the item at `idx`, answering the index of its last
/// pattern.
///
/// A match is one pattern; a region is a run of consecutive entries —
/// start(s), an optional skip, then end(s) — which are printed together.
fn put_item_patterns(mut idx: usize) -> usize {
    // What to print, copied out of the block first: printing may prompt or
    // redraw, and the block is not held across it.
    let mut parts: Vec<(&CStr, u8, PatView)> = Vec::new();
    {
        let block = cur_syn_block();
        let held = block.read();
        let pats = held.syntax.patterns();
        let sp_type = |i: usize| c_int::from(pats[i].sp_type);
        if sp_type(idx) == SPTYPE_MATCH {
            parts.push((c"match", b' ', PatView::of(&pats[idx])));
        } else if sp_type(idx) == SPTYPE_START {
            // The three loops bound themselves on the array; upstream
            // bounds only the last of them and reads past it if a
            // region's END entries are ever missing.
            while idx < pats.len() && sp_type(idx) == SPTYPE_START {
                parts.push((c"start", b'=', PatView::of(&pats[idx])));
                idx += 1;
            }
            if idx < pats.len() && sp_type(idx) == SPTYPE_SKIP {
                parts.push((c"skip", b'=', PatView::of(&pats[idx])));
                idx += 1;
            }
            while idx < pats.len() && sp_type(idx) == SPTYPE_END {
                parts.push((c"end", b'=', PatView::of(&pats[idx])));
                idx += 1;
            }
            idx -= 1;
        }
        drop(held);
    }
    let mut last_matchgroup = 0;
    for (name, c, view) in &parts {
        put_pattern(&mut last_matchgroup, name, *c, view);
    }
    if !parts.is_empty() {
        msg_put_ascii(b' ');
    }
    idx
}

/// What [`put_pattern`] prints of one pattern, copied out of the block.
struct PatView {
    match_id: c_int,
    pattern: Option<std::ffi::CString>,
    off_flags: c_int,
    offsets: [c_int; 7],
}

impl PatView {
    fn of(spp: &SynPat) -> Self {
        PatView {
            match_id: c_int::from(spp.sp_syn_match_id),
            pattern: spp.sp_pattern.clone(),
            off_flags: c_int::from(spp.sp_off_flags),
            offsets: spp.sp_offsets,
        }
    }
}

/// Print `grouphere`/`groupthere` and the region item it names.
fn put_sync_group(flags: SynFlags, sync_idx: c_int) {
    if flags.has(SynFlags::SYNC_HERE) {
        msg_str_hl(c"grouphere", LIST_HL, false);
    } else {
        msg_str_hl(c"groupthere", LIST_HL, false);
    }
    msg_put_ascii(b' ');
    if sync_idx >= 0 {
        let block = cur_syn_block();
        let target_id = c_int::from(block.read().syntax.patterns()[as_index(sync_idx)].sp_syn.id);
        msg_display(syn_id2name(target_id), 0, false);
    } else {
        msg_str(c"NONE");
    }
    msg_put_ascii(b' ');
}

/// List one cluster and its members.
fn syn_list_cluster(id: c_int) {
    // Slight hack: roughly duplicate the guts of `syn_list_header`.
    let mut endcol = 15;
    // Copied out before printing: see `put_item_patterns`.
    let (name, list) = {
        let block = cur_syn_block();
        let held = block.read();
        let cluster = &held.syntax.clusters()[as_index(id)];
        let out = (
            cluster.scl_name.clone(),
            (!cluster.scl_list.is_none()).then(|| cluster.scl_list.ids().to_vec()),
        );
        drop(held);
        out
    };
    msg_put_ascii(b'\n');
    msg_display(&name, 0, false);

    if MSG_COL.get() >= endcol {
        endcol = MSG_COL.get() + 1; // output at least one space
    }
    if COLUMNS.get() <= endcol {
        endcol = COLUMNS.get() - 1; // avoid a hang for a tiny window
    }
    msg_advance(endcol);

    if let Some(ids) = list {
        put_id_list(c"cluster", &ids, LIST_HL);
    } else {
        msg_str_hl(c"cluster", LIST_HL, false);
        msg_str(c"=NONE");
    }
}

/// Print `name=a,b,@cl` for a `contains=`/`containedin=`/`nextgroup=` list.
fn put_id_list(name: &CStr, ids: &[int16_t], hl_id: c_int) {
    msg_str_hl(name, hl_id, false);
    msg_put_ascii(b'=');
    for (at, &id) in ids.iter().enumerate() {
        let item = c_int::from(id);
        // Whether anything follows, which is what tells ALLBUT from ALL and
        // where the separating comma goes.
        let more = at + 1 < ids.len();
        if (SYNID_ALLBUT..SYNID_TOP).contains(&item) {
            // ALLBUT is the same marker as ALL, told apart by whether the
            // list goes on to name exceptions.
            msg_str(if more { c"ALLBUT" } else { c"ALL" });
        } else if (SYNID_TOP..SYNID_CONTAINED).contains(&item) {
            msg_str(c"TOP");
        } else if (SYNID_CONTAINED..SYNID_CLUSTER).contains(&item) {
            msg_str(c"CONTAINED");
        } else if item >= SYNID_CLUSTER {
            let name = cur_syn_block().read().syntax.clusters()[as_index(item - SYNID_CLUSTER)]
                .scl_name
                .clone();
            msg_put_ascii(b'@');
            msg_display(&name, 0, false);
        } else {
            msg_display(syn_id2name(item), 0, false);
        }
        if more {
            msg_put_ascii(b',');
        }
    }
    msg_put_ascii(b' ');
}

/// The delimiters `put_pattern` will wrap a pattern in, best first.
const SEPCHARS: &[u8] = b"/+=-#@\"|'^&";

/// Print one pattern of an item: its keyword, the pattern between delimiters,
/// and its offsets.
///
/// `last_matchgroup` carries the `matchgroup=` in force across the patterns of
/// one item, so a change is printed once rather than per pattern.
fn put_pattern(last_matchgroup: &mut c_int, s: &CStr, c: u8, spp: &PatView) {
    // May have to write "matchgroup=group".
    if *last_matchgroup != spp.match_id {
        *last_matchgroup = spp.match_id;
        msg_str_hl(c"matchgroup", LIST_HL, false);
        msg_put_ascii(b'=');
        if *last_matchgroup == 0 {
            msg_display(c"NONE", 0, false);
        } else {
            msg_display(syn_id2name(*last_matchgroup), 0, false);
        }
        msg_put_ascii(b' ');
    }

    // The name of the pattern and an '=' or ' '.
    msg_str_hl(s, LIST_HL, false);
    msg_put_ascii(c);

    // The pattern, wrapped in the first delimiter it does not itself
    // contain — or the first one of all, if it contains every one.
    let pattern = spp.pattern.as_deref().unwrap_or(c"");
    let mut i = 0;
    while pattern.to_bytes().contains(&SEPCHARS[i]) {
        i += 1;
        if i == SEPCHARS.len() {
            i = 0;
            break;
        }
    }
    msg_putchar(Codepoint::from(SEPCHARS[i]));
    msg_display(pattern, 0, false);
    msg_putchar(Codepoint::from(SEPCHARS[i]));

    put_pattern_offsets(spp);
    msg_put_ascii(b' ');
}

/// Print the `ms=s+1,he=e-2,lc=3` offsets of one pattern.
fn put_pattern_offsets(spp: &PatView) {
    let mut first = true;
    for i in 0..SPO_COUNT {
        // A start offset and an end offset share one name; the flag word
        // holds the start half in its low `SPO_COUNT` bits.
        let mask = 1 << i;
        if spp.off_flags & (mask + (mask << SPO_COUNT)) == 0 {
            continue;
        }
        if !first {
            msg_put_ascii(b','); // separate with commas
        }
        msg_str(SPO_NAME_TAB[as_index(i)]);
        let n = spp.offsets[as_index(i)];
        if i != SPO_LC_OFF {
            if spp.off_flags & mask != 0 {
                msg_put_ascii(b's');
            } else {
                msg_put_ascii(b'e');
            }
            if n > 0 {
                msg_put_ascii(b'+');
            }
        }
        if n != 0 || i == SPO_LC_OFF {
            msg_outnum(n);
        }
        first = false;
    }
}

/// What the previous keyword of a listing printed, so that a run of keywords
/// sharing their options prints them once.
///
/// The two lists are compared by *identity* ([`IdList::same`]), as upstream
/// compared its pointers: every keyword has its own copy ([`IdList::copy`]),
/// so two keywords' lists are the same only when neither has one.
#[derive(Debug)]
struct KeywordOpts {
    contained: SynFlags,
    skipnl: SynFlags,
    skipwhite: SynFlags,
    skipempty: SynFlags,
    cont_in_list: IdList,
    next_list: IdList,
}

impl PartialEq for KeywordOpts {
    fn eq(&self, other: &Self) -> bool {
        self.contained == other.contained
            && self.skipnl == other.skipnl
            && self.skipwhite == other.skipwhite
            && self.skipempty == other.skipempty
            && self.cont_in_list.same(&other.cont_in_list)
            && self.next_list.same(&other.next_list)
    }
}

impl KeywordOpts {
    /// Nothing printed yet, which is also what a new header resets to.
    const fn none() -> Self {
        KeywordOpts {
            contained: SynFlags::NONE,
            skipnl: SynFlags::NONE,
            skipwhite: SynFlags::NONE,
            skipempty: SynFlags::NONE,
            cont_in_list: IdList::NONE,
            next_list: IdList::NONE,
        }
    }

    /// What one keyword needs printed before it.
    fn of(entry: &KeyEntry) -> Self {
        KeywordOpts {
            contained: entry.flags.masked(SynFlags::CONTAINED),
            skipnl: entry.flags.masked(SynFlags::SKIPNL),
            skipwhite: entry.flags.masked(SynFlags::SKIPWHITE),
            skipempty: entry.flags.masked(SynFlags::SKIPEMPTY),
            cont_in_list: entry.cont_in_list.clone(),
            next_list: entry.next_list.clone(),
        }
    }
}

/// List the keywords of group `id` in the current block's table (the
/// ignore-case one with `ignore_case`), answering whether a header
/// has now been printed.
///
/// The keywords come out in hash order, not alphabetically, which is why the
/// options are re-printed whenever two neighbours disagree.
fn syn_list_keywords(id: c_int, ignore_case: bool, mut did_header: bool) -> bool {
    // Copied out first: printing may prompt or redraw, and the block is not
    // held across it.
    let keywords: Vec<(Vec<u8>, KeywordOpts)> = {
        let block = cur_syn_block();
        let held = block.read();
        let table = if ignore_case {
            &held.syntax.b_keywtab_ic
        } else {
            &held.syntax.b_keywtab
        };
        table
            .entries()
            .filter(|(_, entry)| c_int::from(entry.syn.id) == id)
            .map(|(keyword, entry)| (keyword.to_vec(), KeywordOpts::of(entry)))
            .collect()
    };
    let mut prev = KeywordOpts::none();
    for (keyword, opts) in &keywords {
        if GOT_INT.get() {
            break;
        }
        did_header = put_keyword(keyword, opts, id, did_header, &mut prev);
    }
    did_header
}

/// Print one keyword, preceded by whatever of its options the previous one did
/// not already print.
///
/// A keyword whose options differ from its neighbour's forces a new line,
/// which makes `syn_list_header` answer true and resets `prev` -- that reset
/// is what keeps a keyword without a `containedin=`/`nextgroup=` from
/// printing an empty one.
fn put_keyword(
    keyword: &[u8],
    opts: &KeywordOpts,
    id: c_int,
    did_header: bool,
    prev: &mut KeywordOpts,
) -> bool {
    let force_newline = *opts != *prev;
    let outlen = if force_newline {
        0
    } else {
        len_as_int(keyword.len())
    };
    if syn_list_header(did_header, outlen, id, force_newline) {
        *prev = KeywordOpts::none();
    }

    if prev.contained != opts.contained {
        msg_str_hl(c"contained", LIST_HL, false);
        msg_put_ascii(b' ');
        prev.contained = opts.contained;
    }
    if !prev.cont_in_list.same(&opts.cont_in_list) {
        put_id_list(c"containedin", opts.cont_in_list.ids(), LIST_HL);
        msg_put_ascii(b' ');
        prev.cont_in_list = opts.cont_in_list.clone();
    }
    if !prev.next_list.same(&opts.next_list) {
        put_id_list(c"nextgroup", opts.next_list.ids(), LIST_HL);
        msg_put_ascii(b' ');
        prev.next_list = opts.next_list.clone();
        // The three skip flags are only meaningful with a `nextgroup=`,
        // and upstream only ever prints them here.
        if opts.skipnl != SynFlags::NONE {
            msg_str_hl(c"skipnl", LIST_HL, false);
            msg_put_ascii(b' ');
            prev.skipnl = opts.skipnl;
        }
        if opts.skipwhite != SynFlags::NONE {
            msg_str_hl(c"skipwhite", LIST_HL, false);
            msg_put_ascii(b' ');
            prev.skipwhite = opts.skipwhite;
        }
        if opts.skipempty != SynFlags::NONE {
            msg_str_hl(c"skipempty", LIST_HL, false);
            msg_put_ascii(b' ');
            prev.skipempty = opts.skipempty;
        }
    }
    msg_display_bytes(keyword, 0, false);
    true
}
