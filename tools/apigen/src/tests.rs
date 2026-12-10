//! The optional-parameter contract, generated from a small fixture API.
//!
//! The committed tree generates with the contract off, so `just apigen
//! --check` only ever sees that side. These cases generate the other side
//! from fixture signatures and pin what each surface does with it: the
//! RPC wrapper's arity range and empty defaults, the `vim.api` binding's
//! conditional pops and its table entry, and the metadata's
//! `[type, name, optional]` triple. The builtin table's range is pinned
//! beside its emitter, in `eval_funcs`.

use super::*;

/// An API function parsed from its signature, as `collect_api_fns` would
/// have found it in `crate::api::fixture`.
pub(crate) fn api_fn(sig: &str) -> ApiFn {
    let item: syn::ItemFn = syn::parse_str(&format!("{sig} {{}}")).expect("a fixture signature");
    let (ret, fallible) = ret_type(&item.sig.output).expect("a fixture return type");
    ApiFn {
        name: item.sig.ident.to_string(),
        module: "fixture".into(),
        params: classify(&item.sig).expect("fixture parameters"),
        ret,
        fallible,
        is_unsafe: item.sig.unsafety.is_some(),
        first_optional: None,
    }
}

/// The same, generated under the optional-parameter contract.
pub(crate) fn contract_fn(sig: &str) -> ApiFn {
    let mut f = api_fn(sig);
    f.first_optional = opts_index(&f).expect("a fixture the contract admits");
    f
}

pub(crate) fn spec(name: &str) -> Spec {
    Spec {
        name: name.into(),
        since: Some(11),
        ..Spec::default()
    }
}

const EXEC2: &str = "pub fn nvim_exec2(channel_id: uint64_t, src: ApiString, \
                     opts: &mut KeyDict_exec_opts) -> Result<ApiDict, Error>";
const GET_CONTEXT: &str =
    "pub fn nvim_get_context(opts: &mut KeyDict_context) -> Result<ApiDict, Error>";
const TAIL: &str = "pub fn nvim_tail(n: Integer, opts: &mut KeyDict_tail, rest: Array, \
                    more: ApiDict) -> Result<(), Error>";
const GET_VAR: &str = "pub fn nvim_get_var(name: ApiString) -> Result<Object, Error>";

fn wrapper(f: &ApiFn) -> String {
    let mut out = String::new();
    emit_fn(&mut out, f, &spec(&f.name)).expect("a wrapper");
    out
}

fn binding(f: &ApiFn) -> String {
    let mut out = String::new();
    emit_lua_fn(&mut out, f, &spec(&f.name)).expect("a binding");
    out
}

#[test]
fn opts_and_what_follows_it_are_optional() {
    assert_eq!(contract_fn(EXEC2).first_optional, Some(1));
    assert_eq!(contract_fn(GET_CONTEXT).first_optional, Some(0));
    assert_eq!(contract_fn(TAIL).first_optional, Some(1));
    assert_eq!(contract_fn(GET_VAR).first_optional, None);
}

#[test]
fn only_a_keyset_called_opts_opens_the_optional_tail() {
    // A plain Dict is not a keyset, and a keyset by another name is not `opts`.
    let plain = api_fn("pub fn nvim_plain(opts: ApiDict) -> Result<(), Error>");
    assert_eq!(opts_index(&plain), Ok(None));
    let named = api_fn("pub fn nvim_named(val: &mut KeyDict_highlight) -> Result<(), Error>");
    assert_eq!(opts_index(&named), Ok(None));
}

#[test]
fn a_scalar_after_opts_is_refused() {
    let f = api_fn("pub fn nvim_bad(opts: &mut KeyDict_x, count: Integer) -> Result<(), Error>");
    assert_eq!(
        opts_index(&f),
        Err(
            "nvim_bad: optional param \"count\" has type \"Integer\" but (currently) we \
             assume Dict/Array"
                .into()
        )
    );
}

#[test]
fn without_the_contract_every_argument_is_required() {
    let out = wrapper(&api_fn(EXEC2));
    assert!(out.contains("if args.len() != 2 {"), "{out}");
    assert!(
        out.contains("return Err(wrong_arity(2, args.len()));"),
        "{out}"
    );
    assert!(!out.contains("wrong_arity_range"), "{out}");
    let out = binding(&api_fn(EXEC2));
    assert!(!out.contains("stack.top()"), "{out}");
}

#[test]
fn the_wrapper_accepts_the_range() {
    let out = wrapper(&contract_fn(EXEC2));
    assert!(
        out.contains("if args.is_empty() || args.len() > 2 {"),
        "{out}"
    );
    assert!(
        out.contains("return Err(wrong_arity_range(1, 2, args.len()));"),
        "{out}"
    );
    // With nothing required, only the top is tested.
    let out = wrapper(&contract_fn(GET_CONTEXT));
    assert!(out.contains("if args.len() > 1 {"), "{out}");
    assert!(
        out.contains("return Err(wrong_arity_range(0, 1, args.len()));"),
        "{out}"
    );
}

#[test]
fn the_wrapper_spells_its_tests_the_way_clippy_wants() {
    // Two required: the plain range.
    let f = contract_fn(
        "pub fn nvim_two(a: Integer, b: Integer, opts: &mut KeyDict_x) -> Result<(), Error>",
    );
    assert!(wrapper(&f).contains("if args.len() < 2 || args.len() > 3 {"));
    // An omittable first argument is "sent" when the array is not empty.
    let out = wrapper(&contract_fn(GET_CONTEXT));
    assert!(out.contains("= if !args.is_empty() {"), "{out}");
}

#[test]
fn the_wrapper_fills_an_omitted_argument_with_its_empty_value() {
    let out = wrapper(&contract_fn(TAIL));
    // The required argument is read unconditionally.
    assert!(
        out.contains("let Some(arg_1) = as_integer(args[0].take()) else {"),
        "{out}"
    );
    for (slot, empty) in [
        (2, "KeyDict_tail::default()"),
        (3, "Array::new()"),
        (4, "ApiDict::new()"),
    ] {
        let index = slot - 1;
        let read = out
            .split(&format!("arg_{slot}"))
            .nth(1)
            .unwrap_or_else(|| panic!("no arg_{slot} in {out}"));
        assert!(
            read.contains(&format!("= if args.len() > {index} {{")),
            "{out}"
        );
        assert!(
            read.contains(&format!("}} else {{\n        {empty}\n    }};")),
            "{out}"
        );
    }
    // A value of the wrong type is still refused, by its position.
    assert!(
        out.contains("return Err(wrong_type(3, c\"nvim_tail\", c\"Array\"));"),
        "{out}"
    );
    // The keyset goes to the call by reference, as a required one does.
    assert!(
        out.contains("nvim_tail(arg_1, &mut arg_2, arg_3, arg_4)?"),
        "{out}"
    );
}

#[test]
fn the_wrapper_support_names_the_range() {
    let (_, code) = READERS
        .iter()
        .find(|(name, _)| *name == "wrong_arity_range")
        .expect("the range refusal is support code");
    assert!(
        code.contains("\"Wrong number of arguments: expecting {min} to {max} but got {got}\""),
        "{code}"
    );
    assert!(
        code.contains("\"Wrong number of arguments: expecting at most {max} but got {got}\""),
        "{code}"
    );
}

#[test]
fn the_binding_pops_only_what_the_caller_passed() {
    let out = binding(&contract_fn(TAIL));
    assert!(
        out.contains("let mut arg_2 = KeyDict_tail::default();"),
        "{out}"
    );
    assert!(out.contains("if stack.top() == At::arg(2) {"), "{out}");
    assert!(
        out.contains("pop_keydict(stack, &mut arg_2, blame)?;"),
        "{out}"
    );
    assert!(
        out.contains("let arg_3 = if stack.top() == At::arg(3) {"),
        "{out}"
    );
    assert!(
        out.contains("pop_array(stack).inspect_err(|_| *blame = Some(c\"rest\"))?"),
        "{out}"
    );
    assert!(out.contains("Array::new()"), "{out}");
    assert!(
        out.contains("let arg_4 = if stack.top() == At::arg(4) {"),
        "{out}"
    );
    assert!(out.contains("ApiDict::new()"), "{out}");
    // Highest slot first, as the stack hands them back.
    let (four, three, two) = (
        out.find("let arg_4").unwrap(),
        out.find("let arg_3").unwrap(),
        out.find("let mut arg_2").unwrap(),
    );
    assert!(four < three && three < two, "{out}");
    // The required argument is popped unconditionally.
    assert!(out.contains("let arg_1 = pop_integer(stack)"), "{out}");
}

#[test]
fn the_binding_table_names_the_fewest_arguments() {
    let (exec2, get_var) = (contract_fn(EXEC2), contract_fn(GET_VAR));
    let (s1, s2) = (spec("nvim_exec2"), spec("nvim_get_var"));
    let mut out = String::new();
    emit_lua_registration(&mut out, &[(&exec2, &s1), (&get_var, &s2)]);
    assert!(
        out.contains(
            "Binding::deferred::<0>(c\"nvim_exec2\", 2, 1, convert_nvim_exec2).at_least(1),"
        ),
        "{out}"
    );
    assert!(
        out.contains("Binding::deferred::<1>(c\"nvim_get_var\", 1, 1, convert_nvim_get_var),"),
        "{out}"
    );
}

/// The packed `functions` section for `fns`, under the contract or not.
fn packed(fns: Vec<ApiFn>, optional_params: bool) -> Vec<u8> {
    let specs: Vec<Spec> = fns.iter().map(|f| spec(&f.name)).collect();
    let api: BTreeMap<String, ApiFn> = fns.into_iter().map(|f| (f.name.clone(), f)).collect();
    let functions = metadata_functions(&api, &specs, &[]).expect("metadata");
    let sidecar = Sidecar {
        optional_params,
        build: "fixture".into(),
        ..Sidecar::default()
    };
    pack_metadata([0, 13, 0], &sidecar, &[], &functions)
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn the_metadata_publishes_the_optional_flag() {
    let blob = packed(vec![contract_fn(EXEC2), contract_fn(GET_VAR)], true);
    // nvim_exec2: [["String", "src", false], ["Dict", "opts", true]], the
    // shape of api_level_15.mpack's entry, byte for byte.
    assert!(
        contains(
            &blob,
            b"\xaaparameters\x92\x93\xa6String\xa3src\xc2\x93\xa4Dict\xa4opts\xc3"
        ),
        "{blob:x?}"
    );
    // nvim_get_var: [["String", "name", false]].
    assert!(
        contains(&blob, b"\xaaparameters\x91\x93\xa6String\xa4name\xc2"),
        "{blob:x?}"
    );
}

#[test]
fn without_the_contract_the_metadata_keeps_its_pairs() {
    let blob = packed(vec![api_fn(EXEC2)], false);
    assert!(
        contains(
            &blob,
            b"\xaaparameters\x92\x92\xa6String\xa3src\x92\xa4Dict\xa4opts"
        ),
        "{blob:x?}"
    );
}

#[test]
fn the_contract_line_is_required_and_read() {
    let dir = std::env::temp_dir().join(format!("apigen-contract-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("metadata.txt");
    let base = "version api_level=1 api_compatible=0 api_prerelease=false prerelease=false \
                build=x\nerror_type Exception id=0\ntype Buffer id=0 prefix=nvim_buf_\n";
    for (contract, want) in [
        ("contract optional_params=true\n", Ok(true)),
        ("contract optional_params=false\n", Ok(false)),
        ("", Err(())),
    ] {
        std::fs::write(&path, format!("{base}{contract}")).unwrap();
        let got = parse_sidecar(&path)
            .map(|s| s.optional_params)
            .map_err(|_| ());
        assert_eq!(got, want, "{contract:?}");
    }
    std::fs::remove_dir_all(&dir).ok();
}
