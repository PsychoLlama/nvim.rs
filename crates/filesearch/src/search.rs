//! The search in one place: down through the wildcards, depth first, and then
//! again from one directory higher if the place asks for that.

#![forbid(unsafe_code)]

use std::cmp::Ordering;

use filename::{follows_separator, is_separator, is_url, relative_start, simplified};

use crate::place::{Start, prepare};
use crate::visited::{AllVisits, Identity, Visits, same_name};
use crate::{
    Host, MAX_DEPTH, MAX_LEN, Place, Refused, Settings, end_with_separator, is_full, push_suffix,
};

/// A directory to look in.
#[derive(Debug)]
struct Frame {
    /// The directory.
    dir: Vec<u8>,
    /// What is left of the wildcards below it.
    wildcards: Vec<u8>,
    /// How many more directories the search may go down, whatever the
    /// wildcards say.
    depth: u32,
    /// Has the `**` in front of the wildcards been tried as no directory at
    /// all?
    stars_as_nothing: bool,
    /// Set once a match was answered from here: the directories that the last
    /// wildcard matched, and how many of them are done.
    resume: Option<(Vec<Vec<u8>>, usize)>,
}

/// Why going down ended without a match.
enum Ended {
    /// There is nothing left.
    Exhausted,
    /// The user interrupted it, or a name became too long.
    GivenUp,
}

/// A name became too long.
struct TooLong;

/// The search in a place, and all visits of the walk it belongs to.
#[derive(Debug)]
pub(crate) struct Search<File> {
    /// The name to look for.
    name: Vec<u8>,
    start: Start,
    /// What is left to do, the next one last.
    stack: Vec<Frame>,
    /// The visits made for `name`, once there is one.
    visits: Option<Visits<File>>,
    /// The visits made for other names.
    others: AllVisits<File>,
}

impl<File> Default for Search<File> {
    fn default() -> Self {
        Search {
            name: Vec::new(),
            start: Start::default(),
            stack: Vec::new(),
            visits: None,
            others: AllVisits::default(),
        }
    }
}

impl<File: PartialEq> Search<File> {
    /// Go on to `place`, remembering the visits. On an error the search is not
    /// to be used any more.
    pub(crate) fn start(
        &mut self,
        place: &Place,
        relative_to: Option<&[u8]>,
        host: &impl Host<File = File>,
    ) -> Result<(), Option<Refused>> {
        if let Some(visits) = self.visits.take() {
            self.others.keep(visits);
        }
        self.visits = Some(self.others.take(&place.name, host.ignore_case()));
        self.name.clone_from(&place.name);
        self.start = prepare(place, relative_to, host)?;
        self.stack.clear();
        self.push(
            self.start.first.clone(),
            self.start.wildcards.clone(),
            MAX_DEPTH,
        );
        Ok(())
    }

    fn push(&mut self, dir: Vec<u8>, wildcards: Vec<u8>, depth: u32) {
        self.stack.push(Frame {
            dir,
            wildcards,
            depth,
            stars_as_nothing: false,
            resume: None,
        });
    }

    fn visits(&mut self) -> &mut Visits<File> {
        self.visits.as_mut().expect("a search was started")
    }

    /// The next match in this place.
    pub(crate) fn next(
        &mut self,
        settings: &Settings<'_>,
        host: &impl Host<File = File>,
    ) -> Option<Vec<u8>> {
        loop {
            match self.go_down(settings, host) {
                Ok(found) => return Some(found),
                Err(Ended::GivenUp) => return None,
                Err(Ended::Exhausted) => self.go_up(host)?,
            }
        }
    }

    /// Work on the stack until there is a match.
    fn go_down(
        &mut self,
        settings: &Settings<'_>,
        host: &impl Host<File = File>,
    ) -> Result<Vec<u8>, Ended> {
        loop {
            if host.interrupted() {
                return Err(Ended::GivenUp);
            }
            let Some(mut frame) = self.stack.pop() else {
                return Err(Ended::Exhausted);
            };
            let (dirs, done, rest) = match frame.resume.take() {
                Some((dirs, done)) => (dirs, done, frame.wildcards.len()),
                None => {
                    // Nothing is searched twice: there may be several links to
                    // a directory, and one to a directory above it.
                    let what = Identity::of(&frame.dir, || host.file(&frame.dir));
                    let ignore_case = host.ignore_case();
                    if !what.is_some_and(|what| {
                        self.visits().dirs.add(what, &frame.wildcards, ignore_case)
                    }) || frame.depth == 0
                    {
                        continue;
                    }
                    let (dirs, rest) = self
                        .expand(&mut frame, host)
                        .map_err(|TooLong| Ended::GivenUp)?;
                    (dirs, 0, rest)
                }
            };

            if rest < frame.wildcards.len() {
                for dir in dirs.iter().filter(|dir| is_directory(dir, host)) {
                    self.push(
                        dir.clone(),
                        frame.wildcards[rest..].to_vec(),
                        frame.depth - 1,
                    );
                }
            } else if let Some((at, found)) = self
                .find_in(&dirs, done, settings, host)
                .map_err(|TooLong| Ended::GivenUp)?
            {
                // The other directories are for the next call.
                frame.resume = Some((dirs, at + 1));
                self.stack.push(frame);
                return Ok(found);
            }

            // `**` goes on to the leaves of the tree.
            if frame.wildcards.starts_with(b"**") {
                for dir in dirs {
                    if !same_name(host.ignore_case(), &dir, &frame.dir) && is_directory(&dir, host)
                    {
                        self.stack.push(Frame {
                            dir,
                            wildcards: frame.wildcards.clone(),
                            depth: frame.depth - 1,
                            stars_as_nothing: true,
                            resume: None,
                        });
                    }
                }
            }
        }
    }

    /// The directories that the first component of the frame's wildcards
    /// matches, and where the wildcards after it start. The `**` it may start
    /// with loses a level, and goes when that was the last.
    fn expand(
        &self,
        frame: &mut Frame,
        host: &impl Host,
    ) -> Result<(Vec<Vec<u8>>, usize), TooLong> {
        let mut pattern = Vec::new();
        if !is_full(&frame.dir) {
            pattern.extend_from_slice(&self.start.dir);
            end_with_separator(&mut pattern);
        }
        pattern.extend_from_slice(&frame.dir);
        end_with_separator(&mut pattern);

        let mut also_nothing = false;
        let mut rest = 0;
        if frame.wildcards.starts_with(b"**") {
            // Upstream keeps the depth in a signed byte: from 128 on it is
            // negative, and `**` then goes down nowhere and is never used up.
            let depth = &mut frame.wildcards[2];
            if (1..128).contains(depth) {
                *depth -= 1;
                pattern.push(b'*');
            }
            if *depth == 0 {
                frame.wildcards.drain(..3);
            } else {
                rest = 3;
            }
            also_nothing = !core::mem::replace(&mut frame.stars_as_nothing, true);
        }
        let left = &frame.wildcards[rest..];
        let component = left.iter().position(|&b| is_separator(b));
        pattern.extend_from_slice(&left[..component.unwrap_or(left.len())]);
        rest = component.map_or(frame.wildcards.len(), |len| rest + len + 1);
        if pattern.len() >= MAX_LEN {
            return Err(TooLong);
        }

        let dirs = if is_url(&pattern) {
            vec![pattern]
        } else if also_nothing {
            host.expand(&[&pattern, &frame.dir])
        } else {
            host.expand(&[&pattern])
        };
        Ok((dirs, rest))
    }

    /// Look for the name in `dirs`, from the one at `from` on. Answers which
    /// one has it and what it is called there.
    fn find_in(
        &mut self,
        dirs: &[Vec<u8>],
        from: usize,
        settings: &Settings<'_>,
        host: &impl Host<File = File>,
    ) -> Result<Option<(usize, Vec<u8>)>, TooLong> {
        for (at, dir) in dirs.iter().enumerate().skip(from) {
            if !is_url(dir) && !is_directory(dir, host) {
                continue;
            }
            let mut name = dir.clone();
            end_with_separator(&mut name);
            name.extend_from_slice(&self.name);
            if name.len() >= MAX_LEN {
                return Err(TooLong);
            }
            let stem = name.len();
            let suffixes = settings.suffixes.iter().map(Vec::as_slice);
            for suffix in std::iter::once(&b""[..]).chain(suffixes) {
                name.truncate(stem);
                push_suffix(&mut name, suffix);
                let what = Identity::of(&name, || {
                    host.status(&name)
                        .filter(|status| settings.kind.accepts(status))
                        .map(|status| status.file)
                });
                let ignore_case = host.ignore_case();
                if what.is_some_and(|what| self.visits().files.add(what, b"", ignore_case)) {
                    return Ok(Some((at, as_answered(&name, host))));
                }
            }
        }
        Ok(None)
    }

    /// Start again one directory higher. `None` when the last one was a
    /// directory to stop at, or the top.
    fn go_up(&mut self, host: &impl Host) -> Option<()> {
        let stop_at = self.start.stop_at.as_deref()?;
        let dir = &mut self.start.dir;
        if stops_at(dir, stop_at, host.ignore_case()) {
            return None;
        }
        while follows_separator(dir, dir.len()) {
            dir.pop();
        }
        while !dir.is_empty() && !follows_separator(dir, dir.len()) {
            dir.pop();
        }
        if dir.is_empty() {
            return None;
        }
        let mut first = dir.clone();
        first.extend_from_slice(&self.start.fixed);
        if first.len() >= MAX_LEN {
            return None;
        }
        self.push(first, self.start.wildcards.clone(), MAX_DEPTH);
        Some(())
    }
}

fn is_directory(name: &[u8], host: &impl Host) -> bool {
    host.status(name).is_some_and(|status| status.is_directory)
}

/// `name` as the user gets to see it: simple, and from the current directory
/// if it is below that.
fn as_answered(name: &[u8], host: &impl Host) -> Vec<u8> {
    let mut name = if is_url(name) {
        name.to_vec()
    } else {
        simplified(name, host)
    };
    let below = host
        .current_dir()
        .and_then(|dir| relative_start(host.ignore_case(), &name, &dir));
    if let Some(at) = below {
        name.drain(..at);
    }
    name
}

/// Does an upward search that reached `dir` end there? It does at a directory
/// to stop at, and at one above it: the search started outside of it then.
fn stops_at(dir: &[u8], stop_at: &[Vec<u8>], ignore_case: bool) -> bool {
    let mut len = dir.len();
    while len > 1 && is_separator(dir[len - 1]) {
        len -= 1;
    }
    len == 0
        || stop_at.iter().any(|stop| {
            filename::compare(ignore_case, stop, dir, Some(len)) == Ordering::Equal
                && stop.get(len).is_none_or(|&b| is_separator(b))
        })
}
