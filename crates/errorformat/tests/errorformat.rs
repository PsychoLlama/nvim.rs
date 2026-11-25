//! The option's translation and the line matcher, driven through `Plain`'s
//! engine and a host that keeps a list.

use std::ffi::CString;

use errorformat::{
    Error, Errorformat, Fields, FormatError, Host, Line, LineError, Plain, PlainRegex, State,
};

/// A host that keeps what it is told.
#[derive(Default)]
struct World {
    entries: Vec<Fields>,
    files: Vec<&'static [u8]>,
    dirs: Vec<Vec<u8>>,
    file_stack: Vec<Vec<u8>>,
}

impl Host for World {
    fn expand_name(&mut self, name: &[u8]) -> Vec<u8> {
        match name.strip_prefix(b"~/") {
            Some(rest) => [b"/home/u/", rest].concat(),
            None => name.to_vec(),
        }
    }
    fn file_exists(&mut self, name: &[u8]) -> bool {
        self.files.contains(&name)
    }
    fn buffer_exists(&mut self, number: i32) -> bool {
        number == 3
    }
    fn enter_directory(&mut self, name: &[u8]) {
        self.dirs.push(name.to_vec());
    }
    fn leave_directory(&mut self) {
        self.dirs.pop();
    }
    fn enter_file(&mut self, name: &[u8]) {
        self.file_stack.push(name.to_vec());
    }
    fn leave_file(&mut self) {
        self.file_stack.pop();
    }
    fn continue_entry(&mut self, fields: &Fields) -> bool {
        let Some(prev) = self.entries.last_mut() else {
            return false;
        };
        if !fields.message.is_empty() {
            prev.message.push(b'\n');
            prev.message.extend_from_slice(&fields.message);
        }
        if prev.lnum == 0 {
            prev.lnum = fields.lnum;
        }
        if prev.col == 0 {
            prev.col = fields.col;
        }
        true
    }
}

fn compile(efm: &str) -> Errorformat<PlainRegex> {
    Errorformat::compile(efm.as_bytes(), &mut Plain).expect("the option compiles")
}

fn refusal(efm: &str) -> FormatError {
    match Errorformat::compile(efm.as_bytes(), &mut Plain) {
        Err(Error::Format(error)) => error,
        other => panic!("{efm:?} gave {:?}", other.map(|efm| efm.len())),
    }
}

/// Read `lines` into `world`, answering what each one was.
fn read(efm: &str, world: &mut World, lines: &[&str]) -> Vec<Result<Line, LineError>> {
    let mut efm = compile(efm);
    let mut state = State::new();
    let mut fields = Fields::new();
    lines
        .iter()
        .map(|line| {
            let line = CString::new(*line).unwrap();
            let parsed = efm.parse_line(&mut state, &line, &mut fields, world);
            if parsed == Ok(Line::Entry) {
                world.entries.push(fields.clone());
            }
            parsed
        })
        .collect()
}

fn messages(world: &World) -> Vec<&str> {
    world
        .entries
        .iter()
        .map(|entry| str::from_utf8(&entry.message).unwrap())
        .collect()
}

#[test]
fn the_option_splits_at_unescaped_commas() {
    assert_eq!(compile("%f:%l:%m").len(), 1);
    assert_eq!(compile("%f:%l:%m,  %m").len(), 2);
    assert_eq!(compile(r"%f\,%l:%m").len(), 1);
    // A NUL ends the option.
    assert_eq!(
        Errorformat::compile(b"%m\0,%m", &mut Plain).unwrap().len(),
        1
    );
}

#[test]
fn a_malformed_part_is_refused_with_vims_number() {
    let cases = [
        ("%l%l", FormatError::TooMany(b'l'), 372),
        ("%D%l", FormatError::Unexpected(b'l'), 373),
        ("%r", FormatError::Unexpected(b'r'), 373),
        ("%*[a", FormatError::MissingBracket, 374),
        ("%*d", FormatError::Unsupported(b'd'), 375),
        ("%+x", FormatError::InvalidPrefix(b'x'), 376),
        ("a%y", FormatError::Invalid(b'y'), 377),
        ("", FormatError::NoPattern, 378),
    ];
    for (efm, error, number) in cases {
        assert_eq!(refusal(efm), error, "{efm:?}");
        assert_eq!(error.number(), number);
        assert!(error.to_string().starts_with(&format!("E{number}: ")));
    }
    assert_eq!(
        FormatError::TooMany(b'l').to_string(),
        "E372: Too many %l in format string"
    );
}

#[test]
fn a_pattern_the_engine_refuses_is_its_error() {
    // Ten groups: one more than a Vim pattern holds.
    let refused = Errorformat::compile(b"%f%l%c%n%e%k%t%m%o%s%v", &mut Plain).map(|efm| efm.len());
    assert!(matches!(refused, Err(Error::Pattern(_))), "{refused:?}");
}

#[test]
fn conversions_fill_their_fields() {
    let mut world = World::default();
    let parsed = read(
        "%f:%l-%e:%c-%k: %t%n [%o] %m",
        &mut world,
        &["~/a b.c:10-12:3-9: W42 [mod] careful"],
    );
    assert_eq!(parsed, [Ok(Line::Entry)]);
    let got = &world.entries[0];
    assert_eq!(got.name, b"/home/u/a b.c");
    assert_eq!(
        (got.lnum, got.end_lnum, got.col, got.end_col),
        (10, 12, 3, 9)
    );
    assert_eq!((got.kind, got.nr), (b'W', 42));
    assert_eq!(got.module, b"mod");
    assert_eq!(got.message, b"careful");
    assert!(got.valid && !got.visual_col);
    assert_eq!(got.buffer, None);
}

#[test]
fn matching_ignores_case() {
    let mut world = World::default();
    read("ERROR %l: %m", &mut world, &["error 7: lower"]);
    assert_eq!((world.entries[0].lnum, world.entries[0].valid), (7, true));
}

#[test]
fn a_line_no_format_matches_is_kept_as_a_message() {
    let mut world = World::default();
    let parsed = read("%f:%l:%m", &mut world, &["just talk"]);
    assert_eq!(parsed, [Ok(Line::Entry)]);
    let got = &world.entries[0];
    assert_eq!(got.message, b"just talk");
    assert!(!got.valid && !got.has_name());
    assert_eq!(got.lnum, 0);
}

#[test]
fn a_pointer_line_counts_screen_columns() {
    let mut world = World::default();
    read("%p^", &mut world, &["   ^", "\t ^"]);
    assert_eq!(
        (world.entries[0].col, world.entries[0].visual_col),
        (4, true)
    );
    assert_eq!(world.entries[1].col, 10);

    let mut world = World::default();
    read("%l:%v", &mut world, &["3:17"]);
    assert_eq!(
        (world.entries[0].col, world.entries[0].visual_col),
        (17, true)
    );
}

#[test]
fn a_search_text_becomes_an_anchored_pattern() {
    let mut world = World::default();
    read("%f:%s", &mut world, &["a.c:int x;"]);
    assert_eq!(world.entries[0].pattern, br"^\Vint x;\$");
}

#[test]
fn a_buffer_number_must_name_a_buffer() {
    let mut world = World::default();
    read("%b:%l:%m", &mut world, &["3:1:here", "4:1:nowhere"]);
    assert_eq!(world.entries[0].buffer, Some(3));
    // The format did not match, so the line is only a message.
    assert_eq!(world.entries[1].buffer, None);
    assert!(!world.entries[1].valid);
}

#[test]
fn a_number_wider_than_an_int_wraps() {
    let mut world = World::default();
    read("%l:%m", &mut world, &["4294967297:wide"]);
    assert_eq!(world.entries[0].lnum, 1);
}

#[test]
fn plus_takes_the_whole_line_and_minus_drops_it() {
    let mut world = World::default();
    let parsed = read(
        "%-Gskip%.%#,%+Gnote%.%#",
        &mut world,
        &["skip me", "note this"],
    );
    assert_eq!(parsed, [Ok(Line::Ignored), Ok(Line::Entry)]);
    assert_eq!(messages(&world), ["note this"]);
}

#[test]
fn a_multiline_message_folds_into_one_entry() {
    let mut world = World::default();
    let parsed = read(
        "%EE %l:%m,%CC %m,%ZZ",
        &mut world,
        &["E 10:first", "C second", "Z", "E 20:other", "Z"],
    );
    assert_eq!(
        parsed,
        [
            Ok(Line::Entry),
            Ok(Line::Continued),
            Ok(Line::Continued),
            Ok(Line::Entry),
            Ok(Line::Continued),
        ]
    );
    assert_eq!(messages(&world), ["first\nsecond", "other"]);
    assert_eq!(world.entries[0].kind, b'E');
}

#[test]
fn a_continuation_matches_only_inside_a_message() {
    let mut world = World::default();
    // Outside a message `%C` does not match at all, so the line is kept.
    let parsed = read("%EE %m,%C %m", &mut world, &[" stray", "E one", " two"]);
    assert_eq!(
        parsed,
        [Ok(Line::Entry), Ok(Line::Entry), Ok(Line::Continued)]
    );
    assert_eq!(messages(&world), [" stray", "one\ntwo"]);
}

#[test]
fn a_dropped_message_takes_its_continuations_along() {
    let mut world = World::default();
    let parsed = read("%-EE %m,%C %m,%ZZ", &mut world, &["E gone", " also", "Z"]);
    assert_eq!(
        parsed,
        [Ok(Line::Ignored), Ok(Line::Continued), Ok(Line::Continued)]
    );
    assert!(world.entries.is_empty());
}

#[test]
fn a_continuation_with_no_entry_stops_the_read() {
    // `Plain` keeps no entries.
    let mut efm = compile("%-Gdrop,%EE %m,%C %m");
    let mut state = State::new();
    let mut fields = Fields::new();
    assert_eq!(
        efm.parse_line(&mut state, c"E open", &mut fields, &mut Plain),
        Ok(Line::Entry)
    );
    assert!(state.in_message());
    assert_eq!(
        efm.parse_line(&mut state, c" more", &mut fields, &mut Plain),
        Err(LineError::NothingToContinue)
    );
}

#[test]
fn the_state_carries_a_message_across_reads() {
    let mut world = World::default();
    let mut state = State::new();
    let mut fields = Fields::new();
    let mut first = compile("%EE %m,%C %m");
    assert_eq!(
        first.parse_line(&mut state, c"E one", &mut fields, &mut world),
        Ok(Line::Entry)
    );
    world.entries.push(fields.clone());
    // Another compiled option, the same list.
    let mut second = compile("%EE %m,%C %m");
    assert_eq!(
        second.parse_line(&mut state, c" two", &mut fields, &mut world),
        Ok(Line::Continued)
    );
    assert_eq!(messages(&world), ["one\ntwo"]);
}

#[test]
fn directory_lines_reach_the_host_and_stay_as_messages() {
    let mut world = World::default();
    let parsed = read(
        "%DEntering '%f',%XLeaving%.%#,%f:%l:%m",
        &mut world,
        &["Entering 'src'", "a.c:1:x", "Leaving 'src'"],
    );
    assert_eq!(parsed, [Ok(Line::Entry); 3]);
    assert!(world.dirs.is_empty());
    assert_eq!(messages(&world), ["Entering 'src'", "x", "Leaving 'src'"]);
    assert!(!world.entries[0].valid && world.entries[1].valid);

    let mut world = World::default();
    read("%DEntering '%f'", &mut world, &["Entering 'src'"]);
    assert_eq!(world.dirs, [b"src"]);
}

#[test]
fn a_directory_line_with_no_name_stops_the_read() {
    let mut world = World::default();
    let parsed = read("%DEntering", &mut world, &["Entering"]);
    assert_eq!(parsed, [Err(LineError::MissingDirectory)]);
    assert_eq!(
        LineError::MissingDirectory.to_string(),
        "E379: Missing or empty directory name"
    );
}

#[test]
fn a_file_line_claims_the_lines_after_it() {
    let mut world = World {
        files: vec![b"a.tex"],
        ..World::default()
    };
    let parsed = read(
        "%+P(%f%r,%l:%m,%-Q)%r",
        &mut world,
        &["(a.tex", "3:bad", ")", "(missing.tex"],
    );
    // The file line itself is an entry nothing jumps to.
    assert_eq!(parsed[..2], [Ok(Line::Entry), Ok(Line::Entry)]);
    assert_eq!(parsed[2], Ok(Line::Ignored));
    assert!(!world.entries[0].valid && !world.entries[0].has_name());
    assert_eq!(world.entries[1].lnum, 3);
    assert!(world.file_stack.is_empty());
    // A file that is not there claims nothing.
    assert_eq!(parsed[3], Ok(Line::Entry));
    assert_eq!(world.entries.last().unwrap().message, b"(missing.tex");
}

#[test]
fn the_tail_of_a_file_line_is_scanned_again() {
    let mut world = World {
        files: vec![b"a.tex", b"b.tex"],
        ..World::default()
    };
    read("%P(%f%r,%l:%m", &mut world, &["(a.tex (b.tex"]);
    assert_eq!(world.file_stack, [b"a.tex", b"b.tex"]);
}

#[test]
fn a_tail_that_is_the_whole_line_is_scanned_once() {
    let mut world = World {
        file_stack: vec![b"a".to_vec(), b"b".to_vec()],
        ..World::default()
    };
    let parsed = read("%Q%r", &mut world, &["anything"]);
    assert_eq!(parsed, [Ok(Line::Ignored)]);
    assert_eq!(world.file_stack, [b"a"]);
}

#[test]
fn a_continue_here_format_is_where_the_next_line_starts() {
    let mut world = World::default();
    // Without `%>` the second line would match the first format.
    read(
        "%m:one,%>%m:two,%m:three",
        &mut world,
        &["a:two", "b:one:two"],
    );
    assert_eq!(messages(&world), ["a", "b:one"]);
}

#[test]
fn a_scanf_set_and_escaped_atoms_translate() {
    let mut world = World::default();
    read(
        r"%*[^:]: %l [%m],%*\d %m",
        &mut world,
        &["cc: 4 [x.y]", "123 digits"],
    );
    assert_eq!((world.entries[0].lnum, messages(&world)[0]), (4, "x.y"));
    assert_eq!(messages(&world)[1], "digits");
}
