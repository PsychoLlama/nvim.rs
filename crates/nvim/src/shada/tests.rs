//! The history merge against hand-built entries, with no editor behind it.

#![forbid(unsafe_code)]

use super::*;
use core::ffi::CStr;
use std::ffi::CString;
use std::rc::Rc;

#[test]
fn the_history_ring_keeps_the_newest_and_one_of_each_text() {
    fn line(text: &CStr, timestamp: Timestamp) -> ShadaEntry {
        let item = ShadaHistoryItem {
            histtype: 0,
            text: Rc::from(text),
            sep: 0,
        };
        ShadaEntry::new(timestamp, ShadaEntryData::HistoryEntry(item))
    }
    let mut hms = HistoryMergerState {
        hmll: merge::HistoryRing::new(3),
        pending: [line(c"b", 2), line(c"d", 4)].into(),
        history_type: 0,
    };
    // From the file: older Nvim entries are folded in first; a newer copy
    // of a text replaces the older one; a tie from the file loses.
    hms.insert(line(c"a", 1), true);
    hms.insert(line(c"c", 3), true);
    hms.insert(line(c"b", 5), true);
    hms.insert(line(c"c", 3), true);
    hms.insert_whole_neovim_history();
    let order: Vec<(CString, Timestamp)> = hms
        .hmll
        .drain()
        .into_iter()
        .map(|e| (e.data.history().text.as_ref().to_owned(), e.timestamp))
        .collect();
    assert_eq!(
        order,
        [
            (c"c".to_owned(), 3),
            (c"d".to_owned(), 4),
            (c"b".to_owned(), 5)
        ]
    );
}

/// The numbers the format writes are the editor's own.
#[test]
fn the_formats_numbers_are_the_editors() {
    use crate::cmdhist::HIST_SEARCH;
    use crate::normal::defs::MotionType;
    use crate::types::VAR_TYPE_BLOB;
    assert_eq!(i64::from(::shada::SEARCH_HISTORY), i64::from(HIST_SEARCH));
    assert_eq!(::shada::BLOB_TAG, i64::from(VAR_TYPE_BLOB));
    assert_eq!(::shada::MOTION_CHARWISE, MotionType::CharWise.byte());
}
