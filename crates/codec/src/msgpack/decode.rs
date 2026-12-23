//! msgpack bytes into values.
//!
//! Tokens come off [`::msgpack::Reader`]; the decoder keeps a stack of the
//! containers still open. Each owns what it is building -- a list, a map's
//! pairs, a string's bytes -- and hands the finished value to the one around
//! it when it closes, so a decode abandoned part-way drops what it had.
//!
//! A map waits for every pair, because only then is it known whether it can
//! be a Dictionary.

#![forbid(unsafe_code)]

use ::msgpack::{Event, Reader, Stop, Token};
use typval::{
    BOOL_VAR_FALSE, BOOL_VAR_TRUE, DictItem, LIST_LEN_MAY_KNOW, ListRef, SPECIAL_VAR_NULL, TypVal,
    VarNumber, tv_dict_alloc, tv_list_alloc,
};

use crate::lines;
use crate::special::{self, Kind};
use crate::string::string_or_blob_from_vec;

/// How deep a value may nest, counting each string's bytes as one more
/// level.
const MAX_NESTING: usize = 32;

/// The most a container's header may reserve before its items arrive.
///
/// A header is only a claim, and a truncated or hostile one can claim four
/// billion items; the list grows past this as items really arrive.
const MAX_RESERVE: usize = 1 << 12;

/// One value still being built.
#[derive(Debug)]
enum Node {
    Array {
        list: ListRef,
        len: u32,
    },
    /// The decoded `[key, value, key, value, ...]`, and whether the next
    /// value is a pair's key's value.
    Map {
        pairs: Vec<TypVal>,
        len: u32,
        key_visited: bool,
    },
    /// A `str`, `bin` or `ext`, its bytes arriving in chunks.
    Bytes {
        /// An `ext`'s type.
        ext: Option<u8>,
        bytes: Vec<u8>,
        len: u32,
    },
}

impl Node {
    /// Whether every child this node announced has arrived.
    fn is_complete(&self) -> bool {
        match self {
            Node::Array { list, len } => list.read().items().len() >= *len as usize,
            Node::Map { pairs, len, .. } => pairs.len() >= 2 * (*len as usize),
            Node::Bytes { bytes, len, .. } => bytes.len() >= *len as usize,
        }
    }

    /// The finished value.
    fn finish(self) -> TypVal {
        match self {
            Node::Array { list, .. } => TypVal::list(Some(list)),
            Node::Map { pairs, .. } => map_value(pairs),
            Node::Bytes {
                ext: Some(ext_type),
                bytes,
                ..
            } => {
                // `{_TYPE: ext, _VAL: [type, [bytes…]]}`.  The payload goes
                // into a list of strings rather than a blob.
                let list = tv_list_alloc(2);
                list.edit().push_number(VarNumber::from(ext_type));
                let payload = tv_list_alloc(LIST_LEN_MAY_KNOW as isize);
                lines::write(&mut payload.edit(), &bytes);
                list.edit().push_list(Some(payload));
                special::dictionary(Kind::Ext, TypVal::list(Some(list)))
            }
            Node::Bytes { bytes, .. } => string_or_blob_from_vec(bytes),
        }
    }
}

/// A msgpack unsigned integer as a `TypVal`.
///
/// Anything a `VarNumber` can hold is a plain number.  What it cannot is
/// split across a four-element `{_TYPE: integer, _VAL: [sign, hi, mid, lo]}`
/// list — one sign, then 2 + 31 + 31 bits — which is the same shape the
/// msgpack encoder reads back.
fn unsigned_value(val: u64) -> TypVal {
    if let Ok(number) = VarNumber::try_from(val) {
        return TypVal::Number(number);
    }
    let list = tv_list_alloc(4);
    for piece in [
        1,
        (val >> 62) & 0x3,
        (val >> 31) & 0x7fff_ffff,
        val & 0x7fff_ffff,
    ] {
        list.edit()
            .push_number(VarNumber::try_from(piece).expect("at most 31 bits"));
    }
    special::dictionary(Kind::Integer, TypVal::list(Some(list)))
}

/// A decoded map: a `Dict` when every key is a non-empty string used once,
/// and the special map otherwise.
fn map_value(mut pairs: Vec<TypVal>) -> TypVal {
    if pairs
        .iter()
        .step_by(2)
        .all(|key| key.string_ref().is_some_and(|key| !key.is_empty()))
    {
        let dict = tv_dict_alloc();
        let mut added = 0;
        while added < pairs.len() {
            let mut item = DictItem::boxed(pairs[added].string_bytes());
            item.di_tv = pairs[added + 1].take();
            // (The edit ends before the arm, which edits again.)
            if let Err(mut refused) = { dict.edit().add_item(item) } {
                // A duplicate key.  Hand every value already added back to
                // the pair it came from, for the special map below.
                pairs[added + 1] = refused.di_tv.take();
                for at in (0..added).step_by(2) {
                    let back = dict.edit().remove_key(pairs[at].string_bytes());
                    pairs[at + 1] = back.expect("a key just added").di_tv.take();
                }
                break;
            }
            added += 2;
        }
        if added == pairs.len() {
            return TypVal::dict(Some(dict));
        }
    }
    let count = pairs.len() / 2;
    let (special, list) = special::map(count.cast_signed());
    let mut pairs = pairs.into_iter();
    while let (Some(key), Some(value)) = (pairs.next(), pairs.next()) {
        let kv_pair = tv_list_alloc(2);
        kv_pair.edit().push(key);
        kv_pair.edit().push(value);
        list.edit().push_list(Some(kv_pair));
    }
    special
}

/// A streaming msgpack-to-typval decoder: one object at a time, fed as many
/// slices as it takes.
#[derive(Debug)]
pub struct Decoder {
    reader: Reader,
    stack: Vec<Node>,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    /// A decoder at the start of an object.
    pub fn new() -> Self {
        Decoder {
            reader: Reader::new(),
            stack: Vec::new(),
        }
    }

    /// Hand a finished value to the node below it, or answer it as the
    /// whole object when there is none; then close every node that value
    /// completed.
    fn deliver(&mut self, mut value: TypVal) -> Option<TypVal> {
        loop {
            match self.stack.last_mut() {
                None => return Some(value),
                Some(Node::Array { list, .. }) => {
                    list.edit().push(value);
                }
                Some(Node::Map {
                    pairs, key_visited, ..
                }) => {
                    pairs.push(value);
                    *key_visited = !*key_visited;
                }
                Some(Node::Bytes { .. }) => unreachable!("a string's children are its bytes"),
            }
            if !self.stack.last().is_some_and(Node::is_complete) {
                return None;
            }
            value = self.stack.pop().expect("the node just completed").finish();
        }
    }

    /// One token: open a node for it, or finish a value with it. Answers the
    /// whole object once the token completes it.
    fn token(&mut self, token: Token) -> Result<Option<TypVal>, Stop> {
        // Every token takes a level while it is entered, a scalar too.
        if self.stack.len() == MAX_NESTING {
            return Err(Stop::Full);
        }
        let value = match token {
            Token::Nil => TypVal::Special(SPECIAL_VAR_NULL),
            Token::Bool(true) => TypVal::Bool(BOOL_VAR_TRUE),
            Token::Bool(false) => TypVal::Bool(BOOL_VAR_FALSE),
            Token::Int(number) => TypVal::Number(number),
            Token::Uint(number) => unsigned_value(number),
            Token::Float(float) => TypVal::Float(float),
            Token::Array(len) => {
                let reserve = (len as usize).min(MAX_RESERVE);
                let node = Node::Array {
                    list: tv_list_alloc(reserve.cast_signed()),
                    len,
                };
                return Ok(self.open(node));
            }
            Token::Map(len) => {
                let node = Node::Map {
                    pairs: Vec::with_capacity(2 * (len as usize).min(MAX_RESERVE)),
                    len,
                    key_visited: false,
                };
                return Ok(self.open(node));
            }
            Token::Bin(len) | Token::Str(len) | Token::Ext { len, .. } => {
                // One more byte than the payload, for the string's NUL.
                let reserve = (len as usize).min(MAX_RESERVE << 4) + 1;
                let node = Node::Bytes {
                    ext: match token {
                        Token::Ext { ty, .. } => Some(ty),
                        _ => None,
                    },
                    bytes: Vec::with_capacity(reserve),
                    len,
                };
                return Ok(self.open(node));
            }
            Token::Chunk(_) => unreachable!("the reader answers chunks apart"),
        };
        Ok(self.deliver(value))
    }

    /// Push `node`, or finish it at once when it announced no children.
    fn open(&mut self, node: Node) -> Option<TypVal> {
        if node.is_complete() {
            return self.deliver(node.finish());
        }
        self.stack.push(node);
        None
    }

    /// The next piece of the innermost string's bytes.
    fn chunk(&mut self, data: &[u8]) -> Result<Option<TypVal>, Stop> {
        // The chunk is a node of its own while it is copied in.
        if self.stack.len() == MAX_NESTING {
            return Err(Stop::Full);
        }
        let Some(Node::Bytes { bytes, .. }) = self.stack.last_mut() else {
            unreachable!("a chunk follows a string header");
        };
        bytes.extend_from_slice(data);
        if !self.stack.last().is_some_and(Node::is_complete) {
            return Ok(None);
        }
        let value = self.stack.pop().expect("the node just completed").finish();
        Ok(self.deliver(value))
    }

    /// Decode as much of `data` as it takes to finish one object, advancing
    /// `data` past what was used.
    ///
    /// `Ok(Some(value))` is a whole object; `Ok(None)` says `data` ran out first, everything in it consumed, and
    /// the next call resumes where this one stopped. `Err` is
    /// [`Stop::Invalid`] for bytes that are not msgpack and [`Stop::Full`]
    /// for a value nested too deep; the decoder is not to be fed again after
    /// either.
    pub fn feed(&mut self, data: &mut &[u8]) -> Result<Option<TypVal>, Stop> {
        while !data.is_empty() {
            // A refused token is left unread.
            let mut rest = *data;
            let done = match self.reader.read(&mut rest) {
                Err(Stop::Pending) => None,
                Err(stop) => return Err(stop),
                Ok(Event::Token(token)) => self.token(token)?,
                Ok(Event::Chunk(bytes)) => self.chunk(bytes)?,
            };
            *data = rest;
            if done.is_some() {
                return Ok(done);
            }
        }
        Ok(None)
    }
}

/// Decode one complete object from the start of `data`.
///
/// `data` is advanced past the object. A stop is [`Stop::Pending`] when the
/// bytes ran out mid-object, or why they were refused; the half-built value
/// is dropped.
pub fn decode(data: &mut &[u8]) -> Result<TypVal, Stop> {
    Decoder::new().feed(data)?.ok_or(Stop::Pending)
}
