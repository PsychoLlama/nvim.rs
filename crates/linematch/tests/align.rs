//! End-to-end checks of the alignment.

/// Both buffers advance together, one line at a time.
const BOTH: u8 = 0b11;
/// Only the first buffer advances: its line has no counterpart.
const FIRST: u8 = 0b01;
/// Only the second buffer advances.
const SECOND: u8 = 0b10;

/// The alignment, as a bit set per line.
fn linematch_nbuffers(blocks: &[&[u8]], lines: &[usize], ignore_white: bool) -> Vec<u8> {
    let decisions = linematch::align(blocks, lines, ignore_white);
    decisions.iter().map(|decision| decision.bits()).collect()
}

#[test]
fn a_decision_is_made_of_the_buffers_it_takes() {
    use linematch::{Decision, MAX_BUFFERS};
    let both = Decision::of(&[0, 1]).unwrap();
    assert_eq!(both.bits(), BOTH);
    assert!(both.takes(0) && both.takes(1) && !both.takes(2));
    assert!(!both.takes(MAX_BUFFERS));
    assert_eq!(Decision::of(&[]), None);
    assert_eq!(Decision::of(&[MAX_BUFFERS]), None);
    assert_eq!(linematch::align(&[b"a\n", b"a\n"], &[1, 1], false), [both]);
}

#[test]
fn identical_blocks_pair_up_line_by_line() {
    let block = &b"alpha\nbeta\n"[..];
    assert_eq!(
        linematch_nbuffers(&[block, block], &[2, 2], false),
        vec![BOTH, BOTH]
    );
}

#[test]
fn an_inserted_line_is_left_unpaired() {
    let a = &b"alpha\ngamma\n"[..];
    let b = &b"alpha\nbeta\ngamma\n"[..];
    assert_eq!(
        linematch_nbuffers(&[a, b], &[2, 3], false),
        vec![BOTH, SECOND, BOTH]
    );
}

#[test]
fn equal_scores_break_toward_the_fewest_decision_changes() {
    // Nothing in common, so pairing the two lines scores no better than
    // showing them separately — but it takes one decision instead of two.
    let a = &b"aaaa\n"[..];
    let b = &b"bbbb\n"[..];
    assert_eq!(linematch_nbuffers(&[a, b], &[1, 1], false), vec![BOTH]);
}

#[test]
fn the_matching_line_is_paired_across_a_reorder() {
    let a = &b"xxx\nkeep\n"[..];
    let b = &b"keep\nyyy\n"[..];
    assert_eq!(
        linematch_nbuffers(&[a, b], &[2, 2], false),
        vec![FIRST, BOTH, SECOND]
    );
}

#[test]
fn an_empty_side_consumes_the_other_alone() {
    let a = &b"alpha\nbeta\n"[..];
    assert_eq!(
        linematch_nbuffers(&[a, &[]], &[2, 0], false),
        vec![FIRST, FIRST]
    );
    assert!(linematch_nbuffers(&[&[], &[]], &[0, 0], false).is_empty());
}

#[test]
fn ignoring_whitespace_pairs_reindented_lines() {
    let a = &b"if x:\n    return\nend\n"[..];
    let b = &b"if x:\n\t\t\treturn\nend\n"[..];
    assert_eq!(
        linematch_nbuffers(&[a, b], &[3, 3], true),
        vec![BOTH, BOTH, BOTH]
    );
}

#[test]
fn three_buffers_align_on_the_shared_line() {
    let a = &b"shared\n"[..];
    let b = &b"shared\n"[..];
    let c = &b"shared\n"[..];
    assert_eq!(
        linematch_nbuffers(&[a, b, c], &[1, 1, 1], false),
        vec![0b111]
    );
}
