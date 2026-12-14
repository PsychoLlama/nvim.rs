//! Matching the typeahead against the mapping table.
//!
//! [`handle_mapping`] is the heart of it: it walks the maphash bucket for the
//! first typeahead byte looking for the longest mapping whose LHS is a prefix
//! of what is buffered, decides between waiting for more input and giving up
//! (`'timeout'`/`'timeoutlen'`), and on a match replaces the LHS with the RHS
//! in the typeahead.

#![forbid(unsafe_code)]

use super::*;
use crate::input::cmdatom::atom_map_start;
use crate::keycodes::ModMask;
use crate::keycodes::{KE_IGNORE, KE_PLUG, KE_SNR, key_escape};
use crate::mapping::MapStr;
use crate::mapping::langmap_char;
use crate::mbyte::Codepoint;
use crate::mbyte::MB_MAXBYTES;
use crate::mbyte::{char_at, encode_char};
use crate::normal::{set_visual_select, visual_active, visual_select};
use crate::option::vars::P_LANGMAP;
use crate::types::{Failed, Key};
use core::ffi::c_int;

/// Whether C's `LANGMAP_ADJUST` maps keys through `'langmap'` now: the
/// half of the macro that does not depend on the key, which nothing in a
/// mapping walk changes -- so the walk asks once, not per typeahead byte
/// per candidate mapping.
///
/// `'langmap'` only applies to *typed* keys, and `'langremap'` decides
/// whether it also applies to the result of a mapping. `maplen` is the
/// typeahead's.
fn langmap_applies(maplen: c_int) -> bool {
    // `first_byte` and not the projecting `p_langmap(|value| ...)` reader:
    // the projection has to find the value's NUL to hand out a `&CStr`, and
    // asking that here cost 616 M instructions on `inbench` (`mapresolve`
    // +24%). This is upstream's `*p_langmap`.
    P_LANGMAP.first_byte() != 0
        && (p_lrm()
            || if VGETC_BUSY.get() != 0 {
                maplen == 0
            } else {
                KEY_TYPED.get()
            })
        && !KEY_STUFFED.get()
}

/// The other half of `LANGMAP_ADJUST`: character `c` through `'langmap'`,
/// for a key [`langmap_applies`] said it applies to. Below 256 that is the
/// byte table, which is all an ASCII walk ever asks.
#[inline(always)]
fn langmap_map(c: Codepoint) -> Codepoint {
    match c.as_byte() {
        Some(byte) => Codepoint::byte(LANGMAP_MAPCHAR.with(|map| map[usize::from(byte)])),
        None => langmap_char(c),
    }
}

/// The next character of `bytes` from `*at`, a typeahead or an LHS in the
/// escaped-`K_SPECIAL` form, and `*at` moved past it: upstream's
/// `char_iter`.
///
/// The end of the slice (or a NUL) answers 0. With `raw` set, or at a byte
/// that does not lead a multibyte sequence, the answer is the byte. A
/// sequence cut short by the end answers 0, so the caller can ask for more
/// input; one that does not decode answers its first byte, alone. A
/// `K_SPECIAL KS_SPECIAL KE_FILLER` inside a sequence stands for its byte
/// 0x80, as `vgetc` reads it. Combining characters come one at a time.
#[inline(always)]
fn char_iter(bytes: &[u8], at: &mut usize, raw: bool) -> Codepoint {
    let c = bytes.get(*at).copied().unwrap_or(0);
    // Only 0xC0..=0xFD lead a sequence.
    if c == 0 || raw || c < 0xC0 {
        if c != 0 {
            *at += 1;
        }
        return Codepoint::byte(c);
    }
    char_iter_multibyte(bytes, at, c)
}

/// How many leading bytes of `typed` (through `map`, the 'langmap' byte
/// table, when given) equal those of `keys` while each typed byte is ASCII
/// and each LHS byte leads no sequence, and whether the run ended at a
/// difference rather than at a byte [`char_iter`] has to look at.
#[inline(always)]
fn ascii_run(typed: &[u8], keys: &[u8], map: Option<&[u8; 256]>) -> (usize, bool) {
    for (run, (&typed, &key)) in typed.iter().zip(keys).enumerate() {
        if typed == 0 || typed >= 0x80 || key >= 0xC0 {
            return (run, false);
        }
        let typed = map.map_or(typed, |map| map[usize::from(typed)]);
        if typed != key {
            return (run, true);
        }
    }
    (typed.len().min(keys.len()), false)
}

/// [`char_iter`] at a byte that leads a multibyte sequence.
#[cold]
fn char_iter_multibyte(bytes: &[u8], at: &mut usize, lead: u8) -> Codepoint {
    let byte = |i: usize| bytes.get(i).copied().unwrap_or(0);
    let mblen = usize::from(UTF8LEN_TAB[usize::from(lead)]);
    if mblen < 2 {
        *at += 1;
        return Codepoint::byte(lead);
    }
    let mut buf = [0u8; 8];
    buf[0] = lead;
    let mut it = *at;
    let mut filled = 1;
    loop {
        it += 1;
        buf[filled] = byte(it);
        if buf[filled] == K_SPECIAL {
            // Must be K_SPECIAL KS_SPECIAL KE_FILLER: skip the two.
            it += 1;
            if byte(it) == 0 {
                break;
            }
            it += 1;
            if byte(it) == 0 {
                break;
            }
        }
        if buf[filled] == 0 {
            break;
        }
        filled += 1;
        if filled >= mblen {
            break;
        }
    }
    if filled != mblen {
        // Cut short: a 0 asks for more.
        *at = it;
        return Codepoint::NUL;
    }
    let c = char_at(&buf[..mblen]);
    if c == Codepoint::byte(lead) {
        // Not valid UTF-8: the first byte alone.
        *at += 1;
    } else {
        *at = it + 1;
    }
    c
}

/// Replace `slen` bytes at `offset` in the typeahead with `string`.
///
/// `offset + slen` must be within the typeahead.
pub(crate) fn put_string_in_typebuf(
    offset: c_int,
    slen: c_int,
    string: &[u8],
) -> Result<(), Failed> {
    let new_slen = c_int::try_from(string.len()).expect("a key is a few bytes");
    let extra = new_slen - slen;
    if extra < 0 {
        // Remove the matched characters, taking care of tb_noremap.
        del_typebuf(-extra, offset);
    } else if extra > 0 {
        // Insert the extra space we need.
        let from = usize::try_from(slen).expect("a positive length");
        ins_typebuf(&string[from..], Remap::Yes, offset, false, false)?;
    }
    // The storage may have moved under the delete or the insert; the copy
    // goes to wherever the bytes are now.
    typeahead().set_bytes(offset, string);
    Ok(())
}

/// Whether the typeahead starts with a key that Insert-mode completion uses,
/// including the form with a Ctrl modifier. During completion started by
/// `complete()` keys are mapped as usual.
pub(crate) fn at_ins_compl_key() -> bool {
    let tb = typeahead();
    let mut c = Key::byte(tb.byte(0));

    if tb.len() > 3
        && tb.byte(0) == K_SPECIAL
        && tb.byte(1) == KS_MODIFIER
        && ModMask::from_byte(tb.byte(2)).has(ModMask::CTRL)
    {
        c = Key::ctrl(tb.byte(3));
    }
    !ctrl_x_mode_eval()
        && ((ctrl_x_mode_not_default() && vim_is_ctrl_x_key(c))
            || (compl_status_local() && (c == Key::ctrl(b'N') || c == Key::ctrl(b'P'))))
}

/// Fold a modifier at the front of the typeahead into the key it modifies,
/// where a single code stands for the combination.
///
/// Looks at offsets 0 through `max_offset - 1`. Answers how many bytes the
/// replacement occupies, 0 when nothing changed, or `Err` when it did not
/// fit (the message is out).
pub(crate) fn check_simplify_modifier(max_offset: c_int) -> Result<usize, Failed> {
    // Terminal mode wants the full modifiers, so that the key can be
    // encoded for the child process.
    if STATE.get() & MODE_TERMINAL != 0 || NO_REDUCE_KEYS.get() > 0 {
        return Ok(0);
    }

    for offset in 0..max_offset {
        let tb = typeahead();
        if offset + 3 >= tb.len() {
            break;
        }
        if tb.byte(offset) != K_SPECIAL || tb.byte(offset + 1) != KS_MODIFIER {
            continue;
        }

        // A modifier that was not used for a mapping: apply it to the
        // ASCII key. Shift would already have been applied.
        let mut modifier = ModMask::from_byte(tb.byte(offset + 2));
        let c = Key::byte(tb.byte(offset + 3));
        let new_c = merge_modifiers(c, &mut modifier);
        if new_c == c {
            continue;
        }

        if offset == 0 {
            // At the start: remember the character and mod_mask from
            // before the merge. In some cases -- at the hit-return
            // prompt, say -- they are put back into the typeahead.
            VGETC_CHAR.set(c);
            VGETC_MOD_MASK.set(ModMask::from_byte(tb.byte(2)));
        }

        let mut new_string = [0u8; MB_MAXBYTES];
        let len = match new_c.codepoint() {
            None => {
                new_string[..3].copy_from_slice(&key_escape(new_c));
                3
            }
            Some(c) => encode_char(c, &mut new_string),
        };
        let new_string = &new_string[..len];

        // The offsets below are within the typeahead: `offset + 3` was just
        // tested against its length.
        let ok = if modifier.is_empty() {
            // The whole three-byte prefix plus the key becomes the key.
            put_string_in_typebuf(offset, 4, new_string)
        } else {
            // Some of the modifier is left over; keep the prefix.
            tb.set_byte(offset + 2, modifier.byte());
            put_string_in_typebuf(offset + 3, 1, new_string)
        };
        return ok.map(|()| len);
    }
    Ok(0)
}

/// A mapping the walk is considering: where it is, and the two flags the
/// walk compares against later candidates.
#[derive(Copy, Clone, Debug)]
struct Candidate {
    at: MapAt,
    nowait: bool,
    mode: c_int,
}

/// What the maphash walk found.
#[derive(Debug)]
struct MapSearch {
    /// The best candidate, or `None` when there is none.
    mp: Option<Candidate>,
    /// The match length in typeahead bytes, or `KEYLEN_PART_MAP` when a
    /// longer mapping might still match once more is typed.
    keylen: c_int,
    /// The LHS length of the longest *full* match.
    mp_match_len: c_int,
    /// How many typeahead bytes that match took: not its LHS length when
    /// 'langmap' made a character of one length stand for one of another.
    tb_match_len: c_int,
    /// The longest prefix any non-matching entry agreed on, which is how far
    /// `check_simplify_modifier` has to look.
    max_mlen: c_int,
}

/// The first key of the typeahead, as the maphash walk matches it.
#[derive(Debug)]
struct FirstKey {
    /// The character, through 'langmap' where it applies; `K_SPECIAL` for a
    /// special key.
    c: Codepoint,
    /// The first byte of the character's encoding, which picks the bucket.
    b: u8,
    /// How many typeahead bytes it took.
    len: usize,
    /// How many bytes after it are not subject to 'langmap': the two that
    /// follow a `K_SPECIAL`.
    nolmaplen: c_int,
}

/// Read the first key of the typeahead, or `None` when it is the start of a
/// multibyte character whose rest has not arrived yet.
fn first_key(langmap: bool) -> Option<FirstKey> {
    let b = typeahead().byte(0);
    if b == K_SPECIAL {
        return Some(FirstKey {
            c: Codepoint::byte(K_SPECIAL),
            b,
            len: 1,
            nolmaplen: 2,
        });
    }
    let mut len = 0;
    let c = typeahead().with_valid(|bytes, _| char_iter(bytes, &mut len, false));
    if c.is_nul() {
        return None;
    }
    let mut key = FirstKey {
        c,
        b,
        len,
        nolmaplen: 0,
    };
    if langmap && STATE.get() & (MODE_CMDLINE | MODE_INSERT) == 0 && get_real_state() != MODE_SELECT
    {
        key.c = langmap_map(c);
        if key.c != c {
            // Mapped by 'langmap': the bucket is the new character's.
            let mut encoded = [0u8; 8];
            encode_char(key.c, &mut encoded);
            key.b = encoded[0];
        }
    }
    Some(key)
}

/// [`ascii_run`] of the typeahead from `tb_at` against `keys`, through
/// the 'langmap' byte table when `langmap` says it applies.
#[inline(always)]
fn ascii_run_from(tb: &[u8], tb_at: usize, keys: &[u8], langmap: bool) -> (usize, bool) {
    let typed = &tb[tb_at.min(tb.len())..];
    if langmap {
        LANGMAP_MAPCHAR.with(|map| ascii_run(typed, keys, Some(map)))
    } else {
        ascii_run(typed, keys, None)
    }
}

/// How far `tb` (from `tb_at`) and `lhs` (from `key_at`) agree, each in its
/// own bytes, walking both a character at a time as upstream does: the
/// typeahead through 'langmap' when `langmap` says it applies (and merging
/// a pending CTRL would not make another character), the bytes after a
/// K_SPECIAL as they are. `nomap` is how many raw bytes are still due
/// (`FirstKey::nolmaplen` for the first key). ASCII stretches go a run at a
/// time (`ascii_run`).
fn agreement(
    tb: &[u8],
    lhs: &[u8],
    mut tb_at: usize,
    mut key_at: usize,
    mut nomap: c_int,
    langmap: bool,
) -> (usize, usize) {
    let mut modifiers = ModMask::NONE;
    // Upstream keeps `modifiers == 1` as the marker for "the byte after this
    // one is the modifier byte", which is not a modifier bit at all (they
    // start at 0x02); it is a separate flag here.
    let mut modifier_next = false;
    let (mut lhs_agreed, mut tb_agreed) = (key_at, tb_at);
    loop {
        // ASCII keys against LHS bytes that lead no sequence, outside a
        // K_SPECIAL triple and with no modifier pending: `char_iter` would
        // answer every such byte as it is.
        if nomap == 0 && !modifier_next && modifiers == ModMask::NONE {
            let (run, differs) = ascii_run_from(tb, tb_at, &lhs[key_at..], langmap);
            if run > 0 {
                tb_at += run;
                key_at += run;
                (lhs_agreed, tb_agreed) = (key_at, tb_at);
            }
            if differs {
                break;
            }
        }
        // The typeahead byte(s) after a K_SPECIAL are taken as they are, and
        // so are the LHS's.
        let raw = nomap > 0;
        let mut c2 = char_iter(tb, &mut tb_at, raw);
        if c2.is_nul() {
            break;
        }
        if raw {
            // A raw read is a byte.
            let byte = c2.as_byte().unwrap_or(0);
            if nomap == 2 && byte == KS_MODIFIER {
                modifier_next = true;
            } else if nomap == 1 && modifier_next {
                modifiers = ModMask::from_byte(byte);
            }
            nomap -= 1;
        } else {
            if c2 == Codepoint::byte(K_SPECIAL) {
                nomap = 2;
            } else if langmap
                && (!modifiers.has(ModMask::CTRL)
                    || merge_modifiers(Key::from_code(c2), &mut modifiers) == Key::from_code(c2))
            {
                // Only apply 'langmap' when merging the modifiers into the key
                // would not produce another character, so that 'langmap'
                // behaves the same in different terminals and GUIs. (Only
                // CTRL merges into anything, and `modifiers` is reset below
                // whatever the merge left in it.)
                c2 = langmap_map(c2);
            }
            modifiers = ModMask::NONE;
            modifier_next = false;
        }
        if char_iter(lhs, &mut key_at, raw) != c2 {
            break;
        }
        (lhs_agreed, tb_agreed) = (key_at, tb_at);
    }
    (lhs_agreed, tb_agreed)
}

/// Walk the maphash buckets for `first` looking for the longest mapping whose
/// LHS is a prefix of the typeahead.
///
/// Both are walked a character at a time, so 'langmap' can make a typed
/// character stand for one of another length. The longest *full* match is
/// remembered, but a full match is only accepted when nothing partly
/// matches — which is what lets `aa` and `aaa` both be mapped. `waited` is
/// whether the wait for more input already timed out.
fn search_maphash(
    keylen: c_int,
    waited: bool,
    local_state: c_int,
    is_plug_map: bool,
    first: FirstKey,
    langmap: bool,
) -> MapSearch {
    let mut found = MapSearch {
        mp: None,
        keylen,
        mp_match_len: 0,
        tb_match_len: 0,
        max_mlen: 0,
    };
    // Nothing in the walk changes the typeahead: read it once.
    let maplen = typeahead().maplen();
    let nolmaplen = first.nolmaplen;

    let mut mp_match: Option<Candidate> = None;
    // Buffer-local mappings first, then the global ones; each bucket newest
    // first, as upstream's lists run. The typeahead is lent for the walk,
    // which runs no user code.
    let partial = typeahead().with_valid(|tb, noremaps| {
        // Lengths stay `usize` through the walk, which rejects nearly every
        // candidate: `found` takes the last LHS length and the longest
        // agreement once it is over, as upstream's `keylen` and `max_mlen`
        // end up.
        let mut last_keylen = None;
        let mut max_agreed = 0;
        // A first key that is one ASCII byte is compared as that byte: it
        // is what `char_iter` would answer for an LHS byte equal to it.
        let first_ascii = (first.len == 1)
            .then(|| first.c.as_byte())
            .flatten()
            .filter(|b| *b < 0x80);
        let partial = with_maphash_lists(local_state, first.b, |hash, lists| {
            for (table, list) in lists {
                for (index, mp) in list.iter().enumerate().rev() {
                    let lhs = mp.m_keys.as_bytes();
                    // Only consider an entry whose first character matches
                    // and that is for the current state. Skip `:lmap`
                    // mappings when keys were mapped.
                    let mut key_at = 0;
                    let first_matches = match first_ascii {
                        Some(byte) => {
                            key_at = 1;
                            lhs.first() == Some(&byte)
                        }
                        None => char_iter(lhs, &mut key_at, false) == first.c,
                    };
                    if !first_matches
                        || mp.m_mode & local_state == 0
                        || (mp.m_mode & MODE_LANGMAP != 0 && maplen != 0)
                    {
                        continue;
                    }

                    // How far this mapping and the typeahead agree. Most
                    // candidates end at a difference in the first ASCII run,
                    // checked here before the walk's state is set up.
                    let tb_at = first.len;
                    let (run, differs) = if nolmaplen == 0 {
                        ascii_run_from(tb, tb_at, &lhs[key_at..], langmap)
                    } else {
                        (0, false)
                    };
                    let (lhs_agreed, tb_agreed) = if differs {
                        (key_at + run, tb_at + run)
                    } else {
                        agreement(tb, lhs, tb_at + run, key_at + run, nolmaplen, langmap)
                    };
                    // A full match is the whole LHS; a partial one is the
                    // whole typeahead agreeing with a longer mapping.
                    last_keylen = Some(lhs.len());
                    if lhs_agreed != lhs.len() && !(tb_agreed == tb.len() && lhs_agreed < lhs.len())
                    {
                        // No match; a termcode may still match at the next
                        // character, so remember how far this one agreed.
                        max_agreed = max_agreed.max(lhs_agreed);
                        continue;
                    }
                    found.keylen = c_int::try_from(lhs.len()).expect("a short LHS");
                    let mlen = c_int::try_from(lhs_agreed).expect("a short LHS");
                    let tb_mlen = c_int::try_from(tb_agreed).expect("a short typeahead");

                    // When only script-local mappings are allowed, the
                    // mapping has to start with K_SNR.
                    let snr = || matches!(mp.keys(), [K_SPECIAL, KS_EXTRA, KE_SNR, ..]);
                    if noremaps[0] == RM_SCRIPT && !snr() {
                        continue;
                    }

                    // Skip the entry when one of the typed keys may not be
                    // remapped.
                    let matched = usize::try_from(tb_mlen).expect("a positive length");
                    let blocked = noremaps[..matched]
                        .iter()
                        .any(|&flags| flags & (RM_NONE | RM_ABBR) != 0);
                    if !is_plug_map && blocked {
                        continue;
                    }

                    let here = Candidate {
                        at: MapAt::new(table, hash, index, mp),
                        nowait: mp.m_nowait,
                        mode: mp.m_mode,
                    };
                    if mlen < found.keylen {
                        // `<nowait>` is order-dependent, and upstream is the
                        // same: `mp_match` is only set by an *earlier*
                        // iteration of this walk, and `map_add` pushes each
                        // new mapping to the front of its bucket. So a
                        // `<nowait>` mapping only cuts the wait short when it
                        // was defined *after* the longer candidate it is
                        // ambiguous with. Measured both ways -- see the
                        // divergence docket, O-B13-1.
                        if !waited && !mp_match.is_some_and(|m| m.nowait) {
                            // Stop at a partial match and wait for more
                            // input.
                            found.keylen = KEYLEN_PART_MAP;
                            found.mp = Some(here);
                            return true;
                        }
                    } else if found.keylen > found.mp_match_len
                        || (found.keylen == found.mp_match_len
                            && mp_match.is_some_and(|m| m.mode & MODE_LANGMAP == 0)
                            && mp.m_mode & MODE_LANGMAP != 0)
                    {
                        // A longer match, or a langmap one at the same
                        // length.
                        mp_match = Some(here);
                        found.mp_match_len = found.keylen;
                        found.tb_match_len = tb_mlen;
                    }
                }
            }
            false
        });
        if !partial && let Some(keylen) = last_keylen {
            found.keylen = c_int::try_from(keylen).expect("a short LHS");
        }
        let max_agreed = c_int::try_from(max_agreed).expect("a short LHS");
        found.max_mlen = found.max_mlen.max(max_agreed);
        partial
    });
    if partial {
        return finish_search(found, mp_match);
    }

    found.mp = None; // the lists are exhausted
    finish_search(found, mp_match)
}

/// With no partial match, the longest full match is the answer.
fn finish_search(mut found: MapSearch, mp_match: Option<Candidate>) -> MapSearch {
    if found.keylen != KEYLEN_PART_MAP && mp_match.is_some() {
        found.mp = mp_match;
        found.keylen = found.tb_match_len;
    }
    found
}

/// What [`apply_mapping`] reads off the mapping it applies, copied out
/// before anything runs: evaluating an `<expr>` mapping can invoke a function
/// that redefines the mapping, which deletes it.
#[derive(Debug)]
struct Applied {
    mode: c_int,
    noremap: Remap,
    silent: bool,
    /// The expression of an `<expr>` mapping.
    expr: Option<MapExpr>,
    /// The RHS of any other.
    rhs: MapStr,
    /// The LHS spellings the inserted text is compared with: this one, cut
    /// to the `keylen` bytes the typeahead matched (with its NUL when that
    /// is longer, as `strncmp` compares), and the twin's whole, if there is
    /// one.
    keys: Vec<u8>,
    alt_keys: Option<Vec<u8>>,
    /// The whole LHS, the label of the composite a typed mapping opens.
    lhs: Vec<u8>,
}

impl Applied {
    /// Whether `text` starts with one of the two LHS spellings.
    fn starts_with_lhs(&self, text: &MapStr) -> bool {
        let text = text.as_bytes_with_nul();
        let starts_with = |lhs: &[u8]| lhs.len() <= text.len() && text[..lhs.len()] == *lhs;
        starts_with(&self.keys) || self.alt_keys.as_deref().is_some_and(starts_with)
    }
}

/// Replace a matched mapping's LHS in the typeahead with its RHS.
///
/// Answers [`MapResult::Retry`] so that the RHS is matched against the
/// mapping table in turn, or [`MapResult::Fail`]. `at` names a mapping that matched
/// `keylen` bytes of the typeahead, and `mapdepth` is the caller's count of
/// the mappings applied since the last typed key.
fn apply_mapping(at: MapAt, keylen: c_int, mapdepth: &mut c_int, advance: bool) -> MapResult {
    let applied = at.with(|tables, mp| {
        // Upstream `strncmp`s `keylen` bytes, the typeahead's match length:
        // more than the LHS when 'langmap' made a longer typed character
        // stand for a shorter one, and then the NUL counts. Only a `:map`
        // asks, so a `:noremap` copies nothing.
        let compares = mp.m_noremap == Remap::Yes;
        let keys = mp.keys();
        let keys_with_nul = mp.m_keys.as_bytes_with_nul();
        Applied {
            mode: mp.m_mode,
            noremap: mp.m_noremap,
            silent: mp.m_silent,
            expr: mp.m_expr.then(|| MapExpr::of(mp)),
            rhs: if mp.m_expr {
                MapStr::empty()
            } else {
                mp.m_rhs.str.clone()
            },
            keys: if compares {
                keys_with_nul[..keys_with_nul
                    .len()
                    .min(usize::try_from(keylen).unwrap_or(0))]
                    .to_vec()
            } else {
                Vec::new()
            },
            alt_keys: tables
                .twin_keys(false, mp)
                .filter(|_| compares)
                .map(|keys| keys.as_bytes().to_vec()),
            lhs: keys.to_vec(),
        }
    });
    // The match ran no user code, so the mapping is still there.
    let Some(applied) = applied else {
        return MapResult::Fail;
    };
    let tb = typeahead();

    // Write the keys to the script file(s). Note that `:lmap` mappings
    // are written *after* being applied. #5658
    if keylen > tb.maplen() && applied.mode & MODE_LANGMAP == 0 {
        // A copy: recording them reaches `'scriptout'` and the swap files.
        let typed = usize::try_from(keylen - tb.maplen()).expect("a positive length");
        gotchars(tb.copy_out(tb.maplen(), typed).as_slice());
        // A typed key sequence resolved this mapping (not a nested
        // expansion, whose keys come from another mapping): open its
        // composite.
        atom_map_start(&applied.lhs, !advance);
    }

    CMD_SILENT.set(tb.silent() > 0);
    del_typebuf(keylen, 0); // remove the mapped keys

    // The depth check catches `:map x y` plus `:map y x`.
    *mapdepth += 1;
    if OptInt::from(*mapdepth) >= p_mmd() {
        emsg(gettext(E_RECURSIVE_MAPPING));
        if STATE.get() & MODE_CMDLINE != 0 {
            redrawcmdline();
        } else {
            setcursor();
        }
        flush_buffers(FLUSH_MINIMAL);
        *mapdepth = 0; // for the next one
        return MapResult::Fail;
    }

    // In Select mode with a Visual-mode mapping: switch to Visual mode
    // for the duration, and append K_SELECT to switch back.
    if visual_active() && visual_select() && applied.mode & MODE_VISUAL != 0 {
        set_visual_select(false);
        let _ = ins_typebuf(K_SELECT_STRING.to_bytes(), Remap::No, 0, true, false);
    }

    // `:map <expr>`: the RHS is an expression to evaluate.
    let evaluated = if let Some(expr) = &applied.expr {
        let save_vgetc_busy = VGETC_BUSY.get();
        let save_may_garbage_collect = MAY_GARBAGE_COLLECT.get();
        let prev_did_emsg = DID_EMSG.get();

        VGETC_BUSY.set(0);
        MAY_GARBAGE_COLLECT.set(false);

        let mut map_str = eval_map_expr(expr, Key::NUL);

        if map_str.as_ref().is_none_or(MapStr::is_empty) {
            if prev_did_emsg != DID_EMSG.get() {
                // An error was displayed and the expression answered
                // nothing: generate a <Nop> so that a redraw can happen.
                let nop = [K_SPECIAL, KS_EXTRA, KE_IGNORE];
                map_str = Some(MapStr::new(&nop));
                if STATE.get() & MODE_CMDLINE != 0 {
                    // Redraw the command below the error.
                    MSG_DIDOUT.set(true);
                    MSG_ROW.set(MSG_ROW.get().max(CMDLINE_ROW.get()));
                    redrawcmd();
                }
            } else if STATE.get() & (MODE_NORMAL | MODE_INSERT) != 0 {
                // Otherwise just put the cursor back.
                setcursor();
            }
        }

        VGETC_BUSY.set(save_vgetc_busy);
        MAY_GARBAGE_COLLECT.set(save_may_garbage_collect);
        map_str
    } else {
        None
    };
    let map_str = if applied.expr.is_some() {
        evaluated.as_ref()
    } else {
        Some(&applied.rhs)
    };

    // Insert the RHS into the typeahead. When the LHS is a prefix of the
    // RHS the first character is not remapped (but abbreviations still
    // apply); when m_noremap says so, none of it is.
    let inserted = if let Some(map_str) = map_str {
        // A LANGMAP mapping's keys were not recorded above, so they are
        // recorded here instead. The mode is the copy taken before the
        // expression ran, which may have deleted the mapping.
        if keylen > tb.maplen() && applied.mode & MODE_LANGMAP != 0 {
            gotchars(map_str.as_bytes());
        }

        // Whether the RHS starts with the LHS, which is what decides
        // between remapping all of it and skipping the first byte; upstream
        // only asks for a `:map` -- for a `:noremap` the two `strncmp`s are
        // skipped, and `mapresolve` notices.
        let noremap = if applied.noremap != Remap::Yes {
            applied.noremap
        } else if applied.starts_with_lhs(map_str) {
            Remap::Skip
        } else {
            Remap::Yes
        };

        ins_typebuf(
            map_str.as_bytes(),
            noremap,
            0,
            true,
            CMD_SILENT.get() || applied.silent,
        )
    } else {
        Err(Failed)
    };

    if inserted.is_err() {
        MapResult::Fail
    } else {
        MapResult::Retry
    }
}

/// Handle mappings at the front of the typeahead buffer.
///
/// Answers [`MapResult::Retry`] when something was mapped (the RHS has to be
/// matched again, for a recursive mapping), [`MapResult::Get`] when nothing
/// mapped and the typeahead has a character to hand out,
/// [`MapResult::NoMatch`] when more input is needed to decide, and
/// [`MapResult::Fail`] on failure.
///
/// `keylenp` is the match length, in and out; `timedout` is whether the wait
/// for more input timed out; `mapdepth` counts the mappings applied since
/// the last typed key.
pub(crate) fn handle_mapping(
    keylenp: &mut c_int,
    timedout: bool,
    mapdepth: &mut c_int,
    advance: bool,
) -> MapResult {
    let mut keylen = *keylenp;
    let local_state = get_real_state();
    let tb = typeahead();

    // Typeahead starting with <Plug> is remapped even by a `noremap`
    // mapping: it can only have come from a mapping in the first place.
    let is_plug_map =
        tb.len() >= 3 && tb.byte(0) == K_SPECIAL && tb.byte(1) == KS_EXTRA && tb.byte(2) == KE_PLUG;

    // The first byte; 'langmap' may change it below.
    let mut tb_b1 = tb.byte(0);

    // Don't look for mappings when
    // - `NO_MAPPING` is set: mappings are disabled, e.g. for CTRL-V;
    // - this byte may not be remapped;
    // - 'paste' is set and we are in Insert or Cmdline mode;
    // - a hit-return prompt is up and CR or space was typed;
    // - a --More-- prompt is up;
    // - we are in CTRL-X mode and this is a key that mode uses.
    let mappable = NO_MAPPING.get() == 0
        && (NO_ZERO_MAPPING.get() == 0 || tb_b1 != b'0')
        && (tb.maplen() == 0 || is_plug_map || tb.noremap(0) & (RM_NONE | RM_ABBR) == 0)
        && !(p_paste() && STATE.get() & (MODE_INSERT | MODE_CMDLINE) != 0)
        && !(STATE.get() == MODE_HITRETURN && (tb_b1 == b'\r' || tb_b1 == b' '))
        && STATE.get() != MODE_ASKMORE
        && !at_ins_compl_key();

    let mut mp: Option<Candidate> = None;
    let mut mp_match_len = 0;
    let mut tb_match_len = 0;
    let mut max_mlen = 0;
    if mappable {
        // 'langmap' state does not change during the walk: read it once.
        let langmap = langmap_applies(tb.maplen());
        let Some(first) = first_key(langmap) else {
            // The first character is not all here yet.
            if timedout {
                *keylenp = 0;
                return MapResult::Get;
            }
            *keylenp = KEYLEN_PART_KEY;
            return MapResult::NoMatch;
        };
        tb_b1 = first.b;
        let found = search_maphash(keylen, timedout, local_state, is_plug_map, first, langmap);
        mp = found.mp;
        keylen = found.keylen;
        mp_match_len = found.mp_match_len;
        tb_match_len = found.tb_match_len;
        max_mlen = found.max_mlen;
    }

    if (mp.is_none() || max_mlen > mp_match_len) && keylen != KEYLEN_PART_MAP {
        // No mapping matched, or one matched but a non-matching entry
        // agreed on at least as much: try folding the modifier into the
        // key, where mappings are allowed at all.
        if NO_MAPPING.get() == 0 || ALLOW_KEYS.get() != 0 {
            if tb_b1 == K_SPECIAL && (tb.len() < 2 || (tb.byte(1) == KS_MODIFIER && tb.len() < 4)) {
                // An incomplete modifier sequence: it is not yet possible
                // to decide whether to simplify.
                keylen = KEYLEN_PART_KEY;
            } else {
                let Ok(len) = check_simplify_modifier(max_mlen + 1) else {
                    return MapResult::Fail; // ins_typebuf() failed
                };
                keylen = c_int::try_from(len).expect("a key is a few bytes");
            }
        } else {
            keylen = 0;
        }

        if keylen == 0 && mp.is_none() {
            // No simplification and no mapping at all: hand out the
            // character in the typeahead as it stands.
            *keylenp = keylen;
            return MapResult::Get;
        }
        if keylen > 0 {
            // Keys were simplified; match the result again.
            *keylenp = keylen;
            return MapResult::Retry;
        }
        if keylen < 0 {
            // An incomplete key sequence: get some more characters.
            debug_assert!(keylen == KEYLEN_PART_KEY);
        } else {
            debug_assert!(mp.is_some());
            keylen = tb_match_len;
        }
    }

    *keylenp = keylen;
    match mp {
        // A non-negative `keylen` only survives the block above with a
        // mapping to apply; the `else` is the `KEYLEN_PART_*` cases.
        Some(mp) if keylen >= 0 && keylen <= tb.len() => {
            apply_mapping(mp.at, keylen, mapdepth, advance)
        }
        _ => MapResult::NoMatch,
    }
}
