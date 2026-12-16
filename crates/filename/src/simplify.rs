//! Taking what says nothing out of a name.

#![forbid(unsafe_code)]

use crate::{cluster_len, follows_separator, head_off, is_separator, next_component_start};

/// What [`simplified`] asks the file system, to know whether `dir/..` may go:
/// not when `dir` is a link to somewhere else.
pub trait Disk {
    /// Which file a name means, whatever the name.
    type File: PartialEq;

    /// Is there something called `name`? A link is, wherever it leads.
    fn exists(&self, name: &[u8]) -> bool;

    /// The file `name` leads to, if any.
    fn file(&self, name: &[u8]) -> Option<Self::File>;
}

/// `name` in its simplest form: no `"."` components, no repeated separators,
/// and no `".."` that `disk` agrees may come off. Never longer than `name`.
pub fn simplified(name: &[u8], disk: &impl Disk) -> Vec<u8> {
    let mut s = Simplify {
        name: name.to_vec(),
        start: 0,
        relative: true,
        components: 0,
        stripping_disabled: false,
        disk,
    };

    let mut p = 0;
    if s.is_separator(0) {
        s.relative = false;
        while s.is_separator(p) {
            p += 1;
        }
    }
    s.start = p;
    // Posix says that "//path" is unchanged but "///path" is "/path".
    if s.start > 2 {
        s.name.drain(1..p);
        p = 1;
        s.start = 1;
    }

    // `p` is at the character after a single separator, or at the start of the
    // path.
    while p < s.name.len() {
        if s.is_separator(p) {
            s.name.remove(p);
        } else if s.name[p] == b'.' && s.ends_component(p + 1) {
            if p == s.start && s.relative {
                // Keep a single "." or a leading "./".
                p = (p + 2).min(s.name.len());
            } else {
                // Strip "./" or ".///". At the end of the name strip the "/."
                // after the start, or the "." alone at the start of an
                // absolute name.
                let tail = s.past_separators(p + 1);
                if p + 1 == s.name.len() && p > s.start {
                    p -= 1;
                }
                s.name.drain(p..tail);
            }
        } else if s.name[p..].starts_with(b"..") && s.ends_component(p + 2) {
            p = s.strip_parent(p);
        } else {
            // A simple component: on past the separator after it.
            s.components += 1;
            p += next_component_start(&s.name[p..]);
        }
    }
    s.name
}

/// A name being simplified.
struct Simplify<'a, D> {
    name: Vec<u8>,
    /// Where the path proper starts, past any leading separators.
    start: usize,
    /// Has the name no leading separator?
    relative: bool,
    /// How many components have been passed that a `".."` could strip.
    components: usize,
    /// Has a component turned up that could not be stripped? Later ones are
    /// then left alone too, rather than replacing a name that is wrong with
    /// one that only looks right.
    stripping_disabled: bool,
    disk: &'a D,
}

impl<D: Disk> Simplify<'_, D> {
    fn is_separator(&self, at: usize) -> bool {
        self.name.get(at).is_some_and(|&b| is_separator(b))
    }

    fn ends_component(&self, at: usize) -> bool {
        at == self.name.len() || self.is_separator(at)
    }

    /// Where the run of separators starting at `at` ends.
    fn past_separators(&self, mut at: usize) -> usize {
        while self.is_separator(at) {
            // A separator with a composing character after it is one
            // character, and upstream steps over both.
            at += cluster_len(&self.name[at..]);
        }
        at
    }

    /// Handle the `".."` at `p`, answering where to carry on from.
    fn strip_parent(&mut self, p: usize) -> usize {
        // Past the ".." and any separators after it.
        let tail = self.past_separators(p + 2);
        if self.components > 0 {
            let Some(component) = self.strippable(p, tail) else {
                // Skip the ".." and start counting again: nothing before it
                // may be stripped either.
                self.components = 0;
                return tail;
            };
            self.components -= 1;
            let at_end = self.name[tail - 1] == b'.';
            if at_end && component == self.start && self.relative {
                // That would leave nothing: leave a single ".".
                self.name.truncate(component);
                self.name.push(b'.');
                return component + 1;
            }
            // A component left before it can lose its separator as well.
            let from = component - usize::from(at_end && component > self.start);
            self.name.drain(from..tail);
            from
        } else if p == self.start && !self.relative {
            // A leading "/.." names the root, which is already there.
            self.name.drain(p..tail);
            p
        } else if p == self.start + 2 && self.name[p - 2] == b'.' {
            // A leading "./" before a ".." says nothing.
            self.name.drain(p - 2..p);
            tail - 2
        } else {
            tail
        }
    }

    /// Where the component before the `".."` at `p` starts, if that may strip
    /// it. `tail` is past the `".."` and its separators.
    fn strippable(&mut self, p: usize, tail: usize) -> Option<usize> {
        if self.stripping_disabled {
            return None;
        }
        // Back to the start of the component.
        let mut component = p - 1;
        while component > self.start && !follows_separator(&self.name, component) {
            component -= head_off(&self.name, component - 1) + 1;
        }
        // One that does not exist is stripped without further thought.
        if !self.disk.exists(&self.name[..p - 1]) {
            return Some(component);
        }
        // It exists, and stripping it may change what the name means. Asking
        // for the unstripped name fails when the component is a regular file,
        // say: the name is wrong, and later components are left alone too.
        let Some(unstripped) = self.disk.file(&self.name[..tail]) else {
            self.stripping_disabled = true;
            return None;
        };
        // A link to a directory passes that test too, so the directory's
        // parent must be the same file as the stripped name.
        let stripped = if component == self.start && self.relative {
            self.disk.file(b".")
        } else {
            self.disk.file(&self.name[..component])
        };
        (stripped == Some(unstripped)).then_some(component)
    }
}
