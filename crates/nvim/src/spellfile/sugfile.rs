//! Building the `.sug` file that sits beside a `.spl`.
//!
//! Sound-a-like suggestions need to go from "what the bad word sounds
//! like" back to "which words sound like that". The `.spl` cannot answer
//! that, so `:mkspell` reads its own output back and builds a second file:
//! a trie over the *sound-folded* form of every word, where each word end
//! carries the list of word numbers that fold to it.
//!
//! The steps, in order:
//!
//! 1. [`sug_filltree`] walks the finished `.spl`'s case-folded tree,
//!    sound-folds each word, and adds the result to a fresh tree. Words are
//!    numbered as they are met, and the number is smuggled through
//!    `tree_add_word`'s flags and region arguments — which is why
//!    `si_sugtree` exists, to stop the tree from merging two entries that
//!    differ only in their number.
//! 2. `wordtree_compress` shares the tails, as for any tree.
//! 3. [`sug_maketable`] and [`sug_filltable`] collect, for each word end,
//!    the numbers that reached it, and store them as one line in a scratch
//!    buffer.
//! 4. [`sug_write`] writes the trie and then those lines.
//!
//! # Word numbers on disk
//!
//! A word end's numbers are stored as *differences*, so they stay small,
//! and each difference goes out in one to four bytes by
//! [`offset2bytes`] — a length-prefix scheme in the style of UTF-8, where
//! no byte is ever zero so that NUL can end the list. Real dictionaries
//! reach the three-byte form; the four-byte form needs more than about
//! four million words.

#![forbid(unsafe_code)]

use core::ffi::{c_int, c_uint};
use std::fs::File;
use std::path::Path;

use super::low_byte;
use crate::narrow::len_as_int;
use crate::spell::host::{Pace, say_warning};
use crate::spell::{CharTable, SpellIdx, SpellLang, WordNumbers, spell_soundfold};

use super::wordtree::{NodeId, tree_add_word, wordtree_alloc, wordtree_compress};
use super::write::{SplWriter, clear_node, put_node};
use super::{BuildError, MAXWLEN, SpellBuilder, VIMSUGMAGIC, VIMSUGVERSION, msg_path};

impl SpellBuilder<'_> {
    /// Write the `.sug` file beside `spl`, the `.spl` just written. `slang`
    /// is that file read back, and `table` the character table after that;
    /// its word counts are worked out on the way.
    pub(crate) fn write_sug(
        &mut self,
        slang: &mut SpellLang,
        table: CharTable,
        spl: &Path,
    ) -> Result<(), BuildError> {
        self.table = table;
        // Start a fresh tree. Upstream kept the released ones' dangling
        // roots, and a compression run the `.sug` walk set off then
        // compressed the freed keep-case tree; here only the new tree is
        // left to compress.
        self.clear_trees();
        self.si_keeproot = None;
        self.si_prefroot = None;
        self.si_compress_cnt = 0;
        self.si_foldwcount = 0;

        self.host.note("Performing soundfolding...");
        if slang.sl_fold_tree.is_empty() {
            return Ok(());
        }
        sug_filltree(self, slang);
        sug_maketable(self);
        // Counted as the file counts them, with the empty list at the end.
        let done = self.word_numbers().len() + 1;
        say_warning!(self.host, "Number of words after soundfolding: {}", done);
        self.host.note(super::wordtree::COMPRESSING);
        let foldroot = self.si_foldroot;
        wordtree_compress(self, foldroot, "case-folded");

        let written = sug_write(self, &spl.with_extension("sug"));
        self.clear_trees();
        self.si_word_numbers = None;
        written
    }
}

/// Walk the loaded `.spl`'s case-folded tree and add every word's
/// sound-folded form to a new tree, numbering words as they are met.
///
/// The walk doubles as a rewrite of the loaded tree: `sl_fidxs` for a word
/// end is overwritten with the number of words in that sub-tree, which is
/// what the suggestion search will later use to turn a position in the tree
/// into a word number.
fn sug_filltree(spin: &mut SpellBuilder<'_>, slang: &mut SpellLang) {
    // The walk is bounded by the byte counts the tree itself carries, and
    // depth by MAXWLEN, which is the longest word the tree can hold.
    let mut arridx = [0usize; MAXWLEN];
    let mut curi = [0usize; MAXWLEN];
    let mut tword = [0u8; MAXWLEN];
    let mut tsalword = [0u8; MAXWLEN];
    let mut wordcount: [SpellIdx; MAXWLEN] = [0; MAXWLEN];
    let mut words_done: c_uint = 0;

    let foldroot = wordtree_alloc(spin);
    spin.si_foldroot = Some(foldroot);
    spin.si_sugtree = 1;

    curi[0] = 1;
    let mut depth: usize = 0;
    loop {
        if spin.host.interrupted() {
            break;
        }
        if curi[depth] > slang.sl_fold_tree.node_len(arridx[depth]) {
            // Done with this node: publish the sub-tree's word count
            // where its index used to be, and fold it into the parent.
            let at = arridx[depth];
            let total = wordcount[depth];
            slang.sl_fold_tree.idxs_mut()[at] = total;
            let at_root = depth == 0;
            if !at_root {
                wordcount[depth - 1] += total;
                depth -= 1;
            }
            spin.host.poll(Pace::Node);
            if at_root {
                break;
            }
            continue;
        }

        let mut n = arridx[depth] + curi[depth];
        curi[depth] += 1;
        if !slang.sl_fold_tree.ends_word(n) {
            // Descend one byte.
            tword[depth] = slang.sl_fold_tree.byte(n);
            depth += 1;
            arridx[depth] = slang.sl_fold_tree.child_node(n);
            curi[depth] = 1;
            wordcount[depth] = 0;
            continue;
        }

        // A word end. Its number goes in through the flags and region
        // arguments, split across the two.
        tword[depth] = 0;
        spell_soundfold(slang, spin.chars(), &tword, true, &mut tsalword);
        let (hi, lo) = (
            (words_done >> 16).cast_signed(),
            (words_done & 0xffff).cast_signed(),
        );
        tree_add_word(spin, crate::cstr::until_nul(&tsalword), foldroot, hi, lo, 0);
        words_done = words_done.wrapping_add(1);
        wordcount[depth] += 1;

        // Compressing here would renumber what has already been
        // written, so hold it off for the whole walk.
        spin.si_arena.block_count = 0;

        // One word may end several times over, once per flag set; they
        // are the same word for this purpose.
        while n + 1 < slang.sl_fold_tree.len() && slang.sl_fold_tree.ends_word(n + 1) {
            n += 1;
            curi[depth] += 1;
        }
    }

    say_warning!(spin.host, "Total number of words: {}", words_done);
}

/// Collect each word end's word numbers into a list.
fn sug_maketable(spin: &mut SpellBuilder<'_>) {
    spin.si_word_numbers = Some(WordNumbers::default());

    let mut line: Vec<u8> = Vec::with_capacity(100);
    let root = spin.si_foldroot.and_then(|root| spin.node(root).wn_sibling);
    sug_filltable(spin, root, &mut line);
}

/// Walk the sound-fold tree, and for each run of word ends write one line
/// holding their numbers as byte-encoded differences.
///
/// The run of word ends is collapsed to a single node as it goes: the tree
/// that gets written only needs one, since the numbers now live in the
/// lists rather than in the nodes. `line` is scratch the caller lends for
/// each list built.
fn sug_filltable(spin: &mut SpellBuilder<'_>, node: Option<NodeId>, line: &mut Vec<u8>) {
    let mut next = node;
    while let Some(p) = next {
        if spin.node(p).wn_byte != 0 {
            let child = spin.node(p).wn_child;
            sug_filltable(spin, child, line);
            next = spin.node(p).wn_sibling;
            continue;
        }

        line.clear();
        let mut prev_nr = 0;
        let mut run = Some(p);
        while let Some(np) = run
            && spin.node(np).wn_byte == 0
        {
            let n = spin.node(np);
            let nr = (c_int::from(n.wn_flags) << 16) + (c_int::from(n.wn_region) & 0xffff);
            let mut bytes = [0u8; 4];
            let len = offset2bytes(nr - prev_nr, &mut bytes);
            prev_nr = nr;
            line.extend_from_slice(&bytes[..len]);
            run = n.wn_sibling;
        }

        spin.word_numbers().push(line);

        // Drop the rest of the run and blank what is left, so the node
        // carries no word number into the file.
        while let Some(sib) = spin.node(p).wn_sibling
            && spin.node(sib).wn_byte == 0
        {
            spin.node_mut(p).wn_sibling = spin.node(sib).wn_sibling;
        }
        let n = spin.node_mut(p);
        n.wn_flags = 0;
        n.wn_region = 0;

        next = n.wn_sibling;
    }
}

/// Encode one word-number difference into one to four bytes.
///
/// The scheme mirrors UTF-8: the first byte's high bits say how many
/// follow. Every byte is biased by one so none of them can be zero, which
/// lets NUL terminate a list. Returns how many bytes were used.
fn offset2bytes(nr: c_int, buf: &mut [u8; 4]) -> usize {
    let b1 = nr % 255 + 1;
    let mut rem = nr / 255;
    let b2 = rem % 255 + 1;
    rem /= 255;
    let b3 = rem % 255 + 1;
    let b4 = rem / 255 + 1;

    if b4 > 1 || b3 > 0x1f {
        *buf = [
            low_byte(0xe0 + b4),
            low_byte(b3),
            low_byte(b2),
            low_byte(b1),
        ];
        return 4;
    }
    if b3 > 1 || b2 > 0x3f {
        buf[..3].copy_from_slice(&[low_byte(0xc0 + b3), low_byte(b2), low_byte(b1)]);
        return 3;
    }
    if b2 > 1 || b1 > 0x7f {
        buf[..2].copy_from_slice(&[low_byte(0x80 + b2), low_byte(b1)]);
        return 2;
    }
    buf[0] = low_byte(b1);
    1
}

/// Write the `.sug` file: the sound-fold trie, then one line of word
/// numbers per word end.
fn sug_write(spin: &mut SpellBuilder<'_>, fname: &Path) -> Result<(), BuildError> {
    let Ok(file) = File::create(fname) else {
        return Err(BuildError::CannotOpen(fname.to_owned()));
    };
    let name = msg_path(fname);
    spin.host
        .note(&format!("Writing suggestion file {name}..."));

    let mut w = SplWriter::new(file);
    w.bytes(VIMSUGMAGIC.to_bytes());
    if !w.landed() {
        return Err(BuildError::Write);
    }
    w.byte(VIMSUGVERSION);
    // The same timestamp the `.spl` carries, so a stale pair is
    // detectable.
    w.bytes(&spin.si_sugtime.to_be_bytes());

    spin.si_memtot = 0;
    // The fold tree is built and compressed by now.
    let tree = spin.si_foldroot.and_then(|root| spin.node(root).wn_sibling);
    clear_node(spin, tree);
    let nodecount = (put_node(None, spin, tree, 0, 0, false)).cast_unsigned() as usize;
    w.u32(nodecount);
    debug_assert!(nodecount + nodecount * size_of::<c_int>() < c_int::MAX as usize);
    spin.si_memtot += len_as_int(nodecount + nodecount * size_of::<c_int>());
    put_node(Some(&mut w), spin, tree, 0, 0, false);

    // One line per word end, and the empty one after them.
    let count = spin.word_numbers().len() + 1;
    w.u32(count);

    for nr in 0..count {
        let list = spin.word_numbers().list(nr);
        w.bytes(list);
        // The terminator goes out with the list.
        w.byte(0);
        let len = list.len() + 1;
        if !w.landed() {
            return Err(BuildError::Write);
        }
        spin.si_memtot += len_as_int(len);
    }

    w.byte(0);
    if !w.finish() {
        return Err(BuildError::Write);
    }
    let used = spin.si_memtot;
    spin.host
        .note(&format!("Estimated runtime memory use: {used} bytes"));
    Ok(())
}
