//! What the walk hands an encoder, and what it answers.
//!
//! One hook per thing a value can hold. The walk is generic over the
//! [`Sink`], so each hook is a direct call.
//!
//! The walk does not recurse: a container it is inside is a [`Frame`] on a
//! stack of its own ([`Frames`]), however deep the value nests. A container
//! some frame already holds is one that contains itself, which the sink is
//! told through [`Sink::recurse`].

#![forbid(unsafe_code)]

use core::ffi::CStr;

use typval::{Dict, Float, List, Partial, TypVal};

use crate::stack::InlineStack;

/// Why a walk stopped before the end.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Refused<E> {
    /// The value holds a slot nothing was ever stored in ([`TypVal::Unknown`]),
    /// which is a bug in whoever made it.
    Unset,
    /// The sink refused.
    Sink(E),
}

/// What a hook tells the walk to do next.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Flow<E> {
    /// Carry on.
    Go,
    /// This value is dealt with: skip the rest of it.
    Stop,
    /// Abandon the walk.
    Refuse(E),
}

/// A container the walk has met.
#[derive(Copy, Clone, Debug)]
pub enum Container<'a> {
    /// A dictionary.
    Dict(&'a Dict),
    /// A list.
    List(&'a List),
    /// A special map's `_VAL`: a list of `[key, value]` pairs, walked as
    /// though it were a dictionary.
    Pairs(&'a List),
}

impl Container<'_> {
    /// Whether this is `other`, met as the same thing.
    fn is(self, other: Container<'_>) -> bool {
        match (self, other) {
            (Container::Dict(a), Container::Dict(b)) => ::core::ptr::eq(a, b),
            (Container::List(a), Container::List(b))
            | (Container::Pairs(a), Container::Pairs(b)) => ::core::ptr::eq(a, b),
            _ => false,
        }
    }

    /// Whether this is `other`, whatever either was met as.
    fn is_same_object(self, other: Container<'_>) -> bool {
        match (self, other) {
            (Container::Dict(a), Container::Dict(b)) => ::core::ptr::eq(a, b),
            (
                Container::List(a) | Container::Pairs(a),
                Container::List(b) | Container::Pairs(b),
            ) => ::core::ptr::eq(a, b),
            _ => false,
        }
    }
}

/// Which of a partial's three parts the walk is up to.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum PartialStage {
    /// The bound arguments come next.
    Args,
    /// The self dictionary comes next.
    SelfDict,
    /// Both are done.
    End,
}

/// A container the walk is inside, and how far into it.
#[derive(Copy, Clone, Debug)]
pub enum Frame<'a> {
    /// A dictionary.
    Dict {
        /// The dictionary.
        dict: &'a Dict,
        /// The next hash-table slot to look at. The key handed out last is
        /// the slot before it.
        slot: usize,
        /// How many items are still to come.
        todo: usize,
    },
    /// A list.
    List {
        /// The list.
        list: &'a List,
        /// The next item.
        at: usize,
    },
    /// A special map's pairs.
    Pairs {
        /// The list of `[key, value]` pairs.
        list: &'a List,
        /// The next pair.
        at: usize,
    },
    /// A partial, whose arguments and self dictionary get frames of their
    /// own above it.
    Partial {
        /// What comes next.
        stage: PartialStage,
        /// `None` for a null partial, which still prints as a funcref.
        partial: Option<&'a Partial>,
    },
    /// A partial's bound arguments.
    PartialArgs {
        /// The arguments.
        argv: &'a [TypVal],
        /// The next argument.
        at: usize,
    },
}

impl<'a> Frame<'a> {
    /// The container this frame walks; a partial is none.
    fn container(&self) -> Option<Container<'a>> {
        match *self {
            Frame::Dict { dict, .. } => Some(Container::Dict(dict)),
            Frame::List { list, .. } => Some(Container::List(list)),
            Frame::Pairs { list, .. } => Some(Container::Pairs(list)),
            Frame::Partial { .. } | Frame::PartialArgs { .. } => None,
        }
    }

    /// Whether this frame walks `container`, as the same thing: a list being
    /// walked as a map's pairs is not found when it is met as a list.
    ///
    /// The markers `string()` and `:echo` print for a self-reference count
    /// frames by this rule, so it shows.
    pub fn walks(&self, container: Container<'_>) -> bool {
        self.container().is_some_and(|own| own.is(container))
    }
}

/// How many frames are held without allocating; most values nest less.
const INLINE_FRAMES: usize = 8;

/// The containers the walk is inside, outermost first.
#[derive(Debug)]
pub struct Frames<'a>(pub(crate) InlineStack<Frame<'a>, INLINE_FRAMES>);

impl<'a> Frames<'a> {
    /// How many there are.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the walk is inside nothing: the value itself is at hand.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// From the outermost in.
    pub fn iter(&self) -> impl Iterator<Item = &Frame<'a>> {
        self.0.iter()
    }

    /// Whether the walk is inside `container`, so that meeting it again is
    /// a self-reference.
    pub(crate) fn holds(&self, container: Container<'_>) -> bool {
        self.iter()
            .filter_map(Frame::container)
            .any(|own| own.is_same_object(container))
    }
}

/// An encoder: what to do with each thing a value holds, in order.
///
/// A list `[1, 2]` arrives as [`list_start`](Self::list_start),
/// [`number`](Self::number), [`list_next`](Self::list_next), `number`,
/// [`list_end`](Self::list_end). A dictionary arrives the same way, each
/// value after [`dict_key`](Self::dict_key) and
/// [`dict_after_key`](Self::dict_after_key). Hooks with an empty default are
/// punctuation some formats have no use for.
pub trait Sink {
    /// Why this encoder refuses a value; `Infallible` for one that never
    /// does.
    type Refusal;

    /// Whether a special dictionary arrives as the value it stands for
    /// (see [`special`](crate::special)), rather than as a dictionary.
    const READ_SPECIAL: bool = false;

    /// Asked before every value.
    fn before_value(&mut self) -> Result<(), Self::Refusal> {
        Ok(())
    }

    /// `v:null`.
    fn nil(&mut self);
    /// `v:true` or `v:false`.
    fn bool(&mut self, value: bool);
    /// A Number.
    fn number(&mut self, value: i64);
    /// An integer from a special dictionary, which may be past a Number's
    /// range.
    fn unsigned(&mut self, value: u64) {
        let _ = value;
    }
    /// A Float.
    fn float(&mut self, value: Float) -> Flow<Self::Refusal>;

    /// A String's bytes; none for a null one.
    fn string(&mut self, bytes: &[u8]) -> Flow<Self::Refusal>;
    /// A string known to be text rather than bytes: a dictionary's key, or a
    /// special string. Only msgpack tells the two apart.
    fn text(&mut self, bytes: &[u8]) -> Flow<Self::Refusal> {
        self.string(bytes)
    }
    /// A dictionary's key. A special map's keys can be any value and arrive
    /// as such instead.
    fn dict_key(&mut self, key: &[u8]) -> Flow<Self::Refusal> {
        self.text(key)
    }
    /// A msgpack extension value, from a special dictionary.
    fn ext(&mut self, bytes: &[u8], ext_type: i8) -> Flow<Self::Refusal>;
    /// A Blob.
    fn blob(&mut self, bytes: &[u8]);

    /// A Funcref or a partial, before its arguments. `name` is `None` for a
    /// null Funcref; `prefix` is `g:` where the name needs it.
    fn func_start(
        &mut self,
        name: Option<&CStr>,
        prefix: &'static CStr,
        path: &Frames<'_>,
    ) -> Flow<Self::Refusal>;
    /// Before a function's bound arguments, of which there are `len`; when
    /// there are any, they arrive as a list.
    fn func_before_args(&mut self, len: usize) {
        let _ = len;
    }
    /// Before a partial's self dictionary, whose length this is; `None` when
    /// it has none.
    fn func_before_self(&mut self, len: Option<usize>) {
        let _ = len;
    }
    /// After all of a function.
    fn func_end(&mut self) {}

    /// A list with no items; [`list_start`](Self::list_start) is for the
    /// others.
    fn empty_list(&mut self);
    /// A list of `len` items.
    fn list_start(&mut self, len: usize) -> Flow<Self::Refusal>;
    /// Between two items.
    fn list_next(&mut self) {}
    /// After the last item.
    fn list_end(&mut self) {}

    /// A dictionary with no items.
    fn empty_dict(&mut self);
    /// A dictionary of `len` items.
    fn dict_start(&mut self, len: usize) -> Flow<Self::Refusal>;
    /// Asked before a special map's key, which may be any value.
    fn check_map_key(&mut self, key: &TypVal) -> Flow<Self::Refusal> {
        let _ = key;
        Flow::Go
    }
    /// Between a key and its value.
    fn dict_after_key(&mut self) {}
    /// Between two items.
    fn dict_next(&mut self) {}
    /// After the last item.
    fn dict_end(&mut self) {}

    /// `container` is one the walk is inside already. It is not entered
    /// again, whatever the answer; [`Flow::Go`] and [`Flow::Stop`] both say
    /// it has been dealt with.
    fn recurse(&mut self, container: Container<'_>, path: &Frames<'_>) -> Flow<Self::Refusal>;
}
