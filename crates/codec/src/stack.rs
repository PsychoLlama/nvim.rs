//! The walk's stack: a few items inline, the rest on the heap.

#![forbid(unsafe_code)]

/// A stack of `N` items held inline, spilling to the heap beyond that.
///
/// Indexable from the bottom, because that is the order the error path names
/// the frames in and the position a `@N` self-reference marker counts to.
#[derive(Debug)]
pub(crate) struct InlineStack<T, const N: usize> {
    inline: [Option<T>; N],
    spilled: Vec<T>,
    len: usize,
}

impl<T, const N: usize> InlineStack<T, N> {
    pub(crate) fn new() -> Self {
        InlineStack {
            inline: [const { None }; N],
            spilled: Vec::new(),
            len: 0,
        }
    }

    pub(crate) fn push(&mut self, item: T) {
        match self.inline.get_mut(self.len) {
            Some(slot) => *slot = Some(item),
            None => self.spilled.push(item),
        }
        self.len += 1;
    }

    /// Take the top item off.
    pub(crate) fn pop(&mut self) -> Option<T> {
        self.len = self.len.checked_sub(1)?;
        match self.inline.get_mut(self.len) {
            Some(slot) => slot.take(),
            None => self.spilled.pop(),
        }
    }

    pub(crate) fn get_mut(&mut self, i: usize) -> &mut T {
        debug_assert!(i < self.len);
        match self.inline.get_mut(i) {
            Some(slot) => slot.as_mut().expect("an item below the top"),
            None => &mut self.spilled[i - N],
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The items from the bottom of the stack upwards.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &T> {
        self.inline[..self.len.min(N)]
            .iter()
            .flatten()
            .chain(self.spilled.iter())
    }
}

#[cfg(test)]
mod tests {
    use super::InlineStack;

    /// The spill boundary, asserted from both sides.
    ///
    /// How many items [`InlineStack`] holds inline is a *capacity*, and a
    /// capacity is not part of any answer: setting `INLINE_FRAMES` to 1 leaves
    /// every answer byte-identical. What a differential *can* see is the
    /// boundary going wrong, because the walk indexes frames from the bottom
    /// and the corpus nests thirty deep — but only as a panic. This says it
    /// precisely.
    #[test]
    fn the_inline_stack_spills_and_comes_back_in_order() {
        let mut stack: InlineStack<usize, 4> = InlineStack::new();
        assert!(stack.is_empty());
        for i in 0..10 {
            stack.push(i);
        }
        assert_eq!(stack.len(), 10);
        // Past the budget the Vec takes over, and the two halves stay one
        // sequence indexed from the bottom.
        for i in 0..10 {
            assert_eq!(*stack.get_mut(i), i, "item {i}");
        }
        assert!(stack.iter().copied().eq(0..10));

        // A write lands on both sides of the boundary.
        *stack.get_mut(9) = 99;
        *stack.get_mut(3) = 98;
        assert_eq!((*stack.get_mut(9), *stack.get_mut(3)), (99, 98));

        // And popping walks back across it in the same order.
        assert_eq!(stack.pop(), Some(99));
        for i in (0..9).rev() {
            assert_eq!(stack.len(), i + 1);
            assert_eq!(stack.pop(), Some(if i == 3 { 98 } else { i }));
        }
        assert!(stack.is_empty());
        assert_eq!(stack.pop(), None);
        assert_eq!(stack.iter().count(), 0);
    }

    /// A stack that never leaves the inline array, and one that never uses it.
    #[test]
    fn the_inline_stack_works_at_both_extremes() {
        let mut inline_only: InlineStack<String, 8> = InlineStack::new();
        inline_only.push("seven".to_owned());
        assert_eq!(inline_only.get_mut(0).as_str(), "seven");
        assert_eq!(inline_only.pop().as_deref(), Some("seven"));
        assert!(inline_only.is_empty());

        // `N == 0` is the degenerate arm the generic has to survive: every
        // push spills.
        let mut always_spills: InlineStack<u8, 0> = InlineStack::new();
        for i in 0..3 {
            always_spills.push(i);
        }
        assert_eq!(always_spills.len(), 3);
        for i in 0..3u8 {
            assert_eq!(*always_spills.get_mut(usize::from(i)), i);
        }
        assert_eq!(always_spills.pop(), Some(2));
        assert_eq!(*always_spills.get_mut(1), 1);
    }
}
