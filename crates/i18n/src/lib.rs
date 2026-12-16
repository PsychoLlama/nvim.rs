//! Message text in the user's language.
//!
//! Two kinds of msgid live side by side. A constant is a C string, and
//! [`gettext`] and [`ngettext`] look it up. A message with arguments is
//! written [`tr!`], with a *Rust* format string:
//!
//! - `format_args!` checks it against the arguments at compile time, and
//! - the literal doubles as the msgid: [`render`] asks the catalogue for it
//!   and, when a catalogue answers, renders the *translated* template through
//!   the interpreter in `template` instead.
//!
//! ```
//! let path = "a.txt";
//! assert_eq!(
//!     i18n::tr!("E484: Can't open file {}", path),
//!     "E484: Can't open file a.txt"
//! );
//! ```
//!
//! How a message is shown is the program's own: its macros are one line each
//! over [`__message!`], handing the text over as a closure, so that a message
//! nobody will see is never formatted.
//!
//! # The gettext trade-off, resolved
//!
//! `format_args!` needs a literal; `gettext` needs a runtime lookup. The two
//! meet by doing both: the literal is compiled *and* looked up. The
//! untranslated answer -- the only one in a tree that ships no catalogues --
//! costs one cached lookup and takes the compiled path, so translation is
//! free where it is unused. A translated answer takes the interpreter, which
//! reads the same conversions vim's own `printf` does (`%s`, `%d`, `%ld`,
//! `%c`, `%.*s`, `%5ld`, `%1$s`, `%%`) as well as Rust's `{}` and `{0}`, so a
//! catalogue written against either spelling of a message renders correctly.
//! The interpreter is unit-tested directly, against hand-built templates,
//! because no catalogue in the tree exercises it.
//!
//! The arguments reach the interpreter as [`TrArg`] -- a `&dyn Display` and
//! nothing else. That is what closes the hole the variadic macros left open:
//! there is no argument *width* for a template to get wrong, so a translator
//! cannot crash the editor by writing `%d` where the message had `%s`.

#![deny(unsafe_op_in_unsafe_fn)]

use core::ffi::CStr;
use core::fmt;

mod catalogue;
mod template;

pub use catalogue::{
    gettext, gettext_owned, locale_changed, ngettext, set_catalogues, set_codeset,
    translated_template,
};

/// One message argument, as the template interpreter sees it.
///
/// Deliberately just a `Display`: the interpreter picks padding and width off
/// the *template*, and the value renders itself. A template asking for a
/// conversion the value is not -- `%d` against a string, say -- gets the
/// value's own rendering rather than a misread machine word, which is the
/// whole reason the variadic macros are gone.
#[derive(Clone, Copy)]
pub struct TrArg<'a>(&'a dyn fmt::Display);

/// The argument as it renders: a `dyn Display` is all there is to show.
impl fmt::Debug for TrArg<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("TrArg")
            .field(&format_args!("{}", self.0))
            .finish()
    }
}

impl<'a> TrArg<'a> {
    /// `value` as a message argument. Spelled by the macros, not by hand.
    #[doc(hidden)]
    pub fn of<T: fmt::Display>(value: &'a T) -> Self {
        Self(value)
    }
}

impl fmt::Display for TrArg<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

// ---------------------------------------------------------------------------
// Rendering

/// The message `msgid` describes: the catalogue's template when it has one,
/// and `rendered` -- what `format_args!` already produced -- when it does not.
///
/// Spelled by the macros, not by hand.
#[doc(hidden)]
pub fn render(msgid: &'static str, rendered: fmt::Arguments<'_>, args: &[TrArg<'_>]) -> String {
    match translated_template(msgid) {
        Some(template) => template::render_template(template, args),
        None => rendered.to_string(),
    }
}

// ---------------------------------------------------------------------------
// The compile-time check

/// Reject a message literal that still holds a C `printf` conversion.
///
/// `format_args!` already checks the Rust placeholders against the arguments;
/// what it cannot see is a `%s` left behind by a half-finished conversion,
/// which would print itself and silently drop an argument. Spelled inside a
/// `const` block by the macros, so a stale conversion fails the build.
///
/// # Panics
/// At compile time, when `template` holds a conversion.
#[doc(hidden)]
pub const fn check_template(template: &str) {
    let b = template.as_bytes();
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] != b'%' {
            i += 1;
            continue;
        }
        if b[i + 1] == b'%' {
            i += 2;
            continue;
        }
        let mut j = i + 1;
        while j < b.len()
            && matches!(
                b[j],
                b'0'..=b'9' | b'-' | b'+' | b'.' | b'*' | b'#' | b'\'' | b' '
            )
        {
            j += 1;
        }
        while j < b.len() && matches!(b[j], b'h' | b'l' | b'L' | b'z' | b'j' | b't') {
            j += 1;
        }
        assert!(
            !(j < b.len() && matches!(b[j], b's' | b'd' | b'i' | b'u' | b'x' | b'X' | b'o')),
            "this message still holds a C printf conversion: write it as a Rust \
             placeholder and pass the argument, or spell the percent as `%%`"
        );
        i += 1;
    }
}

/// Render a message whose *template* is data rather than a literal, through
/// the same interpreter a translated message takes.
///
/// The compile-checked macros cannot serve a caller whose format is chosen at
/// runtime: `ngettext`'s plural form, which only the catalogue knows, or a
/// shared `e_*` constant behind a helper two dozen call sites reach. Those
/// render here. The *template* is unchecked, as it must be -- but the
/// arguments are [`TrArg`]s, so the class of bug the variadic macros carried
/// is gone either way: nothing here can read a machine word at the wrong
/// width, and a template asking for a conversion its argument is not gets the
/// argument's own rendering.
///
/// `template` is translated first, so a call site passes the msgid.
pub fn tr_template(template: &'static CStr, args: &[TrArg<'_>]) -> String {
    render_template_c(gettext(template), args)
}

/// [`tr_template`] for a template that is *already* translated -- what
/// `ngettext` answers, whose plural form the caller must not look up twice.
pub fn render_template_c(template: &CStr, args: &[TrArg<'_>]) -> String {
    template::render_template(&template.to_string_lossy(), args)
}

/// Format and hand back the message, for the callers that do something else
/// with it. [`tr!`]'s tail.
#[doc(hidden)]
pub fn text(message: impl FnOnce() -> String) -> String {
    message()
}

// ---------------------------------------------------------------------------
// The macros

/// Bind the arguments once, check the literal, and hand `$report` a closure
/// that formats. Every message macro is one line of this.
///
/// The arms are per arity because each argument has to be *named* to reach
/// both `format_args!` and the [`TrArg`] slice while being evaluated once.
#[doc(hidden)]
#[macro_export]
macro_rules! __message {
    ($report:expr, $lit:literal $(,)?) => {{
        const { $crate::check_template($lit) };
        $report(|| $crate::render($lit, ::core::format_args!($lit), &[]))
    }};
    ($report:expr, $lit:literal, $a0:expr $(,)?) => {{
        const { $crate::check_template($lit) };
        let a0 = $a0;
        $report(|| {
            $crate::render(
                $lit,
                ::core::format_args!($lit, a0),
                &[$crate::TrArg::of(&a0)],
            )
        })
    }};
    ($report:expr, $lit:literal, $a0:expr, $a1:expr $(,)?) => {{
        const { $crate::check_template($lit) };
        let a0 = $a0;
        let a1 = $a1;
        $report(|| {
            $crate::render(
                $lit,
                ::core::format_args!($lit, a0, a1),
                &[$crate::TrArg::of(&a0), $crate::TrArg::of(&a1)],
            )
        })
    }};
    ($report:expr, $lit:literal, $a0:expr, $a1:expr, $a2:expr $(,)?) => {{
        const { $crate::check_template($lit) };
        let a0 = $a0;
        let a1 = $a1;
        let a2 = $a2;
        $report(|| {
            $crate::render(
                $lit,
                ::core::format_args!($lit, a0, a1, a2),
                &[
                    $crate::TrArg::of(&a0),
                    $crate::TrArg::of(&a1),
                    $crate::TrArg::of(&a2),
                ],
            )
        })
    }};
    ($report:expr, $lit:literal, $a0:expr, $a1:expr, $a2:expr, $a3:expr $(,)?) => {{
        const { $crate::check_template($lit) };
        let a0 = $a0;
        let a1 = $a1;
        let a2 = $a2;
        let a3 = $a3;
        $report(|| {
            $crate::render(
                $lit,
                ::core::format_args!($lit, a0, a1, a2, a3),
                &[
                    $crate::TrArg::of(&a0),
                    $crate::TrArg::of(&a1),
                    $crate::TrArg::of(&a2),
                    $crate::TrArg::of(&a3),
                ],
            )
        })
    }};
    ($report:expr, $lit:literal, $a0:expr, $a1:expr, $a2:expr, $a3:expr, $a4:expr $(,)?) => {{
        const { $crate::check_template($lit) };
        let a0 = $a0;
        let a1 = $a1;
        let a2 = $a2;
        let a3 = $a3;
        let a4 = $a4;
        $report(|| {
            $crate::render(
                $lit,
                ::core::format_args!($lit, a0, a1, a2, a3, a4),
                &[
                    $crate::TrArg::of(&a0),
                    $crate::TrArg::of(&a1),
                    $crate::TrArg::of(&a2),
                    $crate::TrArg::of(&a3),
                    $crate::TrArg::of(&a4),
                ],
            )
        })
    }};
}

/// The formatted, translated message as a `String`. A program's
/// own message macros are this one plus a way of showing it.
#[macro_export]
macro_rules! tr {
    ($($arg:tt)*) => {
        $crate::__message!($crate::text, $($arg)*)
    };
}

/// [`tr_template`] with its arguments spelled inline.
///
/// The escape hatch from the checked family, for a format that is data. Every
/// use is a place where the message text lives somewhere the compiler cannot
/// see it, and each one carries a note saying where.
#[macro_export]
macro_rules! tr_c {
    ($fmt:expr $(, $arg:expr)* $(,)?) => {
        $crate::tr_template(
            $fmt,
            &[$($crate::TrArg::of(&$arg)),*],
        )
    };
}

/// [`tr_c!`] for a template `ngettext` already translated.
#[macro_export]
macro_rules! tr_plural {
    ($fmt:expr $(, $arg:expr)* $(,)?) => {
        $crate::render_template_c(
            $fmt,
            &[$($crate::TrArg::of(&$arg)),*],
        )
    };
}

#[cfg(test)]
mod tests {
    #[test]
    fn tr_formats_the_literal_when_nothing_translates_it() {
        // No catalogue ships with this tree, so `tr!` is `format_args!` plus
        // a lookup that misses.
        assert_eq!(tr!("E32: No file name"), "E32: No file name");
        assert_eq!(
            tr!("E1510: Value too large: {}", 7),
            "E1510: Value too large: 7"
        );
        let name = "x";
        assert_eq!(tr!("E480: No match: {name}"), "E480: No match: x");
    }
}
