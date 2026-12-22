//! The front half of the Nvim log: what a call site needs to write a line,
//! and nothing about where the line goes.
//!
//! [`logmsg!`] and [`logmsg_tagged!`] are how the tree spells a log line -- a
//! `format!` template the compiler checks, not a `printf` format it cannot
//! see -- and [`logmsg_line`] is what they expand to. The line is handed to
//! a [`Writer`] the host [`install`]s once it knows where the log lives:
//! the editor's frames it (`LVL date.millis name func:line:`), filters it
//! by the level in force, and appends it to `$NVIM_LOG_FILE`.
//!
//! Until a writer is installed a line is dropped and counted
//! ([`skipped`]): a process may log before it has decided where the log
//! is, and one that never decides -- a test, a tool -- logs nowhere.

pub mod arg;

use core::ffi::CStr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU16, Ordering};

/// A failure whose message is already out: the call that failed reported it
/// through Vim's `emsg` channel, and the caller's only decision is whether to
/// keep going.
///
/// `emsg` is the editor's reporting boundary, not a stage on the way to one.
/// It sets `v:errmsg`, raises the exception `:try` catches, and honours
/// `EMSG_SILENT` and `'debug'` *where the failure happened*, so carrying the
/// message up to a caller and reporting it there would change when that
/// state is set. `Err(Failed)` is therefore the honest answer after an
/// `emsg`, where a `false`, `-1` or `None` would be indistinguishable from a
/// real result (the ratchet's `emit_sentinel` counts those).
///
/// It is not a place to put a message that has *not* been shown. A family
/// whose callers need to tell failures apart, or that has one reporting
/// boundary of its own -- `quickfix::QfError`, `indent::ParseError`,
/// `channel::CloseError` -- gets its own error enum with a `From<Failed>`
/// where the two meet, rather than another unit type.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Failed;

impl core::fmt::Display for Failed {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("the operation failed")
    }
}

impl core::error::Error for Failed {}

/// The levels a line is written at, lowest first.
pub const LOGLVL_DBG: i32 = 1;
pub const LOGLVL_INF: i32 = 2;
pub const LOGLVL_WRN: i32 = 3;
pub const LOGLVL_ERR: i32 = 4;

/// Whether DBG and INF lines exist at all: upstream's `NVIM_LOG_DEBUG`,
/// which its CMake defines for Debug builds only. Without it `DLOG`/`ILOG`
/// expand to nothing and the level starts at WRN, so a release build never
/// renders, opens or writes a line below WRN (the per-key `input:` line made
/// a long session's log grow without bound, and cost a `getenv` and a file
/// open per key).
pub const LOG_DEBUG: bool = cfg!(debug_assertions);

/// Whether a [`logmsg!`]/[`logmsg_tagged!`] line at `log_level` is compiled
/// in. Every call site names its level as a constant, so this folds and the
/// line, its payload and whatever it formats vanish from a release build.
/// A level only known at run time (upstream's `LOG(level, …)`) goes to
/// [`logmsg_line`] directly instead, which filters by its own minimum level.
#[inline(always)]
pub const fn compiled_in(log_level: i32) -> bool {
    LOG_DEBUG || log_level >= LOGLVL_WRN
}

/// One log line, less its payload.
///
/// The two tags are `'static` literals: a log line has no raw pointer
/// anywhere in it, so a call site needs no `unsafe`.
#[derive(Debug)]
pub struct Line {
    /// One of the `LOGLVL_*`.
    pub level: i32,
    /// A tag that stands in for a source location: a channel, an event.
    pub context: Option<&'static CStr>,
    /// Who is logging: the function's name, printed with `line_num`.
    pub func_name: Option<&'static CStr>,
    pub line_num: Option<u32>,
    /// Whether the writer ends the line; false where the payload carries
    /// its own terminator.
    pub eol: bool,
}

/// What a host does with a line: frame it, decide whether it is written at
/// all, and answer whether it landed. `text` renders the payload, and is
/// called only for a line that is going to be written.
pub type Writer = fn(line: &Line, text: &mut dyn FnMut() -> String) -> bool;

static WRITER: OnceLock<Writer> = OnceLock::new();

/// Lines dropped for want of a writer. Sixteen bits, wrapping: upstream's
/// counter is a `uint16_t`.
static SKIPPED: AtomicU16 = AtomicU16::new(0);

/// Make `writer` where every line goes from here on. The first call
/// decides; a later one changes nothing.
pub fn install(writer: Writer) {
    WRITER.get_or_init(|| writer);
}

/// How many lines were dropped because no writer was installed yet.
pub fn skipped() -> u16 {
    SKIPPED.load(Ordering::Relaxed)
}

/// Write one line to the log at `level`, tagged with
/// `context`/`func_name`/`line_num` and terminated by a newline when `eol`.
/// Answers whether the line landed.
///
/// **`text` runs only when the line is actually going to be written.** C
/// evaluated every variadic argument before `logmsg()` could decide; a
/// closure lets the arguments of a `LOGLVL_DBG` line cost nothing in a
/// process that is not logging at that level, which is what a per-message
/// trace wants. Nothing passed here should have a side effect.
pub fn logmsg_line(
    level: i32,
    context: Option<&'static CStr>,
    func_name: Option<&'static CStr>,
    line_num: Option<u32>,
    eol: bool,
    text: impl FnOnce() -> String,
) -> bool {
    let Some(writer) = WRITER.get() else {
        SKIPPED.fetch_add(1, Ordering::Relaxed);
        return false;
    };
    let line = Line {
        level,
        context,
        func_name,
        line_num,
        eol,
    };
    let mut text = Some(text);
    writer(&line, &mut || {
        text.take().expect("a line's payload is rendered once")()
    })
}

/// One log line: the level, who is logging, the line number they are at, and
/// a `format_args!` template.
///
/// ```ignore
/// logmsg!(LOGLVL_ERR, c"os_proc_tree_kill", 103, "invalid pid {pid}");
/// ```
///
/// The template is a Rust literal and the arguments are `Display`s, so the
/// compiler checks the two against each other — which is the whole point of
/// retiring the `fprintf` this replaced, where a `&CStr` handed to a `%s`
/// passed its *length word* off as string bytes. A pointer argument goes
/// through a `Display` adaptor (the editor's `msg_cstr`, `msg_bytes`,
/// `msg_addr`) the same way a message's does.
///
/// `who` is a `CStr` literal — the upstream function name, which the log
/// prefix prints with the line number.
///
/// `$level` is a constant: a DBG or INF line is upstream's `DLOG`/`ILOG`
/// and is compiled out without [`LOG_DEBUG`].
#[macro_export]
macro_rules! logmsg {
    ($level:expr, $who:expr, $line:expr, $($fmt:tt)*) => {
        if $crate::compiled_in($level) {
            $crate::logmsg_line(
                $level,
                ::core::option::Option::None,
                ::core::option::Option::Some($who),
                ::core::option::Option::Some($line),
                true,
                || ::std::format!($($fmt)*),
            )
        } else {
            false
        }
    };
}

/// [`logmsg!`] for a line that carries a *tag* instead of a source location:
/// the RPC trace and the UI event log, which name a channel or an event
/// rather than a function.
///
/// `eol` is false where the payload carries its own terminator, so that the
/// line is not ended twice.
#[macro_export]
macro_rules! logmsg_tagged {
    ($level:expr, $tag:expr, $eol:expr, $($fmt:tt)*) => {
        if $crate::compiled_in($level) {
            $crate::logmsg_line(
                $level,
                ::core::option::Option::Some($tag),
                ::core::option::Option::None,
                ::core::option::Option::None,
                $eol,
                || ::std::format!($($fmt)*),
            )
        } else {
            false
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static WRITTEN: Mutex<Vec<String>> = Mutex::new(Vec::new());

    /// Writes WRN and up, as a release build's writer does.
    fn writer(line: &Line, text: &mut dyn FnMut() -> String) -> bool {
        if line.level < LOGLVL_WRN {
            return false;
        }
        let who = line.func_name.or(line.context).unwrap_or(c"?");
        WRITTEN
            .lock()
            .expect("no test panics holding it")
            .push(format!(
                "{} {}: {}",
                line.level,
                who.to_string_lossy(),
                text()
            ));
        true
    }

    /// One test, in order: the writer is process-wide and installed once.
    #[test]
    fn a_line_is_counted_until_a_writer_is_installed_and_written_after() {
        assert!(!logmsg!(LOGLVL_ERR, c"early", 1, "dropped {}", 1));
        assert!(!logmsg_tagged!(LOGLVL_ERR, c"early", true, "dropped"));
        assert_eq!(skipped(), 2);

        install(writer);
        assert!(logmsg!(LOGLVL_ERR, c"who", 7, "landed {}", 2));
        assert!(logmsg_tagged!(LOGLVL_WRN, c"tag", false, "tagged"));
        assert_eq!(skipped(), 2);

        // A line the writer refuses never renders its payload.
        let mut rendered = false;
        assert!(!logmsg_line(LOGLVL_DBG, None, None, None, true, || {
            rendered = true;
            String::new()
        }));
        assert!(!rendered);

        // The first writer stays.
        install(|_, _| unreachable!("a second writer is never installed"));
        assert!(logmsg!(LOGLVL_ERR, c"who", 8, "still"));
        assert_eq!(
            *WRITTEN.lock().expect("no test panics holding it"),
            ["4 who: landed 2", "3 tag: tagged", "4 who: still"]
        );
    }
}
