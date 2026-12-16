//! GNU gettext: the translations of messages, looked up in the catalogues
//! of the process's locale.
//!
//! `gettext` and `ngettext` are wrapped rather than re-exported: their
//! answers are `&'static CStr`, which is what a message constant is, and
//! getting there honestly is what the interning table below is for.

#![deny(unsafe_op_in_unsafe_fn)]
// Unsafe perimeter: the `crates/i18n/src/catalogue.rs` row in
// docs/perimeter.md.
#![allow(unsafe_code)]

use core::ffi::{CStr, c_char, c_int, c_ulong};
use std::collections::BTreeMap;
use std::ffi::CString;
use std::sync::{Mutex, PoisonError};

unsafe extern "C" {
    // None of these are declared by the `libc` crate. The lookups are wrapped
    // below, so only the raw declarations are here, under their link names.
    fn bind_textdomain_codeset(domainname: *const c_char, codeset: *const c_char) -> *mut c_char;
    fn bindtextdomain(domainname: *const c_char, dirname: *const c_char) -> *mut c_char;
    #[cfg(not(miri))]
    #[link_name = "gettext"]
    fn gettext_raw(msgid: *const c_char) -> *mut c_char;
    #[cfg(not(miri))]
    #[link_name = "ngettext"]
    fn ngettext_raw(msgid1: *const c_char, msgid2: *const c_char, n: c_ulong) -> *mut c_char;
    fn textdomain(domainname: *const c_char) -> *mut c_char;

    /// GNU gettext's "the catalogue selection changed" counter. Read through
    /// [`catalogue_epoch`] and bumped through [`locale_changed`], which is
    /// how a change of locale stops cached translations from being reused.
    #[cfg(not(miri))]
    static mut _nl_msg_cat_cntr: c_int;
}

/// Untranslated, which is what libc's `gettext` answers for a message with
/// no catalogue entry — and the test lane runs with no catalogue.
///
/// # Safety
/// None; the definition only mirrors the foreign one it stands in for.
#[cfg(miri)]
unsafe fn gettext_raw(msgid: *const c_char) -> *mut c_char {
    msgid.cast_mut()
}

/// The plural sibling of the [`gettext_raw`] stand-in: English's rule, which
/// is what a catalogue-less lookup falls back to.
///
/// # Safety
/// None; the definition only mirrors the foreign one it stands in for.
#[cfg(miri)]
unsafe fn ngettext_raw(msgid1: *const c_char, msgid2: *const c_char, n: c_ulong) -> *mut c_char {
    (if n == 1 { msgid1 } else { msgid2 }).cast_mut()
}

/// Look messages up in the catalogues of `domain` under `dir` from now on.
pub fn set_catalogues(domain: &CStr, dir: &CStr) {
    // SAFETY: two NUL-terminated strings, which gettext copies.
    unsafe {
        bindtextdomain(domain.as_ptr(), dir.as_ptr());
        textdomain(domain.as_ptr());
    }
}

/// Convert the messages of `domain` to `codeset` from now on.
pub fn set_codeset(domain: &CStr, codeset: &CStr) {
    // SAFETY: two NUL-terminated strings, which gettext copies.
    unsafe { bind_textdomain_codeset(domain.as_ptr(), codeset.as_ptr()) };
}

/// A translation, interned so that the answer really does live as long as the
/// process.
///
/// # The lifetime ruling
///
/// GNU `gettext` answers one of two things. With no catalogue entry it hands
/// back *the pointer it was given*, which is `'static` when the msgid is --
/// that is the fast path below, and today it is the only path this tree
/// takes, because it ships no catalogues. With an entry it hands back a
/// pointer into the loaded catalogue, and GNU documents that only as valid
/// until the next `bindtextdomain`, not for the process lifetime; glibc
/// happens never to unload a catalogue, but a `&'static` handed out on that
/// basis would rest on an implementation detail of one libc.
///
/// So a translated answer is *copied* the first time it is seen and the copy
/// is leaked. The reference is then `'static` by construction, and every
/// later lookup of the same text answers the same address. Nothing is ever
/// freed, so a reference taken before a `:language` stays valid after it --
/// which matters, because message text outlives its lookup in `v:errmsg`, in
/// the `:redir` sink and in the message history.
///
/// The table is keyed by the *translated bytes*, not by the msgid, which is
/// what makes it obviously correct: whatever comes back has the content that
/// was asked for and lives forever, whichever catalogue produced it and
/// whichever plural form `ngettext` picked.
///
/// `epoch` is GNU gettext's own `_nl_msg_cat_cntr`, the counter it bumps
/// whenever the catalogue selection can have changed -- `setlocale`,
/// `bindtextdomain`, and [`locale_changed`]. It is not needed for
/// correctness; it bounds the table, which is cleared when the epoch moves
/// so that a session flipping locales does not hold every
/// catalogue's text at once. Entries handed out under an earlier epoch are
/// unaffected: they were leaked, not owned by the table.
static INTERNED: Mutex<Interned> = Mutex::new(Interned {
    epoch: 0,
    texts: BTreeMap::new(),
});

/// [`INTERNED`]'s contents: the catalogue epoch the entries were looked up
/// under, and the entries.
#[derive(Debug)]
struct Interned {
    epoch: c_int,
    texts: BTreeMap<Box<[u8]>, &'static CStr>,
}

/// Every string [`intern`] has ever handed out, under the `just miri` lane.
///
/// [`INTERNED`] is a *cache* over storage that is leaked on purpose: an entry
/// dropped when the epoch moves is still live, because a reference to it may
/// be sitting in `v:errmsg` or the message history. Miri's leak check works
/// by reachability from statics, so without a root that says so it reports
/// every such entry as leaked memory -- four of them, in this file's own
/// tests. Holding them here states the lifetime the doc comment above claims,
/// and keeps the leak check armed for the rest of the tree.
#[cfg(miri)]
static INTERNED_FOREVER: Mutex<Vec<&'static CStr>> = Mutex::new(Vec::new());

/// `text` as a string that outlives the process, interned per [`INTERNED`].
fn intern(epoch: c_int, text: &CStr) -> &'static CStr {
    let mut interned = INTERNED.lock().unwrap_or_else(PoisonError::into_inner);
    if interned.epoch != epoch {
        interned.epoch = epoch;
        interned.texts.clear();
    }
    if let Some(&held) = interned.texts.get(text.to_bytes()) {
        return held;
    }
    let held: &'static CStr = Box::leak(text.to_owned().into_boxed_c_str());
    #[cfg(miri)]
    INTERNED_FOREVER
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(held);
    interned.texts.insert(text.to_bytes().into(), held);
    held
}

/// The `just miri` lane's stand-in for `_nl_msg_cat_cntr`.
///
/// Reading a foreign static is a thing Miri cannot do at all -- it has no
/// glibc image to read it out of -- so the counter that bounds [`INTERNED`]
/// and [`TEMPLATES`] is a Rust one under that lane. Its whole contract is
/// "a number that changes when the catalogue selection can have changed",
/// which a counter of our own satisfies exactly, and the lane ships no
/// catalogues in any case.
#[cfg(miri)]
static MIRI_CATALOGUE_EPOCH: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(0);

/// GNU gettext's catalogue-selection counter.
#[cfg(not(miri))]
fn catalogue_epoch() -> c_int {
    // SAFETY: a plain `int` glibc exports and only ever increments. The program
    // looks messages up on one thread.
    unsafe { _nl_msg_cat_cntr }
}

/// Tell gettext, and this file's two caches, that the locale messages are in
/// has changed, so that cached translations are not reused.
#[cfg(not(miri))]
pub fn locale_changed() {
    // SAFETY: as [`catalogue_epoch`] -- the same plain `int`, which nothing
    // else in the process touches, incremented from the single thread
    // messages live on.
    unsafe { _nl_msg_cat_cntr += 1 };
}

/// [`catalogue_epoch`] over [`MIRI_CATALOGUE_EPOCH`].
#[cfg(miri)]
fn catalogue_epoch() -> c_int {
    MIRI_CATALOGUE_EPOCH.load(core::sync::atomic::Ordering::Relaxed)
}

/// [`locale_changed`] over [`MIRI_CATALOGUE_EPOCH`].
#[cfg(miri)]
pub fn locale_changed() {
    MIRI_CATALOGUE_EPOCH.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
}

/// The translation of `msgid` in the current message catalogue -- C's `_()`.
///
/// Answers `msgid` itself when the catalogue has no entry for it, which is
/// every message in a build that ships no catalogues. See [`INTERNED`] for
/// why the answer is `'static` when it does have one.
pub fn gettext(msgid: &'static CStr) -> &'static CStr {
    // SAFETY: `msgid` is NUL-terminated by its type, which is all `gettext`
    // reads, and its answer is a NUL-terminated string of the library's own.
    let answer = unsafe { gettext_raw(msgid.as_ptr()) };
    if core::ptr::eq(answer.cast_const(), msgid.as_ptr()) {
        return msgid;
    }
    // SAFETY: as above -- a live NUL-terminated string, copied by `intern`
    // before anything can invalidate it.
    intern(catalogue_epoch(), unsafe { CStr::from_ptr(answer) })
}

/// [`gettext`] for a msgid whose own storage is not `'static` -- one some
/// other code *formatted*, typically, like an option error carrying the
/// offending value.
///
/// Answers an owned copy rather than a `'static` borrow precisely because
/// those msgids are not a fixed set: interning them would grow [`INTERNED`]
/// by a string per distinct error, which is a leak with a user-facing tap on
/// it. Callers show the message and drop it.
pub fn gettext_owned(msgid: &CStr) -> CString {
    // SAFETY: as [`gettext`].
    let answer = unsafe { gettext_raw(msgid.as_ptr()) };
    // SAFETY: as [`gettext`] -- a live NUL-terminated string, copied here.
    unsafe { CStr::from_ptr(answer) }.to_owned()
}

/// The translation of a Rust-side message template -- [`gettext`] for a msgid
/// held as a `&'static str`, which is what a `tr!` literal is.
///
/// Answers `None` when the catalogue has no entry, which is every message in
/// a build that ships no catalogues; the caller then keeps what
/// `format_args!` already rendered and nothing here allocates twice.
///
/// The lookup is cached by the msgid's *address and length*, not its bytes:
/// the msgid is a string literal, so that pair identifies it, and caching on
/// it keeps the `CString` a `gettext` call needs off the path a message
/// actually takes. Like [`INTERNED`] the cache is cleared when the catalogue
/// epoch moves, and like it the answers are leaked rather than owned, so a
/// reference handed out before a `:language` stays valid after one.
pub fn translated_template(msgid: &'static str) -> Option<&'static str> {
    let epoch = catalogue_epoch();
    let key = (msgid.as_ptr() as usize, msgid.len());
    {
        let mut cache = TEMPLATES.lock().unwrap_or_else(PoisonError::into_inner);
        if cache.epoch != epoch {
            cache.epoch = epoch;
            cache.seen.clear();
            drop(cache);
        } else if let Some(&held) = cache.seen.get(&key) {
            return held;
        }
    }
    let answer = translate_template(msgid);
    let mut cache = TEMPLATES.lock().unwrap_or_else(PoisonError::into_inner);
    if cache.epoch == epoch {
        cache.seen.insert(key, answer);
    }
    answer
}

/// [`translated_template`]'s uncached half: the catalogue lookup itself.
///
/// A msgid holding an interior NUL, or a catalogue answering bytes that are
/// not UTF-8, answers `None` -- the untranslated rendering, which is always
/// correct.
fn translate_template(msgid: &'static str) -> Option<&'static str> {
    let owned = CString::new(msgid).ok()?;
    // SAFETY: `owned` is NUL-terminated and live across the call, which is
    // all `gettext` reads; its answer is a NUL-terminated string.
    let answer = unsafe { CStr::from_ptr(gettext_raw(owned.as_ptr())) };
    let text = core::str::from_utf8(answer.to_bytes()).ok()?;
    if text == msgid {
        return None;
    }
    Some(Box::leak(text.to_owned().into_boxed_str()))
}

/// [`translated_template`]'s cache: the catalogue epoch its answers were looked
/// up under, and the answers, keyed by msgid address and length.
static TEMPLATES: Mutex<Templates> = Mutex::new(Templates {
    epoch: 0,
    seen: BTreeMap::new(),
});

/// [`TEMPLATES`]'s contents.
#[derive(Debug)]
struct Templates {
    epoch: c_int,
    seen: BTreeMap<(usize, usize), Option<&'static str>>,
}

/// The translation of a message with a count -- C's `NGETTEXT()`. `one` is
/// the singular msgid, `many` the plural one, and `n` selects between them by
/// the catalogue's plural rule (English's, when there is no catalogue).
pub fn ngettext(one: &'static CStr, many: &'static CStr, n: c_ulong) -> &'static CStr {
    // SAFETY: both msgids are NUL-terminated by their type, and the answer is
    // one of them or a NUL-terminated string of the library's own.
    let answer = unsafe { ngettext_raw(one.as_ptr(), many.as_ptr(), n) };
    for msgid in [one, many] {
        if core::ptr::eq(answer.cast_const(), msgid.as_ptr()) {
            return msgid;
        }
    }
    // SAFETY: as above.
    intern(catalogue_epoch(), unsafe { CStr::from_ptr(answer) })
}

#[cfg(test)]
mod tests {
    use super::{catalogue_epoch, gettext, gettext_owned, intern, locale_changed, ngettext};
    use core::ffi::CStr;
    use std::ffi::CString;

    /// The same text interned twice is the same string, and it carries the
    /// bytes it was interned with.
    #[test]
    fn interning_is_idempotent() {
        let first = intern(7, c"E1: translated");
        let again = intern(7, c"E1: translated");
        assert!(core::ptr::eq(first, again));
        assert_eq!(first.to_bytes(), b"E1: translated");
    }

    /// The copy does not borrow the caller's buffer: an owned `CString`
    /// dropped right after interning leaves the answer intact.
    #[test]
    fn interning_copies() {
        let held = {
            let scratch = CString::new("E2: from a temporary").expect("no interior NUL");
            intern(11, &scratch)
        };
        assert_eq!(held.to_bytes(), b"E2: from a temporary");
    }

    /// A catalogue flip re-interns rather than answering the previous
    /// locale's text, and the reference handed out before the flip stays
    /// valid and unchanged -- which is the whole lifetime claim.
    #[test]
    fn a_catalogue_flip_re_interns() {
        let before: &'static CStr = intern(21, c"Datei nicht gefunden");
        let after: &'static CStr = intern(22, c"fichier introuvable");
        assert_eq!(before.to_bytes(), b"Datei nicht gefunden");
        assert_eq!(after.to_bytes(), b"fichier introuvable");
        assert!(!core::ptr::eq(before, after));

        // Back to the first text under a third epoch: the table was cleared,
        // so this is a fresh entry -- and the old reference still reads.
        let again = intern(23, c"Datei nicht gefunden");
        assert_eq!(again.to_bytes(), before.to_bytes());
        assert_eq!(before.to_bytes(), b"Datei nicht gefunden");
    }

    /// With no catalogue -- what this tree ships, and what the test lane runs
    /// with -- a lookup answers the msgid itself, allocating nothing, and the
    /// owned form answers the same bytes.
    #[test]
    fn an_untranslated_lookup_answers_the_msgid() {
        let msgid = c"E474: Invalid argument";
        assert!(core::ptr::eq(gettext(msgid), msgid));
        assert_eq!(gettext_owned(msgid).as_c_str(), msgid);
        assert_eq!(
            ngettext(c"%ld line", c"%ld lines", 1).to_bytes(),
            b"%ld line"
        );
        assert_eq!(
            ngettext(c"%ld line", c"%ld lines", 2).to_bytes(),
            b"%ld lines"
        );
    }

    /// Flipping the locale mid-session leaves messages looked up on either
    /// side of the flip valid and correct.
    ///
    /// This tree ships no `.mo` catalogues, so both sides are the untranslated
    /// msgid and what is really checked here is that the epoch moves and that
    /// neither answer is disturbed by it. The interning a catalogue would
    /// exercise is covered by `a_catalogue_flip_re_interns` above.
    #[test]
    fn flipping_the_locale_mid_session() {
        let before = gettext(c"E32: No file name");
        let epoch_before = catalogue_epoch();

        // Miri has no C library to call, and the call is here only for its
        // catalogue-epoch side effect -- which the explicit bump below is.
        #[cfg(not(miri))]
        {
            // SAFETY: `setlocale` with a NUL-terminated name; "C" always
            // exists, and it is the locale the test lane already runs in.
            let ok = unsafe { ::libc::setlocale(::libc::LC_ALL, c"C".as_ptr()) };
            assert!(!ok.is_null(), "the C locale is always available");
        }
        // `:language`'s own bump, spelled the same way.
        locale_changed();

        let after = gettext(c"E32: No file name");
        assert!(catalogue_epoch() > epoch_before, "the epoch moved");
        assert_eq!(before.to_bytes(), b"E32: No file name");
        assert_eq!(after.to_bytes(), b"E32: No file name");
    }
}
