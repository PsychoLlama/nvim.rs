//! What reading, building and searching dictionaries asks of the program
//! around them: whether the user interrupted, and somewhere to say things.
//!
//! Every text is one [`i18n::tr!`] builds: a byte that is not UTF-8 travels
//! in it as `logmsg` spells it, and [`logmsg::arg::to_bytes`] brings it back.

#![forbid(unsafe_code)]

use core::fmt::Debug;

/// How much work passes between two calls of [`Host::poll`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pace {
    /// A line of a file, or as much.
    Line,
    /// A step of a tight loop: a node of a tree.
    Node,
    /// The caller counts for itself: look now.
    Now,
}

/// Whoever is waiting for the answer.
pub trait Host: Debug {
    /// Has the user interrupted? What is running gives up soon after.
    fn interrupted(&self) -> bool;
    /// Give the user the chance to.
    fn poll(&self, pace: Pace);
    /// Say what is wrong with a file, or with the data in it.
    fn error(&self, text: &str);
}

/// A [`Host`] for making a spell file, which says a good deal more.
pub trait BuildHost: Host {
    /// Say what is odd about an input, or how many words a file came to;
    /// the build goes on.
    fn warn(&self, text: &str);
    /// Say what the build is doing.
    fn note(&self, text: &str);
    /// Say how far it has come, over the last such text.
    fn status(&self, text: &str);
    /// Is the user after every detail?
    fn verbose(&self) -> bool;
    /// What turns text in `encoding` into UTF-8, or `None` when it is UTF-8.
    fn decoder(&self, encoding: &[u8]) -> Result<Option<Box<dyn Decoder>>, UnknownEncoding>;
}

/// Turns text of one encoding into UTF-8.
pub trait Decoder: Debug {
    /// `text` in UTF-8, or `None` when it is not valid text.
    fn decode(&self, text: &[u8]) -> Option<Vec<u8>>;
}

/// An encoding there is no [`Decoder`] for: its name, as the host knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnknownEncoding(pub Vec<u8>);

/// [`BuildHost::warn`] with a translated, formatted text.
macro_rules! say_warning {
    ($host:expr, $($arg:tt)*) => {
        $host.warn(&::i18n::tr!($($arg)*))
    };
}
pub(crate) use say_warning;

/// Nobody: never interrupts, and what it is told goes nowhere. It reads only
/// UTF-8.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Unattended;

#[cfg(test)]
impl Host for Unattended {
    fn interrupted(&self) -> bool {
        false
    }
    fn poll(&self, _pace: Pace) {}
    fn error(&self, _text: &str) {}
}

#[cfg(test)]
impl BuildHost for Unattended {
    fn warn(&self, _text: &str) {}
    fn note(&self, _text: &str) {}
    fn status(&self, _text: &str) {}
    fn verbose(&self) -> bool {
        false
    }
    fn decoder(&self, encoding: &[u8]) -> Result<Option<Box<dyn Decoder>>, UnknownEncoding> {
        if encoding.eq_ignore_ascii_case(b"utf-8") {
            Ok(None)
        } else {
            Err(UnknownEncoding(encoding.to_owned()))
        }
    }
}
