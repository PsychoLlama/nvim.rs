//! The `linematch` diff refinement: given one diff block whose lines
//! differ across two or more buffers, choose which of those lines to
//! align against each other so the rendered diff reads well.
//!
//! ```
//! use linematch::align;
//!
//! // One changed line and one added line: which of the two new lines is
//! // the old one, changed?
//! let old: &[u8] = b"let total = a + b;\n";
//! let new: &[u8] = b"// the sum\nlet total = a + b + c;\n";
//! let decisions = align(&[old, new], &[1, 2], false);
//! // The comment stands alone in the second buffer; then both advance.
//! assert!(!decisions[0].takes(0) && decisions[0].takes(1));
//! assert!(decisions[1].takes(0) && decisions[1].takes(1));
//! ```
//!
//! The algorithm walks an n-dimensional tensor whose axes are the buffers
//! and whose extent along each axis is that buffer's line count in the
//! block, plus one. Moving from one cell to a neighbour is a [`Decision`]:
//! the set of buffers whose next line is consumed by this step. Each
//! decision scores the characters the consumed lines have in common, and
//! the best path from the origin to the far corner is the alignment. Among
//! equally scored paths the one with the fewest changes of decision wins,
//! so runs of the same decision stay contiguous.
//!
//! The tensor has a cell per combination of line counts, so the work grows
//! with their *product*: a caller bounds the block it hands in (Vim's
//! `linematch:N` in `'diffopt'`).
//!
//! For questions about the algorithm itself please contact its author,
//! Jonathon White (jonathonwhite@protonmail.com).

/// The most buffers one block can span.
pub const MAX_BUFFERS: usize = 8;
/// Distinct decisions: one per non-empty subset of the buffers, so
/// `2^MAX_BUFFERS - 1`. Also the longest path recorded per tensor cell.
const DECISION_MAX: usize = 255;
/// Only this many leading bytes of a line take part in character
/// matching, capping the quadratic comparison below.
const MATCH_CHAR_MAX_LEN: usize = 800;
/// A memo slot nothing has been written to.
const UNKNOWN: u32 = u32::MAX;

/// One line of the aligned block: the buffers that show a line of their own
/// there. The others show a filler line.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Decision(u8);

impl Decision {
    /// Does buffer `buffer` — an index into what [`align`] was given —
    /// contribute its next line?
    pub fn takes(self, buffer: usize) -> bool {
        buffer < MAX_BUFFERS && self.0 & (1 << buffer) != 0
    }

    /// The decision that takes a line from each of `buffers`. `None` for no
    /// buffer at all, which is not a line, and for one past [`MAX_BUFFERS`].
    pub fn of(buffers: &[usize]) -> Option<Decision> {
        let mut bits = 0;
        for &buffer in buffers {
            if buffer >= MAX_BUFFERS {
                return None;
            }
            bits |= 1 << buffer;
        }
        (bits != 0).then_some(Decision(bits))
    }

    /// The set as a bit per buffer, buffer 0 lowest. Never zero.
    pub fn bits(self) -> u8 {
        self.0
    }
}

/// One cell of the tensor: the best score reached here, and every
/// equally-scored way of reaching it.
#[derive(Clone, Debug)]
struct PathNode {
    /// Total score of the paths recorded below; -1 before any is.
    score: i32,
    /// How many entries of `choice`/`predecessor` are populated.
    path_n: usize,
    /// Memoized [`Tensor::min_turns`] result, indexed by the decision
    /// taken *out* of this cell. [`UNKNOWN`] means "not computed yet".
    choice_mem: [u32; DECISION_MAX + 1],
    /// The decision taken to arrive here along each recorded path.
    choice: [u8; DECISION_MAX],
    /// The cell each recorded path came from.
    predecessor: [usize; DECISION_MAX],
    /// Index into `choice`/`predecessor` of the path that reaches the
    /// origin with the fewest changes of decision, for each decision taken
    /// *out* of this cell: which way in is best depends on the way out.
    optimal_choice: [u8; DECISION_MAX + 1],
}

impl PathNode {
    const fn new() -> Self {
        Self {
            score: 0,
            path_n: 0,
            choice_mem: [UNKNOWN; DECISION_MAX + 1],
            choice: [0; DECISION_MAX],
            predecessor: [0; DECISION_MAX],
            optimal_choice: [0; DECISION_MAX + 1],
        }
    }
}

/// Length of the first line of `block`, excluding its newline.
fn line_len(block: &[u8]) -> usize {
    block
        .iter()
        .position(|&b| b == b'\n')
        .unwrap_or(block.len())
}

/// The first line of `block`, truncated to what the matcher looks at.
fn leading_line(block: &[u8]) -> &[u8] {
    &block[..line_len(block).min(MATCH_CHAR_MAX_LEN - 1)]
}

/// Characters `a` and `b` have in common, in order — the length of their
/// longest common subsequence. Only the first line of each is compared.
///
/// Examples:
///   `matching_chars("aabc", "acba")`               -> 2, 'a' and 'b'
///   `matching_chars("123hello567", "he123ll567o")` -> 8, '123', 'll', '567'
///   `matching_chars("abcdefg", "gfedcba")`         -> 1, every character
///                                                     is common but no
///                                                     two are in order
fn matching_chars(a: &[u8], b: &[u8]) -> i32 {
    let s1 = leading_line(a);
    let s2 = leading_line(b);
    // Only two rows of the table are ever live, so they alternate.
    let mut buf = ([0i32; MATCH_CHAR_MAX_LEN], [0; MATCH_CHAR_MAX_LEN]);
    let mut prev: &mut [i32] = &mut buf.0;
    let mut cur: &mut [i32] = &mut buf.1;
    for &c1 in s1 {
        for (j, &c2) in s2.iter().enumerate() {
            // Skip a character in either string, or consume one from
            // both when they agree.
            let mut best = prev[j + 1].max(cur[j]);
            if c1 == c2 {
                best = best.max(prev[j] + 1);
            }
            cur[j + 1] = best;
        }
        core::mem::swap(&mut prev, &mut cur);
    }
    prev[s2.len()]
}

/// [`matching_chars`] with spaces and tabs squeezed out first.
///
/// The newline terminating each line is copied along with the text, so
/// the compacted lines still look like lines to [`matching_chars`]. A
/// final line with no newline contributes nothing in its place: upstream
/// read one byte past the end of the block there, which this cannot and
/// does not reproduce.
fn matching_chars_iwhite(a: &[u8], b: &[u8]) -> i32 {
    let mut buf = [[0u8; MATCH_CHAR_MAX_LEN]; 2];
    let mut lens = [0usize; 2];
    for (k, block) in [a, b].into_iter().enumerate() {
        let take = (line_len(block).min(MATCH_CHAR_MAX_LEN - 1) + 1).min(block.len());
        for &byte in &block[..take] {
            if byte != b' ' && byte != b'\t' {
                buf[k][lens[k]] = byte;
                lens[k] += 1;
            }
        }
    }
    let (first, second) = buf.split_at(1);
    matching_chars(&first[0][..lens[0]], &second[0][..lens[1]])
}

/// Score one decision: the characters shared by every pair of lines it
/// consumes. `lines` holds `None` for the buffers it skips.
///
/// A match across three or more buffers is worth the same as a match
/// across two, so a wide decision doesn't beat a narrow one on breadth
/// alone.
fn count_matched_chars(lines: &[Option<&[u8]>], iwhite: bool) -> i32 {
    let mut matched_chars = 0;
    let mut matched = 0;
    for (i, first) in lines.iter().enumerate() {
        for second in &lines[i + 1..] {
            if let (Some(a), Some(b)) = (first, second) {
                matched += 1;
                matched_chars += if iwhite {
                    matching_chars_iwhite(a, b)
                } else {
                    matching_chars(a, b)
                };
            }
        }
    }
    if matched >= 2 {
        matched_chars = matched_chars * 2 / matched;
    }
    matched_chars
}

/// `block` past its first `count` lines, or `None` when it ends before
/// that many newlines.
pub fn skip_lines(block: &[u8], count: usize) -> Option<&[u8]> {
    let mut rest = block;
    for _ in 0..count {
        let end = rest.iter().position(|&b| b == b'\n')?;
        rest = &rest[end + 1..];
    }
    Some(rest)
}

/// Flatten a per-buffer line index into an index of the flattened tensor.
fn unwrap_indexes(values: &[usize], lines: &[usize]) -> usize {
    let mut stride: usize = lines.iter().map(|&len| len + 1).product();
    let mut idx = 0;
    for (k, &n) in values.iter().enumerate() {
        stride /= lines[k] + 1;
        idx += stride * n;
    }
    idx
}

/// The flattened tensor, plus the inputs every step of the walk needs.
#[derive(Debug)]
struct Tensor<'a> {
    nodes: Vec<PathNode>,
    /// Block text of each buffer, one entry per axis.
    blocks: &'a [&'a [u8]],
    /// Lines each buffer contributes, i.e. the extent of each axis less one.
    lines: &'a [usize],
    ignore_white: bool,
}

impl Tensor<'_> {
    fn buffers(&self) -> usize {
        self.lines.len()
    }

    /// Fill every cell along axis `dim` and everything below it, then
    /// score the decisions that lead into the cell `at` names.
    fn populate(&mut self, at: &mut [usize], dim: usize) {
        if dim < self.buffers() {
            for i in 0..=self.lines[dim] {
                at[dim] = i;
                self.populate(at, dim + 1);
            }
            return;
        }
        // A buffer can only be consumed if it still has a line here.
        let mut paths = [0usize; MAX_BUFFERS];
        let mut npaths = 0;
        for (j, &line) in at.iter().enumerate() {
            if line > 0 {
                paths[npaths] = j;
                npaths += 1;
            }
        }
        let to = unwrap_indexes(at, self.lines);
        self.nodes[to].score = -1;
        self.try_possible_paths(at, &paths[..npaths], 0, &mut 0);
    }

    /// Walk every subset of `paths` — every decision that could lead into
    /// the cell `at` names — and score each one.
    fn try_possible_paths(
        &mut self,
        at: &[usize],
        paths: &[usize],
        path_idx: usize,
        choice: &mut u8,
    ) {
        let Some(&bit) = paths.get(path_idx) else {
            if *choice > 0 {
                self.record_path(at, *choice);
            }
            return;
        };
        *choice |= 1 << bit;
        self.try_possible_paths(at, paths, path_idx + 1, choice);
        *choice &= !(1 << bit);
        self.try_possible_paths(at, paths, path_idx + 1, choice);
    }

    /// Score `choice` as a way into the cell `at` names, and keep it if it
    /// ties or beats what is already recorded there.
    fn record_path(&mut self, at: &[usize], choice: u8) {
        let (blocks, lines) = (self.blocks, self.lines);
        let mut from_vals = [0usize; MAX_BUFFERS];
        let mut consumed = [None; MAX_BUFFERS];
        for (k, &line) in at.iter().enumerate() {
            from_vals[k] = line;
            if choice & (1 << k) != 0 {
                from_vals[k] -= 1;
                consumed[k] = skip_lines(blocks[k], line - 1);
            }
        }
        let n = at.len();
        let from = unwrap_indexes(&from_vals[..n], lines);
        let to = unwrap_indexes(at, lines);
        let score = self.nodes[from].score + count_matched_chars(&consumed[..n], self.ignore_white);
        let node = &mut self.nodes[to];
        if score > node.score {
            node.path_n = 1;
            node.score = score;
            node.choice[0] = choice;
            node.predecessor[0] = from;
        } else if score == node.score {
            let k = node.path_n;
            node.path_n += 1;
            node.choice[k] = choice;
            node.predecessor[k] = from;
        }
    }

    /// Fewest changes of decision on any path from `idx` back to the
    /// origin, given that the step *out* of `idx` was `last_decision`.
    /// Records the winning path in the cell's `optimal_choice` for that
    /// decision.
    fn min_turns(&mut self, idx: usize, last_decision: u8) -> u32 {
        let memo = self.nodes[idx].choice_mem[usize::from(last_decision)];
        if memo != UNKNOWN {
            return memo;
        }
        let mut minimum = 0;
        for i in 0..self.nodes[idx].path_n {
            let (choice, from) = (self.nodes[idx].choice[i], self.nodes[idx].predecessor[i]);
            let turns = self.min_turns(from, choice) + u32::from(last_decision != choice);
            if i == 0 || turns < minimum {
                self.nodes[idx].optimal_choice[usize::from(last_decision)] =
                    u8::try_from(i).expect("a cell records at most DECISION_MAX paths");
                minimum = turns;
            }
        }
        self.nodes[idx].choice_mem[usize::from(last_decision)] = minimum;
        minimum
    }
}

/// Align the lines of one diff block across `blocks.len()` buffers.
///
/// `blocks` is each buffer's text for the block, newline-terminated lines
/// one after another, and `lines` the number of lines each contributes.
/// With `ignore_white`, spaces and tabs do not count towards how alike two
/// lines are. The answer is one [`Decision`] per line of the aligned block,
/// in order.
///
/// # Panics
///
/// When `blocks` and `lines` differ in length, or name more than
/// [`MAX_BUFFERS`] buffers.
pub fn align(blocks: &[&[u8]], lines: &[usize], ignore_white: bool) -> Vec<Decision> {
    let buffers = lines.len();
    assert!(buffers <= MAX_BUFFERS, "at most {MAX_BUFFERS} buffers");
    assert_eq!(
        blocks.len(),
        buffers,
        "one block of text per buffer line count"
    );

    let cells = lines.iter().map(|&len| len + 1).product();
    let mut tensor = Tensor {
        nodes: vec![PathNode::new(); cells],
        blocks,
        lines,
        ignore_white,
    };
    let mut at = [0usize; MAX_BUFFERS];
    tensor.populate(&mut at[..buffers], 0);

    // Walk back from the far corner along the cheapest of the best paths.
    // Each step takes the way in that `min_turns` chose for the decision
    // the walk just took out.
    let mut node = unwrap_indexes(lines, lines);
    let mut last_decision = 0;
    tensor.min_turns(node, last_decision);
    let mut decisions = Vec::with_capacity(lines.iter().sum());
    while tensor.nodes[node].path_n > 0 {
        let j = usize::from(tensor.nodes[node].optimal_choice[usize::from(last_decision)]);
        last_decision = tensor.nodes[node].choice[j];
        decisions.push(Decision(last_decision));
        node = tensor.nodes[node].predecessor[j];
    }
    decisions.reverse();
    decisions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_len_stops_at_the_newline() {
        assert_eq!(line_len(b"abc\ndef\n"), 3);
        assert_eq!(line_len(b"\n"), 0);
        assert_eq!(line_len(b"no newline"), 10);
        assert_eq!(line_len(b""), 0);
    }

    #[test]
    fn matching_chars_counts_the_longest_common_subsequence() {
        // The examples from the algorithm's own documentation.
        assert_eq!(matching_chars(b"aabc\n", b"acba\n"), 2);
        assert_eq!(matching_chars(b"123hello567\n", b"he123ll567o\n"), 8);
        assert_eq!(matching_chars(b"abcdefg\n", b"gfedcba\n"), 1);
    }

    #[test]
    fn matching_chars_looks_at_the_first_line_only() {
        assert_eq!(matching_chars(b"ab\nxyz\n", b"ab\nxyz\n"), 2);
        assert_eq!(matching_chars(b"", b"anything\n"), 0);
    }

    #[test]
    fn matching_chars_truncates_long_lines() {
        // A character past the cap cannot match, one just inside it can.
        let filler = |n| {
            let mut line = vec![b'a'; n];
            line.extend_from_slice(b"z\n");
            line
        };
        assert_eq!(matching_chars(&filler(MATCH_CHAR_MAX_LEN - 1), b"z\n"), 0);
        assert_eq!(matching_chars(&filler(MATCH_CHAR_MAX_LEN - 2), b"z\n"), 1);
    }

    #[test]
    fn matching_chars_iwhite_ignores_spaces_and_tabs() {
        // Without it the shared indent alone scores a match.
        assert_eq!(matching_chars(b" a\n", b" b\n"), 1);
        assert_eq!(matching_chars_iwhite(b" a\n", b" b\n"), 0);
        // The newline travels with the text, so it is not compared.
        assert_eq!(matching_chars_iwhite(b"  \n", b"\t\n"), 0);
    }

    #[test]
    fn skip_lines_walks_lines() {
        let block = b"one\ntwo\nthree\n";
        assert_eq!(skip_lines(block, 0), Some(&block[..]));
        assert_eq!(skip_lines(block, 2), Some(&b"three\n"[..]));
        // The trailing newline leaves an empty — but present — remainder.
        assert_eq!(skip_lines(block, 3), Some(&b""[..]));
        assert_eq!(skip_lines(block, 4), None);
        assert_eq!(skip_lines(b"", 1), None);
    }

    #[test]
    fn unwrap_indexes_flattens_row_major() {
        assert_eq!(unwrap_indexes(&[0, 0], &[2, 3]), 0);
        assert_eq!(unwrap_indexes(&[0, 1], &[2, 3]), 1);
        assert_eq!(unwrap_indexes(&[1, 0], &[2, 3]), 4);
        assert_eq!(unwrap_indexes(&[2, 3], &[2, 3]), 11);
    }

    fn masks(blocks: &[&[u8]], lines: &[usize]) -> Vec<u8> {
        align(blocks, lines, false)
            .iter()
            .map(|d| d.bits())
            .collect()
    }

    #[test]
    fn similar_lines_are_aligned_and_the_rest_stand_alone() {
        // The inserted line stands alone; the two that resemble each other
        // share an output line.
        assert_eq!(
            masks(&[b"hello world\n", b"new\nhello word\n"], &[1, 2]),
            [2, 3]
        );
        assert_eq!(
            masks(&[b"hello world\nold\n", b"hello word\n"], &[2, 1]),
            [3, 1]
        );
    }

    #[test]
    fn the_fewest_changes_of_decision_win_a_tie() {
        // Nothing in common, so every path scores the same: the one that
        // never changes its decision is taken.
        assert_eq!(masks(&[b"aa\nbb\n", b"11\n22\n"], &[2, 2]), [3, 3]);
        // One buffer has lines to spare: they come out as one run at one
        // end, not in the middle of the pairs.
        assert_eq!(masks(&[b"aa\nbb\ncc\n", b"11\n22\n"], &[3, 2]), [1, 3, 3]);
        let got = masks(&[b"aa\nbb\ncc\ndd\n", b"11\n22\n"], &[4, 2]);
        let turns = got.windows(2).filter(|pair| pair[0] != pair[1]).count();
        assert_eq!((got.len(), turns), (4, 1), "{got:?}");
    }

    #[test]
    fn three_buffers_align_at_once() {
        let got = align(&[b"same\n", b"same\n", b"other\nsame\n"], &[1, 1, 2], false);
        assert_eq!(got.last().map(|d| d.bits()), Some(0b111));
        assert!(got[0].takes(2) && !got[0].takes(0) && !got[0].takes(1));
    }

    #[test]
    fn white_space_can_be_ignored() {
        // With white space counted, the indented line resembles the wrong
        // neighbour.
        let a: &[u8] = b"    x\n";
        let b: &[u8] = b"    y\nx\n";
        assert_eq!(masks(&[a, b], &[1, 2]), [3, 2]);
        let ignoring: Vec<u8> = align(&[a, b], &[1, 2], true)
            .iter()
            .map(|d| d.bits())
            .collect();
        assert_eq!(ignoring, [2, 3]);
    }

    #[test]
    fn an_empty_block_has_no_decisions() {
        assert!(align(&[b"", b""], &[0, 0], false).is_empty());
        assert_eq!(masks(&[b"", b"x\n"], &[0, 1]), [2]);
    }
}
