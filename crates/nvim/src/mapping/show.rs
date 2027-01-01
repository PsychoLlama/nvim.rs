//! Listing mappings: `:map` output and command-line completion.
//!
//! [`showmap`] prints one mapping in the four-column `:map` form.
//! [`translate_mapping`] is the same rendering for completion, which
//! [`expand_mappings`] runs over the whole table for `:map <Tab>`.

#![forbid(unsafe_code)]

use super::*;
use crate::cmdexpand::Scored;
use crate::cmdexpand::defs::Detail;
use crate::cmdexpand::defs::ExpandContext;
use crate::cmdexpand::fuzzy_sorted;
use crate::cstr;
use crate::ex_docmd::cmdmod_filters_out;
use crate::input::Remap;
use crate::keycodes::ModMask;
use crate::keycodes::{SpecialKey, key_unescape};
use crate::lua::executor::funcref_description;
use crate::mbyte::Codepoint;
use crate::memory::XString;
use crate::message::msg_put_ascii;
use crate::option::defs::CpoFlag;
use crate::state::MAP_ALL_MODES;
use crate::strings::has_char;
use crate::types::CmdIdx;
use crate::types::Key;
use crate::winlayer::Buf;
use core::ffi::{CStr, c_int};

/// Which mappings a `:map` or `:abbreviate` completion offers.
#[derive(Copy, Clone, Debug)]
pub(crate) struct MapNames {
    /// The modes to list.
    modes: c_int,
    /// Abbreviations rather than mappings.
    abbr: bool,
    /// Whether `<buffer>` was given.
    buffer: bool,
}

impl MapNames {
    /// What `:map` and `:map!` list between them: every mode's mappings.
    const ALL: MapNames = MapNames {
        modes: MAP_ALL_MODES,
        abbr: false,
        buffer: false,
    };
}

/// Print one mapping in `:map`'s four columns: modes, LHS, flags, RHS.
///
/// `local` marks a buffer-local mapping with `@`.
pub(crate) fn showmap(mp: &MapBlock, local: bool) {
    let rhs = &mp.m_rhs;
    let filtered = cmdmod_filters_out(mp.m_keys.as_cstr())
        && cmdmod_filters_out(rhs.str.as_cstr())
        && rhs
            .desc
            .as_ref()
            .is_none_or(|desc| cmdmod_filters_out(desc.as_cstr()));
    if filtered {
        return;
    }

    if MSG_COL.get() > 0 || MSG_SILENT.get() != 0 {
        msg_put_ascii(b'\n');
        if GOT_INT.get() {
            return; // 'q' typed at the MORE prompt
        }
    }

    let mapchars = map_mode_to_chars(mp.m_mode);
    let modes = mapchars.as_cstr();
    msg_str(modes);
    let mut len = modes.count_bytes();
    len += 1;
    while len <= 3 {
        msg_put_ascii(b' ');
        len += 1;
    }

    // Display the LHS, and pad to at least twelve columns.
    // A width, never negative.
    len = usize::try_from(msg_display_keys(mp.m_keys.as_cstr(), true, 0)).unwrap_or(0);
    loop {
        msg_put_ascii(b' ');
        len += 1;
        if len >= 12 {
            break;
        }
    }

    if mp.m_noremap == Remap::No {
        msg_str_hl(c"*", HLF_8, false);
    } else if mp.m_noremap == Remap::Script {
        msg_str_hl(c"&", HLF_8, false);
    } else {
        msg_put_ascii(b' ');
    }

    msg_putchar(Codepoint::from(if local { b'@' } else { b' ' }));

    // `false` below would show only things like <Up> as such on the rhs
    // and not M-x etc; `true` gets both -- webb
    if rhs.luaref() != LUA_NOREF {
        if let Some(text) = funcref_description(rhs.luaref(), true) {
            msg_str_hl(text.as_cstr(), HLF_8, false);
        }
    } else if rhs.str.is_empty() {
        msg_str_hl(c"<Nop>", HLF_8, false);
    } else {
        msg_display_keys(rhs.str.as_cstr(), false, 0);
    }

    if let Some(desc) = &rhs.desc {
        msg_str(c"\n                 "); // shift to the rhs column
        msg_str(desc.as_cstr());
    }
    if p_verbose() > 0 {
        last_set_msg(mp.m_script_ctx);
    }
    msg_clr_eos();
}

/// Translate a mapping's internal LHS into the external form `:map` and
/// `:abbrev` accept, which is what command-line completion offers.
///
/// The answer can be wider than the original, so it is built in a `Vec`.
pub(crate) fn translate_mapping(str_in: &[u8], cpo: &CStr) -> Vec<u8> {
    let mut out = Vec::<u8>::new();

    let cpo_bslash = has_char(cpo, Codepoint::new(CpoFlag::BSLASH.as_c_int()));
    // A `K_SPECIAL` escape is three bytes; upstream's tests spell that as
    // "the two bytes after this one are not the NUL".
    let three_at =
        |at: usize| matches!(str_in.get(at + 1..at + 3), Some([a, b]) if *a != 0 && *b != 0);
    let mut at = 0;
    while at < str_in.len() {
        let mut c = Key::byte(str_in[at]);
        if str_in[at] == K_SPECIAL && three_at(at) {
            let mut modifiers = ModMask::NONE;
            if str_in[at + 1] == KS_MODIFIER {
                at += 2;
                modifiers = ModMask::from_byte(str_in[at]);
                at += 1;
                c = Key::byte(str_in[at]);
            }

            if c == Key::byte(K_SPECIAL) && three_at(at) {
                c = key_unescape(str_in[at + 1], str_in[at + 2]);
                if c == SpecialKey::Zero {
                    c = Key::NUL; // display <Nul> as ^@
                }
                at += 2;
            }
            if c.is_special() || !modifiers.is_empty() {
                // A special key.
                let name = key_notation(c, modifiers);
                out.extend_from_slice(name.as_bytes());
                at += 1;
                continue;
            }
        }
        push_typed_key(&mut out, c, cpo_bslash);
        at += 1;
    }
    out
}

/// Append a key below 0x100 as `:map` reads it back, escaping the ones that
/// would otherwise end or change the `{lhs}` with a backslash, or with
/// CTRL-V when 'cpoptions' has `B`.
fn push_typed_key(out: &mut Vec<u8>, c: Key, cpo_bslash: bool) {
    if c.is(' ')
        || c.is('\t')
        || c == Key::ctrl(b'J')
        || c == Key::ctrl(b'V')
        || c.is('<')
        || (c.is('\\') && !cpo_bslash)
    {
        out.push(if cpo_bslash { 0x16 } else { b'\\' });
    }
    if !c.is_nul() {
        // Below 0x100 here: a wider key was printed by name above.
        out.push(c.raw().to_le_bytes()[0]);
    }
}

/// The `:map-arguments` that may precede the `{lhs}` on a completed command
/// line, in the order upstream tries them.
const CONTEXT_ARGS: [&[u8]; 7] = [
    b"<buffer>",
    b"<unique>",
    b"<nowait>",
    b"<silent>",
    b"<special>",
    b"<script>",
    b"<expr>",
];

/// Index of `<buffer>` in [`CONTEXT_ARGS`], the one that changes what is
/// offered.
const CONTEXT_ARG_BUFFER: usize = 0;

/// Work out what to complete when completing a mapping or abbreviation name,
/// for command `cmd` whose argument starts at `arg` in the completion's
/// line. Answers no next command.
pub fn set_context_in_map_cmd(
    expand: &mut Expand,
    cmd: &CStr,
    arg: usize,
    forceit: bool,
    isabbrev: bool,
    isunmap: bool,
    cmdidx: CmdIdx,
) -> Option<usize> {
    if forceit && cmdidx != CmdIdx::map && cmdidx != CmdIdx::unmap {
        expand.context = ExpandContext::Nothing;
        return None;
    }

    let modes = if isunmap {
        get_map_mode(cmd.to_bytes(), forceit || isabbrev).0
    } else if isabbrev {
        MODE_INSERT | MODE_CMDLINE
    } else {
        MODE_INSERT | MODE_CMDLINE | MODE_VISUAL | MODE_SELECT | MODE_NORMAL | MODE_OP_PENDING
    };
    expand.context = ExpandContext::Mappings;
    let mut buffer = false;

    // Skip the map arguments; only `<buffer>` changes what is offered.
    let all = expand.line_cstr().to_bytes().get(arg..).unwrap_or_default();
    let mut rest = all;
    'skip: loop {
        for (i, word) in CONTEXT_ARGS.into_iter().enumerate() {
            if take_map_arg(&mut rest, word) {
                if i == CONTEXT_ARG_BUFFER {
                    buffer = true;
                }
                continue 'skip;
            }
        }
        break;
    }
    expand.pattern = arg + all.len() - rest.len();
    expand.detail = Detail::Mappings(MapNames {
        modes,
        abbr: isabbrev,
        buffer,
    });

    None
}

/// The map arguments `:map <Tab>` offers, in upstream's order.  `<buffer>` is
/// dropped once it has already been given.
const EXPAND_ARGS: [&CStr; 7] = [
    c"<silent>",
    c"<unique>",
    c"<script>",
    c"<expr>",
    c"<buffer>",
    c"<nowait>",
    c"<special>",
];

/// Index of `<buffer>` in [`EXPAND_ARGS`].
const EXPAND_ARG_BUFFER: usize = 4;

/// Find all mapping/abbreviation names matching `regmatch`, for command-line
/// completion of `:[un]map` and `:[un]abbrev` in all modes.
///
/// Answers `Ok` if any matched, `Err` otherwise.
pub fn expand_mappings(
    pat: &CStr,
    expand: &Expand,
    regmatch: &mut RegMatch,
) -> Option<Vec<XString>> {
    let MapNames {
        modes,
        abbr,
        buffer,
    } = match expand.detail {
        Detail::Mappings(names) => names,
        _ => MapNames::ALL,
    };
    let fuzzy = cmdline_fuzzy_complete(pat.to_bytes());

    // Exactly one of these fills: `fuzzy` is fixed for the whole call.
    let mut scored = Vec::<Scored>::new();
    let mut plain = Vec::<XString>::new();

    // Whether `p` matches, and with what fuzzy score.
    let matched = |regex_match: &mut RegMatch, p: &CStr| -> Option<c_int> {
        if fuzzy {
            let score = fuzzy_match_str(p, pat);
            (score != FUZZY_SCORE_NONE).then_some(score)
        } else {
            vim_regexec(regex_match, p, 0).then_some(0)
        }
    };
    // In whichever of the two shapes is in use. The two vectors are
    // parameters rather than captures so the loops below can still read
    // them.
    let push = |scored: &mut Vec<Scored>, plain: &mut Vec<XString>, text: XString, score| {
        if fuzzy {
            let idx = scored.len();
            scored.push(Scored { text, score, idx });
        } else {
            plain.push(text);
        }
    };

    // First search in map modifier arguments.
    for (i, word) in EXPAND_ARGS.into_iter().enumerate() {
        if i == EXPAND_ARG_BUFFER && buffer {
            continue;
        }
        if let Some(score) = matched(regmatch, word) {
            push(&mut scored, &mut plain, XString::from_cstr(word), score);
        }
    }

    // Then the mapping names themselves. Note that `<buffer>` only
    // redirects the *mapping* lookup: upstream reads the global
    // abbreviation list either way.
    let table = if !abbr && buffer {
        MapTable::Buffer(Buf::current())
    } else {
        MapTable::Global
    };
    // The names first, out of the table's borrow: the matcher runs a regexp.
    let names: Vec<Vec<u8>> = table.with(|tables| {
        let shown = |mp: &&MapBlock| !mp.m_simplified && mp.m_mode & modes != 0;
        p_cpo(|cpo| {
            tables
                .walk(abbr)
                .filter(shown)
                .map(|mp| translate_mapping(mp.keys(), cpo))
                .collect()
        })
    });
    for mut rendering in names {
        if rendering.is_empty() {
            continue; // nothing to match against
        }
        // Matched as a C string, which stops at a NUL the keys may hold.
        rendering.push(0);
        let text = XString::from_cstr(cstr::in_bytes(&rendering));
        if let Some(score) = matched(regmatch, text.as_cstr()) {
            push(&mut scored, &mut plain, text, score);
        }
    }

    let mut found = if fuzzy {
        // Fuzzy matching sorts them by score.
        fuzzy_sorted(scored, false)
    } else {
        // Sort the matches.
        plain.sort_unstable_by(|a: &XString, b: &XString| a[..].cmp(&b[..]));
        plain
    };
    // Remove duplicate entries, keeping the first of each run.
    found.dedup_by(|a, b| a == b);

    if found.is_empty() { None } else { Some(found) }
}
