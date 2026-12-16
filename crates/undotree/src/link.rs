//! How changes name each other.

/// The name of a change, or of none.
///
/// This is the number of the change, which is also what an undo file has. A
/// change that is gone leaves links that name nothing.
#[derive(Copy, Clone, PartialEq, Eq, Default, Debug, Hash)]
pub struct Link(i32);

impl Link {
    /// Names no change.
    pub const NONE: Self = Self(0);

    /// Names the change `number`. These start at one, so zero and everything
    /// below names no change.
    pub const fn new(number: i32) -> Self {
        if number > 0 { Self(number) } else { Self::NONE }
    }

    /// The number of the change, zero for none.
    pub const fn number(self) -> i32 {
        self.0
    }

    /// Does this name no change?
    pub const fn is_none(self) -> bool {
        self.0 == 0
    }

    /// Does this name a change? It may be gone.
    pub const fn is_some(self) -> bool {
        self.0 != 0
    }
}

/// Where a change is in the tree.
///
/// ```text
///   1 -- 2 -- 3
///    \-- 4        4 was made after 2 and 3 were undone.
/// ```
///
/// Here 4 is `newer` than 1, and 2 is the `next_branch` of 4: the last branch is
/// the first in that list. Both have 1 as `older`.
#[derive(Copy, Clone, PartialEq, Eq, Default, Debug)]
pub struct Links {
    /// The change that this one was made after.
    pub older: Link,
    /// The change that was made after this one, the first of the branches.
    pub newer: Link,
    /// The next of the changes that were made after the same one.
    pub next_branch: Link,
    /// The one that has this as `next_branch`.
    pub previous_branch: Link,
}
