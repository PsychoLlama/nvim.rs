//! The word numbers a `.sug` file lists.

#![forbid(unsafe_code)]

/// For every sound-folded word, the numbers of the words that sound like
/// it: a list of encoded differences, which holds no NUL.
#[derive(Debug, Default)]
pub(crate) struct WordNumbers {
    /// The lists, one after another.
    bytes: Vec<u8>,
    /// Where each list ends in `bytes`.
    ends: Vec<usize>,
}

impl WordNumbers {
    /// How many lists there are.
    pub(crate) fn len(&self) -> usize {
        self.ends.len()
    }

    /// Make `list` the list of the next word.
    pub(crate) fn push(&mut self, list: &[u8]) {
        self.bytes.extend_from_slice(list);
        self.ends.push(self.bytes.len());
    }

    /// The list of word `nr`, counted from 0; empty when there is none, which
    /// is a damaged file.
    pub(crate) fn list(&self, nr: usize) -> &[u8] {
        let Some(&end) = self.ends.get(nr) else {
            return &[];
        };
        let start = nr.checked_sub(1).map_or(0, |before| self.ends[before]);
        &self.bytes[start..end]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_word_gets_the_list_pushed_for_it() {
        let mut numbers = WordNumbers::default();
        for list in [&b"ab"[..], b"", b"c"] {
            numbers.push(list);
        }
        assert_eq!(numbers.len(), 3);
        assert_eq!(numbers.list(0), b"ab");
        assert_eq!(numbers.list(1), b"");
        assert_eq!(numbers.list(2), b"c");
        assert_eq!(numbers.list(3), b"");
    }
}
