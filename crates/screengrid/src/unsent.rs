//! What changed and was not told yet.

/// How far into each row of a grid there are changes that were not sent, for
/// a grid whose changes are sent later and together.
#[derive(Debug, Default)]
pub struct Unsent {
    ends: Vec<usize>,
}

impl Unsent {
    /// For a grid whose changes are sent at once.
    pub const fn untracked() -> Unsent {
        Unsent { ends: Vec::new() }
    }

    /// For a grid of `rows` rows, all sent.
    pub fn tracked(rows: usize) -> Unsent {
        Unsent {
            ends: vec![0; rows],
        }
    }

    /// Whether changes are kept here.
    pub fn is_tracked(&self) -> bool {
        !self.ends.is_empty()
    }

    /// `row` has changes before column `end`.
    pub fn note(&mut self, row: usize, end: usize) {
        let noted = &mut self.ends[row];
        *noted = (*noted).max(end);
    }

    /// The column before which `row` has changes, which are sent now.
    pub fn take(&mut self, row: usize) -> usize {
        core::mem::take(&mut self.ends[row])
    }

    /// The grid scrolled up by one row.
    pub fn scroll_up(&mut self) {
        if self.is_tracked() {
            self.ends.rotate_left(1);
        }
        if let Some(last) = self.ends.last_mut() {
            *last = 0;
        }
    }
}
