//! The option table, from `crates/nvim/src/options.lua` (upstream's
//! v0.13.0 `src/nvim/options.lua`, vendored).
//!
//! Upstream's `src/gen/gen_options.lua` turned that file into generated
//! headers: the `options[]` array itself, the `OptIndex` and per-scope index
//! enums, the name lookup, the flag enums and arrays of valid values, the
//! `dict` grammars (and their keysets), and the `chars` dispatch tables.
//! This is the same job in Rust, reading the same vendored metadata. What a
//! row's `schema` means is [`read_schema`]'s business; the rest is
//! `gen_options.lua`'s `dump_option` field by field.
//!
//! Three things differ from upstream's output, each on purpose:
//!
//! * A `dict` schema yields its grammar (`OPT_*_SCHEMA`, which
//!   `crate::optionstr`'s `opt_strings_check` validates against) but no
//!   keyset struct: the crate parses each `dict` option where it applies it.
//! * `chars` and `flagchars` schemas yield nothing here: the crate keeps the
//!   'listchars'/'fillchars' tables and the letter enums ('cpoptions',
//!   'formatoptions', …) by hand.
//! * A callback option (`type = 'func'`/`'expr'`) is declared a string, as
//!   upstream's `opt_type_enum` declares it, flagged
//!   `OPT_FLAG_FUNC`/`OPT_FLAG_EXPR`, and its variable is a `Callback`
//!   (`CbOpt`, `OptVar::Callback`).
//!
//! Two things upstream deferred to the C compiler have to be settled here:
//!
//! * `enable_if` and a default's `condition` were `#if defined(...)`. The
//!   transpiled tree is the behaviour of record and it was compiled for
//!   Unix, so [`DEFINED`] fixes the same answers. A port to another target
//!   changes that list, and the option table with it.
//! * A default that reads `macros('DFLT_COLS', 'number')` names a C macro.
//!   Those survived transpilation as ordinary `pub const` items, so the
//!   generated table references them by name rather than baking in a value.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use crate::lua::{Table, Value, read_table};
use crate::{Emitted, chunked, rustfmt};

/// The preprocessor symbols the transpiled tree was compiled with, as far as
/// `options.lua` asks. Everything else is undefined.
const DEFINED: &[&str] = &["UNIX"];

/// `scope_idx` is indexed by `OptScope`, which is not the order
/// `valid_scopes` lists the scopes in.
const SCOPE_IDX_ORDER: [&str; 4] = ["global", "win", "buf", "tab"];

/// `list` -> the flags it contributes, in upstream's order.
const LIST_FLAGS: &[(&str, &[&str])] = &[
    ("comma", &["OPT_FLAG_COMMA"]),
    ("onecomma", &["OPT_FLAG_ONE_COMMA"]),
    ("commacolon", &["OPT_FLAG_COMMA", "OPT_FLAG_COLON"]),
    ("onecommacolon", &["OPT_FLAG_ONE_COMMA", "OPT_FLAG_COLON"]),
    ("flags", &["OPT_FLAG_FLAG_LIST"]),
    ("flagscomma", &["OPT_FLAG_COMMA", "OPT_FLAG_FLAG_LIST"]),
];

/// A `redraw` entry -> its flag.
const REDRAW_FLAGS: &[(&str, &str)] = &[
    ("ui_option", "OPT_FLAG_UI_OPTION"),
    ("tabline", "OPT_FLAG_REDR_TABL"),
    ("statuslines", "OPT_FLAG_REDR_STAT"),
    ("current_window", "OPT_FLAG_REDR_WIN"),
    ("current_buffer", "OPT_FLAG_REDR_BUF"),
    ("all_windows", "OPT_FLAG_REDR_ALL"),
    ("curswant", "OPT_FLAG_CURSWANT"),
    ("highlight_only", "OPT_FLAG_HL_ONLY"),
];

/// The boolean option attributes that become flags, in the order the table's
/// `|` chains spell them.
const BOOL_FLAGS: &[(&str, &str)] = &[
    ("nodefault", "OPT_FLAG_NO_DEFAULT"),
    ("no_mkrc", "OPT_FLAG_NO_MKRC"),
    ("secure", "OPT_FLAG_SECURE"),
    ("gettext", "OPT_FLAG_GETTEXT"),
    ("noglob", "OPT_FLAG_NO_GLOB"),
    ("normal_fname_chars", "OPT_FLAG_N_FNAME"),
    ("normal_dname_chars", "OPT_FLAG_N_DNAME"),
    ("pri_mkrc", "OPT_FLAG_PRI_MKRC"),
    ("deny_duplicates", "OPT_FLAG_NO_DUP"),
    ("modelineexpr", "OPT_FLAG_MLE"),
];

/// The keys an option row may carry. Anything else is an error, so a key
/// upstream adds is noticed rather than dropped. `desc`, `short_desc`,
/// `tags`, `vim` and `vi_def` are documentation only.
const KNOWN_KEYS: &[&str] = &[
    "abbreviation",
    "alias",
    "cb",
    "defaults",
    "deny_duplicates",
    "desc",
    "enable_if",
    "expand",
    "expand_cb",
    "flags_varname",
    "full_name",
    "immutable",
    "list",
    "modelineexpr",
    "no_mkrc",
    "nodefault",
    "noglob",
    "normal_dname_chars",
    "normal_fname_chars",
    "pri_mkrc",
    "redraw",
    "schema",
    "scope",
    "secure",
    "short_desc",
    "tags",
    "type",
    "validation_cb",
    "varname",
    "vi_def",
    "vim",
];

/// One entry of an option's completion values: a name, plus the values a
/// `dict` key of kind `enum` accepts after its `name:`.
struct Choice {
    name: String,
    nested: Vec<Choice>,
}

/// The kind of value one key of a `dict` schema takes.
enum DictKind {
    /// A bare word: present or not.
    Flag,
    /// `key:N`, a non-negative number.
    Num,
    /// `key:N`, a number that may be negative.
    SNum,
    /// `key:value`, one of the listed words.
    Enum(Vec<String>),
    /// `key:value`, any string.
    Str,
}

/// One key of a `dict` schema.
struct DictKey {
    name: String,
    kind: DictKind,
}

/// What an option's `schema` says about its value, as far as the table needs
/// it: the words `:set` completes (`schema_values`), the bits a `flags`
/// schema parses into, and the grammar of a `dict` one.
///
/// A `chars` schema ('listchars', 'fillchars') and a `flagchars` one
/// ('cpoptions', 'formatoptions', …) complete themselves and have no values;
/// the crate keeps their dispatch tables and letter enums by hand
/// (`crate::optionstr::chars`, `crate::option::defs`).
#[derive(Default)]
struct Schema {
    values: Vec<Choice>,
    flag_enum: Vec<(String, i64)>,
    dict: Vec<DictKey>,
}

/// `schema_values` in options.lua: `flags` tokens, then `enum`/`set` values,
/// then `dict` keys (a typed key as `key:`).
fn read_schema(o: &Table, full_name: &str) -> Result<Schema, String> {
    let fail = |what: &str| format!("option '{full_name}': {what}");
    let Some(schema) = o.table("schema") else {
        return Ok(Schema::default());
    };
    for key in schema.map.keys() {
        if !["chars", "dict", "enum", "flagchars", "flags", "set"].contains(&key.as_str()) {
            return Err(fail(&format!("unknown `schema` field `{key}`")));
        }
    }
    let strings = |t: &Table, what: &str| -> Result<Vec<String>, String> {
        t.array
            .iter()
            .map(|v| match v {
                Value::Str(s) => Ok(s.clone()),
                _ => Err(fail(&format!("a `{what}` entry is not a string"))),
            })
            .collect()
    };
    let mut out = Schema::default();
    if let Some(flags) = schema.table("flags") {
        for (i, entry) in flags.array.iter().enumerate() {
            let (name, token, bit) = match entry {
                Value::Str(name) => (name.clone(), name.clone(), 1i64 << i),
                Value::Table(t) => match (t.array.first(), t.array.get(1), t.array.get(2)) {
                    (Some(Value::Str(name)), Some(Value::Int(bit)), token) => {
                        let token = match token {
                            Some(Value::Str(token)) => token.clone(),
                            None => name.clone(),
                            _ => return Err(fail("a `flags` token override is not a string")),
                        };
                        (name.clone(), token, *bit)
                    }
                    _ => return Err(fail("a `flags` entry is not {string, number[, string]}")),
                },
                _ => return Err(fail("a `flags` entry is neither a string nor a table")),
            };
            out.values.push(Choice {
                name,
                nested: Vec::new(),
            });
            out.flag_enum
                .push((titlecase(token.trim_end_matches(':')), bit));
        }
        out.flag_enum.sort_by_key(|(_, bit)| *bit);
    }
    let words = match (schema.table("enum"), schema.table("set")) {
        (Some(_), Some(_)) => return Err(fail("`schema` has both `enum` and `set`")),
        (Some(t), None) => strings(t, "enum")?,
        (None, Some(t)) => strings(t, "set")?,
        (None, None) => Vec::new(),
    };
    out.values.extend(words.into_iter().map(|name| Choice {
        name,
        nested: Vec::new(),
    }));
    if let Some(dict) = schema.table("dict") {
        for entry in &dict.array {
            let key = match entry {
                Value::Str(name) => DictKey {
                    name: name.clone(),
                    kind: DictKind::Flag,
                },
                Value::Table(t) => {
                    let (Some(Value::Str(name)), Some(Value::Str(kind))) =
                        (t.array.first(), t.array.get(1))
                    else {
                        return Err(fail("a `dict` entry is not {string, string, ...}"));
                    };
                    let kind = match kind.as_str() {
                        "num" => DictKind::Num,
                        "snum" => DictKind::SNum,
                        "str" => DictKind::Str,
                        "enum" => {
                            let values = match t.array.get(2) {
                                Some(Value::Table(opts)) => opts.table("values"),
                                _ => None,
                            };
                            let values =
                                values.ok_or_else(|| fail("an `enum` dict key has no values"))?;
                            DictKind::Enum(strings(values, "values")?)
                        }
                        other => return Err(fail(&format!("bad dict kind `{other}`"))),
                    };
                    DictKey {
                        name: name.clone(),
                        kind,
                    }
                }
                _ => return Err(fail("a `dict` entry is neither a string nor a table")),
            };
            out.values.push(match &key.kind {
                DictKind::Flag => Choice {
                    name: key.name.clone(),
                    nested: Vec::new(),
                },
                DictKind::Enum(values) => Choice {
                    name: format!("{}:", key.name),
                    nested: values
                        .iter()
                        .map(|name| Choice {
                            name: name.clone(),
                            nested: Vec::new(),
                        })
                        .collect(),
                },
                _ => Choice {
                    name: format!("{}:", key.name),
                    nested: Vec::new(),
                },
            });
            out.dict.push(key);
        }
    }
    Ok(out)
}

/// A default value, once the `condition` has been settled.
enum Default {
    Bool(bool),
    Int(i64),
    /// A literal string, as a Rust `c"..."` literal body.
    Str(String),
    /// A C constant that holds the default: its name and its type.
    Macro(String, &'static str),
}

struct Opt {
    index: usize,
    full_name: String,
    abbreviation: Option<String>,
    names: Vec<String>,
    ty: String,
    /// A callback option (`type = 'func'`/`'expr'`): declared a string, but
    /// its variable holds a `Callback`.
    callback: bool,
    scope: Vec<String>,
    /// Index within each scope's own enum, for the scopes it has.
    scope_idx: BTreeMap<String, usize>,
    varname: Option<String>,
    flags_varname: Option<String>,
    flags: Vec<String>,
    /// The option's own flag enum: one `(suffix, value)` per bit its parsed
    /// value can carry, in ascending value order. Empty when it has none.
    flag_enum: Vec<(String, i64)>,
    values: Vec<Choice>,
    /// The grammar of a `dict` schema, empty for any other option.
    dict: Vec<DictKey>,
    validate_cb: Option<String>,
    did_set_cb: Option<String>,
    expand_cb: Option<String>,
    immutable: bool,
    def_val: Default,
}

impl Opt {
    /// The `OptIndex` constant for this option.
    fn index_const(&self) -> String {
        screaming(&format!("kOpt{}", titlecase(&self.full_name)))
    }

    /// The prefix its `values` arrays are named with.
    fn values_prefix(&self) -> String {
        format!(
            "opt_{}",
            self.abbreviation.as_ref().unwrap_or(&self.full_name)
        )
    }

    /// The name its flag enum is spelled with: an abbreviated option is known
    /// by its abbreviation here, not its full name.
    fn flags_name(&self) -> String {
        titlecase(self.abbreviation.as_ref().unwrap_or(&self.full_name))
    }

    /// The type its flag enum's constants carry.
    fn flags_type(&self) -> String {
        format!("Opt{}Flags", self.flags_name())
    }

    /// The constant naming one bit of its flag enum.
    fn flag_const(&self, suffix: &str) -> String {
        screaming(&format!("kOpt{}Flag{}", self.flags_name(), suffix))
    }
}

/// `lowercase_to_titlecase`: split on `-`/`_`, capitalize, join.
fn titlecase(s: &str) -> String {
    s.split(['-', '_'])
        .map(|word| match word.chars().next() {
            Some(c) => c.to_uppercase().collect::<String>() + &word[c.len_utf8()..],
            None => String::new(),
        })
        .collect()
}

/// The index constant naming an option's row in one scope's enum.
fn scope_const(scope: &str, name: &str) -> String {
    screaming(&format!("k{}Opt{}", titlecase(scope), titlecase(name)))
}

/// Upstream's `kCamelCase` constant name in Rust's constant case, the `k`
/// dropped: `OPT_BO_FLAG_ALL` -> `OPT_BO_FLAG_ALL`. A word break falls before
/// an upper-case letter that follows a lower-case letter or a digit, and
/// before the last capital of a run that a lower-case letter follows.
fn screaming(name: &str) -> String {
    let base = match name.strip_prefix('k') {
        Some(rest) if rest.starts_with(|c: char| c.is_ascii_uppercase()) => rest,
        _ => name,
    };
    let chars: Vec<char> = base.chars().collect();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if i > 0 && c.is_ascii_uppercase() {
            let prev = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(char::is_ascii_lowercase);
            if prev.is_ascii_lowercase()
                || prev.is_ascii_digit()
                || (prev.is_ascii_uppercase() && next_lower)
            {
                out.push('_');
            }
        }
        if c == '_' && out.ends_with('_') {
            continue;
        }
        out.push(c.to_ascii_uppercase());
    }
    out
}

/// Render a string as the body of a Rust `c"..."` literal.
fn c_literal(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                write!(out, "\\x{:02x}", c as u32).unwrap();
            }
            c => out.push(c),
        }
    }
    out
}

/// Defaults the editor cannot draw yet, replaced by the v0.12.7 ones.
///
/// BRINGUP-STUB(d): 0.13's 'statusline' default (ffd16270e2) uses
/// statusline features not ported yet — highlight scope `%#(…%#)`
/// (14ed853cc4), auto-hiding `%(…%)` groups around `%{` (8aa75843da,
/// 3808c00fc8), group-scoped `%<` (444d0b8b6c) — and its 'rulerformat'
/// default (ca07e505f9) replaces the C ruler, which is still the port's.
/// Each row goes when the display code it waits on lands.
const DEFAULT_OVERRIDES: [(&str, &str); 2] = [
    (
        "statusline",
        r#"%<%f %h%w%m%r %{% v:lua.require('vim._core.util').term_exitcode() %}%=%{% luaeval('(package.loaded[''vim.ui''] and vim.api.nvim_get_current_win() == tonumber(vim.g.actual_curwin or -1) and vim.ui.progress_status()) or '''' ')%}%{% &showcmdloc == 'statusline' ? '%-10.S ' : '' %}%{% exists('b:keymap_name') ? '<'..b:keymap_name..'> ' : '' %}%{% &busy > 0 ? '◐ ' : '' %}%{% luaeval('(package.loaded[''vim.diagnostic''] and next(vim.diagnostic.count()) and vim.diagnostic.status() .. '' '') or '''' ') %}%{% &ruler ? ( &rulerformat == '' ? '%-14.(%l,%c%V%) %P' : &rulerformat ) : '' %}"#,
    ),
    ("rulerformat", ""),
];

/// Settle a `defaults` table down to the one value this build takes.
fn default_value(o: &Table, full_name: &str) -> Result<Default, String> {
    let fail = |what: &str| format!("option '{full_name}': {what}");
    if let Some((_, value)) = DEFAULT_OVERRIDES
        .iter()
        .find(|(name, _)| *name == full_name)
    {
        return Ok(Default::Str(c_literal(value)));
    }
    // `preprocess` in options.lua wraps a bare default in `{ if_true = .. }`.
    let defaults = match o.get("defaults") {
        Some(Value::Table(t)) if t.get("if_true").is_some() || t.get("condition").is_some() => {
            t.clone()
        }
        Some(value) => {
            let mut t = Table::default();
            t.map.insert("if_true".into(), value.clone());
            t
        }
        None => return Err(fail("should have a default value")),
    };
    let branch = match defaults.str("condition") {
        None => "if_true",
        Some(condition) => {
            let (negated, name) = match condition.strip_prefix('!') {
                Some(name) => (true, name),
                None => (false, condition),
            };
            if DEFINED.contains(&name) != negated {
                "if_true"
            } else {
                "if_false"
            }
        }
    };
    let value = defaults
        .get(branch)
        .ok_or_else(|| fail(&format!("has no `{branch}` default")))?;
    match value {
        Value::Bool(b) => Ok(Default::Bool(*b)),
        Value::Int(n) => Ok(Default::Int(*n)),
        Value::Str(s) => Ok(Default::Str(c_literal(s))),
        // 'statusline' spells its default one piece per line.
        Value::Call(f, args) if f == "table.concat" => {
            let Some(Value::Table(parts)) = args.first() else {
                return Err(fail("`table.concat` of something that is not a table"));
            };
            let sep = match args.get(1) {
                Some(Value::Str(sep)) => sep.as_str(),
                None => "",
                _ => return Err(fail("`table.concat` with a non-string separator")),
            };
            let pieces: Option<Vec<&str>> = parts
                .array
                .iter()
                .map(|v| match v {
                    Value::Str(s) => Some(s.as_str()),
                    _ => None,
                })
                .collect();
            let pieces = pieces.ok_or_else(|| fail("`table.concat` of non-strings"))?;
            Ok(Default::Str(c_literal(&pieces.join(sep))))
        }
        Value::Call(f, args) if f == "macros" => match (args.first(), args.get(1)) {
            (Some(Value::Str(name)), Some(Value::Str(ty))) if ty == "string" => {
                Ok(Default::Macro(name.clone(), "string"))
            }
            (Some(Value::Str(name)), Some(Value::Str(ty))) if ty == "number" => {
                Ok(Default::Macro(name.clone(), "number"))
            }
            _ => Err(fail("unsupported `macros(...)` default")),
        },
        other => Err(fail(&format!(
            "unsupported default value: {}",
            other.describe()
        ))),
    }
}

fn parse_options(source: &str) -> Result<Vec<Opt>, String> {
    let root = read_table("options.lua", source, "local options")?;
    let metas = root
        .table("options")
        .ok_or("options.lua: `options.options` is not a table")?;

    let mut opts = Vec::new();
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for (index, meta) in metas.array.iter().enumerate() {
        let Value::Table(o) = meta else {
            return Err("options.lua: an option entry is not a table".into());
        };
        let full_name = o
            .str("full_name")
            .ok_or("options.lua: an option has no `full_name`")?
            .to_string();
        let fail = |what: &str| format!("option '{full_name}': {what}");
        for key in o.map.keys() {
            if !KNOWN_KEYS.contains(&key.as_str()) {
                return Err(fail(&format!("unknown key `{key}`")));
            }
        }
        let abbreviation = o.str("abbreviation").map(str::to_string);

        let scope = o.str_list("scope")?.ok_or_else(|| fail("has no `scope`"))?;
        let mut scope_idx = BTreeMap::new();
        for s in &scope {
            let Some(name) = SCOPE_IDX_ORDER.iter().find(|v| *v == s) else {
                return Err(fail(&format!("unknown scope `{s}`")));
            };
            let n = counts.entry(name).or_default();
            scope_idx.insert(s.clone(), *n);
            *n += 1;
        }

        // A callback option ('func': a function name, lambda or Lua
        // function; 'expr': a Vimscript expression) is declared a string,
        // marked by its flag, and keeps its value as a `Callback`.
        let declared_type = o.str("type").ok_or_else(|| fail("has no `type`"))?;
        let (ty, type_flag) = match declared_type {
            "boolean" | "number" | "string" => (declared_type, None),
            "func" => ("string", Some("OPT_FLAG_FUNC")),
            "expr" => ("string", Some("OPT_FLAG_EXPR")),
            other => return Err(fail(&format!("unknown type `{other}`"))),
        };

        let mut flags = Vec::new();
        if let Some(list) = o.str("list") {
            let (_, f) = LIST_FLAGS
                .iter()
                .find(|(k, _)| *k == list)
                .ok_or_else(|| fail(&format!("unknown `list` kind `{list}`")))?;
            flags.extend(f.iter().map(|f| (*f).to_string()));
        }
        for r in o.str_list("redraw")?.unwrap_or_default() {
            let (_, f) = REDRAW_FLAGS
                .iter()
                .find(|(k, _)| *k == r)
                .ok_or_else(|| fail(&format!("unknown `redraw` kind `{r}`")))?;
            flags.push((*f).to_string());
        }
        if o.truthy("expand") {
            flags.push("OPT_FLAG_EXPAND".into());
            if o.str("expand") == Some("nodefault") {
                flags.push("OPT_FLAG_NO_DEF_EXP".into());
            }
        }
        flags.extend(type_flag.map(str::to_string));
        for (key, flag) in BOOL_FLAGS {
            if o.truthy(key) {
                flags.push((*flag).to_string());
            }
        }

        let schema = read_schema(o, &full_name)?;
        // `preprocess`: an option whose schema has completion values
        // completes them generically unless it names its own completer,
        // and one with derived flags applies them generically unless it
        // names its own callback.
        let expand_cb = o
            .str("expand_cb")
            .map(str::to_string)
            .or_else(|| (!schema.values.is_empty()).then(|| "expand_set_str_generic".to_string()));
        let did_set_cb = o.str("cb").map(str::to_string).or_else(|| {
            o.str("flags_varname")
                .map(|_| "did_set_str_generic".to_string())
        });

        let mut names = vec![full_name.clone()];
        names.extend(abbreviation.clone());
        names.extend(o.str_list("alias")?.unwrap_or_default());

        let immutable = o.truthy("immutable");
        let varname = o.str("varname").map(str::to_string);
        // A window-local-only option has no global variable at all; anything
        // else either names one or is immutable and reads its own default.
        if varname.is_none() && !immutable && scope != ["win"] {
            return Err(fail("must be immutable or have a variable"));
        }
        // `enable_if` guards the option out of this build entirely: it keeps
        // its metadata but becomes an immutable read of its own default, and
        // the callbacks are compiled out with the branch that named them.
        let disabled = o.str("enable_if").is_some_and(|c| !DEFINED.contains(&c));

        opts.push(Opt {
            index,
            names,
            ty: ty.to_string(),
            callback: type_flag.is_some(),
            scope,
            scope_idx,
            varname: varname.filter(|_| !disabled),
            // The cell is upper-cased here; `options.lua` keeps upstream's name.
            flags_varname: o.str("flags_varname").map(str::to_uppercase),
            flags,
            flag_enum: schema.flag_enum,
            values: schema.values,
            dict: schema.dict,
            validate_cb: o
                .str("validation_cb")
                .map(str::to_string)
                .filter(|_| !disabled),
            did_set_cb: did_set_cb.filter(|_| !disabled),
            expand_cb: expand_cb.filter(|_| !disabled),
            immutable: immutable || disabled,
            def_val: default_value(o, &full_name)?,
            abbreviation,
            full_name,
        });
    }
    Ok(opts)
}

// ----------------------------------------------------------- name resolution

/// Where each name the table references is declared, so the generated module
/// can import it. A renamed callback becomes a generation error instead of a
/// table that silently points somewhere else.
/// Where in the crate each `pub` item a generated table can name is defined.
pub struct Symbols(BTreeMap<String, Vec<String>>);

impl Symbols {
    /// Scan the crate for `pub` items a generated table can name. `skip` is
    /// the generated directory itself, whose own definitions must not win.
    ///
    /// `prefer` breaks ties: c2rust copied the enum constants into every
    /// module that included the header, so a name can have dozens of
    /// definitions and only one of them is the canonical home. A name defined
    /// more than once with no preferred home is left ambiguous and reported
    /// by [`Symbols::path`] when something asks for it, rather than resolved
    /// by whichever module the directory walk happened to reach first.
    pub fn collect(root: &Path, skip: &Path, prefer: &[&str]) -> Result<Symbols, String> {
        let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut private: BTreeSet<String> = BTreeSet::new();
        let mut files: Vec<(String, String)> = Vec::new();
        let mut stack = vec![root.join("src")];
        while let Some(dir) = stack.pop() {
            let entries = std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            for entry in entries.filter_map(Result::ok) {
                let path = entry.path();
                if path.is_dir() {
                    if path != skip {
                        stack.push(path);
                    }
                    continue;
                }
                if path.extension().is_none_or(|e| e != "rs") {
                    continue;
                }
                let module = module_path(root, &path);
                let text = std::fs::read_to_string(&path)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                for line in text.lines() {
                    // A module a file declares without `pub` is invisible
                    // from outside; its `pub` items are only reachable
                    // through whatever the parent re-exports.
                    if let Some(child) = line
                        .strip_prefix("mod ")
                        .and_then(|rest| rest.strip_suffix(';'))
                    {
                        private.insert(format!("{module}::{child}"));
                    }
                }
                files.push((module, text));
            }
        }
        for (module, text) in &files {
            // Hoist out of any private module: the parent is where a `pub
            // use` puts the name, and if it does not, the import the caller
            // writes will not compile, which is the intended failure.
            let module = match private
                .iter()
                .find(|p| module == *p || module.starts_with(&format!("{p}::")))
            {
                Some(p) => p.rsplit_once("::").unwrap().0.to_string(),
                None => module.clone(),
            };
            let mut in_extern = false;
            for line in text.lines() {
                if let Some(name) = declared(line, in_extern) {
                    out.entry(name.to_string())
                        .or_default()
                        .insert(module.clone());
                }
                // A c2rust `unsafe extern "C" { .. }` block opens and
                // closes at column 0; its `pub fn` declarations are how
                // libm and the C deps enter the crate.
                if line == "unsafe extern \"C\" {" {
                    in_extern = true;
                } else if line == "}" {
                    in_extern = false;
                }
            }
        }
        Ok(Symbols(
            out.into_iter()
                .map(|(name, modules)| {
                    let winner = prefer.iter().find(|p| modules.contains(**p));
                    let modules = match (modules.len(), winner) {
                        (1, _) => modules.into_iter().collect(),
                        (_, Some(p)) => vec![(*p).to_string()],
                        (_, None) => modules.into_iter().collect(),
                    };
                    (name, modules)
                })
                .collect(),
        ))
    }

    pub fn path(&self, name: &str) -> Result<&str, String> {
        match self.0.get(name).map(Vec::as_slice) {
            Some([one]) => Ok(one),
            Some(many) => Err(format!(
                "`{name}` is defined in {} modules ({}); name the canonical one",
                many.len(),
                many.join(", ")
            )),
            None => Err(format!("no `pub` item named `{name}` in the crate")),
        }
    }
}

/// The visibilities a generated table can name. The generated modules live
/// *inside* the crate, so `pub(crate)` is as good as `pub` to them -- and as
/// the crate's flat `pub mod` root narrows, most callbacks land there. A
/// `pub(super)` item is deliberately not accepted: whether the generated
/// module can see it depends on where that module sits, so it is left to fail
/// as an unresolvable name rather than resolved to a path that may not
/// compile.
const VISIBILITIES: &[&str] = &["pub ", "pub(crate) "];

/// The name an item on this line declares, if it is one a table can
/// reference. `in_extern` allows the indented `pub fn` declarations of a
/// c2rust `unsafe extern "C"` block, which is where `cos` and friends live.
fn declared(line: &str, in_extern: bool) -> Option<&str> {
    let line = if in_extern { line.trim_start() } else { line };
    let rest = VISIBILITIES.iter().find_map(|vis| line.strip_prefix(vis))?;
    let prefixes: &[&str] = if in_extern {
        &["fn "]
    } else {
        &[
            "unsafe extern \"C\" fn ",
            "extern \"C\" fn ",
            "unsafe fn ",
            "fn ",
            "static ",
            "const ",
        ]
    };
    for prefix in prefixes {
        if let Some(rest) = rest.strip_prefix(prefix) {
            let name = rest
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .next()?;
            return (!name.is_empty()).then_some(name);
        }
    }
    None
}

pub fn module_path(root: &Path, path: &Path) -> String {
    let rel = path
        .strip_prefix(root.join("src"))
        .unwrap()
        .with_extension("");
    let mut parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    if parts.last().is_some_and(|p| p == "mod") {
        parts.pop();
    }
    // `loop.rs`, `match.rs`, `move.rs`: lib.rs spells those as raw
    // identifiers, and so must anything importing from them.
    for part in &mut parts {
        if [
            "loop", "match", "move", "type", "ref", "box", "in", "fn", "mod",
        ]
        .contains(&part.as_str())
        {
            *part = format!("r#{part}");
        }
    }
    format!("crate::{}", parts.join("::"))
}

// ------------------------------------------------------------------ emitters

const HEADER: &str = r#"//! The option table.
//!
//! GENERATED by tools/apigen from `crates/nvim/src/options.lua` — the
//! metadata upstream's `src/gen/gen_options.lua` consumed. Do not edit; run
//! `just apigen` (`just apigen --check` fails on drift).
//!
//! Everything an option *is* lives here: its name and abbreviation, its type
//! and scopes, the flags that drive redraws and parsing, the variable holding
//! its value, the callbacks that validate a change, and its default.
//! `crate::option` keeps everything an option *does*.
//!
//! Two orderings are load-bearing. The table is in `:set all` order, and a
//! row's position is its `OptIndex` — the handle every caller passes around.
//! Within each scope, a row's position is its `GlobalOptIndex` /
//! `WinOptIndex` / `BufOptIndex`, which is how a window or buffer finds its
//! own copy of the value.

#![forbid(unsafe_code)]
"#;

fn child_header(what: &str, body: &str) -> String {
    let attr = if body.contains("unsafe ") {
        "#![deny(unsafe_op_in_unsafe_fn)]"
    } else {
        "#![forbid(unsafe_code)]"
    };
    format!(
        "//! {what}\n\
         //!\n\
         //! GENERATED by tools/apigen; see the parent module. Do not edit;\n\
         //! run `just apigen`.\n\
         \n\
         {attr}\n\
         \n\
         // A chunk may hold nothing that needs the parent's support code.\n\
         #[allow(unused_imports)]\n\
         use super::*;\n\
         \n"
    )
}

/// The `OptIndex` enum, the per-scope index enums, and the reverse lookup
/// from a buffer-local index back to the option.
fn emit_index(out: &mut String, opts: &[Opt]) {
    writeln!(
        out,
        "/// Every option, in `:set all` order. `OPT_INVALID` is \"no such option\"."
    )
    .unwrap();
    writeln!(out, "pub const OPT_INVALID: OptIndex = -1;").unwrap();
    for o in opts {
        writeln!(
            out,
            "pub const {}: OptIndex = {};",
            o.index_const(),
            o.index
        )
        .unwrap();
    }
    writeln!(out, "pub const OPT_COUNT: c_int = {};", opts.len()).unwrap();

    for scope in SCOPE_IDX_ORDER {
        let title = titlecase(scope);
        let rows: Vec<&Opt> = opts
            .iter()
            .filter(|o| o.scope_idx.contains_key(scope))
            .collect();
        out.push('\n');
        writeln!(
            out,
            "/// A row of a {scope}-scoped option's value, within whatever holds it."
        )
        .unwrap();
        writeln!(out, "pub type {title}OptIndex = c_int;").unwrap();
        writeln!(
            out,
            "pub const {}: {title}OptIndex = -1;",
            scope_const(scope, "invalid")
        )
        .unwrap();
        for o in &rows {
            writeln!(
                out,
                "pub const {}: {title}OptIndex = {};",
                scope_const(scope, &o.full_name),
                o.scope_idx[scope]
            )
            .unwrap();
        }
        // Sizes the per-scope arrays (a buffer's script contexts, ...).
        writeln!(
            out,
            "pub const {}_OPT_COUNT: usize = {};",
            scope.to_uppercase(),
            rows.len()
        )
        .unwrap();
    }

    let buf: Vec<&Opt> = opts
        .iter()
        .filter(|o| o.scope_idx.contains_key("buf"))
        .collect();
    out.push('\n');
    writeln!(
        out,
        "/// `BufOptIndex` -> `OptIndex`: which option a buffer-local row belongs to."
    )
    .unwrap();
    writeln!(out, "pub static BUF_OPT_IDX: [OptIndex; {}] = [", buf.len()).unwrap();
    for o in &buf {
        writeln!(out, "    {},", o.index_const()).unwrap();
    }
    writeln!(out, "];").unwrap();
}

/// The per-option flag enums: the bits a string option's parsed value is
/// remembered as, in the `flags_var` its row names.
fn emit_flags(out: &mut String, opts: &[Opt]) {
    let mut first = true;
    for o in opts.iter().filter(|o| !o.flag_enum.is_empty()) {
        if !first {
            out.push('\n');
        }
        first = false;
        let ty = o.flags_type();
        writeln!(out, "/// The bits '{}' parses into.", o.full_name).unwrap();
        writeln!(out, "pub type {ty} = c_uint;").unwrap();
        for (suffix, value) in &o.flag_enum {
            writeln!(
                out,
                "pub const {}: {ty} = {value:#04x};",
                o.flag_const(suffix)
            )
            .unwrap();
        }
    }
}

/// The arrays of valid values, in the preorder upstream walked them.
fn emit_values(out: &mut String, opts: &[Opt]) {
    fn walk(out: &mut String, prefix: &str, values: &[Choice]) {
        writeln!(
            out,
            "pub static {}_VALUES: [&CStr; {}] = [",
            prefix.to_uppercase(),
            values.len()
        )
        .unwrap();
        for c in values {
            writeln!(out, "    c\"{}\",", c_literal(&c.name)).unwrap();
        }
        writeln!(out, "];").unwrap();
        for c in values {
            if c.nested.is_empty() {
                continue;
            }
            out.push('\n');
            walk(
                out,
                &format!("{prefix}_{}", c.name.trim_end_matches(':')),
                &c.nested,
            );
        }
    }
    let mut first = true;
    for o in opts.iter().filter(|o| !o.values.is_empty()) {
        if !first {
            out.push('\n');
        }
        first = false;
        writeln!(out, "/// Valid values for '{}'.", o.full_name).unwrap();
        walk(out, &o.values_prefix(), &o.values);
        if o.dict.is_empty() {
            continue;
        }
        // `gen_opt_schema`: the grammar `opt_strings_check` holds a `dict`
        // option's value to, key by key.
        let prefix = o.values_prefix();
        out.push('\n');
        writeln!(
            out,
            "/// The keys '{}' accepts, and what each takes.",
            o.full_name
        )
        .unwrap();
        writeln!(
            out,
            "pub static {}_SCHEMA: [OptSchemaItem; {}] = [",
            prefix.to_uppercase(),
            o.dict.len()
        )
        .unwrap();
        for key in &o.dict {
            let kind = match &key.kind {
                DictKind::Flag => "OptSchemaKind::Flag".to_string(),
                DictKind::Num => "OptSchemaKind::Num".to_string(),
                DictKind::SNum => "OptSchemaKind::SNum".to_string(),
                DictKind::Str => "OptSchemaKind::Str".to_string(),
                DictKind::Enum(_) => format!(
                    "OptSchemaKind::Enum(&{}_{}_VALUES)",
                    prefix.to_uppercase(),
                    key.name.to_uppercase().replace('-', "_")
                ),
            };
            writeln!(
                out,
                "    OptSchemaItem {{ name: c\"{}\", kind: {kind} }},",
                c_literal(&key.name)
            )
            .unwrap();
        }
        writeln!(out, "];").unwrap();
    }
}

/// The support code [`emit_vars`] writes above the table of fields.
const VARS_SUPPORT: &str = r##"
use core::ffi::{CStr, c_char};
use core::mem::offset_of;

use crate::global_cell::{CellFields, Field, GlobalCell, field};
use crate::memory::XString;
use crate::option::vars::option_defaults_set;
use crate::optionstr::empty_option;
use crate::types::{Callback, OptInt};

// Which field of [`Options`] one option's global value is: a [`Field`]
// selector, which the option table holds one of per row.

/// A boolean option's global value.
pub(crate) type BoolOpt = Field<Options, bool>;

/// A number option's global value.
pub(crate) type NumOpt = Field<Options, OptInt>;

/// A string option's global value: the string the option owns, if it owns
/// one.
pub(crate) type StrOpt = Field<Options, Option<XString>>;

/// A selector over a field small enough to copy in and out: the numbers and
/// the booleans.
macro_rules! copy_selector {
    ($name:ident, $ty:ty) => {
        impl $name {
            /// What the field holds.
            pub fn get(self) -> $ty {
                OPTIONS.get_at(self)
            }

            /// Overwrite the field.
            pub fn set(self, value: $ty) {
                OPTIONS.set_at(self, value);
            }
        }
    };
}

copy_selector!(BoolOpt, bool);
copy_selector!(NumOpt, OptInt);

/// A callback option's global value: upstream's `Callback p_xx`.
pub(crate) type CbOpt = Field<Options, Callback>;

/// The two primitives; the rest of the accessors are `option::vars`'.
impl CbOpt {
    /// `f` over the callback, borrowed that long. `f` runs no user code.
    pub(crate) fn with<R>(self, f: impl FnOnce(&Callback) -> R) -> R {
        OPTIONS.with_at(self, f)
    }

    /// Store `value` and answer what was there.
    pub(crate) fn swap(self, value: Callback) -> Callback {
        OPTIONS.replace_at(self, value)
    }
}

/// A global string option that owns nothing is one of two upstream states,
/// and which one depends on *when* it is asked.
///
/// Upstream's `char *p_xx` is `NULL` until `set_init_1` installs the
/// defaults, and after that it is either a string of its own or the shared
/// `empty_string_option` an explicit clear leaves behind (`substitute()`'s
/// quiet 'cpoptions', `:cc`'s spent 'switchbuf'). Both are `None` here; the
/// table-wide `crate::option::vars::option_defaults_set` tells them apart.
/// [`StrOpt::is_uninit`] is the `p_xx == NULL` test and
/// [`StrOpt::is_unset`] the `p_xx == empty_string_option` one.
///
/// Reading the value of a `NULL` option crashed upstream, so it panics in a
/// debug build here: code that runs that early asks `is_uninit` first.
impl StrOpt {
    /// The value as the `char *` the option protocol still speaks, which is
    /// the shared empty string when the option owns nothing.
    ///
    /// The pointer is the option's own buffer and stays live until the
    /// option is written. `crate::option::slot`'s `StrVar` is the seam
    /// where an owned string meets that protocol; the handful of other
    /// callers are the readers that are asked several times per screen line
    /// and hand the value straight to a C callee (`crate::optionstr`'s
    /// `local_or_global`). Deliberately **not** spelled `as_raw`: that
    /// is `GlobalCell`'s escape hatch, and the ratchet counts it by name.
    pub fn value_ptr(self) -> *mut c_char {
        OPTIONS.with_at(self, |value| match value {
            Some(s) => s.as_ptr().cast_mut(),
            None => {
                self.read_nothing();
                empty_option()
            }
        })
    }

    /// Whether the option has no value at all yet — upstream's `p_xx ==
    /// NULL`, which is true of every option but 'verbosefile' until
    /// `set_init_1` installs the defaults, and of none after.
    ///
    /// The probe for code that runs early enough to find the table empty
    /// (`buf_copy_options` for the first buffer, `vim_getenv` for
    /// `$VIMRUNTIME`), and the only question such code may ask.
    pub fn is_uninit(self) -> bool {
        OPTIONS.with_at(self, Option::is_none) && self.before_defaults()
    }

    /// Whether the option has been left owning no string of its own —
    /// upstream's `p_xx == empty_string_option` (its `is_empty_option` for a
    /// global value).
    ///
    /// It is **not** "the value is empty": an option explicitly set to `""`
    /// owns an empty string and answers false. The save-and-restore idioms
    /// (`substitute()`'s quiet 'cpoptions', `:vimgrep`'s 'switchbuf') lean
    /// on exactly that difference. Nor is it
    /// [`is_uninit`](Self::is_uninit): before the defaults exist an option
    /// is `NULL`, not empty, and this answers false.
    pub fn is_unset(self) -> bool {
        OPTIONS.with_at(self, Option::is_none) && !self.before_defaults()
    }

    /// Whether owning nothing means upstream's `NULL`: the defaults are not
    /// in yet, and upstream does not start this option out empty.
    fn before_defaults(self) -> bool {
        !option_defaults_set() && !EMPTY_BEFORE_DEFAULTS.contains(&self)
    }

    /// The `None` arm of every read that hands out a value: `""` stands in
    /// for `empty_string_option`, never for `NULL`. Only that arm checks.
    #[inline]
    fn read_nothing(self) {
        if cfg!(debug_assertions) && self.before_defaults() {
            read_before_defaults(self.field_offset());
        }
    }

    /// The value's first byte, which is its NUL when the option holds
    /// nothing — upstream's `*p_xx`, and a constant-time read.
    ///
    /// This is the accessor a **hot** caller wants for "is this option set
    /// at all": the projecting reader below has to find the value's NUL to
    /// hand out a `&CStr`, which walks the string. Answering `*p_langmap !=
    /// NUL` through the projection cost 616 M instructions on `inbench` --
    /// 1.2 % of the whole benchmark -- because the mapping match asks it
    /// once per typeahead byte per candidate mapping.
    ///
    /// Unlike [`is_unset`](Self::is_unset) this does not distinguish an
    /// option that owns nothing from one explicitly set to `""`; upstream's
    /// `*p_xx == NUL` does not either.
    pub fn first_byte(self) -> u8 {
        OPTIONS.with_at(self, |value| match value.as_deref() {
            Some(bytes) => bytes.first().copied().unwrap_or(0),
            None => {
                self.read_nothing();
                0
            }
        })
    }

    /// Whether the value holds `byte` — upstream's
    /// `vim_strchr(p_xx, c) != NULL`, which is how every *letter* option
    /// ('cpoptions', 'shortmess', 'formatoptions', 'backspace') is
    /// queried.
    ///
    /// Like [`first_byte`](Self::first_byte) this exists so a hot caller
    /// does not go through the projecting reader: handing out a `&CStr`
    /// means finding the value's NUL first, and `cpo_has` is asked once
    /// per screen line by `Win::col_off2`. Measured at 45 M instructions
    /// on `scrbench`.
    pub fn has_byte(self, byte: u8) -> bool {
        OPTIONS.with_at(self, |value| match value.as_deref() {
            Some(bytes) => bytes.contains(&byte),
            None => {
                self.read_nothing();
                false
            }
        })
    }

    /// `f` over the value's bytes, the terminator left out, borrowed for
    /// exactly that long -- the read that neither walks the string (as the
    /// `&CStr` projection does) nor copies it (as [`get`](Self::get) does).
    /// `f` must not set an option: the record is borrowed while it runs.
    pub(crate) fn with_bytes<R>(self, f: impl FnOnce(&[u8]) -> R) -> R {
        OPTIONS.with_at(self, |value| match value.as_deref() {
            Some(bytes) => f(bytes),
            None => {
                self.read_nothing();
                f(b"")
            }
        })
    }

    /// A copy of the value, for a caller that needs it to outlive the
    /// borrow.
    pub fn get(self) -> XString {
        OPTIONS.with_at(self, |value| match value {
            Some(s) => s.clone(),
            None => {
                self.read_nothing();
                XString::new()
            }
        })
    }

    /// Give the option a new value — or none — and answer what it held.
    /// The move out and the move in are one step, so neither side can free
    /// the other's string.
    pub fn swap(self, value: Option<XString>) -> Option<XString> {
        OPTIONS.replace_at(self, value)
    }

    /// Give the option a value of its own, releasing what it held.
    pub fn set(self, value: XString) {
        drop(self.swap(Some(value)));
    }

    /// Leave the option owning nothing, and answer what it held.
    pub fn clear(self) -> Option<XString> {
        self.swap(None)
    }

    /// Put back what [`clear`](Self::clear) answered, releasing whatever is
    /// there now. The other half of the save-and-restore idioms.
    pub fn restore(self, value: Option<XString>) {
        drop(self.swap(value));
    }
}

/// Report a read of an option upstream still had as `NULL`, naming the
/// field. Out of line: it is the panic, and only a debug build reaches it.
#[cold]
#[inline(never)]
fn read_before_defaults(at: usize) -> ! {
    panic!(
        "`{}` read before `set_init_1` installed the option defaults (upstream's NULL); \
         ask `is_uninit()` first",
        field_name(at)
    )
}

/// One group of fields: the options whose global value has one type.
///
/// The record is cut by type into four groups, each a field of [`Options`]
/// and each declared in a child module of its own, so no file holds every
/// option. Each line of a group declares one field, the reader everything
/// outside this module reads it with, and the selector -- which is both
/// what the option table's row holds and how the option is *written*
/// (`P_XX.set(value)`). The selector names the field through its group
/// (`field!(Options, booleans.p_ari)`), so it is an offset into the whole
/// record like any other. The reader projects the field directly rather
/// than through the selector, because reads are the hot half: `win_line`
/// asks several options per screen line, and a write is a `:set`.
macro_rules! option_group {
    (struct $group:ident in $slot:ident {
        $(
            $(#[$doc:meta])*
            $field:ident: $ty:ty = $init:expr, $sel:ident: $kind:ident;
        )*
    }) => {
        /// One group of the editor's global option values; see [`Options`].
        #[derive(Debug)]
        pub(super) struct $group {
            $($(#[$doc])* $field: $ty,)*
        }

        impl $group {
            /// Each field's zero, which [`OPTIONS`] is seeded with.
            pub(super) const ZERO: Self = Self {
                $($field: $init,)*
            };

            /// The field at offset `at` of the whole record, by name, if it
            /// is one of this group's.
            #[cold]
            pub(super) fn field_name(at: usize) -> Option<&'static str> {
                $(
                    if at == offset_of!(Options, $slot.$field) {
                        return Some(stringify!($field));
                    }
                )*
                None
            }
        }

        $(
            $(#[$doc])*
            ///
            /// The selector: what the option table's row holds, and how
            /// the option is written (`.set(value)`). `pub` because the
            /// unit suite sets a handful of options directly.
            pub const $sel: $kind = field!(Options, $slot.$field);

            reader! {
                $(#[$doc])*
                $kind, $sel, $slot, $field, $ty
            }
        )*
    };
}

/// The reader for one field, whose shape follows the field's type: a number
/// or a boolean is answered, a string is projected into a closure.
macro_rules! reader {
    // A callback is read through its selector (`CbOpt`, in `option::vars`).
    ($(#[$doc:meta])* CbOpt, $sel:ident, $slot:ident, $field:ident, $ty:ty) => {};
    ($(#[$doc:meta])* StrOpt, $sel:ident, $slot:ident, $field:ident, $ty:ty) => {
        $(#[$doc])*
        ///
        /// The projecting accessor: `f` sees the value and the borrow ends
        /// when it returns. [`StrOpt::get`] on the selector is the copy, for
        /// a value that has to outlive the call.
        ///
        /// **It is not free**: handing out a `&CStr` walks the string. A
        /// caller in a loop wants [`StrOpt::first_byte`] or
        /// [`StrOpt::is_unset`] on the selector -- both constant time.
        #[allow(dead_code, reason = "a table declares a reader per row")]
        #[inline(always)]
        pub(crate) fn $field<R>(f: impl FnOnce(&CStr) -> R) -> R {
            OPTIONS.with_field(|o| &o.$slot.$field, |value| {
                f(match value {
                    Some(s) => s.as_cstr(),
                    None => {
                        $sel.read_nothing();
                        c""
                    }
                })
            })
        }
    };
    ($(#[$doc:meta])* $kind:ident, $sel:ident, $slot:ident, $field:ident, $ty:ty) => {
        $(#[$doc])*
        ///
        /// The cheap accessor: one load, no selector in the way.
        ///
        /// Not `pub`: an `#[inline]` item reachable from outside the crate
        /// exports every static its body names, read through the GOT then.
        /// The unit suite writes options through the selector instead.
        #[allow(dead_code, reason = "a table declares a reader per row")]
        #[inline(always)]
        pub(crate) fn $field() -> $ty {
            OPTIONS.get_field(|o| &o.$slot.$field)
        }
    };
}

// The groups come after the macros: a `macro_rules!` reaches the modules
// declared below it.
mod booleans;
mod callbacks;
mod numbers;
mod strings;

pub use self::booleans::*;
pub use self::callbacks::*;
pub use self::numbers::*;
pub use self::strings::*;

/// The editor's global option values, one field per option, grouped by the
/// value's type.
///
/// Upstream declares these in `option_vars.h` as one `EXTERN` per option,
/// and the transpile gave each its own cell: three hundred globals whose
/// only shared fact -- that they are the option table's storage -- nothing
/// stated, and which a caller could take the address of. They are one
/// record here, behind one cell.
///
/// The fields are private and nothing hands out a reference to the record.
/// A number or a boolean is copied in and out; a string is *projected*, so
/// the borrow ends inside the reader's closure and a value that must
/// outlive it is cloned. Either way the record is not open across a call,
/// so a `did_set_*` callback that re-enters the editor cannot be holding
/// the option table while it does.
#[derive(Debug)]
pub struct Options {
    /// The boolean options'.
    booleans: BoolValues,
    /// The number options'.
    numbers: NumberValues,
    /// The string options' that hold a string.
    strings: StringValues,
    /// The "func"/"expr" options', which hold a [`Callback`].
    callbacks: CallbackValues,
}

/// The one cell. Seeded with each field's zero -- a string option owns
/// nothing until startup installs the table's defaults through
/// `crate::option::set_init_1`, and may not be read until then (see
/// [`StrOpt`]).
static OPTIONS: GlobalCell<Options> = GlobalCell::new(Options {
    booleans: BoolValues::ZERO,
    numbers: NumberValues::ZERO,
    strings: StringValues::ZERO,
    callbacks: CallbackValues::ZERO,
});

/// The field at offset `at`, by name, for [`read_before_defaults`].
#[cold]
fn field_name(at: usize) -> &'static str {
    BoolValues::field_name(at)
        .or_else(|| NumberValues::field_name(at))
        .or_else(|| StringValues::field_name(at))
        .or_else(|| CallbackValues::field_name(at))
        .unwrap_or("?")
}
"##;

/// The groups of [`emit_vars`]' record: the child module each is declared
/// in, the group's type, and what a file of it holds. The module's name is
/// also the group's field of `Options`. A callback option is declared a
/// string but holds a `Callback`, so it is a group of its own.
const VAR_GROUPS: [(&str, &str, &str); 4] = [
    (
        "booleans",
        "BoolValues",
        "The boolean options' global values.",
    ),
    (
        "numbers",
        "NumberValues",
        "The number options' global values.",
    ),
    (
        "strings",
        "StringValues",
        "The string options' global values.",
    ),
    (
        "callbacks",
        "CallbackValues",
        "The \"func\"/\"expr\" options' global values, each a `Callback`.",
    ),
];

/// The record of global option values: one field, one selector and one pair
/// of accessors per option whose row names a variable.
///
/// `out` gets the record's support code and the record itself; the answer
/// is one `option_group!` invocation per [`VAR_GROUPS`] row, in its order,
/// each a child module of `vars`. A macro call cannot be cut in half, so a
/// group is one file rather than chunked; the type is the cut a reader
/// looks for, and it keeps every file well under the cap.
fn emit_vars(out: &mut String, opts: &[Opt]) -> Vec<String> {
    out.push_str(VARS_SUPPORT.trim_start_matches('\n'));
    let mut groups: Vec<String> = VAR_GROUPS
        .iter()
        .map(|(slot, ty, _)| format!("option_group! {{\n    struct {ty} in {slot} {{\n"))
        .collect();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for o in opts {
        let Some(var) = o.varname.as_deref() else {
            continue;
        };
        if !seen.insert(var) {
            continue;
        }
        // A string option owns nothing until startup gives it a value: it is
        // upstream's NULL until then, and `StrOpt` panics on a read of it
        // (see `EMPTY_BEFORE_DEFAULTS` for the exception).
        let (group, kind, ty, init) = match o.ty.as_str() {
            _ if o.callback => (3, "CbOpt", "Callback", "Callback::None"),
            "boolean" => (0, "BoolOpt", "bool", "false"),
            "number" => (1, "NumOpt", "OptInt", "0"),
            _ => (2, "StrOpt", "Option<XString>", "None"),
        };
        let text = &mut groups[group];
        writeln!(text, "        /// `'{}'`.", o.full_name).unwrap();
        writeln!(
            text,
            "        {var}: {ty} = {init}, {}: {kind};",
            var.to_uppercase()
        )
        .unwrap();
    }
    for text in &mut groups {
        text.push_str("    }\n}\n");
    }
    emit_empty_before_defaults(out, opts);
    groups
}

/// Which record holds a local option's own copy: a buffer, one of a window's
/// `WinOpt`s, or the syntax block a window uses. Each is a macro of
/// `crate::option::scope`'s that names the field as an `OptSlot`.
#[derive(Clone, Copy, PartialEq)]
enum Holder {
    Buf,
    Win,
    Syn,
}

impl Holder {
    fn var_macro(self) -> &'static str {
        match self {
            Holder::Buf => "buf_var!(buffer",
            Holder::Win => "win_var!(win",
            Holder::Syn => "syn_var!(win",
        }
    }
}

/// The local options whose field the naming rule in [`local_field`] does not
/// spell, by full name. `options.lua` says where an option's *global* value
/// lives (`varname`) but not its local copy; upstream's `get_varp_from` names
/// that by hand, and these are the rows where its spelling breaks the rule.
const LOCAL_FIELDS: &[(&str, Holder, &str)] = &[
    // The buffer's field keeps the abbreviation the global variable spells out.
    ("lispwords", Holder::Buf, "b_p_lw"),
    // The option is the buffer's own changed flag, not a copy of a variable.
    ("modified", Holder::Buf, "b_changed"),
    // The 'spell*' options belong to the window's syntax block, which a diff
    // or preview window may share with another window.
    ("spellcapcheck", Holder::Syn, "b_p_spc"),
    ("spellfile", Holder::Syn, "b_p_spf"),
    ("spelllang", Holder::Syn, "b_p_spl"),
    ("spelloptions", Holder::Syn, "b_p_spo"),
];

/// Where `o` keeps its local copy, or `None` for an option with none: global
/// only, or immutable (its own default is its only value, so no scope asks).
/// A buffer-local field is `b_` + the global variable (`p_ai` -> `b_p_ai`); a
/// window-local one is `wo_` + the variable without its `p_` (`p_so` ->
/// `wo_so`), or + the abbreviation (or full name) for a window-only option,
/// which has no variable. [`LOCAL_FIELDS`] holds the exceptions.
fn local_field(o: &Opt) -> Result<Option<(Holder, String)>, String> {
    let local: Vec<&str> = o
        .scope
        .iter()
        .map(String::as_str)
        // TODO: a tab-scoped value ('cmdheight') still lives in the
        // option's global variable; the per-tabpage copy is not ported.
        .filter(|s| *s != "global" && *s != "tab")
        .collect();
    if local.is_empty() || o.immutable {
        return Ok(None);
    }
    if let Some((_, holder, field)) = LOCAL_FIELDS.iter().find(|(n, ..)| *n == o.full_name) {
        return Ok(Some((*holder, (*field).to_string())));
    }
    let fail = |what: &str| format!("option '{}': {what}", o.full_name);
    let stem = o.varname.as_deref().and_then(|v| v.strip_prefix("p_"));
    match local.as_slice() {
        ["buf"] => match stem {
            Some(stem) => Ok(Some((Holder::Buf, format!("b_p_{stem}")))),
            None => Err(fail(
                "a buffer-local option needs a `p_` variable to name its field",
            )),
        },
        ["win"] => {
            let name = stem.or(o.abbreviation.as_deref()).unwrap_or(&o.full_name);
            Ok(Some((Holder::Win, format!("wo_{name}"))))
        }
        _ => Err(fail("no rule names a local field for this scope")),
    }
}

/// `local_var`: which field each local option keeps its own copy in, and what
/// "not set here" looks like there -- the `kOpt*` ladder upstream's
/// `get_varp_from` and `get_varp_scope_from` spell by hand.
fn emit_scope(out: &mut String, opts: &[Opt]) -> Result<(), String> {
    for (name, ..) in LOCAL_FIELDS {
        if !opts.iter().any(|o| o.full_name == *name) {
            return Err(format!("LOCAL_FIELDS names '{name}', which is no option"));
        }
    }
    out.push_str(
        "use crate::option::{OptSlot, Unset, buf_var, syn_var, win_var};\n\
         use crate::winlayer::{Buf, Win};\n\
         \n\
         /// Which variable the option keeps its local value in, in `buffer` or\n\
         /// `win`, and what an unset one looks like there; `None` for an option\n\
         /// with no local value. Naming a field reads nothing.\n\
         ///\n\
         /// A global-local option's local copy defers to the global one while it\n\
         /// holds the sentinel; 'undolevels' has its own, since 0 is a value.\n\
         pub(crate) fn local_var(opt_idx: OptIndex, buffer: Buf, win: Win) -> Option<(OptSlot, Unset)> {\n\
         \x20   Some(match opt_idx {\n",
    );
    for o in opts {
        let Some((holder, field)) = local_field(o)? else {
            continue;
        };
        let unset = if !o.scope.iter().any(|s| s == "global") {
            "Never"
        } else if o.full_name == "undolevels" {
            "NoLocalUndolevel"
        } else {
            "Sentinel"
        };
        writeln!(
            out,
            "        {} => ({}, {field}), Unset::{unset}),",
            o.index_const(),
            holder.var_macro()
        )
        .unwrap();
    }
    out.push_str("        _ => return None,\n    })\n}\n");
    Ok(())
}

/// The options upstream declares as `empty_string_option` rather than
/// leaving `NULL` until `set_init_1`, because something reads them first.
/// 'verbosefile' is the one: its `option_vars.h` declaration says it is
/// "used before options are initialized".
const EMPTY_BEFORE_DEFAULTS: &[&str] = &["verbosefile"];

/// The generated half of [`EMPTY_BEFORE_DEFAULTS`]: the same list as
/// selectors, which `StrOpt` exempts from its read-before-defaults check.
fn emit_empty_before_defaults(out: &mut String, opts: &[Opt]) {
    let sels: Vec<String> = EMPTY_BEFORE_DEFAULTS
        .iter()
        .map(|name| {
            let o = opts
                .iter()
                .find(|o| o.full_name == *name)
                .unwrap_or_else(|| panic!("no option '{name}'"));
            o.varname
                .as_deref()
                .unwrap_or_else(|| panic!("'{name}' has no global variable"))
                .to_uppercase()
        })
        .collect();
    out.push_str(
        "\n/// The string options upstream starts out empty rather than `NULL`,\n\
         /// because something reads them before the defaults are in.\n",
    );
    writeln!(
        out,
        "const EMPTY_BEFORE_DEFAULTS: [StrOpt; {}] = [{}];",
        sels.len(),
        sels.join(", ")
    )
    .unwrap();
}

/// One row of the table, as a struct literal that fills in only what differs
/// from `BLANK`.
fn emit_row(out: &mut String, o: &Opt) {
    writeln!(out, "    // '{}'", o.full_name).unwrap();
    writeln!(out, "    VimOption {{").unwrap();
    writeln!(out, "        fullname: c\"{}\",", c_literal(&o.full_name)).unwrap();
    if let Some(abbr) = &o.abbreviation {
        writeln!(out, "        shortname: Some(c\"{}\"),", c_literal(abbr)).unwrap();
    }
    if !o.flags.is_empty() {
        writeln!(out, "        flags: {},", o.flags.join(" | ")).unwrap();
    }
    if o.ty != "boolean" {
        writeln!(out, "        type_0: OPT_VAL_TYPE_{},", o.ty.to_uppercase()).unwrap();
    }
    // `TAB` is the ASCII tab character the table imports for 'listchars'.
    let scopes: Vec<String> = o
        .scope
        .iter()
        .map(|s| match s.as_str() {
            "tab" => "TABPAGE".to_string(),
            s => s.to_uppercase(),
        })
        .collect();
    writeln!(out, "        scope_flags: {},", scopes.join(" | ")).unwrap();
    let idx = |scope: &str| match o.scope_idx.contains_key(scope) {
        true => scope_const(scope, &o.full_name),
        false => scope_const(scope, "invalid"),
    };
    // A tab-scoped option is global-and-tab only, so its row names those
    // two; every other row names the three older scopes. Four arguments
    // do not fit a line, and a row that wraps throws the chunker's count.
    if o.scope_idx.contains_key("tab") {
        writeln!(
            out,
            "        scope_idx: scope_idx_tab({}, {}),",
            idx("global"),
            idx("tab")
        )
        .unwrap();
    } else {
        writeln!(
            out,
            "        scope_idx: scope_idx({}, {}, {}),",
            idx("global"),
            idx("win"),
            idx("buf")
        )
        .unwrap();
    }
    match &o.varname {
        Some(var) => writeln!(
            out,
            "        var: OptVar::{}({}),",
            if o.callback {
                "Callback".to_string()
            } else {
                titlecase(&o.ty)
            },
            var.to_uppercase()
        )
        .unwrap(),
        None if o.immutable => writeln!(out, "        var: OptVar::OwnDefault,").unwrap(),
        None => {}
    }
    if let Some(flags_var) = &o.flags_varname {
        writeln!(out, "        flags_var: Some(&{flags_var}),").unwrap();
    }
    if o.immutable {
        writeln!(out, "        immutable: true,").unwrap();
    }
    if !o.values.is_empty() {
        writeln!(
            out,
            "        values: &{}_VALUES,",
            o.values_prefix().to_uppercase()
        )
        .unwrap();
    }
    if !o.dict.is_empty() {
        writeln!(
            out,
            "        schema: &{}_SCHEMA,",
            o.values_prefix().to_uppercase()
        )
        .unwrap();
    }
    if let Some(cb) = &o.validate_cb {
        writeln!(out, "        opt_validate_cb: Some({cb}),").unwrap();
    }
    if let Some(cb) = &o.did_set_cb {
        writeln!(out, "        opt_did_set_cb: Some({cb}),").unwrap();
    }
    if let Some(cb) = &o.expand_cb {
        writeln!(out, "        opt_expand_cb: Some({cb}),").unwrap();
    }
    match &o.def_val {
        Default::Bool(false) if o.ty == "boolean" => {}
        Default::Bool(b) => writeln!(out, "        def_val: boolean({b}),").unwrap(),
        Default::Int(n) => writeln!(out, "        def_val: number({n}),").unwrap(),
        Default::Str(s) => writeln!(out, "        def_val: string(c\"{s}\"),").unwrap(),
        Default::Macro(name, "number") => {
            writeln!(out, "        def_val: number({name} as OptInt),").unwrap()
        }
        Default::Macro(name, _) => writeln!(out, "        def_val: string({name}),").unwrap(),
    }
    writeln!(out, "        ..BLANK").unwrap();
    writeln!(out, "    }},").unwrap();
}

/// Every name an option answers to -> its index.
fn emit_lookup(out: &mut String, opts: &[Opt]) -> Result<(), String> {
    let mut names: BTreeMap<&str, &Opt> = BTreeMap::new();
    for o in opts {
        for name in &o.names {
            if let Some(other) = names.insert(name, o) {
                return Err(format!(
                    "'{}' and '{}' both answer to `{name}`",
                    other.full_name, o.full_name
                ));
            }
        }
    }
    out.push_str(
        "/// The index of the option `name` spells — its full name, its\n\
         /// abbreviation, or one of its aliases.\n\
         pub fn find_option_index(name: &[u8]) -> OptIndex {\n\
         \x20   match name {\n",
    );
    for (name, o) in &names {
        writeln!(out, "        b\"{name}\" => {},", o.index_const()).unwrap();
    }
    out.push_str("        _ => OPT_INVALID,\n    }\n}\n");
    Ok(())
}

/// The module's own support code: the blank row every entry builds on and
/// the constructors that keep a row to a readable handful of lines.
const SUPPORT: &str = r#"
/// `scope_flags` bits.
const GLOBAL: OptScopeFlags = 1 << OPT_SCOPE_GLOBAL;
const WIN: OptScopeFlags = 1 << OPT_SCOPE_WIN;
const BUF: OptScopeFlags = 1 << OPT_SCOPE_BUF;
const TABPAGE: OptScopeFlags = 1 << OPT_SCOPE_TAB;

/// A row with every field at rest: a global-scoped, mutable, flagless
/// boolean that defaults to false and belongs to no scope. Each row below
/// fills in what it needs and takes the rest from here.
const BLANK: VimOption = VimOption {
    fullname: c"",
    shortname: None,
    flags: 0,
    type_0: OPT_VAL_TYPE_BOOLEAN,
    scope_flags: 0,
    var: OptVar::NoGlobal,
    flags_var: None,
    scope_idx: scope_idx(GLOBAL_OPT_INVALID, WIN_OPT_INVALID, BUF_OPT_INVALID),
    immutable: false,
    values: &[],
    schema: &[],
    opt_validate_cb: None,
    opt_did_set_cb: None,
    opt_expand_cb: None,
    def_val: boolean(false),
};

const fn scope_idx(
    global: GlobalOptIndex,
    win: WinOptIndex,
    buf: BufOptIndex,
) -> [ssize_t; 4] {
    [global as ssize_t, win as ssize_t, buf as ssize_t, TAB_OPT_INVALID as ssize_t]
}

const fn scope_idx_tab(global: GlobalOptIndex, tab: TabOptIndex) -> [ssize_t; 4] {
    [
        global as ssize_t,
        WIN_OPT_INVALID as ssize_t,
        BUF_OPT_INVALID as ssize_t,
        tab as ssize_t,
    ]
}

const fn boolean(value: bool) -> OptDefault {
    // A default is never the third state -- an option's own default is
    // always a value, never "not set in this scope".
    OptDefault::Boolean(value)
}

const fn number(value: OptInt) -> OptDefault {
    OptDefault::Number(value)
}

const fn string(value: &'static CStr) -> OptDefault {
    OptDefault::String(value)
}

/// Move one generated part into the table under construction.
const fn fill<const N: usize>(table: &mut [VimOption], base: usize, mut part: [VimOption; N]) -> usize {
    let mut i = 0;
    while i < N {
        core::mem::swap(&mut table[base + i], &mut part[i]);
        i += 1;
    }
    base + N
}
"#;

/// Everything the generated module needs from the rest of the crate.
fn imports(out: &mut String, opts: &[Opt], symbols: &Symbols) -> Result<(), String> {
    let mut wanted: BTreeSet<&str> = [
        "OPT_SCOPE_GLOBAL",
        "OPT_SCOPE_WIN",
        "OPT_SCOPE_BUF",
        "OPT_SCOPE_TAB",
        "OPT_VAL_TYPE_BOOLEAN",
        "OPT_VAL_TYPE_NUMBER",
        "OPT_VAL_TYPE_STRING",
    ]
    .into_iter()
    .collect();
    for o in opts {
        wanted.extend(o.flags.iter().map(String::as_str));
        wanted.extend(o.flags_varname.as_deref());
        wanted.extend(o.validate_cb.as_deref());
        wanted.extend(o.did_set_cb.as_deref());
        wanted.extend(o.expand_cb.as_deref());
        if let Default::Macro(name, _) = &o.def_val {
            wanted.insert(name);
        }
    }
    let mut by_module: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for name in wanted {
        by_module
            .entry(symbols.path(name)?)
            .or_default()
            .insert(name);
    }

    let mut ffi = vec!["CStr", "c_int"];
    if opts.iter().any(|o| !o.flag_enum.is_empty()) {
        ffi.push("c_uint");
    }
    ffi.sort_by_key(|name| (name.starts_with("c_"), *name));
    writeln!(out, "use core::ffi::{{{}}};", ffi.join(", ")).unwrap();
    out.push('\n');
    for (module, names) in &by_module {
        writeln!(
            out,
            "use {module}::{{{}}};",
            names.iter().copied().collect::<Vec<_>>().join(", ")
        )
        .unwrap();
    }
    let types = [
        "OptDefault",
        "OptIndex",
        "OptScopeFlags",
        "OptSchemaItem",
        "OptSchemaKind",
        "OptVar",
        "VimOption",
    ];
    writeln!(out, "use crate::option::defs::{{{}}};", types.join(", ")).unwrap();
    writeln!(out, "use crate::os::libc::ssize_t;").unwrap();
    writeln!(out, "use crate::types::OptInt;").unwrap();
    Ok(())
}

pub fn generate(
    root: &Path,
    lua_path: &Path,
    out_dir: &Path,
    config: &Path,
) -> Result<Vec<Emitted>, String> {
    let source =
        std::fs::read_to_string(lua_path).map_err(|e| format!("{}: {e}", lua_path.display()))?;
    let opts = parse_options(&source)?;
    // c2rust copied the option-index constants into every module that
    // included the generated header; `option.rs` is their canonical home.
    let symbols = Symbols::collect(
        root,
        out_dir,
        &["crate::option", "crate::option::defs", "crate::ascii"],
    )?;

    // Each section is formatted as one batch so the chunker counts the lines
    // the file will actually have.
    let mut sections: Vec<(&str, String)> = Vec::new();

    let mut text = String::new();
    emit_index(&mut text, &opts);
    for chunk in chunked(&rustfmt(config, &text)?) {
        sections.push(("index", chunk));
    }

    // Upstream's `gen_vars` wrote the flag enums ahead of the value arrays;
    // both describe what a string option's value may say.
    let mut text = String::new();
    emit_flags(&mut text, &opts);
    for chunk in chunked(&rustfmt(config, &text)?) {
        sections.push(("flags", chunk));
    }

    let mut text = String::new();
    emit_values(&mut text, &opts);
    for chunk in chunked(&rustfmt(config, &text)?) {
        sections.push(("values", chunk));
    }

    let mut text = String::new();
    emit_lookup(&mut text, &opts)?;
    for chunk in chunked(&rustfmt(config, &text)?) {
        sections.push(("lookup", chunk));
    }

    // The record of option values is a section of its own, and each of its
    // groups one `option_group!` invocation in a file of its own: the
    // chunker splits at item boundaries and a macro call has none inside
    // it. The driver formats every file it is handed.
    let mut text = String::new();
    let groups = emit_vars(&mut text, &opts);
    sections.push(("vars", text));

    let mut text = String::new();
    emit_scope(&mut text, &opts)?;
    for chunk in chunked(&rustfmt(config, &text)?) {
        sections.push(("scope", chunk));
    }

    // The table itself is one array literal, so it is formatted whole and
    // then cut at row boundaries into `PART` constants the parent splices.
    let mut text = format!("const ALL: [VimOption; {}] = [\n", opts.len());
    for o in &opts {
        emit_row(&mut text, o);
    }
    text.push_str("];\n");
    let rows = split_rows(&rustfmt(config, &text)?);
    if rows.len() != opts.len() {
        return Err(format!(
            "the formatted table has {} rows, expected {}",
            rows.len(),
            opts.len()
        ));
    }
    let mut parts: Vec<Vec<&String>> = vec![Vec::new()];
    let mut lines = 0;
    for row in &rows {
        let n = row.lines().count();
        if lines + n > crate::CHUNK_BUDGET - 30 {
            parts.push(Vec::new());
            lines = 0;
        }
        lines += n;
        parts.last_mut().unwrap().push(row);
    }

    let mut files: Vec<Emitted> = Vec::new();
    let mut part = 0;
    for (i, (stem, chunk)) in sections.iter().enumerate() {
        part = if i > 0 && sections[i - 1].0 == *stem {
            part + 1
        } else {
            1
        };
        let name = if part == 1 {
            format!("{stem}.rs")
        } else {
            format!("{stem}_{part}.rs")
        };
        let what = match *stem {
            "index" => "The option indices: which row is which option.",
            "flags" => "The flag enums a string option's value parses into.",
            "values" => "The values each string option accepts.",
            "vars" => "Where every option's global value lives.",
            "scope" => "Where each local option keeps its own copy.",
            _ => "The name lookup: which option a spelling means.",
        };
        files.push(Emitted {
            name,
            text: format!("{}{chunk}", child_header(what, chunk)),
        });
    }
    // `vars`' groups are its children, in a directory of their own.
    for ((stem, _, what), group) in VAR_GROUPS.iter().zip(&groups) {
        files.push(Emitted {
            name: format!("vars/{stem}.rs"),
            text: format!("{}{group}", child_header(what, group)),
        });
    }
    for (n, rows) in parts.iter().enumerate() {
        let mut body = format!(
            "/// This file's run of the option table, spliced in by the parent.\n\
             pub(super) const PART: [VimOption; {}] = [\n",
            rows.len()
        );
        for row in rows {
            body.push_str(row);
        }
        body.push_str("];\n");
        files.push(Emitted {
            name: format!("table_{}.rs", n + 1),
            text: format!(
                "{}{body}",
                child_header("A run of the option table's rows.", &body)
            ),
        });
    }

    let mut out = String::from(HEADER);
    out.push('\n');
    // A file in a subdirectory is a child of the module that names it.
    let top = || files.iter().filter(|file| !file.name.contains('/'));
    for file in top() {
        let stem = file.name.strip_suffix(".rs").unwrap();
        // `vars` is named from outside (`crate::options::vars`); the rest are
        // chunks this module splices back together.
        let vis = if stem == "vars" { "pub " } else { "" };
        writeln!(out, "{vis}mod {stem};").unwrap();
    }
    out.push('\n');
    for file in top() {
        let stem = file.name.strip_suffix(".rs").unwrap();
        // `scope`'s ladder answers in `crate::option`'s own types, which
        // are the crate's, not the API's.
        let vis = if stem == "scope" {
            "pub(crate) "
        } else {
            "pub "
        };
        if !stem.starts_with("table_") {
            writeln!(out, "{vis}use self::{stem}::*;").unwrap();
        }
    }
    out.push('\n');
    imports(&mut out, &opts, &symbols)?;
    out.push_str(SUPPORT);
    out.push_str(
        "\n/// Every option there is. A row's position is its `OptIndex`.\n\
         ///\n\
         /// Immutable, and in `.rodata`: what changes about an option while\n\
         /// the editor runs lives in `crate::option::state` instead.\n\
         pub static OPTION_TABLE: [VimOption; OPT_COUNT as usize] = table();\n\
         \n\
         /// The table, spliced together from the generated parts. Public to\n\
         /// the crate because `crate::option::state` seeds each option's\n\
         /// starting default from the row that declares it.\n\
         pub(crate) const fn table() -> [VimOption; OPT_COUNT as usize] {\n\
         \x20   let mut table = [BLANK; OPT_COUNT as usize];\n\
         \x20   let mut base = 0;\n",
    );
    for n in 0..parts.len() {
        writeln!(
            out,
            "    base = fill(&mut table, base, table_{}::PART);",
            n + 1
        )
        .unwrap();
    }
    out.push_str(
        "    assert!(base == OPT_COUNT as usize, \"the generated parts fill the option table exactly\");\n\
         \x20   let mut i = 0;\n\
         \x20   while i < table.len() {\n\
         \x20       assert!(\n\
         \x20           table[i].var.agrees_with(table[i].type_0),\n\
         \x20           \"an option's variable is not the type its row declares\"\n\
         \x20       );\n\
         \x20       i += 1;\n\
         \x20   }\n\
         \x20   table\n}\n",
    );

    files.insert(
        0,
        Emitted {
            name: "mod.rs".into(),
            text: out,
        },
    );
    Ok(files)
}

/// Cut a formatted `[ .. ]` array literal into its elements. A row opens with
/// its own comment at the array's indentation.
fn split_rows(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut started = false;
    for line in text.lines() {
        if line.starts_with("    // '") {
            out.push(format!("{line}\n"));
            started = true;
            continue;
        }
        if !started || line == "];" {
            continue;
        }
        let row = out.last_mut().unwrap();
        row.push_str(line);
        row.push('\n');
    }
    out
}
