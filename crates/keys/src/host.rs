//! What the notation asks of whoever owns the session: [`Host`], and
//! [`PlainHost`] for when nobody does.

#![forbid(unsafe_code)]

use unicode::Codepoint;

/// What only an editor knows about a key's spelling: which characters it
/// shows as themselves, which script is running, and what the user chose as
/// leader keys.
///
/// Writing a key's name ([`Key::notation_with`](crate::Key::notation_with))
/// asks the first two questions; [`replace_termcodes`](crate::replace_termcodes)
/// asks the other three, each at the moment it meets the name in the text.
/// Reading one key ([`parse_key`](crate::parse_key)) asks nothing.
///
/// [`PlainHost`] is a host with nothing behind it.
pub trait Host {
    /// Whether `c` is shown as itself (Vim's 'isprint'). Only asked of
    /// one-byte characters, those below 0x80.
    fn is_printable(&self, c: Codepoint) -> bool;

    /// How an unprintable character is shown: `^A`, `<9b>` (Vim's
    /// `transchar`). Only asked of a one-byte character that
    /// [`is_printable`](Host::is_printable) refused and no key name covers
    /// -- in practice `DEL`. A [`KeyNotation`](crate::KeyNotation) holds
    /// what fits of the answer.
    fn display_unprintable(&self, c: Codepoint) -> Vec<u8>;

    /// The number of the script `<SID>` stands for, or `None` when there
    /// is no such script: outside one, `<SID>` is an error.
    fn script_id(&self) -> Option<u32>;

    /// The value of `<Leader>` (Vim's `g:mapleader`), or `None` when it is
    /// unset. An empty value, or one longer than 48 bytes, reads as unset:
    /// a backslash.
    fn leader(&self) -> Option<Vec<u8>>;

    /// The value of `<LocalLeader>` (Vim's `g:maplocalleader`), under the
    /// rules of [`leader`](Host::leader).
    fn local_leader(&self) -> Option<Vec<u8>>;
}

/// A host with nothing behind it: printable ASCII is printable, a control
/// character is shown as `^X`, no script is running and no leader is set.
///
/// The fields answer the three questions an editor would: fill them in to
/// translate a mapping as a given script with given leaders would see it.
///
/// ```
/// use keys::{PlainHost, ReplaceFlags, replace_termcodes};
///
/// let host = PlainHost {
///     script_id: Some(12),
///     leader: Some(b",".to_vec()),
///     ..PlainHost::default()
/// };
/// let keys = replace_termcodes(b"<Leader>w<SID>save()<CR>", ReplaceFlags::NONE, &host);
/// assert_eq!(keys.bytes, b",w\x80\xfdR12_save()\r");
/// assert!(keys.errors.is_empty());
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlainHost {
    /// What [`Host::script_id`] answers.
    pub script_id: Option<u32>,
    /// What [`Host::leader`] answers.
    pub leader: Option<Vec<u8>>,
    /// What [`Host::local_leader`] answers.
    pub local_leader: Option<Vec<u8>>,
}

impl PlainHost {
    /// A host with no script and no leaders.
    pub const fn new() -> PlainHost {
        PlainHost {
            script_id: None,
            leader: None,
            local_leader: None,
        }
    }
}

impl Host for PlainHost {
    fn is_printable(&self, c: Codepoint) -> bool {
        c.as_byte().is_some_and(|b| (b' '..=b'~').contains(&b))
    }

    fn display_unprintable(&self, c: Codepoint) -> Vec<u8> {
        match c.as_byte() {
            // `^@` to `^_`, and `^?` for DEL.
            Some(b) if b < b' ' || b == 0x7f => vec![b'^', b ^ 0x40],
            Some(b) => format!("<{b:02x}>").into_bytes(),
            None => format!("<{:04x}>", c.get()).into_bytes(),
        }
    }

    fn script_id(&self) -> Option<u32> {
        self.script_id
    }

    fn leader(&self) -> Option<Vec<u8>> {
        self.leader.clone()
    }

    fn local_leader(&self) -> Option<Vec<u8>> {
        self.local_leader.clone()
    }
}
