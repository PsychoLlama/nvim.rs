//! Where in a value an encoder stopped.

#![forbid(unsafe_code)]

use core::ffi::CStr;

use logmsg::arg::{BytesDisplay, msg_bytes, to_bytes};
use typval::{TypVal, VAR_LIST};

use crate::sink::{Frame, Frames, PartialStage};
use crate::text;

/// The most bytes one step of the path is quoted at; a key can be any length.
const STEP_MAX: usize = 1024;

/// The value a dump refused: what was being dumped, and the path down to
/// it, "key foo, index 2, key bar".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    what: Vec<u8>,
    path: Vec<u8>,
}

impl Place {
    /// The value the walk is at, inside `path`, of the dump `what` names.
    #[cold]
    #[inline(never)]
    pub(crate) fn new(what: &CStr, path: &Frames<'_>) -> Box<Place> {
        let mut steps = Vec::new();
        for (i, frame) in path.iter().enumerate() {
            if i != 0 {
                steps.extend_from_slice(b", ");
            }
            let mut step = to_bytes(&describe(frame));
            // A message ends at a NUL, and each step is one.
            let end = step.iter().position(|&b| b == 0).unwrap_or(step.len());
            step.truncate(end.min(STEP_MAX));
            steps.extend_from_slice(&step);
        }
        if path.is_empty() {
            steps = i18n::tr!("itself").into_bytes();
        }
        Box::new(Place {
            what: what.to_bytes().to_vec(),
            path: steps,
        })
    }

    /// What was being dumped, for a message.
    pub fn what(&self) -> BytesDisplay<'_> {
        msg_bytes(&self.what)
    }

    /// The path down to the value, for a message.
    pub fn path(&self) -> BytesDisplay<'_> {
        msg_bytes(&self.path)
    }
}

/// One step of the path: which of its items the frame is at.
fn describe(frame: &Frame<'_>) -> String {
    match *frame {
        Frame::Dict { dict, slot, .. } => {
            // The key handed out last: the slot before the one the walk
            // looks at next.
            let key = dict
                .item_at(slot.saturating_sub(1))
                .map_or(&[][..], |item| item.key());
            let key = text::string(&TypVal::string_from(key)).bytes;
            i18n::tr!("key {}", msg_bytes(&key))
        }
        Frame::List { list, at } | Frame::Pairs { list, at } => {
            let items = list.items();
            // The item handed out last: one back from the cursor, or the
            // last one once the walk has run off the end.
            let cur = at
                .checked_sub(1)
                .map(|back| back.min(items.len().saturating_sub(1)));
            let idx = cur.unwrap_or(0);
            let pairs = matches!(frame, Frame::Pairs { .. });
            let pair_key = cur.filter(|_| pairs).and_then(|at| {
                // A special map's item is a `[key, value]` pair, so the path
                // can name the key as well.
                let pair = &items[at].li_tv;
                if pair.v_type() != VAR_LIST {
                    return None;
                }
                let held = pair.list_ref()?;
                let key = text::echo(&held.items().first()?.li_tv).bytes;
                drop(held);
                Some(key)
            });
            match pair_key {
                None => i18n::tr!("index {}", idx),
                Some(key) => {
                    i18n::tr!("key {} at index {} from special map", msg_bytes(&key), idx)
                }
            }
        }
        Frame::Partial { stage, .. } => match stage {
            PartialStage::Args => unreachable!("a partial's frame is past its name"),
            PartialStage::SelfDict => i18n::tr!("partial"),
            PartialStage::End => i18n::tr!("partial self dictionary"),
        },
        Frame::PartialArgs { at, .. } => {
            i18n::tr!("argument {}", at.saturating_sub(1))
        }
    }
}
