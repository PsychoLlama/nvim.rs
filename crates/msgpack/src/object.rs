//! The depth-first walk that turns a token stream into objects, and
//! objects into a token stream.
//!
//! The parser is an explicit stack of [`Node`]s, one per object being built,
//! so a document nests as deep as the stack without recursing. Every node is
//! visited twice -- `enter` on the way down, `exit` on the way back up --
//! and the walker owns whatever the object actually becomes. A node's
//! `data` is the walker's to use: the value being built, a reference to it,
//! an iteration position.
//!
//! A walk step either pushes a node and returns, or pops as many as it can
//! and returns, so the caller can suspend between any two callbacks -- and
//! does, whenever the input runs out or the output fills mid-document.
//!
//! A walker is handed the node it is visiting and the slice of its
//! ancestors below it (the parent is the last).
//!
//! Ported from libmpack, Copyright (c) 2016 Thiago de Arruda, under the
//! MIT license; the notice is reproduced in licenses/libmpack-LICENSE.txt.

use crate::stream::{Event, Reader, Stop, Writer};
use crate::token::{Kind, Token};

/// How deep a [`Parser::new`] nests before it answers [`Stop::Full`].
pub const DEFAULT_DEPTH: usize = 32;

/// One object in the walk: its token, how many of its children have been
/// seen, and the walker's own state for it.
///
/// `pos` counts items for an array, pairs for a map, and bytes for a
/// `bin`/`str`/`ext` (whose children are chunks). A map's key/value phase
/// rides in `key_visited`, because a map may hold `2^32 - 1` pairs and its
/// children would not fit a 32-bit count.
#[derive(Clone, Debug, Default)]
pub struct Node<D> {
    pub token: Token,
    pub pos: usize,
    pub key_visited: bool,
    pub data: D,
}

impl<D> Node<D> {
    /// What this node's token is.
    pub fn kind(&self) -> Kind {
        self.token.kind()
    }

    /// Whether every child the token announced has been seen.
    fn is_complete(&self) -> bool {
        self.token
            .count()
            .is_none_or(|len| self.token.kind() == Kind::Chunk || self.pos >= len as usize)
    }
}

/// A walk that builds objects out of tokens.
pub trait Decode<D> {
    /// A node is being opened for `token`, with `parents` below it (the
    /// parent last): answer its state. For a chunk, `chunk` is its bytes;
    /// otherwise empty.
    fn enter(&mut self, token: Token, parents: &mut [Node<D>], chunk: &[u8]) -> D;
    /// `node` is complete and has been popped; its parent (the last of
    /// `parents`) has already counted it.
    fn exit(&mut self, node: Node<D>, parents: &mut [Node<D>]);
    /// Whether the walker has failed and wants the walk to stop: asked after
    /// each step, which then answers [`Stop::Stopped`]. The walk is left
    /// where it stopped.
    fn stopped(&self) -> bool {
        false
    }
}

/// A walk that turns objects into tokens.
pub trait Encode<D> {
    /// Fill in `node.token` (and `node.data`) for the next object,
    /// `parents` below it.
    fn enter(&mut self, node: &mut Node<D>, parents: &mut [Node<D>]);
    /// As [`Decode::exit`].
    fn exit(&mut self, node: Node<D>, parents: &mut [Node<D>]);
    /// The bytes a chunk node at the top of the stack stands for -- at
    /// least as many as its token counts, and asked for again each time a
    /// write of it resumes.
    fn chunk(&mut self, node: &Node<D>, parents: &[Node<D>]) -> &[u8];
    /// As [`Decode::stopped`]: asked after each step, before the token it
    /// produced is written.
    fn stopped(&self) -> bool {
        false
    }
}

/// A walk in progress, in one direction or the other, and the tokenizer
/// feeding (or fed by) it.
#[derive(Clone, Debug)]
pub struct Parser<D> {
    reader: Reader,
    writer: Writer,
    nodes: Vec<Node<D>>,
    capacity: usize,
    exiting: bool,
    /// What the last encoding step answered, which a resumed write reports
    /// again.
    unparse_status: Result<(), Stop>,
}

impl<D: Default> Default for Parser<D> {
    fn default() -> Self {
        Self::new()
    }
}

impl<D: Default> Parser<D> {
    /// An empty walk [`DEFAULT_DEPTH`] nodes deep.
    pub fn new() -> Self {
        Self::with_depth(DEFAULT_DEPTH)
    }

    /// An empty walk `depth` nodes deep.
    pub fn with_depth(depth: usize) -> Self {
        Parser {
            reader: Reader::new(),
            writer: Writer::new(),
            nodes: Vec::with_capacity(depth),
            capacity: depth,
            exiting: false,
            unparse_status: Ok(()),
        }
    }

    /// How deep the walk may nest.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Twice as deep, keeping the walk in progress.
    pub fn grow(&mut self) {
        self.capacity = (self.capacity * 2).max(1);
        self.nodes.reserve(self.capacity - self.nodes.len());
    }

    /// Forget the walk in progress; the tokenizer too.
    pub fn reset(&mut self) {
        self.nodes.clear();
        self.reader = Reader::new();
        self.writer = Writer::new();
        self.exiting = false;
        self.unparse_status = Ok(());
    }

    /// One step of the walk, shared by both directions.
    ///
    /// Descending, a fresh node is opened and `enter` runs on it; ascending,
    /// every node that has consumed all its children is popped and handed to
    /// `exit`. Either way the answer is [`Stop::Pending`] for "call me
    /// again" and `Ok` for "the root is complete"; [`Stop::Full`] when
    /// the stack is full.
    #[inline(always)]
    fn walk<W>(
        &mut self,
        walker: &mut W,
        exit: impl Fn(&mut W, Node<D>, &mut [Node<D>]),
        enter: impl FnOnce(&mut W, &mut [Node<D>]) -> Node<D>,
    ) -> Result<(), Stop> {
        if self.exiting {
            self.exiting = false;
            while let Some(node) = self.pop() {
                exit(walker, node, &mut self.nodes);
                if self.nodes.is_empty() {
                    return Ok(());
                }
            }
            return Err(Stop::Pending);
        }
        if self.nodes.len() == self.capacity {
            return Err(Stop::Full);
        }
        let node = enter(walker, &mut self.nodes);
        self.nodes.push(node);
        self.exiting = true;
        Err(Stop::Pending)
    }

    /// Close the top node if it is finished, and tell its parent so.
    ///
    /// Answers `None` while the top node still has children outstanding,
    /// which is what suspends the ascent and sends the walk back down.
    fn pop(&mut self) -> Option<Node<D>> {
        let (top, parents) = self.nodes.split_last_mut().expect("a node to pop");
        if !top.is_complete() {
            return None;
        }
        // The root has no parent to report to.
        if let Some(parent) = parents.last_mut() {
            if let Token::Chunk(len) = top.token {
                // A blob's children are bytes, not items.
                parent.pos += len as usize;
            } else if parent.kind() == Kind::Map {
                if parent.key_visited {
                    parent.pos += 1;
                }
                parent.key_visited = !parent.key_visited;
            } else {
                parent.pos += 1;
            }
        }
        self.nodes.pop()
    }

    /// Feed one token (and, for a chunk, its bytes) to a decoding walk.
    #[inline]
    pub fn parse_token<W: Decode<D>>(
        &mut self,
        token: Token,
        chunk: &[u8],
        walker: &mut W,
    ) -> Result<(), Stop> {
        self.walk(walker, W::exit, |walker, parents| Node {
            token,
            pos: 0,
            key_visited: false,
            data: walker.enter(token, parents, chunk),
        })
    }

    /// Decode as much of `input` as makes progress, stepping it past what
    /// was consumed. `Ok` when the root object is complete.
    ///
    /// A token that would overflow the stack, or that is not msgpack, is
    /// left unread, so the caller can grow the parser and retry from
    /// exactly the same place.
    #[inline]
    pub fn parse<W: Decode<D>>(&mut self, input: &mut &[u8], walker: &mut W) -> Result<(), Stop> {
        let mut status = Err(Stop::Pending);
        while !input.is_empty() && status.is_err() {
            // What a token that turns out not to fit is rolled back to: the
            // input, and the reader, which may hold the head of that token
            // from an earlier call and moves on to its body once it is read.
            let save = (*input, self.reader);
            let (token, chunk) = match self.reader.read(input) {
                Err(Stop::Pending) => continue,
                Err(stop) => return Err(stop),
                Ok(Event::Token(token)) => (token, &[][..]),
                Ok(Event::Chunk(bytes)) => (chunk_token(bytes), bytes),
            };
            // Drive the walk until it stops wanting to pop.
            loop {
                status = self.parse_token(token, chunk, walker);
                if walker.stopped() {
                    return Err(Stop::Stopped);
                }
                if !self.exiting {
                    break;
                }
            }
            if status == Err(Stop::Full) {
                (*input, self.reader) = save;
                break;
            }
        }
        status
    }

    /// Encode into `out` until it fills or the root object is finished,
    /// stepping it past what was written.
    pub fn unparse<W: Encode<D>>(
        &mut self,
        out: &mut &mut [u8],
        walker: &mut W,
    ) -> Result<(), Stop> {
        let mut status = Err(Stop::Pending);
        while !out.is_empty() && status.is_err() {
            let mut token = Token::Nil;
            // A half-written token is resumed from the writer, not re-asked
            // for: the walk has already moved past it.
            if !self.writer.is_parked() {
                self.unparse_status = self.walk(walker, W::exit, |walker, parents| {
                    let mut node = Node::default();
                    walker.enter(&mut node, parents);
                    token = node.token;
                    node
                });
            }
            if walker.stopped() {
                return Err(Stop::Stopped);
            }
            status = self.unparse_status;
            if status == Err(Stop::Full) {
                break;
            }
            if self.exiting {
                // What is being written is always the node on top: just
                // entered, or parked half-written.
                let (top, parents) = self.nodes.split_last().expect("an entered node");
                let chunk = if top.kind() == Kind::Chunk {
                    walker.chunk(top, parents)
                } else {
                    &[]
                };
                if let Err(stop) = self.writer.write(out, token, chunk) {
                    status = Err(stop);
                }
            }
        }
        status
    }
}

/// A walker that builds nothing.
struct Skip;

impl Decode<()> for Skip {
    fn enter(&mut self, _token: Token, _parents: &mut [Node<()>], _chunk: &[u8]) {}
    fn exit(&mut self, _node: Node<()>, _parents: &mut [Node<()>]) {}
}

/// Step `input` past one whole value, however it nests, up to
/// [`DEFAULT_DEPTH`] deep (a string's bytes count as a level below it).
///
/// [`Stop::Pending`] means the value is not all there, and everything was
/// consumed. [`Stop::Invalid`] and [`Stop::Full`] leave `input` at the
/// token that was refused.
pub fn skip(input: &mut &[u8]) -> Result<(), Stop> {
    Parser::<()>::new().parse(input, &mut Skip)
}

/// The chunk token a body slice stands for.
fn chunk_token(bytes: &[u8]) -> Token {
    Token::Chunk(u32::try_from(bytes.len()).expect("a chunk is at most a body's length"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lists tokens as `(depth, token, chunk)`, and the depth of each exit.
    #[derive(Default, Debug)]
    struct Trace(Vec<(usize, Token, Vec<u8>)>, Vec<usize>);

    impl Decode<()> for Trace {
        fn enter(&mut self, token: Token, parents: &mut [Node<()>], chunk: &[u8]) {
            self.0.push((parents.len(), token, chunk.to_vec()));
        }
        fn exit(&mut self, _node: Node<()>, parents: &mut [Node<()>]) {
            self.1.push(parents.len());
        }
    }

    #[test]
    fn a_document_is_walked_down_and_back_up() {
        // [1, {"a": "bc"}]
        let doc = b"\x92\x01\x81\xa1a\xa2bc";
        let mut parser = Parser::<()>::new();
        let mut trace = Trace::default();
        let mut input = &doc[..];
        assert_eq!(parser.parse(&mut input, &mut trace), Ok(()));
        assert!(input.is_empty());
        let tokens: Vec<_> = trace.0.iter().map(|e| (e.0, e.1)).collect();
        assert_eq!(
            tokens,
            [
                (0, Token::Array(2)),
                (1, Token::Uint(1)),
                (1, Token::Map(1)),
                (2, Token::Str(1)),
                (3, Token::Chunk(1)),
                (2, Token::Str(2)),
                (3, Token::Chunk(2)),
            ]
        );
        assert_eq!(trace.0[6].2, b"bc");
        // Exits: the uint, the key's chunk and key, the value's chunk and
        // value, the map, the array.
        assert_eq!(trace.1, [1, 3, 2, 3, 2, 1, 0]);
    }

    #[test]
    fn empty_containers_and_strings_close_at_once() {
        // [[], {}, "", bin()]
        let doc = b"\x94\x90\x80\xa0\xc4\x00";
        let mut trace = Trace::default();
        let mut input = &doc[..];
        assert_eq!(Parser::<()>::new().parse(&mut input, &mut trace), Ok(()));
        assert!(input.is_empty());
        assert_eq!(trace.1, [1, 1, 1, 1, 0]);
    }

    #[test]
    fn a_split_document_resumes_and_a_deep_one_rolls_back() {
        let doc = b"\x92\x01\x02";
        let mut parser = Parser::<()>::new();
        let mut trace = Trace::default();
        let mut first = &doc[..2];
        assert_eq!(parser.parse(&mut first, &mut trace), Err(Stop::Pending));
        let mut rest = &doc[2..];
        assert_eq!(parser.parse(&mut rest, &mut trace), Ok(()));

        let deep = [0x91u8; 3];
        let mut parser = Parser::<()>::with_depth(2);
        let mut input = &deep[..];
        assert_eq!(
            parser.parse(&mut input, &mut Trace::default()),
            Err(Stop::Full)
        );
        assert_eq!(input.len(), 1, "the token that did not fit is left unread");
        parser.grow();
        assert_eq!(parser.capacity(), 4);
        assert_eq!(
            parser.parse(&mut input, &mut Trace::default()),
            Err(Stop::Pending)
        );
    }

    /// A token that arrives in two pieces and then finds the stack full is
    /// read again whole once there is room, body and all.
    #[test]
    fn a_split_token_that_does_not_fit_is_read_again_after_growing() {
        // [[ "..." ]] with a str 16 header, split inside the header.
        let mut doc = b"\x91\x91\xda\x00\x05".to_vec();
        doc.extend_from_slice(b"hello");
        let mut parser = Parser::<()>::with_depth(2);
        let mut trace = Trace::default();
        let mut first = &doc[..3];
        assert_eq!(parser.parse(&mut first, &mut trace), Err(Stop::Pending));
        assert!(first.is_empty());
        let mut rest = &doc[3..];
        assert_eq!(parser.parse(&mut rest, &mut trace), Err(Stop::Full));
        assert_eq!(
            rest.len(),
            doc.len() - 3,
            "nothing of this read is consumed"
        );
        parser.grow();
        assert_eq!(parser.parse(&mut rest, &mut trace), Ok(()));
        assert!(rest.is_empty());
        assert_eq!(trace.0[2].1, Token::Str(5));
        assert_eq!(trace.0[3].2, b"hello");
    }

    #[test]
    fn skip_steps_over_one_value() {
        // [1, {"a": "bc"}], then a nil.
        let mut input: &[u8] = b"\x92\x01\x81\xa1a\xa2bc\xc0";
        assert_eq!(skip(&mut input), Ok(()));
        assert_eq!(input, b"\xc0");
        let mut input: &[u8] = b"\x92\x01";
        assert_eq!(skip(&mut input), Err(Stop::Pending));
        assert!(input.is_empty());
        let mut input: &[u8] = b"\x92\x01\xc1";
        assert_eq!(skip(&mut input), Err(Stop::Invalid));
        assert_eq!(input, b"\xc1");
        let deep = [0x91u8; 40];
        let mut input = &deep[..];
        assert_eq!(skip(&mut input), Err(Stop::Full));
        assert_eq!(input.len(), 8);
    }

    /// Encodes `[n, "xyz"]`.
    #[derive(Debug)]
    struct Emit(u64);

    impl Encode<u8> for Emit {
        fn enter(&mut self, node: &mut Node<u8>, parents: &mut [Node<u8>]) {
            node.token = match parents.last() {
                None => Token::Array(2),
                Some(p) if p.kind() == Kind::Str => Token::Chunk(3),
                Some(p) if p.pos == 0 => Token::Uint(self.0),
                Some(_) => Token::Str(3),
            };
        }
        fn exit(&mut self, _node: Node<u8>, _parents: &mut [Node<u8>]) {}
        fn chunk(&mut self, _node: &Node<u8>, _parents: &[Node<u8>]) -> &[u8] {
            b"xyz"
        }
    }

    #[test]
    fn an_encoding_walk_resumes_a_token_cut_by_a_full_buffer() {
        for (n, expected) in [
            (7, &b"\x92\x07\xa3xyz"[..]),
            (70000, &b"\x92\xce\x00\x01\x11\x70\xa3xyz"[..]),
        ] {
            for room in 1..=expected.len() {
                let mut parser = Parser::<u8>::new();
                let mut out = Vec::new();
                let mut walker = Emit(n);
                loop {
                    let mut buf = vec![0u8; room];
                    let mut cursor = &mut buf[..];
                    let status = parser.unparse(&mut cursor, &mut walker);
                    let written = room - cursor.len();
                    out.extend_from_slice(&buf[..written]);
                    if status.is_ok() {
                        break;
                    }
                    assert_eq!(status, Err(Stop::Pending));
                }
                assert_eq!(out, expected, "{room} bytes at a time");
            }
        }
    }
}
