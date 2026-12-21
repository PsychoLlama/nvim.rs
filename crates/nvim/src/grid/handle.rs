//! The grid handle: [`GridRef`], a screen grid named rather than borrowed.
//!
//! Every grid lives in one place, a type-stable slot of [`GRIDS`], and has
//! one owner that decides when it ends: a window ([`OwnedGrid`], given up in
//! `win_free`) or a static that keeps it for the whole run ([`GridCell`]:
//! the screen's own, the message area's and the popup menu's).
//!
//! Drawing on a grid emits UI events, which the compositor answers by
//! reading *the very grid being drawn on* out of its own layer list. A
//! `&mut ScreenGrid` held across such a call would be aliased, so no `&mut`
//! threads down the draw path (`crate::grid`'s module docs). The draw path
//! carries a `Copy` handle instead -- the grid's slot and the generation it
//! was given, checked at every access as a [`Win`] is -- and lends no borrow
//! that leaves this module: a read is a by-value accessor (`grid_reads!`), a
//! write one of its in-place writers (`grid_writes!`), and the one borrow
//! held across a call, the cells the UI layer and the compositor read, is a
//! counted read of the slot ([`GridRef::with_cells`]): a write through any
//! copy panics while it is out.

#![forbid(unsafe_code)]

use core::ffi::c_int;
use core::ops::Range;

use screengrid::{Area, Cells, Line, Put, Run, Span};
use slot::{Pooled, SlotBox, SlotPool, SlotRef};

use crate::global_cell::GlobalCell;
use crate::grid::defs::{GridView, ScreenGrid};
use crate::os::libc::size_t;
use crate::types::{ColNr, Handle, ScreenAttr, ScreenChar};
use crate::winlayer::Win;

/// The slots every grid lives in.
static GRIDS: GlobalCell<SlotPool<ScreenGrid>> = GlobalCell::new(SlotPool::new());

// `inline(never)`: a small leaf method of a trait impl for a `pub` type is
// shippable cross-crate, and a shippable body that names a static exports it
// (`just state-exports`). The pool is reached on allocation and free only.
impl Pooled for ScreenGrid {
    #[inline(never)]
    fn pool() -> &'static GlobalCell<SlotPool<Self>> {
        &GRIDS
    }
}

/// Forget every loan out on a grid ([`SlotPool::abandon_loans`]). Only for
/// the emergency exits, whose frames holding those loans never resume.
pub(crate) fn abandon_grid_loans(emergency: &crate::global_cell::Emergency) {
    GRIDS.with(|pool| pool.abandon_loans(emergency));
}

/// A live grid, named by its slot rather than borrowed. See the module docs
/// for why nothing in the draw path may hold a `&mut ScreenGrid`.
///
/// A handle kept past its grid's owner -- a window's, once the window is
/// freed -- panics at its next use instead of reaching the slot's next
/// tenant. Never null: an absent grid is `Option<GridRef>` (a window's view
/// before `win_grid_alloc` resolves it is `None`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridRef(SlotRef<ScreenGrid>);

impl GridRef {
    /// Whether both name the same grid.
    pub fn same(self, other: GridRef) -> bool {
        self == other
    }

    /// A shared borrow of the grid for one forwarded read, which never
    /// leaves this module.
    #[inline(always)]
    #[track_caller]
    fn read<R>(self, f: impl FnOnce(&ScreenGrid) -> R) -> R {
        f(&self.0.read())
    }

    /// The one `&mut` this handle makes, for the writers below. Private: a
    /// closure from outside this module could reach another copy of the
    /// handle while the borrow is live, and the slot would refuse it.
    #[inline(always)]
    #[track_caller]
    fn write<R>(self, f: impl FnOnce(&mut ScreenGrid) -> R) -> R {
        f(&mut self.0.edit())
    }

    /// The cells at `cols` of `row`, lent to `f`: what the compositor and the
    /// UI layer read across a call. Counted: a write through any copy of the
    /// handle panics while `f` runs.
    #[track_caller]
    pub(crate) fn with_cells<R>(
        self,
        row: c_int,
        cols: Range<c_int>,
        f: impl FnOnce(Cells<'_>) -> R,
    ) -> R {
        let grid = self.0.read();
        let result = grid.with_cells(row, cols, f);
        drop(grid);
        result
    }
}

/// A screen grid a static owns for the whole run: the screen's own, the
/// message area's and the popup menu's. Its slot is taken on first use and
/// never given back.
#[derive(Debug)]
pub(crate) struct GridCell(GlobalCell<Option<GridRef>>);

impl GridCell {
    /// A cell whose grid is made, with no cells yet, on first use.
    pub(crate) const fn new() -> GridCell {
        GridCell(GlobalCell::new(None))
    }

    /// The grid, as a handle.
    #[inline]
    pub(crate) fn grid(&'static self) -> GridRef {
        match self.0.get() {
            Some(grid) => grid,
            None => self.first_use(),
        }
    }

    #[cold]
    #[inline(never)]
    fn first_use(&'static self) -> GridRef {
        let grid = GridRef(GRIDS.with_mut(|pool| pool.insert(ScreenGrid::empty())));
        self.0.set(Some(grid));
        grid
    }
}

/// A window's own grid: the window owns it, and gives it up in `win_free`
/// ([`OwnedGrid::release`]) -- a window's block is freed without its
/// destructors, so nothing else would.
pub(crate) struct OwnedGrid(Option<SlotBox<ScreenGrid>>);

impl OwnedGrid {
    /// A grid with no cells yet.
    pub(crate) fn new() -> OwnedGrid {
        OwnedGrid(Some(SlotBox::new(ScreenGrid::empty())))
    }

    /// The grid, as a handle.
    ///
    /// # Panics
    /// When the grid was released.
    #[track_caller]
    fn handle(&self) -> GridRef {
        let owned = self
            .0
            .as_ref()
            .expect("a window's grid is used before the window is freed");
        GridRef(owned.handle())
    }

    /// End the grid: every handle to it goes stale.
    pub(crate) fn release(&mut self) {
        drop(self.0.take());
    }
}

impl ::core::fmt::Debug for OwnedGrid {
    fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
        f.write_str("OwnedGrid { .. }")
    }
}

/// The by-value reads: each runs one `&self` [`ScreenGrid`] method through a
/// shared borrow that lasts that call alone. A method listed here answers a
/// value, never a borrow.
macro_rules! grid_reads {
    ($($name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {
        impl GridRef {
            $(
                #[doc = concat!("[`ScreenGrid::", stringify!($name), "`].")]
                #[inline]
                #[track_caller]
                pub(crate) fn $name(self, $($arg: $ty),*) -> $ret {
                    self.read(|grid| grid.$name($($arg),*))
                }
            )*
        }
    };
}

/// A getter per public field of [`ScreenGrid`], by value.
macro_rules! grid_field_reads {
    ($($field:ident: $ty:ty;)*) => {
        impl GridRef {
            $(
                #[doc = concat!("The grid's `", stringify!($field), "`.")]
                #[inline]
                #[track_caller]
                pub(crate) fn $field(self) -> $ty {
                    self.read(|grid| grid.$field)
                }
            )*
        }
    };
}

/// The in-place writers: each runs one [`ScreenGrid`] method, or stores one
/// field, through a `&mut` that lives for that call alone and never leaves
/// this module. The handle is `Copy`, so it lends no `&mut` -- two copies
/// would lend two -- and every write to a grid goes through one of these.
///
/// Sound because a forwarded method touches only its own grid: none reaches
/// a handle, a global or user code, so no other borrow of the grid can start
/// while its `&mut` is live. A method that ever does may not be listed.
macro_rules! grid_writes {
    ($($name:ident($($arg:ident: $ty:ty),*) $(-> $ret:ty)?;)*) => {
        impl GridRef {
            $(
                #[doc = concat!("[`ScreenGrid::", stringify!($name), "`], in place.")]
                #[inline]
                #[track_caller]
                pub(crate) fn $name(self, $($arg: $ty),*) $(-> $ret)? {
                    self.write(|grid| grid.$name($($arg),*))
                }
            )*
        }
    };
}

/// A setter per public field of [`ScreenGrid`] the draw path stores, as
/// [`grid_writes!`] does a method.
macro_rules! grid_field_writes {
    ($($setter:ident => $field:ident: $ty:ty;)*) => {
        impl GridRef {
            $(
                #[doc = concat!("Store `", stringify!($field), "`.")]
                #[inline]
                #[track_caller]
                pub(crate) fn $setter(self, value: $ty) {
                    self.write(|grid| grid.$field = value);
                }
            )*
        }
    };
}

grid_reads! {
    is_allocated() -> bool;
    rows() -> c_int;
    cols() -> c_int;
    glyph(row: c_int, col: c_int) -> ScreenChar;
    attr(row: c_int, col: c_int) -> ScreenAttr;
    vcol(row: c_int, col: c_int) -> ColNr;
    covers(row: c_int, col: c_int) -> bool;
    composed_area() -> Area;
    invalid_row(row: c_int) -> bool;
    fit_line(row: c_int, left: c_int, span: Span, line: &mut Line) -> Span;
    tracks_unsent() -> bool;
}

grid_field_reads! {
    handle: Handle;
    valid: bool;
    throttled: bool;
    blending: bool;
    mouse_enabled: bool;
    zindex: c_int;
    comp_row: c_int;
    comp_col: c_int;
    comp_width: c_int;
    comp_height: c_int;
    comp_index: size_t;
    comp_disabled: bool;
    pending_comp_index_update: bool;
}

grid_writes! {
    set_comp_index(index: size_t);
    clear_row(row: c_int, valid: bool);
    invalidate();
    invalidate_row_start(row: c_int);
    revalidate();
    alloc(rows: c_int, cols: c_int, copy: bool, valid: bool);
    free();
    reset();
    scroll(rows: Range<c_int>, cols: Range<c_int>, count: c_int);
    put_line(line: &Line, put: &Put) -> [Option<Run>; 2];
    track_unsent();
    forget_unsent();
    note_unsent(row: c_int, end: c_int);
    take_unsent(row: c_int) -> c_int;
    scroll_unsent();
}

grid_field_writes! {
    set_handle => handle: Handle;
    set_valid => valid: bool;
    set_throttled => throttled: bool;
    set_blending => blending: bool;
    set_mouse_enabled => mouse_enabled: bool;
    set_zindex => zindex: c_int;
    set_comp_row => comp_row: c_int;
    set_comp_col => comp_col: c_int;
    set_comp_width => comp_width: c_int;
    set_comp_height => comp_height: c_int;
    set_comp_disabled => comp_disabled: bool;
    set_pending_comp_index_update => pending_comp_index_update: bool;
}

/// The grid a view draws on.
///
/// A view always names a grid -- a window's own or `DEFAULT_GRID` -- once
/// `win_grid_alloc` has resolved it, which every caller runs after. Panics
/// on a view not resolved yet: the callers that may see one read
/// `view.target` (an `Option`).
#[track_caller]
pub(crate) fn grid_of_view(view: GridView) -> GridRef {
    view.target
        .expect("a view is resolved to its grid before it is drawn on")
}

impl Win {
    /// The window's own grid, as a handle.
    #[track_caller]
    pub(crate) fn grid_alloc(self) -> GridRef {
        self.read().w_grid_alloc.handle()
    }

    /// Give up the window's own grid, for `win_free`: every handle to it goes
    /// stale.
    pub(crate) fn release_grid(self) {
        self.edit().w_grid_alloc.release();
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use super::*;
    use crate::global_cell::editor_state_lock;
    use crate::window::{bare_window, free_bare_window};

    /// The draw path's shape: two handles on one grid, each borrow of the
    /// cells lasting one call, writes through either seen by the other --
    /// including after one of them has replaced the cell buffers outright.
    #[test]
    fn two_handles_on_one_grid_take_turns() {
        static GRID: GridCell = GridCell::new();
        let _held = editor_state_lock();
        let view = GridView {
            target: Some(GRID.grid()),
            row_offset: 0,
            col_offset: 0,
        };
        let drawer = grid_of_view(view);
        let compositor = grid_of_view(view);
        assert!(drawer.same(compositor));

        drawer.alloc(2, 3, false, false);
        assert_eq!((compositor.rows(), compositor.cols()), (2, 3));
        assert_eq!(compositor.attr(1, 2), -1);
        drawer.clear_row(1, true);
        assert_eq!(compositor.attr(1, 2), 0);
        compositor.invalidate_row_start(1);
        assert!(drawer.invalid_row(1));

        // A resize that keeps the contents moves them to new buffers, which
        // the other handle reads at once.
        compositor.alloc(3, 4, true, false);
        assert_eq!(drawer.glyph(1, 2), screengrid::SPACE);
        assert_eq!((drawer.attr(1, 2), drawer.attr(1, 3)), (0, -1));

        // Cells lent across a call: reads through the other copy welcome,
        // a write refused until the loan ends.
        drawer.with_cells(1, 0..2, |cells| {
            assert_eq!(cells.attrs, [-1, 0]);
            assert_eq!(compositor.attr(1, 1), 0);
            let write = catch_unwind(AssertUnwindSafe(|| compositor.clear_row(1, true)));
            assert!(write.is_err(), "a write under a loan of the cells");
        });
        compositor.clear_row(1, true);
        assert!(!drawer.invalid_row(1));
        drawer.free();
        assert!(!compositor.is_allocated());
        assert_eq!(GRID.grid().rows(), 3);
        GRID.grid().reset();
    }

    /// A view whose target is not resolved yet gives no handle at all.
    #[test]
    fn an_unresolved_view_is_refused() {
        let unresolved = GridView {
            target: None,
            row_offset: 0,
            col_offset: 0,
        };
        assert!(catch_unwind(AssertUnwindSafe(|| grid_of_view(unresolved))).is_err());
    }

    /// The safe constructors: a grid in a static, and a window's own.
    #[test]
    fn a_cell_grid_and_a_window_grid_are_named_safely() {
        use crate::popupmenu::state::PUM_GRID;
        let _held = editor_state_lock();
        let cell = PUM_GRID.grid();
        assert!(!cell.is_allocated(), "no popup menu in a lib test");
        cell.alloc(1, 2, false, false);
        assert!(PUM_GRID.grid().same(cell));
        assert_eq!(PUM_GRID.grid().attr(0, 1), -1);
        cell.free();

        let win = bare_window();
        let own = win.grid_alloc();
        own.alloc(2, 2, false, true);
        assert_eq!(win.grid_alloc().rows(), 2);
        // A write to the window around the handle leaves the handle good.
        win.grid_alloc().set_zindex(3);
        win.set_w_wrow(1);
        drop(win.read());
        assert_eq!(own.zindex(), 3);
        assert!(win.grid_alloc().same(own));
        own.free();
        free_bare_window(win);
    }

    /// A window's grid ends with its window, and is no part of it: an edit
    /// of the window leaves the grid alone, and the handle is refused once
    /// the window gave the grid up.
    #[test]
    fn a_window_grid_ends_with_its_window() {
        let _held = editor_state_lock();
        let win = bare_window();
        let own = win.grid_alloc();
        own.alloc(1, 2, false, true);
        {
            let _edit = win.edit();
            own.set_zindex(1);
            assert_eq!(own.rows(), 1);
        }
        own.with_cells(0, 0..2, |cells| {
            assert_eq!(cells.glyphs.len(), 2);
            assert!(catch_unwind(AssertUnwindSafe(|| own.set_zindex(2))).is_err());
        });
        free_bare_window(win);
        assert!(catch_unwind(AssertUnwindSafe(|| own.rows())).is_err());
        assert!(catch_unwind(AssertUnwindSafe(|| own.alloc(1, 1, false, true))).is_err());
    }
}
