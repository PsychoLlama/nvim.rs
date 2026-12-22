//! `:mkspell`: which files it reads, which it writes, and what the editor
//! does with the result.

#![forbid(unsafe_code)]

use core::ffi::CStr;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::arglist::expand_arglist;
use crate::input::state::GOT_INT;
use crate::mbyte::Codepoint;
use crate::memory::{ThinCString, XString};
use crate::message::{E_EXISTS, E_INVARG};
use crate::message_fmt::{emsg_text, msg_cstr};
use crate::option::vars::p_msm;
use crate::os::fs::{dir_exists, path_exists};
use crate::path::{MAXPATHL, path_tail};
use crate::spell::editor::Mkspell;
use crate::spell::{DICTIONARIES, languages, put_lang, spell_enc, take_lang, with_lang};
use crate::strings::{has_bytes, has_char};
use crate::types::ExArg;
use crate::winlayer::Win;
use ::spell::host::BuildHost;
use i18n::{gettext, tr};

use super::load::{is_read_from, spell_load_file, spell_reload_one};
use ::spell::file::{
    BuildError, BuildOptions, CompressionLimits, SPL_FNAME_ADD, SPL_FNAME_ASCII, SpellBuilder,
};

/// `:mkspell[!] [-ascii] {outfile} {infile} ...`
pub fn ex_mkspell(excmd: &mut ExArg) {
    let mut arg = excmd.line.arg();
    let mut ascii = false;
    if arg.starts_with(b"-ascii") {
        ascii = true;
        arg = &arg[6..];
        arg = &arg[crate::charset::skip::white(arg)..];
    }

    let Ok(names) = expand_arglist(arg, false) else {
        return;
    };
    let fnames: Vec<&[u8]> = names.iter().map(|name| &name[..]).collect();
    mkspell(&fnames, ascii, excmd.forceit, false);
}

/// Read `.aff`/`.dic` pairs or word lists and write the `.spl` they make.
///
/// `fnames[0]` names the output; the rest are inputs, one per region. A
/// single name is both the input stem and, with a suffix, the output.
/// `added_word` is a run on the file a word was just added to, which says
/// less and has the windows look again.
///
/// `pub` for `crates/nvim/tests/unit/spellfile.rs`: the `.spl` byte golden
/// drives the writer directly rather than through `:mkspell`, so that a
/// change to the format fails a test that names the format rather than one
/// that happens to spell-check a word.
pub fn mkspell(fnames: &[&[u8]], ascii: bool, over_write: bool, added_word: bool) {
    let inputs: Vec<&Path> = match fnames {
        [only] => vec![Path::new(OsStr::from_bytes(only))],
        [_, inputs @ ..] => inputs
            .iter()
            .map(|name| Path::new(OsStr::from_bytes(name)))
            .collect(),
        [] => Vec::new(),
    };
    let output = fnames.first().map_or_else(XString::new, |first| {
        output_name(first, fnames.len() == 1, ascii)
    });
    let output = output.as_cstr();
    if let Err(refusal) = output_is_writable(output, inputs.len(), over_write) {
        emsg_text(refusal.to_string());
        return;
    }

    let host = Mkspell { quiet: added_word };
    let tail = path_tail(output);
    let options = BuildOptions {
        ascii: ascii || has_bytes(tail, SPL_FNAME_ASCII.to_bytes()),
        add: has_bytes(tail, SPL_FNAME_ADD.to_bytes()),
        words: Win::current().syntax().read().spell.b_spell.words.clone(),
        table: DICTIONARIES.with(|dicts| dicts.table.clone()),
        limits: p_msm(|value| CompressionLimits::parse(value.to_bytes())).unwrap_or_default(),
    };
    let mut build = SpellBuilder::new(options, &host);
    let path = Path::new(OsStr::from_bytes(output.to_bytes()));
    if let Err(err) = make(&mut build, &inputs, output, path, added_word)
        && let Some(message) = err.message()
    {
        emsg_text(message);
    }
}

/// Make the `.spl`, have the windows that use it read it again, and make the
/// `.sug` beside it.
fn make(
    build: &mut SpellBuilder<'_>,
    inputs: &[&Path],
    output: &CStr,
    path: &Path,
    added_word: bool,
) -> Result<(), BuildError> {
    let read = build.read(inputs);
    // The new `.spl` is read with the table the inputs left.
    DICTIONARIES.with_mut(|dicts| dicts.table.clone_from(build.table()));
    read?;
    if GOT_INT.get() {
        return Ok(());
    }
    build.write(path)?;
    spell_reload_one(output, added_word);
    if !build.wants_sug() || GOT_INT.get() {
        return Ok(());
    }

    // The `.spl` is read back rather than taken from memory: the word numbers
    // have to match the order the *reader* will see, and the tree in memory
    // has been compressed since. A language already read from it is taken out
    // of its slot while its word counts are rewritten.
    let loaded = languages()
        .into_iter()
        .find(|&id| with_lang(id, |slang| is_read_from(slang, output)) == Some(true));
    // Reading a `.spl` may have changed the table.
    let table = || DICTIONARIES.with(|dicts| dicts.table.clone());
    if let Some((id, mut slang)) = loaded.and_then(|id| Some((id, take_lang(id)?))) {
        let made = build.write_sug(&mut slang, table(), path);
        put_lang(id, slang);
        return made;
    }
    Mkspell { quiet: added_word }.note("Reading back spell file...");
    let Some(mut slang) = spell_load_file(output, None, false) else {
        return Ok(());
    };
    build.write_sug(&mut slang, table(), path)
}

/// The output path.
///
/// A lone `foo.add` writes `foo.add.spl`; any other lone name is a stem the
/// encoding is appended to; a first name already ending in `.spl` is taken
/// as it stands.
///
/// The cap stays: upstream truncated at `MAXPATHL`, and a path longer than
/// that only fails to open, so truncating here keeps the same answer.
fn output_name(first: &[u8], lone: bool, ascii: bool) -> XString {
    let ends_with = |ext: &[u8]| first.len() > ext.len() && first.ends_with(ext);
    let mut name = XString::from_bytes(first);
    if lone || !ends_with(b".spl") {
        if !(lone && ends_with(b".add")) {
            let encoding = spell_enc();
            name.push_byte(b'.');
            name.push_bytes(if ascii { b"ascii" } else { &encoding });
        }
        name.push_bytes(b".spl");
    }
    name.truncate(name.len().min(MAXPATHL as usize - 1));
    name
}

/// Why `:mkspell` does not start.
#[derive(Debug, thiserror::Error)]
enum Refusal {
    /// No input names.
    #[error("{}", msg_cstr(gettext(E_INVARG)))]
    NoInput,
    /// The output name carries a region.
    #[error(
        "{}",
        msg_cstr(gettext(c"E751: Output file name must not have region name"))
    )]
    RegionInOutput,
    /// The output exists and `!` was not given.
    #[error("{}", msg_cstr(gettext(E_EXISTS)))]
    OutputExists,
    /// The output is a directory.
    #[error("{}", tr!("E17: \"{}\" is a directory", msg_cstr(.0.as_cstr())))]
    OutputIsDirectory(ThinCString),
}

/// Can `:mkspell` write here? Why not, if not.
fn output_is_writable(wfname: &CStr, inputs: usize, over_write: bool) -> Result<(), Refusal> {
    if inputs == 0 {
        Err(Refusal::NoInput)
    } else if has_char(path_tail(wfname), Codepoint::byte(b'_')) {
        Err(Refusal::RegionInOutput)
    } else if !over_write && path_exists(wfname) {
        Err(Refusal::OutputExists)
    } else if dir_exists(wfname) {
        Err(Refusal::OutputIsDirectory(ThinCString::from_cstr(wfname)))
    } else {
        Ok(())
    }
}
