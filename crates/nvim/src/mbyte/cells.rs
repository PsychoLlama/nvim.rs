//! Display width: the editor's answers to what Unicode leaves open, and
//! `setcellwidths()`.
//!
//! The measuring is the [`cells`](::cells) crate's. [`EditorWidths`] is what
//! it asks: 'ambiwidth', 'emoji', 'display', 'arabicshape', and the ranges
//! `setcellwidths()` chose for terminals and fonts that disagree with
//! Unicode.

#![forbid(unsafe_code)]

use super::*;
use crate::arabic::arabic_combine;
use crate::charset::unprintable_width;
use crate::eval::typval::{index_of, list_iter};
use crate::message_fmt::emsg_text;
use crate::option::vars::P_AMBW;
use crate::tr;
use crate::types::VAR_NUMBER;
use ::cells::{Overlap, Override, Overrides, WidthRules};
use core::ffi::{c_int, c_uint};
use unicode::text::Joins;

/// The `setcellwidths()` overrides.
static CELL_WIDTHS: GlobalCell<Overrides> = GlobalCell::new(Overrides::new());

/// The [`WidthRules`] the options spell.
///
/// The rules that read an option are out of line on purpose, but for the
/// escape width: they are reached from `#[inline]` readers, and an option
/// read inlined into one of those would export the option record, whose every
/// read in the editor then goes through the GOT (`just state-exports`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct EditorWidths;

impl WidthRules for EditorWidths {
    #[inline(always)]
    fn escape_cells(self) -> u8 {
        unprintable_width()
    }

    #[inline(never)]
    fn ambiguous_wide(self) -> bool {
        P_AMBW.first_byte() == b'd'
    }

    #[inline(never)]
    fn emoji_wide(self) -> bool {
        p_emoji()
    }

    #[inline(never)]
    fn chosen_cells(self, c: Codepoint) -> Option<u8> {
        CELL_WIDTHS.with(|chosen| chosen.cells(c))
    }

    #[inline(always)]
    fn joins(self) -> impl Joins {
        arabic_combine
    }
}

/// How many cells the codepoint `c` occupies on its own, one for any ASCII
/// character.
///
/// "On its own" is the limit of this answer: a character whose width depends
/// on what follows it — an emoji base plus VS-16 — needs [`cells_at`].
pub fn utf_char2cells(c: Codepoint) -> c_int {
    c_int::from(EditorWidths.char_cells(c))
}

/// `setcellwidths({list})` — override the width of chosen codepoint ranges.
///
/// Each entry is `[first, last, width]`; the whole list is validated before
/// anything is installed, so a rejected call leaves the old table in place.
/// The install is provisional even then: `'listchars'` and `'fillchars'` must
/// still agree with the new widths, and the old table comes back if they do
/// not.
pub fn f_setcellwidths(args: &[TypVal], _result: &mut TypVal, _fptr: EvalFuncData) {
    let Some(list) = args[0].list_ref() else {
        emsg(gettext(E_LISTREQ));
        return;
    };
    let table = match parse_cell_widths(&list) {
        Ok(table) => table,
        Err(error) => {
            emsg_text(error.to_string());
            return;
        }
    };

    let saved = CELL_WIDTHS.with_mut(|t| core::mem::replace(t, table));

    // The new widths must not conflict with 'listchars' or 'fillchars'.
    if let Err(error) = check_chars_options() {
        emsg_text(error.to_string());
        CELL_WIDTHS.with_mut(|t| *t = saved);
        return;
    }

    changed_window_setting_all();
    redraw_all_later(UPD_NOT_VALID);
}

/// Why `setcellwidths()`'s list cannot be a table. `item` is the entry's
/// index in the outer list, which is what the messages name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
enum CellWidthError {
    #[error("{}", tr!("E1109: List item {} is not a List", .0))]
    NotAList(c_int),
    #[error("{}", tr!("E1110: List item {} does not contain 3 numbers", .0))]
    NotThreeNumbers(c_int),
    #[error("{}", tr!("E1111: List item {} range invalid", .0))]
    BadRange(c_int),
    #[error("{}", tr!("E1112: List item {} cell width invalid", .0))]
    BadWidth(c_int),
    #[error("{}", tr!("E1113: Overlapping ranges for 0x{:x}", .0))]
    Overlap(VarNumber),
    #[error("{}", tr!("E1114: Only values of 0x80 and higher supported"))]
    BelowNonAscii,
}

/// Validate `setcellwidths()`'s argument into a table, or say why it cannot
/// be one.
///
/// An empty list is a valid empty table — that is how the overrides are
/// cleared.
fn parse_cell_widths(list: &List) -> Result<Overrides, CellWidthError> {
    let mut rows: Vec<Override> = Vec::with_capacity(list.len());
    for (item, li) in list_iter(Some(list)).enumerate() {
        let item = index_of(item);
        let row = li.li_tv.list_ref().ok_or(CellWidthError::NotAList(item))?;
        rows.push(parse_cell_width_row(&row, item)?);
    }
    Overrides::from_ranges(rows).map_err(|Overlap(at)| CellWidthError::Overlap(at))
}

/// One `[first, last, width]` entry, or why it is not one.
///
/// `item` is the entry's index in the outer list, which is what the messages
/// name.
fn parse_cell_width_row(row: &List, item: c_int) -> Result<Override, CellWidthError> {
    let mut numbers = [0 as VarNumber; 3];
    let mut seen = 0;
    for lili in list_iter(Some(row)) {
        let tv = &lili.li_tv;
        if tv.v_type() as c_uint != VAR_NUMBER as c_uint {
            break;
        }
        let n = tv.number_or_zero();
        match seen {
            0 if n < 0x80 => return Err(CellWidthError::BelowNonAscii),
            1 if n < numbers[0] => return Err(CellWidthError::BadRange(item)),
            2 if !(1..=2).contains(&n) => return Err(CellWidthError::BadWidth(item)),
            _ => {}
        }
        if seen < numbers.len() {
            numbers[seen] = n;
        }
        seen += 1;
    }

    // A fourth number, a non-number, or too few: all "not three numbers".
    if seen != 3 {
        return Err(CellWidthError::NotThreeNumbers(item));
    }
    Ok(Override {
        first: numbers[0],
        last: numbers[1],
        cells: u8::try_from(numbers[2]).expect("checked to be 1 or 2"),
    })
}

/// `getcellwidths()` — the table `setcellwidths()` installed, as a List of
/// `[first, last, width]`.
pub fn f_getcellwidths(_args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let chosen = CELL_WIDTHS.with(Overrides::clone);
    let rows = chosen.ranges();
    let mut list = tv_list_alloc_ret(result, isize::try_from(rows.len()).expect("a short table"));
    for row in rows {
        let entry = tv_list_alloc(3);
        let mut into = entry.edit();
        into.push_number(row.first);
        into.push_number(row.last);
        into.push_number(VarNumber::from(row.cells));
        drop(into);
        list.push_list(Some(entry));
    }
}
