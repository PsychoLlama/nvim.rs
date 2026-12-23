//! Values as `string()`, `:echo`, JSON and msgpack write them: every kind,
//! nests past the walk's inline frames, containers that hold themselves.

mod common;

use apivalue::pack::pack_to_bytes;
use codec::json;
use codec::text::Complaint;
use codec::{Container, Flow, Frames, Refused, Sink, msgpack, special, walk};
use common::{list, serial, text};
use core::convert::Infallible;
use core::ffi::CStr;
use memory::ThinCString;
use typval::{
    BOOL_VAR_TRUE, DictRef, Partial, PartialRef, SPECIAL_VAR_NULL, TypVal, tv_blob_alloc,
    tv_dict_alloc, tv_list_alloc,
};

fn string(bytes: &[u8]) -> TypVal {
    TypVal::string_from(bytes)
}

fn echo(tv: &TypVal) -> String {
    String::from_utf8(codec::text::echo(tv).bytes).expect("ASCII")
}

fn json(tv: &TypVal) -> Option<String> {
    let text = json::encode(tv, c"test").text.ok()?;
    Some(String::from_utf8(text).expect("UTF-8"))
}

fn json_refusal(tv: &TypVal) -> String {
    match json::encode(tv, c"the test").text {
        Err(Refused::Sink(why)) => why.to_string(),
        other => panic!("not refused: {other:?}"),
    }
}

fn pack(tv: &TypVal) -> Result<Vec<u8>, String> {
    let mut packed = Ok(());
    let bytes = pack_to_bytes::<()>(|packer| packed = msgpack::encode(packer, tv, c"the test"));
    match packed {
        Ok(()) => Ok(bytes),
        Err(Refused::Sink(why)) => Err(why.to_string()),
        Err(Refused::Unset) => Err("unset".to_owned()),
    }
}

fn partial(name: &str, args: Vec<TypVal>, dict: Option<DictRef>) -> PartialRef {
    PartialRef::new(Partial {
        pt_name: Some(ThinCString::from_bytes(name.as_bytes())),
        pt_argv: args,
        pt_dict: dict,
        ..Partial::empty()
    })
}

#[test]
fn scalars_and_flat_containers_print_as_their_literals() {
    let _serial = serial();
    let blob = tv_blob_alloc();
    blob.edit().extend(&[1, 0xab]);
    let d = tv_dict_alloc();
    d.edit().add_number(b"n", 1).expect("fresh key");
    let tv = TypVal::list(Some(list(vec![
        TypVal::Number(-7),
        string(b"it's"),
        TypVal::Float(1.5),
        TypVal::list(Some(tv_list_alloc(0))),
        TypVal::dict(Some(tv_dict_alloc())),
        TypVal::blob(Some(blob)),
        TypVal::Special(SPECIAL_VAR_NULL),
        TypVal::Bool(BOOL_VAR_TRUE),
        TypVal::dict(Some(d)),
        TypVal::string(None),
    ])));
    assert_eq!(
        text(&tv),
        "[-7, 'it''s', 1.5, [], {}, 0z01AB, v:null, v:true, {'n': 1}, '']"
    );
    assert_eq!(
        json(&tv).as_deref(),
        Some("[-7, \"it's\", 1.5, [], {}, [1, 171], null, true, {\"n\": 1}, \"\"]")
    );
}

/// A list that holds itself, and a dictionary that does, two levels down.
#[test]
fn a_container_that_reaches_itself_is_marked_not_followed() {
    let _serial = serial();
    let l = list(vec![TypVal::Number(1)]);
    let again = l.clone();
    l.edit().push(TypVal::list(Some(again)));
    let tv = TypVal::list(Some(l.clone()));
    // `:echo`'s marker: `string()` and JSON say the same with an error
    // message, which wants a screen.
    assert_eq!(echo(&tv), "[1, [...@0]]");

    let d = tv_dict_alloc();
    let inner = list(vec![TypVal::dict(Some(d.clone()))]);
    d.edit().add_list(b"l", Some(inner)).expect("fresh key");
    let dtv = TypVal::dict(Some(d.clone()));
    assert_eq!(echo(&dtv), "{'l': [{...@0}]}");

    // A container met twice, side by side, is not a cycle.
    let shared = list(vec![TypVal::Number(2)]);
    let twice = TypVal::list(Some(list(vec![
        TypVal::list(Some(shared.clone())),
        TypVal::list(Some(shared)),
    ])));
    assert_eq!(text(&twice), "[[2], [2]]");

    // Break the cycles, or nothing frees them.
    l.remove_range(1, 1);
    drop(d.edit().remove_key(b"l"));
}

/// Thirty levels: past the walk's eight inline frames and back.
#[test]
fn a_deep_nest_prints_every_level() {
    let _serial = serial();
    let mut tv = TypVal::Number(0);
    for _ in 0..30 {
        tv = TypVal::list(Some(list(vec![tv])));
    }
    let expected = format!("{}0{}", "[".repeat(30), "]".repeat(30));
    assert_eq!(text(&tv), expected);
    assert_eq!(json(&tv).as_deref(), Some(expected.as_str()));
}

/// A partial walks its arguments, then its self dictionary -- which here
/// holds the partial: a cycle through a partial frame.
#[test]
fn a_partial_prints_its_arguments_and_its_dictionary() {
    let _serial = serial();
    let d = tv_dict_alloc();
    d.edit().add_number(b"n", 1).expect("fresh key");
    let args = vec![
        TypVal::Number(1),
        TypVal::list(Some(list(vec![string(b"x")]))),
    ];
    let pt = partial("tr", args, Some(d.clone()));
    let tv = TypVal::partial(Some(pt.clone()));
    assert_eq!(text(&tv), "function('tr', [1, ['x']], {'n': 1})");

    d.edit()
        .add_value(b"p", TypVal::partial(Some(pt)))
        .expect("fresh key");
    // The marker counts frames from the bottom: the partial's own frame
    // is 0, its self dictionary's 1.
    assert_eq!(
        echo(&tv),
        "function('tr', [1, ['x']], {'p': function('tr', [1, ['x']], {...@1}), 'n': 1})"
    );
    drop(d.edit().remove_key(b"p"));
}

/// `string()` and JSON both go on past a cycle, and say so once however
/// often it is met; `:echo` has nothing to say.
#[test]
fn a_self_reference_is_complained_about_once() {
    let _serial = serial();
    let l = tv_list_alloc(-1);
    for _ in 0..2 {
        let again = l.clone();
        l.edit().push(TypVal::list(Some(again)));
    }
    let tv = TypVal::list(Some(l.clone()));

    let rendered = codec::text::string(&tv);
    assert_eq!(rendered.bytes, b"[{E724@0}, {E724@0}]");
    assert_eq!(rendered.complaints, [Complaint::SelfReference]);
    assert_eq!(codec::text::echo(&tv).complaints, []);

    let encoded = json::encode(&tv, c"test");
    assert!(encoded.self_reference);
    assert_eq!(encoded.text.expect("not a refusal"), b"[, ]");

    assert_eq!(
        pack(&tv).unwrap_err(),
        "E5005: Unable to dump the test: container references itself in index 0"
    );
    l.remove_range(0, 1);
}

/// A refusal names the way down to the value, through every kind of
/// container.
#[test]
fn a_refusal_names_the_path_to_the_value() {
    let _serial = serial();
    let func = || TypVal::func(Some(ThinCString::from_bytes(b"tr")));
    let refusal = |place: &str| {
        format!("E474: Error while dumping the test, {place}: attempt to dump function reference")
    };
    assert_eq!(json_refusal(&func()), refusal("itself"));

    let d = tv_dict_alloc();
    d.edit().add_value(b"it's", func()).expect("fresh key");
    let tv = TypVal::list(Some(list(vec![TypVal::Number(1), TypVal::dict(Some(d))])));
    assert_eq!(json_refusal(&tv), refusal("index 1, key 'it''s'"));

    let (map, pairs) = special::map(1);
    let pair = list(vec![string(b"k"), func()]);
    pairs.edit().push_list(Some(pair));
    assert_eq!(
        json_refusal(&map),
        refusal("key k at index 0 from special map")
    );
}

#[test]
fn json_refuses_what_it_cannot_spell() {
    let _serial = serial();
    for (tv, refusal) in [
        (
            TypVal::Float(f64::NAN),
            "E474: Unable to represent NaN value in JSON",
        ),
        (
            TypVal::Float(f64::INFINITY),
            "E474: Unable to represent infinity in JSON",
        ),
        (
            string(b"ab\xff"),
            "E474: String \"\u{f7ff}\" contains byte that does not start any UTF-8 character",
        ),
        (
            string(b"\xed\xa0\x80"),
            "E474: UTF-8 string contains code point which belongs to a surrogate pair: \u{d7ff}",
        ),
    ] {
        let said = json_refusal(&tv);
        // (The quoted bytes are escaped for the message channel.)
        let upto = |s: &str| s.split(['"', ':']).nth(1).map(str::to_owned);
        assert_eq!(upto(&said), upto(refusal), "{said}");
    }
}

/// msgpack tells bytes (`bin`) from text (`str`): a String is the first, a
/// key the second.
#[test]
fn msgpack_packs_strings_as_bytes_and_keys_as_text() {
    let _serial = serial();
    let d = tv_dict_alloc();
    d.edit().add_value(b"k", string(b"v")).expect("fresh key");
    assert_eq!(
        pack(&TypVal::dict(Some(d))).expect("plain"),
        [0x81, 0xa1, b'k', 0xc4, 0x01, b'v']
    );
}

/// The walk is anyone's: a sink of the caller's own, which here only counts.
#[test]
fn a_sink_from_outside_sees_every_value() {
    #[derive(Default)]
    struct Count {
        scalars: usize,
        deepest: usize,
        cycles: usize,
    }
    impl Sink for Count {
        type Refusal = Infallible;
        fn nil(&mut self) {
            self.scalars += 1;
        }
        fn bool(&mut self, _: bool) {
            self.scalars += 1;
        }
        fn number(&mut self, _: i64) {
            self.scalars += 1;
        }
        fn float(&mut self, _: f64) -> Flow<Infallible> {
            self.scalars += 1;
            Flow::Go
        }
        fn string(&mut self, _: &[u8]) -> Flow<Infallible> {
            self.scalars += 1;
            Flow::Go
        }
        fn dict_key(&mut self, _: &[u8]) -> Flow<Infallible> {
            Flow::Go
        }
        fn ext(&mut self, _: &[u8], _: i8) -> Flow<Infallible> {
            Flow::Go
        }
        fn blob(&mut self, _: &[u8]) {
            self.scalars += 1;
        }
        fn func_start(
            &mut self,
            _: Option<&CStr>,
            _: &'static CStr,
            path: &Frames<'_>,
        ) -> Flow<Infallible> {
            self.deepest = self.deepest.max(path.len());
            Flow::Stop
        }
        fn empty_list(&mut self) {}
        fn list_start(&mut self, _: usize) -> Flow<Infallible> {
            Flow::Go
        }
        fn empty_dict(&mut self) {}
        fn dict_start(&mut self, _: usize) -> Flow<Infallible> {
            Flow::Go
        }
        fn recurse(&mut self, _: Container<'_>, _: &Frames<'_>) -> Flow<Infallible> {
            self.cycles += 1;
            Flow::Go
        }
    }

    let _serial = serial();
    let l = list(vec![
        TypVal::Number(1),
        string(b"x"),
        TypVal::list(Some(list(vec![TypVal::func(None), TypVal::Float(0.5)]))),
    ]);
    let again = l.clone();
    l.edit().push(TypVal::list(Some(again)));
    let mut count = Count::default();
    assert_eq!(
        walk(&mut count, &TypVal::list(Some(l.clone()))),
        Ok::<(), Refused<Infallible>>(())
    );
    assert_eq!((count.scalars, count.deepest, count.cycles), (3, 2, 1));
    l.remove_range(3, 3);
}

#[test]
fn an_unset_slot_ends_every_walk() {
    let _serial = serial();
    let tv = TypVal::list(Some(list(vec![TypVal::Number(1), TypVal::Unknown])));
    let rendered = codec::text::string(&tv);
    assert_eq!(rendered.bytes, b"[1, ");
    assert_eq!(rendered.complaints, [Complaint::Unset]);
    assert!(matches!(
        json::encode(&tv, c"test").text,
        Err(Refused::Unset)
    ));
}
