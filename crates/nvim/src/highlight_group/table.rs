//! The editor's one group table, and the lookups the rest of the tree asks
//! of it by id.
//!
//! The table itself is `hlgroup::Groups`. What this adds is everything a
//! group's settings mean on this editor's screen: [`set_hl_attr`] numbers
//! them in the attribute table, and [`syn_ns_get_final_id`] follows links
//! with a namespace's own definitions in front of each step.

#![forbid(unsafe_code)]

use crate::types::Handle;
use crate::winlayer::Win;
use core::ffi::{CStr, c_int};

use crate::charset::vim_isprintc;
use crate::cursor_shape::cursor_mode_uses_syn_id;
use crate::global_cell::GlobalCell;
use crate::highlight::hl_get_syn_attr;
use crate::highlight::state::{NORMAL_BG, NORMAL_FG};
use crate::highlight::{ns_get_attr, ns_get_link};
use crate::mbyte::Codepoint;
use crate::types::{NS, ScriptCtx};
use crate::ui::ui_mode_info_set;

use hlgroup::Groups;

use super::HighlightError;

/// Information about one highlight group; see `hlgroup::Group`.
pub(crate) type HlGroup = hlgroup::Group<ScriptCtx>;

impl hlgroup::Origin for ScriptCtx {
    const NONE: Self = ScriptCtx::NONE;

    fn same_script(&self, other: &Self) -> bool {
        self.sc_sid == other.sc_sid
    }
}

static GROUPS: GlobalCell<Groups<ScriptCtx>> = GlobalCell::new(Groups::new());

/// The number of highlight groups.
pub(crate) fn highlight_num_groups() -> c_int {
    GROUPS.with(Groups::len)
}

/// The id the group with id `id` links to, 0 for none.
pub(crate) fn highlight_link_id(id: c_int) -> c_int {
    GROUPS.with(|table| table.group(id).link)
}

/// A copy of the group with id `id`.
pub(crate) fn group(id: c_int) -> HlGroup {
    GROUPS.with(|table| table.group(id).clone())
}

/// Runs `f` on the group with id `id`.
///
/// The borrow must not outlive `f`, and `f` must not call anything that can
/// reach the table again -- a `:highlight` from an autocommand, or the Lua
/// callback a namespace lookup can run.
pub(crate) fn with_group<R>(id: c_int, f: impl FnOnce(&mut HlGroup) -> R) -> R {
    GROUPS.with_mut(|table| f(table.group_mut(id)))
}

/// Runs `f` on the whole table, under the same rule as [`with_group`].
pub(crate) fn with_groups<R>(f: impl FnOnce(&mut Groups<ScriptCtx>) -> R) -> R {
    GROUPS.with_mut(f)
}

/// Whether the group with id `id` has any highlighting of its own.
///
/// `check_link` also counts an explicit `:highlight link`.
pub(crate) fn hl_has_settings(id: c_int, check_link: bool) -> bool {
    GROUPS.with(|table| table.group(id).has_settings(check_link))
}

/// Forgets everything the group with id `id` was given but its default link.
pub(crate) fn highlight_clear(id: c_int) {
    with_group(id, HlGroup::clear);
}

/// Recomputes the attribute-table id of the group with id `id` after one of
/// its settings changed.
pub(crate) fn set_hl_attr(id: c_int) {
    let at_en = GROUPS.with(|table| table.group(id).attrs());

    // Outside any borrow: this can rebuild the attribute table, which comes
    // back through `highlight_attr_set_all` into this very function.
    let attr = hl_get_syn_attr(0, id, at_en);
    with_group(id, |group| group.attr = attr);

    // A cursor style may use this group; if so its attribute has changed.
    if cursor_mode_uses_syn_id(id) {
        ui_mode_info_set();
    }
}

/// Recomputes every group's attributes, after the `Normal` colours moved:
/// `guibg=fg` and friends are stored as spelled and resolved here.
pub(crate) fn highlight_attr_set_all() {
    let mut id = 1;
    // The count is re-read every round because `set_hl_attr` can add groups.
    while id <= highlight_num_groups() {
        with_group(id, |group| {
            group.follow_normal(NORMAL_FG.get(), NORMAL_BG.get())
        });
        set_hl_attr(id);
        id += 1;
    }
}

/// The id of the group named `name`, or 0.
///
/// A leading `@` goes through [`syn_check_group`] instead, because
/// `@aaa.bbb` has to consider `@aaa` as well.
pub(crate) fn syn_name2id(name: &CStr) -> c_int {
    let name = name.to_bytes();
    if name.first() == Some(&b'@') {
        return syn_check_group(name);
    }
    syn_name2id_bytes(name)
}

/// The id of the group `name` spells, or 0.
pub(crate) fn syn_name2id_bytes(name: &[u8]) -> c_int {
    GROUPS.with(|table| table.find(name))
}

/// The attributes of the group named `name`, or 0 if there is no such group.
pub(crate) fn syn_name2attr(name: &CStr) -> c_int {
    match syn_name2id(name) {
        0 => 0,
        id => syn_id2attr(id),
    }
}

/// The name of the group with id `id`, or `""` for an id that names none.
pub(crate) fn syn_id2name(id: c_int) -> &'static CStr {
    GROUPS.with(|table| table.name(id))
}

/// The id of the group `name` spells, adding it if it does not exist yet.
///
/// The group table is the boundary of its refusals: a name it cannot add is
/// said here, and the answer is 0, the id no group has -- which every caller
/// already reads as "no highlight", and the ones that refuse on it (`:syntax`,
/// `:highlight`, `matchadd()`, the options) follow it with their own message.
pub(crate) fn syn_check_group(name: &[u8]) -> c_int {
    let printable = |byte: u8| vim_isprintc(Codepoint::new(c_int::from(byte)));
    let checked = GROUPS.with_mut(|table| table.check(name, &printable));
    // Said outside the borrow: a message can run code.
    for why in checked.parent_refused {
        HighlightError::from(why).report();
    }
    checked.id.unwrap_or_else(|why| {
        HighlightError::from(why).report();
        0
    })
}

/// The attribute-table id for the group with id `hl_id`, following links.
pub(crate) fn syn_id2attr(hl_id: c_int) -> c_int {
    let mut optional = false;
    // Never `None`: only an optional lookup can come back empty.
    syn_ns_id2attr(Handle::new(-1), hl_id, &mut optional).unwrap_or(0)
}

/// [`syn_id2attr`] against a particular namespace.
///
/// `optional` says the caller will accept "this namespace defines nothing",
/// which is the `None` answer, and is cleared if the namespace turns out to
/// define the group as empty on purpose.
pub(crate) fn syn_ns_id2attr(
    mut ns_id: NS,
    mut hl_id: c_int,
    optional: &mut bool,
) -> Option<c_int> {
    if syn_ns_get_final_id(&mut ns_id, &mut hl_id) {
        // The namespace defines the group to be empty; that is not optional.
        *optional = false;
    }
    if hl_id < 1 {
        // The id named no group, and upstream read `hl_table[-1]` here and
        // answered whatever `sg_attr` that landed on. Latent: instrumenting
        // this branch and running the ui/ functional specs and the highlight
        // oldtests never reached it, so the read is unreachable in practice
        // as well as undefined.
        return Some(0);
    }
    let group = group(hl_id);
    match ns_get_attr(&mut ns_id, hl_id, group.given.any()) {
        Some(attr) => Some(attr),
        // An optional group falls through to nothing rather than to the global.
        None if *optional && ns_id > Handle::NONE => None,
        None => Some(group.attr),
    }
}

/// Follows `*hl_idp`'s links to the group that carries the attributes.
///
/// Answers whether a namespace had something to say. `*hl_idp` is set to 0
/// for an id outside the table — this is reachable from `eval`.
pub(crate) fn syn_ns_get_final_id(ns_id: &mut NS, hl_idp: &mut c_int) -> bool {
    let mut hl_id = *hl_idp;
    let mut used = false;

    if hl_id > highlight_num_groups() || hl_id < 1 {
        *hl_idp = 0;
        return false;
    }

    // Look out for loops: give up after 100 links.
    for _ in 0..100 {
        let given = GROUPS.with(|table| table.group(hl_id).given.any());
        // TODO(bfredl): when using "tmp" attribute (no link) the function
        // might be called twice. it needs be smart enough to remember attr
        // only to syn_id2attr time
        match ns_get_link(ns_id, hl_id, given) {
            Some(0) => {
                // How dare! It broke the link.
                *hl_idp = hl_id;
                return true;
            }
            Some(link) => {
                used = true;
                hl_id = link;
                continue;
            }
            None => {}
        }
        match GROUPS.with(|table| table.next_in_chain(hl_id)) {
            Some(next) => hl_id = next,
            None => break,
        }
    }

    *hl_idp = hl_id;
    used
}

/// The group id every `:highlight link` chain from `hl_id` ends at, in the
/// namespace the current window has active.
pub(crate) fn syn_get_final_id(hl_id: c_int) -> c_int {
    let mut ns_id = Win::current().w_ns_hl_active();
    let mut hl_id = hl_id;
    syn_ns_get_final_id(&mut ns_id, &mut hl_id);
    hl_id
}

/// Replaces the entries from `keep` on with `count` all-zero scratch ones.
///
/// [`super::highlight_changed`] borrows the end of the table for the
/// `User1..9`-over-`StatusLineNC` combinations, which have to be real
/// entries because `syn_id2attr` is asked for them.
pub(crate) fn open_scratch(keep: c_int, count: usize) {
    GROUPS.with_mut(|table| table.open_scratch(keep, count));
}

/// Gives the scratch entries back.
pub(crate) fn close_scratch(keep: c_int) {
    GROUPS.with_mut(|table| table.close_scratch(keep));
}
