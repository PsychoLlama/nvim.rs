//! The emulator's differential: some 5,300 scripted cases, each answering
//! with everything the terminal can be asked -- the callback stream, the
//! bytes it wrote back, the residual damage bookkeeping, every scalar of the
//! state machine and the whole cell grid -- checked against a committed
//! digest of the answers.
//!
//! It is the only coverage of most of what it sweeps: the damage merge
//! levels, the mouse and key encoders, and the parser's resumption across
//! split writes have no other gate.
//!
//! A case drives the terminal through the host traits ([`crate::host`]) and
//! reads the rest straight out of the crate's own types, which is why this is
//! a module of the crate and not an integration test.
//!
//! # The digest
//!
//! The full report is megabytes, so `golden.tsv` keeps one line per row --
//! `label<TAB>hash of the report row<TAB>hash of its canonical JSON` -- between
//! each section's `## name` and `## name rows=N` lines. A mismatch therefore
//! cannot show what was expected; the test prints the whole *actual* row of
//! every label that moved, and the report of a known-good revision is one
//! `VTERM_SWEEP_DUMP` away:
//!
//! - `VTERM_SWEEP_DUMP=<dir> cargo test -p nvim-vterm sweep` writes the full
//!   `sweep.txt` (a row per case) and `sweep.struct` (`label<TAB>JSON`, byte
//!   sorted; the uncapped forms of what the report caps).
//! - `VTERM_SWEEP_BLESS=1 cargo test -p nvim-vterm sweep` rewrites the digest.
//!
//! # What the sections gate
//!
//! - `v1`, `v5/split`: the split strategies must agree wherever the input is
//!   a complete sequence. A difference on the `bytes` rows alone is a
//!   resumption bug -- state kept, or lost, across an `input_write` boundary.
//! - `v2/erasecont`: some row's line marks must show a continuation; it is
//!   the only gate on the erase's continuation arm.
//! - `v7`, `v8`: the four mouse protocols must answer four different
//!   encodings, and the cursor/keypad modes different escapes. Both encoders
//!   are pure and have no other observable.
//! - `v9`: the four damage merge levels must not all read the same events;
//!   what a level holds back is answered by the row's `pend{...}`.
//! - `v91`: inputs that once could end the process. Each now has to answer;
//!   a panic fails the test.
//!
//! The row formats are those of the differential's first implementation, a
//! LuaJIT script that drove libvterm's C interface from inside the editor;
//! the digest was cut from its report.

#![forbid(unsafe_code)]

mod hosts;
mod sig;
mod term;
mod v10_resize;
mod v1_parser;
mod v2_csi;
mod v3_sgr;
mod v4_modes;
mod v5_utf8;
mod v6_osc;
mod v7_mouse;
mod v8_keyboard;
mod v91_probes;
mod v9_damage;

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use sig::{Json, ROW_LIMIT, canon, cap, digest};
use term::Term;

/// One case's answer.
#[derive(Debug)]
struct Row {
    label: String,
    /// The report row: the label, then the answer, capped.
    text: String,
    /// The canonical JSON of the same answer, uncapped.
    json: String,
}

/// The rows of the section being run.
#[derive(Debug, Default)]
struct Rows(Vec<Row>);

impl Rows {
    /// One row: the label, its space-joined parts, and the structured form.
    fn answer(&mut self, label: String, parts: &[String], json: String) {
        let text = format!("{label} {}", cap(&parts.join(" "), ROW_LIMIT));
        self.0.push(Row { label, text, json });
    }

    /// The standard answer of a case with a screen.
    fn screen(&mut self, label: impl Into<String>, term: &Term, extra: &str) {
        let (events, output) = (term.events(), term.output());
        let (pending, state, grid) = (term.pending_sig(), term.state_sig(), term.grid_sig());
        let mut parts = leading(extra);
        parts.push(format!("ev={{{}}}", cap(&events.join(" | "), 700)));
        parts.push(format!("out={}", term.output_sig()));
        parts.push(format!("pend{{{pending}}}"));
        parts.push(format!("st{{{state}}}"));
        parts.push(format!("grid{{{}}}", cap(&grid, 900)));
        let json = canon(vec![
            ("ev", Json::List(&events)),
            ("out", Json::Text(&output)),
            ("pending", Json::Text(pending.as_bytes())),
            ("state", Json::Text(state.as_bytes())),
            ("grid", Json::Text(grid.as_bytes())),
        ]);
        self.answer(label.into(), &parts, json);
    }

    /// The standard answer of a case that drives the state machine alone.
    fn state(&mut self, label: impl Into<String>, term: &Term, extra: &str) {
        let (events, output, state) = (term.events(), term.output(), term.state_sig());
        let mut parts = leading(extra);
        parts.push(format!("ev={{{}}}", cap(&events.join(" | "), 900)));
        parts.push(format!("out={}", term.output_sig()));
        parts.push(format!("st{{{state}}}"));
        let json = canon(vec![
            ("ev", Json::List(&events)),
            ("out", Json::Text(&output)),
            ("state", Json::Text(state.as_bytes())),
        ]);
        self.answer(label.into(), &parts, json);
    }

    /// The standard answer of a case that drives the parser alone.
    fn parser(&mut self, label: impl Into<String>, term: &Term, extra: &str) {
        let (events, output, parser) = (term.events(), term.output(), term.parser_sig());
        let mut parts = leading(extra);
        parts.push(format!("ev={{{}}}", cap(&events.join(" | "), 900)));
        parts.push(format!("out={}", term.output_sig()));
        parts.push(format!("p{{{parser}}}"));
        let json = canon(vec![
            ("ev", Json::List(&events)),
            ("out", Json::Text(&output)),
            ("parser", Json::Text(parser.as_bytes())),
        ]);
        self.answer(label.into(), &parts, json);
    }
}

/// A row's parts, starting with the case's own note if it has one.
fn leading(extra: &str) -> Vec<String> {
    if extra.is_empty() {
        Vec::new()
    } else {
        vec![extra.to_owned()]
    }
}

/// A section: its name in the report, and what fills in its rows.
type Section = (&'static str, fn(&mut Rows));

/// The sections, in report order.
const SECTIONS: [Section; 11] = [
    ("v1-parser", v1_parser::run),
    ("v2-csi", v2_csi::run),
    ("v3-sgr", v3_sgr::run),
    ("v4-modes", v4_modes::run),
    ("v5-utf8", v5_utf8::run),
    ("v6-osc", v6_osc::run),
    ("v7-mouse", v7_mouse::run),
    ("v8-keyboard", v8_keyboard::run),
    ("v9-damage", v9_damage::run),
    ("v10-resize", v10_resize::run),
    ("v91-abortprobe", v91_probes::run),
];

fn run_sections() -> Vec<(&'static str, Vec<Row>)> {
    SECTIONS
        .iter()
        .map(|&(name, run)| {
            let mut rows = Rows::default();
            run(&mut rows);
            (name, rows.0)
        })
        .collect()
}

fn golden_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/sweep/golden.tsv")
}

/// The digest of a run: what `golden.tsv` holds.
fn digest_of(sections: &[(&str, Vec<Row>)]) -> String {
    let mut out = String::new();
    for (name, rows) in sections {
        let _ = writeln!(out, "## {name}");
        for row in rows {
            let (text, json) = (digest(row.text.as_bytes()), digest(row.json.as_bytes()));
            let _ = writeln!(out, "{}\t{text}\t{json}", row.label);
        }
        let _ = writeln!(out, "## {name} rows={}", rows.len());
    }
    out
}

/// Writes the full report and the canonical JSON under `dir`.
fn dump(dir: &Path, sections: &[(&str, Vec<Row>)]) {
    let mut report = String::new();
    let mut structs = Vec::new();
    let mut total = 0;
    for (name, rows) in sections {
        let _ = writeln!(report, "## {name}");
        for row in rows {
            let _ = writeln!(report, "{}", row.text);
            structs.push(format!("{}\t{}\n", row.label, row.json));
        }
        let _ = writeln!(report, "## {name} rows={}", rows.len());
        total += rows.len() + 2;
    }
    let _ = writeln!(report, "## TOTAL rows={total}");
    structs.sort();
    std::fs::create_dir_all(dir).expect("the dump directory can be made");
    std::fs::write(dir.join("sweep.txt"), report).expect("the report can be written");
    std::fs::write(dir.join("sweep.struct"), structs.concat())
        .expect("the canonical JSON can be written");
}

/// One section of the committed digest.
#[derive(Debug, Default)]
struct GoldenSection {
    name: String,
    /// Each row's label and its line.
    rows: Vec<(String, String)>,
    /// What the section's closing line says it holds.
    count: Option<usize>,
}

fn parse_golden(text: &str) -> Vec<GoldenSection> {
    let mut sections: Vec<GoldenSection> = Vec::new();
    for line in text.lines() {
        if let Some(header) = line.strip_prefix("## ") {
            match header.split_once(" rows=") {
                Some((_, count)) => {
                    let section = sections.last_mut().expect("a count closes a section");
                    section.count = Some(count.parse().expect("a row count is a number"));
                }
                None => sections.push(GoldenSection {
                    name: header.to_owned(),
                    ..GoldenSection::default()
                }),
            }
        } else {
            let label = line.split('\t').next().unwrap_or_default();
            let section = sections.last_mut().expect("a row follows a section header");
            section.rows.push((label.to_owned(), line.to_owned()));
        }
    }
    sections
}

/// Everything that differs between the run and the digest, one complaint a
/// line; empty when they agree.
fn compare(sections: &[(&str, Vec<Row>)], golden: &[GoldenSection]) -> String {
    let mut complaints = String::new();
    let ran: Vec<&str> = sections.iter().map(|&(name, _)| name).collect();
    let kept: Vec<&str> = golden.iter().map(|section| section.name.as_str()).collect();
    if ran != kept {
        let _ = writeln!(complaints, "sections: ran {ran:?}, digest holds {kept:?}");
    }
    for (name, rows) in sections {
        let Some(section) = golden.iter().find(|section| section.name == *name) else {
            continue;
        };
        if section.count != Some(rows.len()) || section.rows.len() != rows.len() {
            let _ = writeln!(
                complaints,
                "{name}: {} rows, digest says {:?} and holds {}",
                rows.len(),
                section.count,
                section.rows.len()
            );
        }
        let expected: HashMap<&str, &str> = section
            .rows
            .iter()
            .map(|(label, line)| (label.as_str(), line.as_str()))
            .collect();
        let mut seen = HashSet::new();
        for row in rows {
            seen.insert(row.label.as_str());
            let (text, json) = (digest(row.text.as_bytes()), digest(row.json.as_bytes()));
            match expected.get(row.label.as_str()) {
                None => {
                    let _ = writeln!(complaints, "extra row: {}", row.text);
                }
                Some(line) if *line != format!("{}\t{text}\t{json}", row.label) => {
                    let _ = writeln!(
                        complaints,
                        "changed row: {}\n  its JSON: {}",
                        row.text, row.json
                    );
                }
                Some(_) => {}
            }
        }
        for (label, _) in &section.rows {
            if !seen.contains(label.as_str()) {
                let _ = writeln!(complaints, "missing row: {label}");
            }
        }
    }
    complaints
}

#[test]
fn sweep_matches_golden() {
    let sections = run_sections();

    let mut labels = HashSet::new();
    for row in sections.iter().flat_map(|(_, rows)| rows) {
        assert!(
            labels.insert(row.label.as_str()),
            "duplicate label: {}",
            row.label
        );
    }

    if let Some(dir) = std::env::var_os("VTERM_SWEEP_DUMP") {
        dump(Path::new(&dir), &sections);
    }
    if std::env::var_os("VTERM_SWEEP_BLESS").is_some() {
        std::fs::write(golden_path(), digest_of(&sections)).expect("the digest can be written");
        return;
    }

    let golden = std::fs::read_to_string(golden_path()).expect("the digest can be read");
    let complaints = compare(&sections, &parse_golden(&golden));
    assert!(
        complaints.is_empty(),
        "the sweep no longer matches its digest (VTERM_SWEEP_BLESS=1 accepts):\n{complaints}"
    );
}
