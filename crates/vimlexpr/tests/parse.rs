//! The expression parser, driven end to end the way
//! `nvim_parse_expression` drives it.
//!
//! These exist as much for Miri as for the assertions: the parser builds its
//! tree in an arena while it splices operators in above values it has
//! already built, and an indexing mistake anywhere in that traffic shows up
//! here and nowhere in the RPC specs.

use std::fmt::Write as _;

use vimlexpr::{Ast, Input, NodeId, NodeKind, ParseFlags};

/// `ParseFlags::MULTI`, the flag `nvim_parse_expression` passes when it is
/// allowed to stop at the first thing that cannot continue the expression.
const MULTI: ParseFlags = ParseFlags::MULTI;

/// `ParseFlags::PARSE_LET`: the token stream is an assignment lvalue, which
/// has its own grammar and its own parse-type stack.
const PARSE_LET: ParseFlags = ParseFlags::PARSE_LET;

fn node_name(ast: &Ast<'_>, node: NodeId) -> &'static str {
    ast[node].kind.name()
}

/// What a node carries beyond its type, for the two kinds that carry
/// something `nvim_parse_expression` does not report:
///
/// - a figure brace's *remaining guesses* about what it will turn out to be
///   (`\` lambda, `d` dictionary, `i` curly-braces name), which the parser
///   narrows as it reads and which decide how the node is finally classified;
/// - a string literal's decoded value, where an **empty** literal has no
///   value at all rather than an empty one — the API renders both as `""`.
fn node_detail(ast: &Ast<'_>, node: NodeId) -> String {
    let name = node_name(ast, node);
    let node = &ast[node];
    if let Some(guesses) = node.figure_guesses() {
        return format!(
            "{name}({}{}{})",
            if guesses.lambda { "\\" } else { "-" },
            if guesses.dict { "d" } else { "-" },
            if guesses.ident { "i" } else { "-" },
        );
    }
    match &node.kind {
        NodeKind::SingleQuotedString { value } | NodeKind::DoubleQuotedString { value } => {
            match value {
                None => format!("{name}(val=NULL)"),
                Some(bytes) => format!("{name}(val={:?})", String::from_utf8_lossy(bytes)),
            }
        }
        _ => name.to_owned(),
    }
}

/// A parenthesised dump of the tree: `Type(child, child)`. This is the same
/// information `nvim_parse_expression` reports, in the same order, so it
/// pins the shape without depending on the RPC encoding. `detailed` adds
/// what the API leaves out — see [`node_detail`].
fn dump_with(ast: &Ast<'_>, node: NodeId, out: &mut String, detailed: bool) {
    if detailed {
        out.push_str(&node_detail(ast, node));
    } else {
        out.push_str(node_name(ast, node));
    }
    let children: Vec<NodeId> = ast.children(node).collect();
    if children.is_empty() {
        return;
    }
    out.push('(');
    for (index, child) in children.into_iter().enumerate() {
        if index != 0 {
            out.push_str(", ");
        }
        dump_with(ast, child, out, detailed);
    }
    out.push(')');
}

struct Parsed {
    tree: String,
    /// The same tree with each node's payload spelled out.
    detail: String,
    error: Option<String>,
    groups: Vec<String>,
    /// How much of the input the parser consumed — `east2lua`'s `len`. The
    /// whole line where the cursor wrapped onto the next one.
    len: usize,
}

/// Parse `expr` and answer its tree dump, its error message and the
/// highlight groups it logged.
fn parse_with_flags(expr: &str, flags: ParseFlags) -> Parsed {
    parse_cut(expr, expr.len(), flags)
}

/// [`parse_with_flags`] over the first `size` bytes of `expr`: the parser
/// must not read past the line it was handed.
fn parse_cut(expr: &str, size: usize, flags: ParseFlags) -> Parsed {
    let mut input = Input::new(&expr.as_bytes()[..size]).with_highlights();
    let ast = input.parse(flags);

    let mut tree = String::new();
    let mut detail = String::new();
    match ast.root() {
        None => {
            tree.push_str("<empty>");
            detail.push_str("<empty>");
        }
        Some(root) => {
            dump_with(&ast, root, &mut tree, false);
            dump_with(&ast, root, &mut detail, true);
        }
    }
    let error = ast.error().map(|err| {
        let msg = err.message;
        match err.arg.filter(|arg| !arg.is_empty()) {
            Some(arg) => {
                let mut rendered = String::new();
                write!(rendered, "{}", String::from_utf8_lossy(arg)).unwrap();
                msg.replace("%.*s", &rendered)
            }
            None => msg.to_owned(),
        }
    });

    // How far the parser got. The cursor wraps onto the next line the
    // moment it reaches the end of this one, so a parse that consumed
    // everything reports the line's own size rather than a column.
    let pos = input.position();
    let len = if pos.line == 0 { pos.col } else { size };
    let groups = input
        .take_highlights()
        .iter()
        .map(|chunk| chunk.name().to_owned())
        .collect();
    Parsed {
        tree,
        detail,
        error,
        groups,
        len,
    }
}

fn parse(expr: &str) -> Parsed {
    parse_with_flags(expr, ParseFlags::NONE)
}

fn tree(expr: &str) -> String {
    let parsed = parse(expr);
    assert_eq!(parsed.error, None, "{expr} parsed with an error");
    parsed.tree
}

#[test]
fn arithmetic_binds_tighter_than_comparison() {
    assert_eq!(tree("1"), "Integer");
    assert_eq!(tree("1 + 2"), "BinaryPlus(Integer, Integer)");
    assert_eq!(
        tree("1 + 2 * 3"),
        "BinaryPlus(Integer, Multiplication(Integer, Integer))"
    );
    assert_eq!(
        tree("1 * 2 + 3"),
        "BinaryPlus(Multiplication(Integer, Integer), Integer)"
    );
    assert_eq!(
        tree("a == b + 1"),
        "Comparison(PlainIdentifier, BinaryPlus(PlainIdentifier, Integer))"
    );
    // Unary minus is above multiplication and below subscripting.
    assert_eq!(
        tree("-a[0]"),
        "UnaryMinus(Subscript(PlainIdentifier, Integer))"
    );
}

#[test]
fn ternary_is_right_associative() {
    assert_eq!(
        tree("a ? b : c ? d : e"),
        "Ternary(PlainIdentifier, TernaryValue(PlainIdentifier, \
         Ternary(PlainIdentifier, TernaryValue(PlainIdentifier, PlainIdentifier))))"
    );
}

#[test]
fn calls_lists_and_dictionaries() {
    assert_eq!(
        tree("abs(-3)"),
        "Call(PlainIdentifier, UnaryMinus(Integer))"
    );
    assert_eq!(tree("f()"), "Call(PlainIdentifier)");
    assert_eq!(
        tree("[1, 2, 3]"),
        "ListLiteral(Comma(Integer, Comma(Integer, Integer)))"
    );
    assert_eq!(tree("[]"), "ListLiteral");
    assert_eq!(
        tree("{'a': 1}"),
        "DictLiteral(Colon(SingleQuotedString, Integer))"
    );
    assert_eq!(
        tree("{-> 1}"),
        "Lambda(Arrow(Integer))",
        "a lambda with no arguments has only its arrow"
    );
    assert_eq!(
        tree("{a, b -> a}"),
        "Lambda(Comma(PlainIdentifier, PlainIdentifier), Arrow(PlainIdentifier))"
    );
}

/// `d.key` is a subscript only when what follows looks like a key and no
/// space intervenes; otherwise the parser rewrites the node to a plain
/// concatenation, because it cannot know whether `d` is a dictionary.
#[test]
fn dot_is_a_subscript_only_when_a_key_follows_immediately() {
    assert_eq!(tree("d.a"), "ConcatOrSubscript(PlainIdentifier, PlainKey)");
    assert_eq!(
        tree("d. a"),
        "Concat(PlainIdentifier, PlainIdentifier)",
        "a space after the dot forces concatenation"
    );
    assert_eq!(
        tree("d.g:a"),
        "Concat(PlainIdentifier, PlainIdentifier)",
        "a scoped name cannot be a key"
    );
}

#[test]
fn options_registers_and_environment_variables() {
    assert_eq!(tree("&option"), "Option");
    assert_eq!(tree("&l:option"), "Option");
    assert_eq!(tree("@a"), "Register");
    assert_eq!(tree("$HOME"), "Environment");
    assert_eq!(tree("!a"), "Not(PlainIdentifier)");
}

#[test]
fn strings_are_leaves_whatever_they_contain() {
    // The double-quoted decoder rewrites escapes in place, which is what
    // moves its shift log off the inline array further down.
    assert_eq!(tree(r#""a\nb""#), "DoubleQuotedString");
    assert_eq!(tree(r"'it''s'"), "SingleQuotedString");
    assert_eq!(
        tree(r#""a" . "b""#),
        "Concat(DoubleQuotedString, DoubleQuotedString)"
    );
}

/// The AST stack starts at zero capacity and every nested value pushes onto
/// it, so a deeply nested expression is what exercises its growth. The C's
/// inline array held sixteen.
#[test]
fn deep_nesting_grows_the_ast_stack() {
    let depth = 40;
    let expr = format!("{}1{}", "(".repeat(depth), ")".repeat(depth));
    let mut expected = String::new();
    for _ in 0..depth {
        expected.push_str("Nested(");
    }
    expected.push_str("Integer");
    expected.push_str(&")".repeat(depth));
    assert_eq!(tree(&expr), expected);
}

/// Same for the parse-type stack, which upstream never freed: each `[` in an
/// assignment lvalue pushes onto it.
#[test]
fn deep_assignment_lvalues_grow_the_parse_type_stack() {
    let expr = format!("a{}", "[b]".repeat(20));
    let parsed = parse_with_flags(&expr, PARSE_LET);
    assert_eq!(parsed.error, None);
    assert!(parsed.tree.starts_with("Subscript("));
}

/// A string long enough to need more than sixteen escape shifts, which is
/// where `parse_quoted_string`'s own vector leaves its inline array.
#[test]
fn many_escapes_grow_the_shift_log() {
    let expr = format!("\"{}\"", r"\n".repeat(40));
    assert_eq!(tree(&expr), "DoubleQuotedString");
}

#[test]
fn errors_carry_the_offending_text() {
    let parsed = parse("1 +");
    assert_eq!(
        parsed.error.as_deref(),
        Some("E15: Expected value, got EOC: %.*s".to_owned()).as_deref(),
        "an empty remainder leaves the placeholder unfilled"
    );
    assert_eq!(parsed.tree, "BinaryPlus(Integer)");

    let parsed = parse("(1");
    assert!(
        parsed
            .error
            .as_deref()
            .is_some_and(|m| m.starts_with("E110:")),
        "unclosed parenthesis: {:?}",
        parsed.error
    );

    let parsed = parse("a ? b");
    assert!(
        parsed
            .error
            .as_deref()
            .is_some_and(|m| m.starts_with("E109:")),
        "ternary without a colon: {:?}",
        parsed.error
    );
}

/// With `EXPR_FLAGS_MULTI` the parser stops at the first token that cannot
/// continue the expression rather than reporting an error.
#[test]
fn multi_stops_instead_of_failing() {
    let parsed = parse_with_flags("1 2", MULTI);
    assert_eq!(parsed.error, None);
    assert_eq!(parsed.tree, "Integer");
}

/// Highlight chunks are part of the public surface: `nvim_parse_expression`
/// reports them and the cmdline highlighter paints them.
#[test]
fn highlighting_names_every_token() {
    assert_eq!(
        parse("1 + 2").groups,
        ["NvimNumber", "NvimBinaryPlus", "NvimNumber"],
        "spacing between valid tokens is left uncoloured"
    );
    assert_eq!(parse("[1]").groups, ["NvimList", "NvimNumber", "NvimList"]);
    assert_eq!(
        parse("1 +").groups,
        ["NvimNumber", "NvimBinaryPlus"],
        "the missing operand is reported through the error, not a chunk"
    );
}

/// A figure brace is coloured when it opens and renamed once the parser knows
/// what the node turned out to be. The rename reaches back into a chunk
/// already in the log, which is the one place the parser writes to a recorded
/// chunk rather than appending.
#[test]
fn figure_braces_are_recoloured_once_their_node_is_known() {
    assert_eq!(parse("{}").groups, ["NvimDict", "NvimDict"]);
    assert_eq!(
        parse("{-> 1}").groups,
        ["NvimLambda", "NvimArrow", "NvimNumber", "NvimLambda"]
    );
    assert_eq!(
        parse("{a}").groups,
        ["NvimCurly", "NvimIdentifierName", "NvimCurly"]
    );
}

/// Two values in a row splice an OpMissing operator in and hand the same
/// token to the dispatcher a second time, now in value position. That
/// re-dispatch is the parser's only backward jump, and every value token
/// class reaches it.
#[test]
fn a_value_in_operator_position_is_dispatched_twice() {
    for (expr, expected) in [
        ("1 2", "OpMissing(Integer, Integer)"),
        ("@a @a", "OpMissing(Register, Register)"),
        ("a $B", "OpMissing(PlainIdentifier, Environment)"),
        ("a &o", "OpMissing(PlainIdentifier, Option)"),
        ("1 'a'", "OpMissing(Integer, SingleQuotedString)"),
        ("1 !2", "OpMissing(Integer, Not(Integer))"),
        (
            "a [b]",
            "OpMissing(PlainIdentifier, ListLiteral(PlainIdentifier))",
        ),
        (
            "1 {a}",
            "OpMissing(Integer, CurlyBracesIdentifier(PlainIdentifier))",
        ),
        (
            "(a) (b)",
            "OpMissing(Nested(PlainIdentifier), Nested(PlainIdentifier))",
        ),
    ] {
        let parsed = parse(expr);
        assert_eq!(parsed.tree, expected, "{expr}");
        assert!(
            parsed
                .error
                .as_deref()
                .is_some_and(|m| m.starts_with("E15: Missing operator")),
            "{expr}: {:?}",
            parsed.error
        );
    }
    // An identifier before the spacing is the documented exception: Vim reads
    // "function (args)" as a call but "(funcref) (args)" as two values.
    assert_eq!(
        tree("a (b)"),
        "Call(PlainIdentifier, PlainIdentifier)",
        "spacing before a call's parenthesis is allowed after an identifier"
    );
}

/// `a{b}c` is one name, not three values: in operator position a figure brace
/// or a bare identifier opens a ComplexIdentifier around what came before.
#[test]
fn curly_braces_names_join_what_precedes_them() {
    assert_eq!(
        tree("a{b}c"),
        "ComplexIdentifier(PlainIdentifier, \
         ComplexIdentifier(CurlyBracesIdentifier(PlainIdentifier), PlainIdentifier))"
    );
    assert_eq!(
        parse("a{b}c").groups,
        [
            "NvimIdentifierName",
            "NvimCurly",
            "NvimIdentifierName",
            "NvimCurly",
            "NvimIdentifierName"
        ]
    );
}

/// A colon inside a subscript is a slice, and either side of it may be
/// missing.
#[test]
fn subscript_slices_may_omit_either_bound() {
    assert_eq!(
        tree("a[:2]"),
        "Subscript(PlainIdentifier, Colon(Missing, Integer))"
    );
    assert_eq!(tree("a[1:]"), "Subscript(PlainIdentifier, Colon(Integer))");
    assert_eq!(tree("a[:]"), "Subscript(PlainIdentifier, Colon(Missing))");
    assert_eq!(
        parse("a[:2]").groups,
        [
            "NvimIdentifierName",
            "NvimSubscriptBracket",
            "NvimSubscriptColon",
            "NvimNumber",
            "NvimSubscriptBracket"
        ]
    );
}

/// The assignment lvalue grammar: only subscripts, curly braces names and
/// list literals may appear to the left of the operator, and only one level
/// of list.
#[test]
fn assignment_lvalues_have_their_own_grammar() {
    for (expr, expected) in [
        ("a = 1", "Assignment(PlainIdentifier, Integer)"),
        (
            "[a] = 1",
            "Assignment(ListLiteral(PlainIdentifier), Integer)",
        ),
        (
            "{a} = 1",
            "Assignment(CurlyBracesIdentifier(PlainIdentifier), Integer)",
        ),
        (
            "a[1] = 2",
            "Assignment(Subscript(PlainIdentifier, Integer), Integer)",
        ),
    ] {
        let parsed = parse_with_flags(expr, PARSE_LET);
        assert_eq!(parsed.error, None, "{expr}");
        assert_eq!(parsed.tree, expected, "{expr}");
    }

    let parsed = parse_with_flags("[[a]] = 1", PARSE_LET);
    assert!(
        parsed
            .error
            .as_deref()
            .is_some_and(|m| m.starts_with("E475: Nested lists")),
        "{:?}",
        parsed.error
    );
    let parsed = parse_with_flags("a . b = 1", PARSE_LET);
    assert!(
        parsed
            .error
            .as_deref()
            .is_some_and(|m| m.starts_with("E15: Cannot concatenate")),
        "{:?}",
        parsed.error
    );
}

/// A separator or closing bracket that has nothing to belong to still
/// produces the node it would have made, wrapped around whatever the stack
/// held.
#[test]
fn a_bracket_or_separator_with_nothing_open_is_reported() {
    for (expr, expected, message) in [
        ("]", "ListLiteral", "E15: Unexpected closing figure brace"),
        ("}", "UnknownFigure", "E15: Unexpected closing figure brace"),
        (
            ")",
            "Nested(Missing)",
            "E15: Expected value, got parenthesis",
        ),
        (
            "1,2",
            "Comma(Integer, Integer)",
            "E15: Comma outside of call, lambda or literal",
        ),
        (
            "1:2",
            "Colon(Integer, Integer)",
            "E15: Colon outside of dictionary or ternary operator",
        ),
        (
            "a->b",
            "Arrow(PlainIdentifier, PlainIdentifier)",
            "E15: Arrow outside of lambda",
        ),
    ] {
        let parsed = parse(expr);
        assert_eq!(parsed.tree, expected, "{expr}");
        assert!(
            parsed
                .error
                .as_deref()
                .is_some_and(|m| m.starts_with(message)),
            "{expr}: {:?}",
            parsed.error
        );
    }
}

/// An invalid token reports what it was trying to be, and the parser
/// dispatches it again as that — so a lone sigil still yields its node.
#[test]
fn an_invalid_token_is_dispatched_as_what_it_meant_to_be() {
    let parsed = parse("&");
    assert_eq!(parsed.tree, "Option");
    assert!(
        parsed
            .error
            .as_deref()
            .is_some_and(|m| m.starts_with("E112:")),
        "{:?}",
        parsed.error
    );
    assert_eq!(parsed.groups, ["NvimInvalidOptionSigil"]);

    let parsed = parse("$");
    assert_eq!(parsed.tree, "Environment");
    assert_eq!(
        parsed.error.as_deref(),
        Some("E15: Environment variable name missing")
    );
}

/// A figure brace could still become a lambda, a dictionary or a
/// curly-braces name, and the node carries which of the three are left. The
/// guesses are narrowed as the parser reads and are what finally classify
/// the node — and they are the one thing `nvim_parse_expression` does *not*
/// report, so nothing outside this file pins them.
#[test]
fn figure_braces_carry_what_they_might_still_be() {
    // Nothing has ruled anything out yet.
    assert_eq!(parse("{").detail, r"UnknownFigure(\di)");
    // A value inside rules out a lambda: its arguments must be plain names.
    assert_eq!(parse("{@a").detail, "UnknownFigure(-di)(Register)");
    // A closing brace with nothing open is not any of the three.
    assert_eq!(parse("}").detail, "UnknownFigure(---)");
    // The classified nodes keep the guesses they were classified by.
    assert_eq!(parse("{}").detail, "DictLiteral(-di)");
    assert_eq!(
        parse("{a}").detail,
        "CurlyBracesIdentifier(-di)(PlainIdentifier)"
    );
    assert_eq!(
        parse("{->@a}").detail,
        r"Lambda(\di)(Arrow(Register))",
        "an arrow settles it, and the dictionary guess survives in the node"
    );
    assert_eq!(
        parse("{a,b}").detail,
        "Lambda(-di)(Comma(PlainIdentifier, PlainIdentifier))",
        "a comma between plain names rules the dictionary out, not the lambda"
    );
    // The second of two adjacent names cannot be a dictionary either: it is
    // already part of a complex identifier.
    assert_eq!(
        parse("{@a}{@b}").detail,
        "ComplexIdentifier(CurlyBracesIdentifier(-di)(Register), \
         CurlyBracesIdentifier(--i)(Register))"
    );
}

/// A string literal's node owns its decoded value — and an *empty* literal
/// leaves a null pointer rather than an empty buffer, which is a distinction
/// the API flattens (it reports `""` for both).
#[test]
fn string_literals_carry_their_decoded_value() {
    assert_eq!(parse(r#""abc""#).detail, "DoubleQuotedString(val=\"abc\")");
    assert_eq!(parse("'abc'").detail, "SingleQuotedString(val=\"abc\")");
    assert_eq!(
        parse(r#""a\nb""#).detail,
        "DoubleQuotedString(val=\"a\\nb\")",
        "the double-quoted decoder resolves escapes into the value"
    );
    assert_eq!(
        parse("'it''s'").detail,
        "SingleQuotedString(val=\"it's\")",
        "a doubled quote is the single-quoted form's only escape"
    );

    for (expr, name) in [
        ("''", "SingleQuotedString"),
        (r#""""#, "DoubleQuotedString"),
        // Unterminated, and still empty.
        ("'", "SingleQuotedString"),
        (r#"""#, "DoubleQuotedString"),
    ] {
        assert_eq!(parse(expr).detail, format!("{name}(val=NULL)"), "{expr}");
    }
}

/// The reader's claimed line size is what bounds the parse, not the buffer
/// behind it: the digits past the end are readable and must not be read.
/// These two cases are the only ones in the shared corpus that the RPC-level
/// suite cannot run, because `nvim_parse_expression` takes a whole string.
#[test]
fn the_readers_line_size_bounds_the_parse() {
    let parsed = parse_cut("01", 1, ParseFlags::NONE);
    assert_eq!(parsed.error, None);
    assert_eq!(parsed.tree, "Integer");
    assert_eq!(parsed.len, 1);
    assert_eq!(parsed.groups, ["NvimNumber"]);

    let parsed = parse_cut("001", 2, ParseFlags::NONE);
    assert_eq!(parsed.error, None);
    assert_eq!(parsed.tree, "Integer");
    assert_eq!(parsed.len, 2);
    assert_eq!(
        parsed.groups,
        ["NvimNumberPrefix", "NvimNumber"],
        "the leading zero of an octal literal is coloured as a prefix"
    );
}

/// `len` is how much of the input the parser consumed, which is what
/// `nvim_parse_expression` reports and what the cmdline highlighter uses to
/// find where the expression ended.
#[test]
fn a_parse_reports_how_much_it_consumed() {
    assert_eq!(parse("1 + 2").len, 5);
    assert_eq!(
        parse_with_flags("1 2", MULTI).len,
        2,
        "with kExprFlagsMulti the parser stops rather than failing, having \
         already taken the spacing that followed the value it kept"
    );
    assert_eq!(
        parse("1 |").len,
        2,
        "the bar ends the command, and is not consumed"
    );
}

/// A colon belongs to the nearest ternary, dictionary or subscript, and to
/// nothing else: not a list, a call's arguments or a ternary that already
/// has its colon.
#[test]
fn a_colon_finds_its_home_or_is_refused() {
    assert_eq!(
        tree("{'a': x ? 1 : 2}"),
        "DictLiteral(Colon(SingleQuotedString, \
         Ternary(PlainIdentifier, TernaryValue(Integer, Integer))))"
    );
    for orphan in [
        "a : b",
        "[a, b : c]",
        "[a : b]",
        "a ? b : c : d",
        "f(a : b)",
    ] {
        let parsed = parse(orphan);
        assert!(
            parsed
                .error
                .as_deref()
                .is_some_and(|m| m.starts_with("E15: Colon outside")),
            "{orphan}: {:?}",
            parsed.error
        );
    }
}

/// Parse a real expression end to end over an input that keeps no
/// highlight log.
#[test]
fn parses_an_expression_without_a_highlight_log() {
    let mut input = Input::new("1 + 2 * abs(-3)");
    let ast = input.parse(ParseFlags::NONE);
    assert!(ast.error().is_none());
    assert!(ast.root().is_some());
    assert!(input.take_highlights().is_empty());
}
