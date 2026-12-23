//! The walk every encoder shares: one pass over a value, handing what it
//! meets to a [`Sink`].
//!
//! Every frame borrows the container it is inside, all of them reached from
//! the one value the walk was handed, so the walk is a shared borrow of that
//! value from start to finish and writes nothing to it.

#![forbid(unsafe_code)]

use typval::{
    BOOL_VAR_FALSE, BOOL_VAR_TRUE, Dict, List, ReadScope, SPECIAL_VAR_NULL, TypVal, VAR_BLOB,
    VAR_BOOL, VAR_DICT, VAR_FLOAT, VAR_FUNC, VAR_LIST, VAR_NUMBER, VAR_PARTIAL, VAR_SPECIAL,
    VAR_STRING, VAR_UNKNOWN, dict_find, partial_name,
};

use crate::lines;
use crate::sink::{Container, Flow, Frame, Frames, PartialStage, Refused, Sink};
use crate::special::{self, Kind};
use crate::stack::InlineStack;

/// Apply a hook's verdict inside `convert_one_value`, where "stop" is that
/// function's end.
macro_rules! item_hook {
    ($e:expr) => {
        match $e {
            Flow::Go => {}
            Flow::Stop => return Ok(()),
            Flow::Refuse(why) => return Err(Refused::Sink(why)),
        }
    };
}

/// Apply a hook's verdict inside the loop over the frames, where "stop" is
/// the top of the loop.
macro_rules! walk_hook {
    ($e:expr) => {
        match $e {
            Flow::Go => {}
            Flow::Stop => continue,
            Flow::Refuse(why) => return Err(Refused::Sink(why)),
        }
    };
}

/// Tell the sink when the walk is already inside `container`.
///
/// [`Flow::Go`] when it is not, so the caller goes on into it.
fn check_self_reference<S: Sink>(
    sink: &mut S,
    stack: &Frames<'_>,
    container: Container<'_>,
) -> Flow<S::Refusal> {
    if !stack.holds(container) {
        return Flow::Go;
    }
    match sink.recurse(container, stack) {
        Flow::Go => Flow::Stop,
        other => other,
    }
}

/// Convert one value, pushing any container it opens onto `stack`.
///
/// Only scalars are finished here; a list or dictionary is announced to the
/// sink and left for the walk to feed back one item at a time.
fn convert_one_value<'a, S: Sink>(
    sink: &mut S,
    stack: &mut Frames<'a>,
    reads: &'a ReadScope,
    tv: &'a TypVal,
) -> Result<(), Refused<S::Refusal>> {
    sink.before_value().map_err(Refused::Sink)?;
    match tv.v_type() {
        VAR_STRING => {
            let bytes = tv.string_ref().map_or(&[][..], |s| s.as_bytes());
            item_hook!(sink.string(bytes));
        }
        VAR_NUMBER => sink.number(tv.number_or_zero()),
        VAR_FLOAT => item_hook!(sink.float(tv.float_or_zero())),
        VAR_BLOB => sink.blob(&tv.blob_bytes()),
        VAR_FUNC => {
            let name = tv.func_name().map(|name| name.as_cstr());
            item_hook!(sink.func_start(name, c"", stack));
            sink.func_before_args(0);
            sink.func_before_self(None);
            sink.func_end();
        }
        VAR_PARTIAL => {
            let partial = tv.partial_ref();
            let fun = partial.map(partial_name);
            // When using uf_name prepend "g:" for a global function.
            let prefix = if partial.is_some_and(|pt| {
                pt.pt_name.is_none()
                    && partial_name(pt)
                        .to_bytes()
                        .first()
                        .is_some_and(u8::is_ascii_uppercase)
            }) {
                c"g:"
            } else {
                c""
            };
            item_hook!(sink.func_start(fun, prefix, stack));
            stack.0.push(Frame::Partial {
                stage: PartialStage::Args,
                partial,
            });
        }
        VAR_LIST => match tv.list_in(reads).filter(|list| !list.items().is_empty()) {
            None => sink.empty_list(),
            Some(list) => {
                let seen = Container::List(list);
                item_hook!(check_self_reference(sink, stack, seen));
                item_hook!(sink.list_start(list.items().len()));
                stack.0.push(Frame::List { list, at: 0 });
            }
        },
        VAR_BOOL => {
            let b = tv.as_bool().unwrap_or(BOOL_VAR_FALSE);
            if b == BOOL_VAR_TRUE || b == BOOL_VAR_FALSE {
                sink.bool(b == BOOL_VAR_TRUE);
            }
        }
        VAR_SPECIAL => {
            if tv.as_special() == Some(SPECIAL_VAR_NULL) {
                sink.nil();
            }
        }
        VAR_DICT => match tv.dict_in(reads).filter(|dict| !dict.is_empty()) {
            None => sink.empty_dict(),
            Some(dict) => {
                if S::READ_SPECIAL
                    && let Some(flow) = convert_special_dict(sink, stack, reads, dict)?
                {
                    item_hook!(flow);
                    return Ok(());
                }
                let seen = Container::Dict(dict);
                item_hook!(check_self_reference(sink, stack, seen));
                let used = dict.len();
                item_hook!(sink.dict_start(used));
                stack.0.push(Frame::Dict {
                    dict,
                    slot: 0,
                    todo: used,
                });
            }
        },
        VAR_UNKNOWN => return Err(Refused::Unset),
        _ => {}
    }
    Ok(())
}

/// A dictionary as the value it stands for, for the sinks that read special
/// dictionaries.
///
/// `None` says it is not special after all, and the caller emits it as an
/// ordinary one.
/// `Some(flow)` means it was handled — including the two arms that push a
/// container for the walk to drain.
fn convert_special_dict<'a, S: Sink>(
    sink: &mut S,
    stack: &mut Frames<'a>,
    reads: &'a ReadScope,
    dict: &'a Dict,
) -> Result<Option<Flow<S::Refusal>>, Refused<S::Refusal>> {
    if dict.len() != 2 {
        return Ok(None);
    }
    let Some(type_di) = dict_find(Some(dict), b"_TYPE") else {
        return Ok(None);
    };
    if type_di.di_tv.v_type() != VAR_LIST {
        return Ok(None);
    }
    let Some(val_di) = dict_find(Some(dict), b"_VAL") else {
        return Ok(None);
    };
    let found = type_di.di_tv.list_in(reads).and_then(special::kind_of);
    // A value inside the value: ask again.
    sink.before_value().map_err(Refused::Sink)?;
    let Some(found) = found else {
        return Ok(None);
    };
    let val = &val_di.di_tv;

    match found {
        Kind::Nil => sink.nil(),
        Kind::Boolean => {
            if val.v_type() != VAR_NUMBER {
                return Ok(None);
            }
            sink.bool(val.number_or_zero() != 0);
        }
        Kind::Integer => {
            // A list of four integers: a sign (nominally ±1), then the
            // number in three unsigned pieces, most significant first.
            // How many bits each piece really carries is not checked.
            let Some(parts) = val
                .list_in(reads)
                .filter(|_| val.v_type() == VAR_LIST)
                .map(List::items)
                .filter(|parts| parts.len() == 4)
            else {
                return Ok(None);
            };
            if parts.iter().any(|li| li.li_tv.v_type() != VAR_NUMBER) {
                return Ok(None);
            }
            let [sign, highest_bits, high_bits, low_bits] =
                [0, 1, 2, 3].map(|i| parts[i].li_tv.number_or_zero());
            let (Ok(highest), Ok(high), Ok(low)) = (
                u64::try_from(highest_bits),
                u64::try_from(high_bits),
                u64::try_from(low_bits),
            ) else {
                return Ok(None);
            };
            if sign == 0 {
                return Ok(None);
            }
            // The pieces are not masked, so a wide one spills into its
            // neighbour's bits.
            let number = (highest << 62) | (high << 31) | low;
            if sign > 0 {
                sink.unsigned(number);
            } else {
                sink.number(number.wrapping_neg().cast_signed());
            }
        }
        Kind::Float => {
            if val.v_type() != VAR_FLOAT {
                return Ok(None);
            }
            return Ok(Some(sink.float(val.float_or_zero())));
        }
        Kind::String => {
            if val.v_type() != VAR_LIST {
                return Ok(None);
            }
            let Some(bytes) = lines::join(val.list_in(reads)) else {
                return Ok(None);
            };
            return Ok(Some(sink.text(&bytes)));
        }
        Kind::Array => {
            if val.v_type() != VAR_LIST {
                return Ok(None);
            }
            let Some(val_list) = val.list_in(reads) else {
                // `v:_null_list`: an empty array.
                return Ok(Some(match sink.list_start(0) {
                    Flow::Go => {
                        sink.list_end();
                        Flow::Go
                    }
                    other => other,
                }));
            };
            let seen = Container::List(val_list);
            match check_self_reference(sink, stack, seen) {
                Flow::Go => {}
                other => return Ok(Some(other)),
            }
            match sink.list_start(val_list.items().len()) {
                Flow::Go => {}
                other => return Ok(Some(other)),
            }
            stack.0.push(Frame::List {
                list: val_list,
                at: 0,
            });
        }
        Kind::Map => {
            if val.v_type() != VAR_LIST {
                return Ok(None);
            }
            let Some(val_list) = val.list_in(reads).filter(|l| !l.items().is_empty()) else {
                sink.empty_dict();
                return Ok(Some(Flow::Go));
            };
            // Every item has to be a two-element list, or this is not a
            // map after all.
            for li in val_list.items() {
                if li.li_tv.v_type() != VAR_LIST
                    || li.li_tv.list_in(reads).map_or(0, |pair| pair.items().len()) != 2
                {
                    return Ok(None);
                }
            }
            let seen = Container::Pairs(val_list);
            match check_self_reference(sink, stack, seen) {
                Flow::Go => {}
                other => return Ok(Some(other)),
            }
            match sink.dict_start(val_list.items().len()) {
                Flow::Go => {}
                other => return Ok(Some(other)),
            }
            stack.0.push(Frame::Pairs {
                list: val_list,
                at: 0,
            });
        }
        Kind::Ext => {
            let Some([first, last]) = val
                .list_in(reads)
                .filter(|_| val.v_type() == VAR_LIST)
                .and_then(|l| <&[_; 2]>::try_from(l.items()).ok())
            else {
                return Ok(None);
            };
            let ext_type = first.li_tv.number_or_zero();
            let Ok(ext_type) = i8::try_from(ext_type) else {
                return Ok(None);
            };
            if first.li_tv.v_type() != VAR_NUMBER || last.li_tv.v_type() != VAR_LIST {
                return Ok(None);
            }
            let Some(bytes) = lines::join(last.li_tv.list_in(reads)) else {
                return Ok(None);
            };
            return Ok(Some(sink.ext(&bytes, ext_type)));
        }
    }
    Ok(Some(Flow::Go))
}

/// Hand everything `top` holds to `sink`, or stop where it refuses.
pub fn walk<S: Sink>(sink: &mut S, top: &TypVal) -> Result<(), Refused<S::Refusal>> {
    // Every container the walk opens stays read until it ends: the sinks
    // run no user code, and the frames borrow each container's items.
    let reads = ReadScope::new();
    let mut stack = Frames(InlineStack::new());
    walk_frames(sink, &mut stack, &reads, top)
}

fn walk_frames<'a, S: Sink>(
    sink: &mut S,
    stack: &mut Frames<'a>,
    reads: &'a ReadScope,
    top: &'a TypVal,
) -> Result<(), Refused<S::Refusal>> {
    convert_one_value(sink, stack, reads, top)?;

    while let Some(idx) = stack.0.len().checked_sub(1) {
        // By index, not by reference: converting a special map's key below
        // can push onto the stack.
        let frame = *stack.0.get_mut(idx);
        // The value this pass hands to `convert_one_value`.
        let tv: &'a TypVal = match frame {
            Frame::Dict { dict, slot, todo } => {
                if todo == 0 {
                    stack.0.pop();
                    sink.dict_end();
                    continue;
                }
                if todo != dict.len() {
                    sink.dict_next();
                }
                let mut slot = slot;
                let item = loop {
                    if let Some(item) = dict.item_at(slot) {
                        break item;
                    }
                    slot += 1;
                };
                *stack.0.get_mut(idx) = Frame::Dict {
                    dict,
                    slot: slot + 1,
                    todo: todo - 1,
                };
                // The key is read as bytes the item already knows the length
                // of: every entry of every encode passes here.
                walk_hook!(sink.dict_key(item.key()));
                sink.dict_after_key();
                &item.di_tv
            }
            Frame::List { list, at } => {
                let Some(item) = list.items().get(at) else {
                    stack.0.pop();
                    sink.list_end();
                    continue;
                };
                if at > 0 {
                    sink.list_next();
                }
                *stack.0.get_mut(idx) = Frame::List { list, at: at + 1 };
                &item.li_tv
            }
            Frame::Pairs { list, at } => {
                let Some(item) = list.items().get(at) else {
                    stack.0.pop();
                    sink.dict_end();
                    continue;
                };
                if at > 0 {
                    sink.dict_next();
                }
                // A `[key, value]` pair, checked when the frame was pushed.
                let pair = item.li_tv.list_in(reads).map_or(&[][..], List::items);
                let (Some(key), Some(value)) = (pair.first(), pair.get(1)) else {
                    unreachable!("a special map's items are checked to be pairs");
                };
                walk_hook!(sink.check_map_key(&key.li_tv));
                // The key goes through the whole walk, and may itself be a
                // container: this frame is not necessarily the top one by
                // the time it returns, which is why the advance below is
                // by index.  It also stays *un*advanced across the key, so
                // that an error raised there names this pair's index.
                convert_one_value(sink, stack, reads, &key.li_tv)?;
                sink.dict_after_key();
                *stack.0.get_mut(idx) = Frame::Pairs { list, at: at + 1 };
                &value.li_tv
            }
            Frame::Partial { stage, partial } => {
                match stage {
                    PartialStage::Args => {
                        let argv = partial.map_or(&[][..], |pt| &pt.pt_argv[..]);
                        sink.func_before_args(argv.len());
                        *stack.0.get_mut(idx) = Frame::Partial {
                            stage: PartialStage::SelfDict,
                            partial,
                        };
                        if !argv.is_empty() {
                            walk_hook!(sink.list_start(argv.len()));
                            stack.0.push(Frame::PartialArgs { argv, at: 0 });
                        }
                    }
                    PartialStage::SelfDict => {
                        *stack.0.get_mut(idx) = Frame::Partial {
                            stage: PartialStage::End,
                            partial,
                        };
                        let Some(dict) = partial
                            .and_then(|pt| pt.pt_dict.as_ref())
                            .map(|d| reads.hold(d.read()))
                        else {
                            sink.func_before_self(None);
                            continue;
                        };
                        let used = dict.len();
                        sink.func_before_self(Some(used));
                        if used == 0 {
                            sink.empty_dict();
                            continue;
                        }
                        let seen = Container::Dict(dict);
                        walk_hook!(check_self_reference(sink, stack, seen));
                        walk_hook!(sink.dict_start(used));
                        stack.0.push(Frame::Dict {
                            dict,
                            slot: 0,
                            todo: used,
                        });
                    }
                    PartialStage::End => {
                        sink.func_end();
                        stack.0.pop();
                    }
                }
                continue;
            }
            Frame::PartialArgs { argv, at } => {
                let Some(arg) = argv.get(at) else {
                    stack.0.pop();
                    sink.list_end();
                    continue;
                };
                if at > 0 {
                    sink.list_next();
                }
                *stack.0.get_mut(idx) = Frame::PartialArgs { argv, at: at + 1 };
                arg
            }
        };
        convert_one_value(sink, stack, reads, tv)?;
    }
    Ok(())
}
