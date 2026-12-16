//! Every word of a language, one by one: for a listing in the form word
//! lists are written in, and for completing a word from its start.

#![forbid(unsafe_code)]

use unicode::strnicmp_in;

use crate::host::{Host, Pace};
use crate::lookup::valid_word_prefix;
use crate::text::{c_cluster_len, char_at, until_nul};
use crate::wordtree::WordTree;
use crate::{Chars, Dictionaries, LangEntry, MAXWLEN, SpellContext, SpellLang, WordFlags};

/// Which words [`Dictionaries::dump`] hands out, and in what form.
#[derive(Clone, Copy, Debug)]
pub enum Query<'a> {
    /// All of them, each as the line of a word list that makes it: the word,
    /// then what is special about it after a `/`.
    List {
        /// The languages have the same regions, which the list names first:
        /// list the words of every region, each with its regions.
        regions: bool,
        /// Instead of what is special about a word, how often it was seen,
        /// for those a `COMMON` list names.
        counts: bool,
    },
    /// Those that start with a text, each as that text has it: capitalised
    /// when it is.
    Starting(&'a [u8], MatchCase),
}

/// Whether case counts in [`Query::Starting`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchCase {
    /// `'ignorecase'`.
    Ignore,
    /// The text's case is the words'.
    Respect,
}

/// A tree whose indices point into the middle of a node: the spell file is
/// damaged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Damaged;

impl Dictionaries {
    /// Hand `emit` the words of `lang` that `query` asks for, in the order of
    /// its trees, until `host` is interrupted.
    ///
    /// # Errors
    ///
    /// [`Damaged`] when a tree makes no sense. The words before it were
    /// handed out.
    pub fn dump(
        &self,
        context: &SpellContext,
        lang: &LangEntry,
        query: Query<'_>,
        host: &dyn Host,
        emit: &mut dyn FnMut(&[u8]),
    ) -> Result<(), Damaged> {
        let Some(slang) = self.get(lang.slang) else {
            return Ok(());
        };
        if slang.fold_tree.is_empty() {
            return Ok(()); // reloading this language failed
        }
        let chars = self.chars(&context.words);
        let mut dump = Dump {
            slang,
            chars,
            region: lang.region,
            query: Query::normalized(query),
            capital: WordFlags::NONE,
            keep_case: false,
            host,
            emit,
        };
        if let Query::Starting(text, MatchCase::Respect) = dump.query {
            let caps = chars.captype(text, text.len());
            if caps == WordFlags::ONECAP
                || (caps == WordFlags::ALLCAP && text.len() > c_cluster_len(text))
            {
                dump.capital = caps;
            }
        }
        dump.tree(&slang.fold_tree)?;
        dump.keep_case = true;
        dump.tree(&slang.keep_tree)
    }

    /// The two-letter region names, one after another, when every language of
    /// `context` that has any has the same.
    pub fn common_regions(&self, context: &SpellContext) -> Option<Vec<u8>> {
        let mut all = context
            .langs
            .iter()
            .filter_map(|lp| self.get(lp.slang))
            .map(|slang| until_nul(&slang.regions))
            .filter(|regions| !regions.is_empty());
        let first = all.next()?;
        all.all(|regions| regions == first).then(|| first.to_vec())
    }
}

impl<'a> Query<'a> {
    /// With the text of a C string cut where that ends.
    fn normalized(self) -> Self {
        match self {
            Self::Starting(text, case) => Self::Starting(until_nul(text), case),
            list @ Self::List { .. } => list,
        }
    }
}

/// One walk over a language's trees.
struct Dump<'a> {
    slang: &'a SpellLang,
    chars: Chars<'a>,
    /// The regions whose words are wanted.
    region: i32,
    query: Query<'a>,
    /// The case every word takes on, after the text it has to start with.
    capital: WordFlags,
    /// This is the keep-case tree.
    keep_case: bool,
    host: &'a dyn Host,
    emit: &'a mut dyn FnMut(&[u8]),
}

/// Where a walk is in a tree: per depth, the node and which of its children
/// is next.
struct Path {
    node: [usize; MAXWLEN],
    next: [usize; MAXWLEN],
    depth: usize,
}

impl Path {
    fn at_root() -> Self {
        let mut path = Self {
            node: [0; MAXWLEN],
            next: [0; MAXWLEN],
            depth: 0,
        };
        path.next[0] = 1;
        path
    }

    fn down(&mut self, node: usize) {
        self.depth += 1;
        self.node[self.depth] = node;
        self.next[self.depth] = 1;
    }

    /// Back up a level; `false` from the root.
    fn up(&mut self) -> bool {
        match self.depth.checked_sub(1) {
            Some(depth) => {
                self.depth = depth;
                true
            }
            None => false,
        }
    }
}

/// Where the child at `n` of `tree` continues. Not at a node when a shared
/// sub-tree points into the middle of one: a child byte read as a count can
/// make a walk multiply by up to 255 a level, for as deep as a word goes, so
/// it would never finish.
fn child(tree: &WordTree, n: usize) -> Result<usize, Damaged> {
    let node = tree.view().child_node(n);
    if tree.is_node_start(node) {
        Ok(node)
    } else {
        Err(Damaged)
    }
}

impl Dump<'_> {
    fn tree(&mut self, owner: &WordTree) -> Result<(), Damaged> {
        let tree = owner.view();
        if tree.is_empty() {
            return Ok(());
        }
        // Without prefixes, the text can prune the walk; with them, a
        // prefix could still make a branch that does not match do so.
        let prune = match self.query {
            Query::Starting(text, _) if self.slang.prefix_tree.is_empty() => text,
            _ => &[],
        };
        let all_regions = matches!(self.query, Query::List { regions: true, .. });

        let mut word = [0u8; MAXWLEN];
        let mut path = Path::at_root();
        while !self.host.interrupted() {
            let d = path.depth;
            if path.next[d] > tree.node_len(path.node[d]) {
                // Every child of this node is done.
                let more = path.up();
                self.host.poll(Pace::Node);
                if !more {
                    break;
                }
                continue;
            }

            let n = path.node[d] + path.next[d];
            path.next[d] += 1;
            let c = tree.byte(n);
            if c == 0 || d >= MAXWLEN - 1 {
                // A word ends here, or the depth limit was hit.
                // Keep-case words are skipped in the fold-case tree
                // — they show up in the keep-case one — and words
                // for other regions are skipped entirely.
                let mut flags = WordFlags::from_bits(tree.idx(n));
                let bits = flags.bits().cast_unsigned();
                if (!self.keep_case && flags.has(WordFlags::KEEPCAP))
                    || flags.has(WordFlags::NEEDCOMP)
                    || !(all_regions
                        || !flags.has(WordFlags::REGION)
                        || (bits >> 16) & self.region.cast_unsigned() != 0)
                {
                    continue;
                }
                let word = until_nul(&word[..d]);
                if !all_regions {
                    flags -= WordFlags::REGION;
                }

                // The bare word when it has no prefix, or when this is the
                // first of its prefixes.
                let prefix_id = bits >> 24;
                if prefix_id == 0 || path.next[d] == 2 {
                    self.word(word, flags);
                }
                if prefix_id != 0 {
                    self.prefixed(word, flags)?;
                }
            } else {
                // An ordinary byte: descend.
                let node = child(owner, n)?;
                word[d] = c;

                // Prune a branch that cannot match the text.
                // Case is always ignored here; `word` checks it
                // properly later. That is not exact when folding
                // changes a multi-byte character's length.
                let len = d + 1;
                if len <= prune.len() && strnicmp_in(&word[..len], &prune[..len]) != 0 {
                    continue;
                }
                path.down(node);
            }
        }
        Ok(())
    }

    /// One word: apply the case its flags call for, then hand it out if it
    /// is asked for.
    fn word(&mut self, word: &[u8], flags: WordFlags) {
        let flags = flags | self.capital;
        let mut cased = [0u8; MAXWLEN];
        let mut as_written = false;
        let word: &[u8] = if !self.keep_case && flags.has(WordFlags::CAPMASK) {
            self.chars.table.make_case_word(word, &mut cased, flags);
            until_nul(&cased)
        } else {
            as_written = self.keep_case
                && (!self.chars.captype(word, word.len()).has(WordFlags::KEEPCAP)
                    || flags.has(WordFlags::FIXCAP));
            word
        };

        match self.query {
            Query::Starting(text, case) => {
                let starts = match case {
                    MatchCase::Ignore => {
                        strnicmp_in(&word[..text.len().min(word.len())], text) == 0
                    }
                    MatchCase::Respect => word.starts_with(text),
                };
                if starts {
                    (self.emit)(word);
                }
            }
            Query::List { counts, .. } => {
                let mut line = word.to_vec();
                match self.slang.word_counts.get(word).filter(|_| counts) {
                    Some(count) => {
                        line.push(b'\t');
                        line.extend_from_slice(count.to_string().as_bytes());
                    }
                    None => push_marks(&mut line, flags, as_written),
                }
                (self.emit)(&line);
            }
        }
    }

    /// Cross `word` with every prefix that accepts it.
    ///
    /// A prefix with a condition is also tried against the word with its
    /// first letter upper-cased, which is how "Un-" style prefixes reach
    /// words that are stored lower-case.
    fn prefixed(&mut self, word: &[u8], flags: WordFlags) -> Result<(), Damaged> {
        let slang = self.slang;
        let tree = slang.prefix_tree.view();
        if tree.is_empty() {
            return Ok(());
        }

        // A word starting lower-case gets an upper-case twin to try.
        let table = self.chars.table;
        let mut upper = [0u8; MAXWLEN];
        let first = char_at(word);
        let has_upper = table.to_upper(first) != first;
        if has_upper {
            table.onecap_copy(word, &mut upper, true);
        }

        // Build each prefix byte by byte; at the end of one, check whether
        // it accepts `flags`.
        let mut prefixed = [0u8; MAXWLEN];
        let mut path = Path::at_root();
        while !self.host.interrupted() {
            let d = path.depth;
            let len = tree.node_len(path.node[d]);
            if path.next[d] > len {
                let more = path.up();
                self.host.poll(Pace::Node);
                if !more {
                    break;
                }
                continue;
            }

            let n = path.node[d] + path.next[d];
            path.next[d] += 1;
            if tree.ends_word(n) {
                // End of a prefix; count how many ids share it. `n` is the
                // first of them, and the node's remaining children bound the
                // scan.
                let ids = tree.word_ends(n, len + path.node[d] + 1 - n);
                path.next[d] += ids - 1;

                // The bare word, and then the upper-cased one -- but that
                // only with prefixes that carry a condition.
                for (candidate, conditional) in [(word, false), (until_nul(&upper), true)] {
                    if conditional && !has_upper {
                        continue;
                    }
                    let found = valid_word_prefix(ids, n, flags, candidate, slang, conditional);
                    if found != 0 {
                        let rare = WordFlags::from_bits(found).has(WordFlags::RAREPFX);
                        let flags = if rare { flags | WordFlags::RARE } else { flags };
                        let end = (d + candidate.len()).min(MAXWLEN - 1);
                        prefixed[d..end].copy_from_slice(&candidate[..end - d]);
                        self.word(&prefixed[..end], flags);
                    }
                }
            } else if d < MAXWLEN - 1 {
                // An ordinary byte: descend, no deeper than a word can be
                // long (vim 9.2.0662).
                let node = child(&slang.prefix_tree, n)?;
                prefixed[d] = tree.byte(n);
                path.down(node);
            }
        }
        Ok(())
    }
}

/// What a word list says of a word, after a `/`: `=` to keep the case as
/// written, `!` for banned, `?` for rare, and the numbers of its regions.
fn push_marks(line: &mut Vec<u8>, flags: WordFlags, as_written: bool) {
    if !as_written && !flags.has(WordFlags::BANNED | WordFlags::RARE | WordFlags::REGION) {
        return;
    }
    line.push(b'/');
    if as_written {
        line.push(b'=');
    }
    if flags.has(WordFlags::BANNED) {
        line.push(b'!');
    } else if flags.has(WordFlags::RARE) {
        line.push(b'?');
    }
    if flags.has(WordFlags::REGION) {
        let regions = (0..7).zip(b'1'..).map(|(i, digit)| (0x10000 << i, digit));
        line.extend(
            regions
                .filter(|&(bit, _)| flags.has(WordFlags::from_bits(bit)))
                .map(|(_, digit)| digit),
        );
    }
}
