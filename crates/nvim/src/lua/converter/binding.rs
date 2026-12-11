//! The runtime half of the `vim.api` bindings: what every binding does
//! around its own conversions.
//!
//! `tools/apigen` emits one safe `convert` per API function into
//! `lua/api_wrappers/` and the table [`BINDINGS`] that names them. This
//! module builds the `vim.api` table from that table, one Lua function per
//! entry through the [`Stack`]'s [`Dispatch`] trampoline, and is what each
//! of those functions runs: check that Lua handed over the arguments the API
//! function declares, refuse a call that may not run here, hand over to
//! `convert`, and turn the [`Error`] it answers into the [`Raise`] the
//! trampoline raises once this frame — and with it the `Error` and every
//! argument `convert` converted — is gone.

#![forbid(unsafe_code)]

use crate::types::api::ERROR_TYPE_EXCEPTION;
use core::ffi::{CStr, c_int};

use crate::api_error;
use crate::ex_getln::get_text_locked_msg;
use crate::lua::api_wrappers::BINDINGS;
use crate::lua::executor::nlua_is_deferred_safe;
use crate::message::{E_FAST_API_DISABLED, E_TEXTLOCK};
use crate::types::{ERROR_TYPE_VALIDATION, Error};
use luajit::stack::{At, CFunction, Dispatch, Raise, Stack, dispatch_entry};

/// How a result goes back to Lua: `PUSH_SPECIAL` converts `nil` and the
/// other special values the pre-0.11 way, which is what clients of methods
/// older than API level 11 expect. Either way the push borrows the result,
/// and the binding releases the Lua references it holds by dropping it.
pub(crate) const PUSH: bool = false;
pub(crate) const PUSH_SPECIAL: bool = true;

/// The parameter a failed conversion blamed, named in the message: `None`
/// until a conversion fails.
pub(crate) type Blame = Option<&'static CStr>;

/// A binding's own half: pop each argument off the Lua stack, call the API
/// function, hand the result back. Returning — off the end or out of a failed
/// conversion — releases exactly the arguments that were converted, in
/// declaration order, because each one's release is a guard dropped on the
/// way out.
pub(crate) type Convert = fn(&mut Stack, &mut Blame) -> Result<(), Error>;

/// One entry of `vim.api`.
#[derive(Debug)]
pub(crate) struct Binding {
    /// The name Lua calls it by, which is the API function's.
    name: &'static CStr,
    /// How many arguments the API function declares.
    arity: c_int,
    /// The fewest arguments it accepts: `arity`, unless the API contract lets
    /// a caller omit the trailing ones (see [`Binding::at_least`]).
    min_arity: c_int,
    /// How many results `convert` leaves: 0 or 1, unless `own_results`.
    results: c_int,
    /// The API function has a Lua implementation of its own, which pushes
    /// its results itself, as many as it has: whatever is on the stack once
    /// `convert` is done is the result (see [`Binding::own_results`]).
    own_results: bool,
    /// Whether the API function is `fast`, and so may run from a context
    /// where deferring is unsafe.
    fast: bool,
    convert: Convert,
    /// Where this entry sits in [`BINDINGS`], and the C function Lua calls
    /// for it: the trampoline instantiated for that index.
    index: usize,
    entry: CFunction,
}

impl Binding {
    /// An API function that may not run in a fast event, as entry `N` of
    /// [`BINDINGS`].
    pub(crate) const fn deferred<const N: usize>(
        name: &'static CStr,
        arity: c_int,
        results: c_int,
        convert: Convert,
    ) -> Binding {
        Binding {
            name,
            arity,
            min_arity: arity,
            results,
            own_results: false,
            fast: false,
            convert,
            index: N,
            entry: dispatch_entry::<Api, N>(),
        }
    }

    /// A `fast` API function, which has no context to refuse, as entry `N`.
    pub(crate) const fn fast<const N: usize>(
        name: &'static CStr,
        arity: c_int,
        results: c_int,
        convert: Convert,
    ) -> Binding {
        Binding {
            name,
            arity,
            min_arity: arity,
            results,
            own_results: false,
            fast: true,
            convert,
            index: N,
            entry: dispatch_entry::<Api, N>(),
        }
    }

    /// The same binding, accepting as few as `min` arguments: the API
    /// function's trailing ones may be omitted, and its `convert` stands in
    /// each omitted one's empty value. `tools/apigen` names it for the methods
    /// with an `opts` parameter when `tools/apigen/metadata.txt` sets
    /// `contract optional_params=true`.
    pub(crate) const fn at_least(self, min: c_int) -> Binding {
        assert!(
            min <= self.arity,
            "the fewest arguments are no more than the declared ones"
        );
        Binding {
            min_arity: min,
            ..self
        }
    }

    /// The same binding, handing back every value its API function left on
    /// the stack rather than a fixed count: `tools/apigen` names it for the
    /// methods that take the Lua stack (upstream's `lua_State *lstate`).
    pub(crate) const fn own_results(self) -> Binding {
        Binding {
            own_results: true,
            ..self
        }
    }
}

/// [`BINDINGS`] as the trampoline's table.
#[derive(Debug)]
struct Api;

impl Dispatch for Api {
    // Inlined into each trampoline, where the index is a constant: the
    // lookup folds to the one binding.
    #[inline(always)]
    fn run(stack: &mut Stack, index: usize) -> Result<c_int, Raise> {
        match BINDINGS.get(index) {
            Some(binding) => call(stack, binding),
            // Only `Binding`'s constructors name an index, and
            // `add_api_functions` checks each against its slot.
            None => Err(Raise::message("vim.api: no such function")),
        }
    }
}

/// Build the `vim.api` table and set it on the table on top of the stack.
pub(crate) fn add_api_functions(stack: &mut Stack) {
    stack.new_table(0, BINDINGS.len());
    for (index, binding) in BINDINGS.iter().enumerate() {
        assert_eq!(
            binding.index, index,
            "{:?} is not where its entry says",
            binding.name
        );
        stack.push_function(binding.entry);
        stack.set_field(At::from_top(2), binding.name);
    }
    stack.set_field(At::from_top(2), c"api");
}

/// Run `binding` over the frame Lua called it with: everything a binding does
/// around its own conversions. Answers the number of results `convert` left
/// on the stack.
///
/// The arity check comes first and the fast-event refusal second, before any
/// argument is converted, as upstream's generated bindings have them; the
/// active-state switch is `convert`'s, around the API call alone.
fn call(stack: &mut Stack, binding: &Binding) -> Result<c_int, Raise> {
    let argc = stack.top().index();
    if argc < binding.min_arity || argc > binding.arity {
        return Err(refusal(
            &wrong_arity(binding.min_arity, binding.arity),
            None,
        ));
    }
    if !binding.fast && !nlua_is_deferred_safe() {
        return Err(Raise::message(fast_api_refusal(binding.name)));
    }
    let mut blame = None;
    match (binding.convert)(stack, &mut blame) {
        // The arguments are popped by now, so the stack holds the results.
        Ok(()) if binding.own_results => Ok(stack.top().index()),
        Ok(()) => Ok(binding.results),
        Err(err) => Err(refusal(&err, blame)),
    }
}

/// The failed call's message as one string: the parameter a failed
/// conversion blamed, if one did, and the message itself. ([`Raise::message`]
/// puts the source position in front.)
fn refusal(err: &Error, blame: Blame) -> Raise {
    let message = err.message_or_empty().to_bytes();
    match blame {
        Some(param) => Raise::message([b"Invalid '", param.to_bytes(), b"': ", message].concat()),
        None => Raise::message(message),
    }
}

/// `E5560: <name> must not be called in a fast event context`.
fn fast_api_refusal(name: &CStr) -> Vec<u8> {
    let template = E_FAST_API_DISABLED.to_bytes();
    let at = template
        .windows(2)
        .position(|w| w == b"%s")
        .expect("the message has a slot for the name");
    [&template[..at], name.to_bytes(), &template[at + 2..]].concat()
}

/// Refuses a call whose argument count is outside `min..=max`: exactly the
/// declared count when nothing may be omitted, else the range, or only its
/// top when nothing is required.
fn wrong_arity(min: c_int, max: c_int) -> Error {
    let plural = if max == 1 { "" } else { "s" };
    if min == max {
        api_error!(ERROR_TYPE_VALIDATION, "Expected {max} argument{plural}")
    } else if min > 0 {
        api_error!(ERROR_TYPE_VALIDATION, "Expected {min} to {max} arguments")
    } else {
        api_error!(
            ERROR_TYPE_VALIDATION,
            "Expected at most {max} argument{plural}"
        )
    }
}

/// Refuses a call made while the text is locked.
pub(crate) fn text_locked_error() -> Error {
    Error::from_message(ERROR_TYPE_EXCEPTION, get_text_locked_msg())
}

/// Refuses a call made from an expression mapping, which the cmdline window
/// alone would have allowed.
pub(crate) fn expr_map_locked_error() -> Error {
    Error::from_message(ERROR_TYPE_EXCEPTION, E_TEXTLOCK)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(err: &Error) -> String {
        String::from_utf8_lossy(err.message_or_empty().to_bytes()).into_owned()
    }

    #[test]
    fn an_exact_arity_names_the_count() {
        assert_eq!(message(&wrong_arity(1, 1)), "Expected 1 argument");
        assert_eq!(message(&wrong_arity(2, 2)), "Expected 2 arguments");
    }

    /// The messages a binding with omittable arguments refuses with
    /// (upstream's generated bindings at v0.13.0).
    #[test]
    fn a_range_names_its_ends() {
        assert_eq!(message(&wrong_arity(1, 2)), "Expected 1 to 2 arguments");
        assert_eq!(message(&wrong_arity(0, 1)), "Expected at most 1 argument");
        assert_eq!(message(&wrong_arity(0, 2)), "Expected at most 2 arguments");
    }

    #[test]
    fn at_least_lowers_only_the_bottom() {
        fn noop(_: &mut Stack, _: &mut Blame) -> Result<(), Error> {
            Ok(())
        }
        let binding = Binding::deferred::<0>(c"nvim_fixture", 2, 1, noop).at_least(1);
        assert_eq!((binding.min_arity, binding.arity), (1, 2));
        let exact = Binding::fast::<0>(c"nvim_fixture", 2, 1, noop);
        assert_eq!((exact.min_arity, exact.arity), (2, 2));
    }
}
