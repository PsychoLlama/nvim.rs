//! Every word of the current languages: `:spelldump`, completion from them
//! with `CTRL-X CTRL-K`, and `:spellinfo`.

#![forbid(unsafe_code)]

use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use ::spell::dump::{MatchCase, Query};
use ::spell::host::{Host, Pace};
use ::spell::{E_FORMAT, LangEntry, SpellContext};
use i18n::gettext;

use super::DICTIONARIES;
use super::check::no_spell_checking;
use super::editor::Editor;
use crate::buffer::buf_is_empty;
use crate::drawscreen::{UPD_NOT_VALID, redraw_later};
use crate::ex_docmd::do_cmdline_cmd;
use crate::input::state::GOT_INT;
use crate::insexpand::{
    Added, ins_compl_add_infercase, ins_compl_check_keys, ins_compl_interrupted,
};
use crate::memline::{ml_append_text, ml_delete};
use crate::message::{
    IOSIZE, emsg, msg_bytes, msg_end, msg_ext_set_kind, msg_put_ascii, msg_start, msg_str,
};
use crate::option::defs::{OptVal, OptionSetFlags};
use crate::option::vars::p_ic;
use crate::option::{get_option_value, set_option_value_give_err};
use crate::options::{OPT_SPELL, OPT_SPELLLANG};
use crate::search::FORWARD;
use crate::types::{Direction, ExArg, LineNr};
use crate::winlayer::{Buf, Win};

/// `:spellinfo` — where each loaded language came from, and whatever its
/// `.spl` file recorded about itself.
pub fn ex_spellinfo(_excmd: &mut ExArg) {
    if no_spell_checking(Win::current()) {
        return;
    }

    // Copied out first: the messages may scroll and redraw.
    let entries: Vec<(PathBuf, Option<Vec<u8>>)> = DICTIONARIES.with(|langs| {
        Win::current()
            .syntax()
            .read()
            .spell
            .b_spell
            .langs
            .iter()
            .filter_map(|lp| {
                let slang = langs.get(lp.slang)?;
                Some((slang.path().to_owned(), slang.info().map(<[u8]>::to_vec)))
            })
            .collect()
    });

    msg_ext_set_kind(c"list_cmd");
    msg_start();
    let count = entries.len();
    for (lpi, (fname, info)) in entries.iter().enumerate() {
        if GOT_INT.get() {
            break;
        }
        msg_str(c"file: ");
        msg_bytes(fname.as_os_str().as_bytes(), 0, false);
        // Always true, as upstream's test is.
        msg_put_ascii(b'\n');
        if let Some(info) = info {
            msg_bytes(info, 0, false);
            if lpi + 1 < count {
                msg_put_ascii(b'\n');
            }
        }
    }
    msg_end();
}

/// `:spelldump` — open a new window holding every word of the current
/// `'spelllang'`, in `:mkspell` input format. With `!` each word gets its
/// `COMMON` count appended.
pub fn ex_spelldump(excmd: &mut ExArg) {
    if no_spell_checking(Win::current()) {
        return;
    }
    let spl: OptVal = get_option_value(OPT_SPELLLANG, OptionSetFlags::LOCAL);

    let _ = do_cmdline_cmd(c"new");

    // Spell checking has to be on in the new window for the dump to
    // mean anything.
    set_option_value_give_err(
        OPT_SPELL,
        OptVal::Boolean(Some(true)),
        OptionSetFlags::LOCAL,
    );
    set_option_value_give_err(OPT_SPELLLANG, spl, OptionSetFlags::LOCAL);

    if !buf_is_empty(Buf::current()) {
        return;
    }

    append_words(excmd.forceit);

    // Drop the empty line the new buffer started with.
    if Buf::current().line_count() > LineNr::ONE {
        let _ = ml_delete(Buf::current().line_count());
    }
    redraw_later(Win::current(), UPD_NOT_VALID);
}

/// Append every word of the window's languages to the current buffer, as the
/// word list they could be made from again: a `/regions=` line when all of
/// them have the same, then a comment naming each file before its words.
/// With `counts` a word is followed by its `COMMON` count instead.
fn append_words(counts: bool) {
    let context = Win::current().syntax().read().spell.b_spell.clone();
    let regions = DICTIONARIES.with(|dicts| dicts.common_regions(&context));

    let mut lnum = LineNr::ZERO;
    let mut append = |line: &[u8]| {
        let _ = ml_append_text(lnum, line);
        lnum += 1;
    };
    if let Some(names) = &regions {
        append(&header(b"/regions=", names));
    }
    let query = Query::List {
        regions: regions.is_some(),
        counts,
    };
    for lang in &context.langs {
        let path = DICTIONARIES.with(|dicts| {
            let slang = dicts.get(lang.slang).filter(|slang| !slang.is_empty())?;
            Some(slang.path().to_owned())
        });
        let Some(path) = path else {
            continue;
        };
        append(&header(b"# file: ", path.as_os_str().as_bytes()));
        if !words(&context, lang, query, &Editor, &mut append) {
            break;
        }
    }
}

/// Upstream builds these lines in a buffer of `IOSIZE`.
fn header(what: &[u8], text: &[u8]) -> Vec<u8> {
    let mut line = [what, text].concat();
    line.truncate(IOSIZE as usize - 1);
    line
}

/// Hand `emit` the words of `lang`; `false` after saying its file is damaged.
fn words(
    context: &SpellContext,
    lang: &LangEntry,
    query: Query<'_>,
    host: &dyn Host,
    emit: &mut dyn FnMut(&[u8]),
) -> bool {
    let dumped = DICTIONARIES.with(|dicts| dicts.dump(context, lang, query, host, emit));
    if dumped.is_err() {
        emsg(gettext(E_FORMAT));
    }
    dumped.is_ok()
}

/// Insert-mode completion, waiting for words: a typed key interrupts too.
#[derive(Debug)]
struct Completion;

impl Host for Completion {
    fn interrupted(&self) -> bool {
        Editor.interrupted() || ins_compl_interrupted()
    }

    fn poll(&self, pace: Pace) {
        Editor.poll(pace);
        ins_compl_check_keys(50, false);
    }

    fn error(&self, text: &str) {
        Editor.error(text);
    }
}

/// Offer the words that start with `start` as completions, ignoring case or
/// not, in the direction `dir`, which is `FORWARD` after the first: a
/// `BACKWARD` request applies only once.
pub(crate) fn complete_spelling(start: &[u8], ignore_case: bool, dir: &mut Direction) {
    let context = Win::current().syntax().read().spell.b_spell.clone();
    let case = if ignore_case {
        MatchCase::Ignore
    } else {
        MatchCase::Respect
    };
    let mut offer = |word: &[u8]| {
        let added = ins_compl_add_infercase(word, word.len(), p_ic(), None, Some(*dir), false, 0);
        if added == Added::Linked {
            *dir = FORWARD;
        }
    };
    for lang in &context.langs {
        if !words(
            &context,
            lang,
            Query::Starting(start, case),
            &Completion,
            &mut offer,
        ) {
            break;
        }
    }
}
