//! Whether an item may be inside another: the `contains=`, `containedin=`
//! and `nextgroup=` lists asked while parsing.

#![forbid(unsafe_code)]

use crate::narrow::as_index;
use crate::syntax::IdList;
use crate::syntax::SYNID_ALLBUT;
use crate::syntax::SYNID_CLUSTER;
use crate::syntax::SYNID_CONTAINED;
use crate::syntax::SYNID_TOP;
use crate::syntax::SynFlags;
use crate::syntax::SynGroup;
use crate::syntax::SynState;
use crate::syntax::host::Host;
use core::ffi::c_int;

impl<H: Host> SynState<H> {
    /// Is the syntax group `ssp` in the id list `list` of the item at
    /// `cur_si`?
    ///
    /// `cur_si` is the current item, or `None` when the `containedin` list
    /// is not being checked. This runs once per candidate pattern per column:
    /// keep it fast.
    pub(crate) fn in_id_list(
        &self,
        cur_si: Option<c_int>,
        list: &IdList,
        ssp: SynGroup,
        cont_in_list: &IdList,
        flags: SynFlags,
    ) -> bool {
        let block = self.host();
        // If the group has a `containedin` list and `cur_si` is in it, it is
        // admitted whatever `list` says.
        if let Some(mut si) = cur_si
            && !cont_in_list.is_none()
            && !self.item(si).si_flags.has(SynFlags::MATCH)
        {
            // Ignore transparent items without a contains argument, double
            // checking that we don't go back past the first one.
            while self.item(si).si_flags.has(SynFlags::TRANS_CONT) && si > 0 {
                si -= 1;
            }
            // si_idx is -1 for keywords, which never contain anything.
            let si_idx = self.item(si).si_idx;
            if si_idx >= 0 {
                let held = block.read();
                let spp = held.pattern(si_idx);
                if id_list_has(block, cont_in_list, spp.sp_syn, spp.sp_flags, 0) {
                    return true;
                }
                drop(held);
            }
        }
        id_list_has(block, list, ssp, flags, 0)
    }
}

/// The list half of [`SynState::in_id_list`], over `block`'s clusters, with
/// the cluster recursion depth threaded through rather than kept in a static.
///
/// A cluster that includes itself indirectly would recurse forever, so the
/// depth is capped at 30.
fn id_list_has<H: Host>(
    block: H,
    list: &IdList,
    ssp: SynGroup,
    flags: SynFlags,
    depth: c_int,
) -> bool {
    let mut ids = match list {
        IdList::Absent => return false,
        // A transparent item that is not inside anything: only
        // not-contained groups are admitted.
        IdList::TopLevel => return !flags.has(SynFlags::CONTAINED),
        IdList::Ids(ids) => &ids[..],
    };

    // Is this top-level (i.e. not `contained`) in the file it was declared
    // in? For an included file that is not the same as SynFlags::CONTAINED, which
    // is set unconditionally there.
    let toplevel = !flags.has(SynFlags::CONTAINED) || flags.has(SynFlags::INCLUDED_TOPLEVEL);

    // A leading ALLBUT/TOP/CONTAINED inverts the answer, and requires the
    // group to be at the same `:syntax include` level as the list.
    let id = ssp.id;
    let mut retval = true;
    if let Some((&first, rest)) = ids.split_first() {
        let item = c_int::from(first);
        if (SYNID_ALLBUT..SYNID_CLUSTER).contains(&item) {
            let level = if item < SYNID_TOP {
                // ALL or ALLBUT: accept all groups in the same file.
                item - SYNID_ALLBUT
            } else if item < SYNID_CONTAINED {
                // TOP: accept all not-contained groups in the same file.
                if !toplevel {
                    return false;
                }
                item - SYNID_TOP
            } else {
                // CONTAINED: accept all contained groups in the same file.
                if toplevel {
                    return false;
                }
                item - SYNID_CONTAINED
            };
            if level != ssp.inc_tag {
                return false;
            }
            ids = rest;
            retval = false;
        }
    }

    for &item in ids {
        if item == id {
            return retval;
        }
        if c_int::from(item) >= SYNID_CLUSTER {
            let held = block.read();
            let scl_list = &held.clusters()[as_index(c_int::from(item) - SYNID_CLUSTER)].scl_list;
            if !scl_list.is_none()
                && depth < 30
                && id_list_has(block, scl_list, ssp, flags, depth + 1)
            {
                return retval;
            }
            drop(held);
        }
    }
    !retval
}
