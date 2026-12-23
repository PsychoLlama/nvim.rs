//! Special dictionaries: values another format can hold and Vimscript
//! cannot.
//!
//! `{_TYPE: v:msgpack_types.map, _VAL: [[key, value], ...]}` is a map whose
//! keys are not all plain strings; there is one such shape per [`Kind`]. The
//! JSON and msgpack decoders make them and the encoders read them back, so a
//! value survives the round trip.
//!
//! `_TYPE` is told by *identity*: it is one of eight shared, locked, empty
//! lists, and an equal list is not it. [`type_list`] answers them, for the
//! program to publish as `v:msgpack_types`.

#![forbid(unsafe_code)]

use globalcell::GlobalCell;
use typval::{
    DictItem, List, ListRef, TypVal, VAR_DICT, VAR_LIST, VAR_STRING, VarLock, dict_find,
    list_set_lock, tv_dict_alloc, tv_list_alloc,
};

/// What a special dictionary stands for: `v:msgpack_types`' keys, in order.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Kind {
    /// `nil`.
    Nil,
    /// `boolean`: `_VAL` is a Number.
    Boolean,
    /// `integer`: `_VAL` is `[sign, highest 2 bits, high 31, low 31]`.
    Integer,
    /// `float`: `_VAL` is a Float.
    Float,
    /// `string`: `_VAL` is a list of lines (see [`lines`](crate::lines)).
    String,
    /// `array`: `_VAL` is a List.
    Array,
    /// `map`: `_VAL` is a list of `[key, value]` pairs.
    Map,
    /// `ext`: `_VAL` is `[type, lines]`.
    Ext,
}

impl Kind {
    /// Every kind, in `v:msgpack_types`' order.
    pub const ALL: [Kind; 8] = [
        Kind::Nil,
        Kind::Boolean,
        Kind::Integer,
        Kind::Float,
        Kind::String,
        Kind::Array,
        Kind::Map,
        Kind::Ext,
    ];

    /// Its key in `v:msgpack_types`.
    pub const fn name(self) -> &'static str {
        match self {
            Kind::Nil => "nil",
            Kind::Boolean => "boolean",
            Kind::Integer => "integer",
            Kind::Float => "float",
            Kind::String => "string",
            Kind::Array => "array",
            Kind::Map => "map",
            Kind::Ext => "ext",
        }
    }
}

/// The eight lists `_TYPE` is one of, in [`Kind::ALL`]'s order. Made when
/// first asked for and kept for good: a value may name one at any time.
static TYPE_LISTS: GlobalCell<Option<[ListRef; 8]>> = GlobalCell::new(None);

/// The list that marks a special dictionary as `kind`, as a reference of the
/// caller's own.
pub fn type_list(kind: Kind) -> ListRef {
    if TYPE_LISTS.with(Option::is_none) {
        let lists = Kind::ALL.map(|_| {
            let list = tv_list_alloc(0);
            list_set_lock(Some(&mut list.edit()), VarLock::Fixed);
            list
        });
        TYPE_LISTS.with_mut(|kept| *kept = Some(lists));
    }
    TYPE_LISTS.with(|lists| lists.as_ref().expect("made above")[kind as usize].clone())
}

/// Which kind `list` marks, if it is one of the [`type_list`]s.
pub fn kind_of(list: &List) -> Option<Kind> {
    let at = TYPE_LISTS.with(|lists| lists.as_ref()?.iter().position(|kept| kept.holds(list)))?;
    Some(Kind::ALL[at])
}

/// `{_TYPE: v:msgpack_types.<kind>, _VAL: val}`.
pub fn dictionary(kind: Kind, val: TypVal) -> TypVal {
    let dict = tv_dict_alloc();

    let mut type_item = DictItem::boxed(b"_TYPE");
    type_item.di_lock = VarLock::Unlocked;
    type_item.di_tv.write_list(Some(type_list(kind)));
    let _ = dict.edit().add_item(type_item);

    let mut val_item = DictItem::boxed(b"_VAL");
    val_item.di_tv.overwrite(val);
    let _ = dict.edit().add_item(val_item);

    TypVal::dict(Some(dict))
}

/// An empty special map, and its `_VAL` list for the caller to push
/// `[key, value]` pairs onto.
///
/// `len` is how many pairs are expected: a hint, negative when unknown.
pub fn map(len: isize) -> (TypVal, ListRef) {
    let list = tv_list_alloc(len);
    let pairs = list.clone();
    (dictionary(Kind::Map, TypVal::list(Some(list))), pairs)
}

/// Whether `tv` can be a key where only strings can: a String, or a special
/// string all of whose lines are Strings (how a key holding a NUL is
/// spelled).
pub fn is_string(tv: &TypVal) -> bool {
    if tv.v_type() == VAR_STRING {
        return true;
    }
    if tv.v_type() != VAR_DICT {
        return false;
    }
    let Some(dict) = tv.dict_ref() else {
        return false;
    };
    if dict.len() != 2 {
        return false;
    }
    let (Some(type_item), Some(val_item)) = (
        dict_find(Some(&dict), b"_TYPE"),
        dict_find(Some(&dict), b"_VAL"),
    ) else {
        return false;
    };
    let (type_tv, val_tv) = (&type_item.di_tv, &val_item.di_tv);
    if type_tv.v_type() != VAR_LIST
        || type_tv.list_ref().and_then(|list| kind_of(&list)) != Some(Kind::String)
        || val_tv.v_type() != VAR_LIST
    {
        return false;
    }
    val_tv.list_ref().is_none_or(|list| {
        list.items()
            .iter()
            .all(|li| li.li_tv.v_type() == VAR_STRING)
    })
}
