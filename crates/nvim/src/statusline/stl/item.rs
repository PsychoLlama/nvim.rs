//! The item loop: reading one `%` item and laying its value out.
//!
//! `run()` walks the format once, copying literal text through and handing
//! each `%` to the arm that knows it. Most arms are a question for the window
//! or the buffer, asked through [`Env`]; the ones that are not are the four
//! that record something instead of printing it (`%=`, `%<`, `%(`, `%)`), the
//! three that overload the width field with an argument (`%N*`, `%NT`/`%NX`,
//! `%@Func@`), and `%{}`, which evaluates.
//!
//! What every arm produces is a [`Value`] -- a number, or text in the
//! caller's scratch buffer -- and [`emit`] is the one place that turns that
//! into output, applying the item's width, alignment and fill.
//!
//! Original: `src/nvim/statusline.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use super::value::{Value, value_of};
use super::{
    Env, Fill, Kind, MAX_STL_EVAL_DEPTH, StlItem, StlScratch, as_number, cells_at, char_len_at,
    dup_cstring, group, parse, put_number, strsize_at, syntax_id, with_scratch,
};
use crate::cstr;
use crate::statusline::defs::StlOpt;

/// What carries across items while the format is walked.
#[derive(Debug)]
struct State {
    /// How many `%(` are open.
    groupdepth: c_int,
    /// How many `%{%...%}` blocks the format has been rewritten by.
    evaldepth: c_int,
    /// Whether the last thing written was a flag item, which is what lets
    /// the next flag drop its leading blank.
    prevchar_isflag: bool,
    /// Whether the last thing written was an item at all, which is what lets
    /// a flag drop its leading comma.
    prevchar_isitem: bool,
    /// The last `%#name#` or `%N*` item of this expansion, which a highlight
    /// scope opened now puts back when it closes.
    curr_hl_pos: Option<usize>,
}

/// What a `%{}` item did.
#[derive(Debug)]
enum Expr {
    /// It produced a value; the text, if any, is in the scratch buffer.
    Value { num: c_int, itemisflag: bool },
    /// `%{%...%}` whose result has items of its own: splice it into the
    /// format at `block_start` and read the format again.
    Reparse { block_start: usize, result: Vec<u8> },
}

/// Whether the walk goes on to the next item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    Next,
    Stop,
}

// The item letters a `match` reads, as patterns.
const SEPARATE: u8 = StlOpt::Separate.letter();
const TRUNC_MARK: u8 = StlOpt::TruncMark.letter();
const USER_HL: u8 = StlOpt::UserHl.letter();
const TAB_PAGE_NR: u8 = StlOpt::TabPageNr.letter();
const TAB_CLOSE_NR: u8 = StlOpt::TabCloseNr.letter();
const CLICK_FUNC: u8 = StlOpt::ClickFunc.letter();

/// One walk over a format: where the reader and the writer are, and what
/// every item reads.
struct Walk<'a> {
    env: &'a Env<'a>,
    out: &'a mut [u8],
    fill: &'a Fill,
    discard_clicks: bool,
    /// The last byte of `out` is reserved for the NUL, so every visible
    /// character must land before this.
    end: usize,
    /// The format, which a `%{%...%}` block can rewrite.
    fmt: Vec<u8>,
    /// Where the format is read.
    p: usize,
    /// Where `out` is written.
    pos: usize,
    /// An item's text, reused from item to item.
    text: Vec<u8>,
    st: State,
    /// The first item of this expansion: the items below it are an outer
    /// expansion's.
    evalstart: usize,
}

/// Walk `usefmt`, answering where in `out` the text ends.
pub(super) fn run(
    env: &Env,
    out: &mut [u8],
    usefmt: Vec<u8>,
    fill: &Fill,
    discard_clicks: bool,
    evalstart: usize,
) -> usize {
    let end = out.len() - 1;
    let mut walk = Walk {
        env,
        out,
        fill,
        discard_clicks,
        end,
        fmt: usefmt,
        p: 0,
        pos: 0,
        text: Vec::new(),
        st: State {
            groupdepth: 0,
            evaldepth: 0,
            prevchar_isflag: true,
            prevchar_isitem: false,
            curr_hl_pos: None,
        },
        evalstart,
    };
    while walk.p < walk.fmt.len() && walk.step() == Flow::Next {}
    walk.pos
}

impl Walk<'_> {
    /// Copy literal text up to the next `%` and read the item it starts.
    fn step(&mut self) -> Flow {
        if !self.copy_to_item() {
            return Flow::Stop;
        }
        match self.fmt[self.p] {
            // Two `%` in a row print one.
            b'%' => {
                self.out[self.pos] = b'%';
                self.pos += 1;
                self.p += 1;
                self.st.prevchar_isflag = false;
                self.st.prevchar_isitem = false;
            }
            // `%=`: where leftover width is spread -- the innermost group's,
            // or the line's.
            SEPARATE => {
                self.p += 1;
                let pos = self.pos;
                with_scratch(|s| s.push(Kind::Separate, pos));
            }
            // `%<`: where to start cutting when the line is too long.
            TRUNC_MARK => {
                self.p += 1;
                let pos = self.pos;
                with_scratch(|s| s.push(Kind::Trunc, pos));
            }
            // `%)`: the end of a group. Ignored when none is open.
            b')' => {
                self.p += 1;
                if self.st.groupdepth >= 1 {
                    let Walk {
                        out,
                        pos,
                        end,
                        st,
                        fill,
                        ..
                    } = self;
                    *pos = with_scratch(|s| {
                        group::close(s, out, *pos, *end, &mut st.groupdepth, fill)
                    });
                }
            }
            _ => return self.item(),
        }
        Flow::Next
    }

    /// Copy the format verbatim until the next item, the end of the format,
    /// or the end of the output buffer, and step over the `%`. Answers
    /// whether there is an item to read: a `%` at the very end of the format
    /// is ignored. Upstream steps a byte at a time; the run is the same.
    fn copy_to_item(&mut self) -> bool {
        let (fmt, p) = (&self.fmt, self.p);
        if fmt[p] != b'%' {
            self.st.prevchar_isflag = false;
            self.st.prevchar_isitem = false;
        }
        let run = fmt[p..]
            .iter()
            .position(|&byte| byte == b'%')
            .unwrap_or(fmt.len() - p)
            .min(self.end - self.pos);
        self.out[self.pos..self.pos + run].copy_from_slice(&fmt[p..p + run]);
        self.pos += run;
        self.p += run;
        if self.p >= self.fmt.len() || self.pos >= self.end {
            return false;
        }
        self.p += 1;
        self.p < self.fmt.len()
    }

    /// An item with a width field: the three that overload it with an
    /// argument, then the ones that take a maximum width too.
    fn item(&mut self) -> Flow {
        let mut spec = parse::Spec::read(&self.fmt, &mut self.p);
        if self.p >= self.fmt.len() {
            return Flow::Stop;
        }
        match self.fmt[self.p] {
            USER_HL => {
                self.user_highlight(&spec);
                return Flow::Next;
            }
            letter @ (TAB_PAGE_NR | TAB_CLOSE_NR) => {
                self.tab_region(letter == TAB_CLOSE_NR, spec.minwid);
                return Flow::Next;
            }
            CLICK_FUNC => return self.click_region(spec.minwid),
            _ => {}
        }

        spec.finish(&self.fmt, &mut self.p);
        if self.p >= self.fmt.len() {
            return Flow::Stop;
        }
        match self.fmt[self.p] {
            b'(' => self.open_group(&spec),
            // `%}`: the end of a block a `%{%...%}` was expanded into.
            b'}' if self.st.evaldepth > 0 => {
                self.p += 1;
                self.st.evaldepth -= 1;
                if self.st.groupdepth > 0 {
                    self.close_expression();
                }
            }
            // `%#(` and `%#)`: a highlight scope.
            b'#' if matches!(self.fmt.get(self.p + 1), Some(b'(' | b')')) => {
                let opens = self.fmt[self.p + 1] == b'(';
                self.p += 2;
                if opens {
                    self.open_highlight_scope();
                } else if self.st.groupdepth >= 1 {
                    self.close_highlight_scope();
                }
            }
            byte => {
                // Anything the alphabet does not name is skipped.
                self.p += 1;
                match StlOpt::from_byte(byte) {
                    Some(opt @ (StlOpt::Highlight | StlOpt::HighlightComb)) => {
                        self.highlight_name(opt);
                    }
                    Some(opt) => return self.printed(opt, &spec),
                    None => {}
                }
            }
        }
        Flow::Next
    }

    /// `%N*`: a user highlight group, whose number is the width field.
    fn user_highlight(&mut self, spec: &parse::Spec) {
        let minwid = if spec.minwid > 9 { 1 } else { spec.minwid };
        let start = self.pos;
        let hl = &mut self.st.curr_hl_pos;
        with_scratch(|s| {
            *hl = Some(s.curitem);
            s.push_item(StlItem {
                start,
                minwid,
                kind: Kind::Highlight,
                ..StlItem::default()
            });
        });
        self.p += 1;
    }

    /// `%NT` and `%NX`: a region that switches to or closes tab page N.
    /// `tabline=%1Ttab\ one%X` switches to tab 1; `%1X` closes it.
    fn tab_region(&mut self, closes: bool, number: c_int) {
        let mut minwid = number;
        if closes {
            if minwid == 0 {
                // A bare `%X` ends the label, so it takes the number of
                // the last tab label opened -- which, because the items
                // are one shared stack, may be an outer expansion's.
                minwid = with_scratch(|s| {
                    (0..s.curitem)
                        .rev()
                        .find(|&n| s.items[n].kind == Kind::TabPage && s.items[n].minwid >= 0)
                        .map_or(0, |n| s.items[n].minwid)
                });
            } else {
                // Close numbers are stored negative.
                minwid = -minwid;
            }
        }
        let start = self.pos;
        with_scratch(|s| {
            s.push_item(StlItem {
                start,
                minwid,
                kind: Kind::TabPage,
                ..StlItem::default()
            });
        });
        self.p += 1;
    }

    /// `%@Func@`: the region a mouse click runs `Func` for. An unterminated
    /// name ends the walk.
    fn click_region(&mut self, minwid: c_int) -> Flow {
        self.p += 1;
        let from = self.p;
        while self.p < self.fmt.len() && self.fmt[self.p] != CLICK_FUNC {
            self.p += 1;
        }
        if self.p >= self.fmt.len() {
            return Flow::Stop;
        }
        // The name is only copied when the caller asked for the click
        // records; otherwise the region is recorded without one.
        let name = (!self.discard_clicks).then(|| dup_cstring(&self.fmt[from..self.p]));
        let start = self.pos;
        with_scratch(|s| {
            let cmd = name.map_or(0, |name| s.add_cmd(name));
            s.push_item(StlItem {
                start,
                cmd,
                minwid,
                kind: Kind::ClickFunc,
                ..StlItem::default()
            });
        });
        self.p += 1;
        Flow::Next
    }

    /// `%(`: the start of a group.
    fn open_group(&mut self, spec: &parse::Spec) {
        let (start, depth) = (self.pos, self.st.groupdepth);
        with_scratch(|s| {
            // The group stack is as long as the item arena, so the item
            // that grows it must be made room for first.
            s.grow();
            s.groupitems[usize::try_from(depth).unwrap_or(usize::MAX)] = s.curitem;
            s.push_item(StlItem {
                start,
                minwid: spec.minwid,
                maxwid: spec.maxwid,
                kind: Kind::Group,
                ..StlItem::default()
            });
        });
        self.st.groupdepth += 1;
        self.p += 1;
    }

    /// `%#(`: the start of a highlight scope, which remembers the
    /// highlight in force so that `%#)` can put it back.
    fn open_highlight_scope(&mut self) {
        let (start, depth) = (self.pos, self.st.groupdepth);
        let hl_pos = self.st.curr_hl_pos;
        with_scratch(|s| {
            s.grow();
            s.groupitems[usize::try_from(depth).unwrap_or(usize::MAX)] = s.curitem;
            s.push_item(StlItem {
                start,
                minwid: hl_pos.map_or(-1, |at| {
                    c_int::try_from(at).expect("fewer items than an int counts")
                }),
                kind: Kind::HighlightScope,
                ..StlItem::default()
            });
        });
        self.st.groupdepth += 1;
    }

    /// `%#)`: the end of a highlight scope. The highlight in force where it
    /// opened comes back -- the `%#name#` or `%N*` item, or the default
    /// when there was none, then every `%$name$` combined onto it since --
    /// as new items here (14ed853cc4).
    fn close_highlight_scope(&mut self) {
        self.st.groupdepth -= 1;
        let depth = as_depth(self.st.groupdepth);
        let (start, evalstart) = (self.pos, self.evalstart);
        let hl = &mut self.st.curr_hl_pos;
        with_scratch(|s| {
            let scope_start = s.groupitems[depth];
            // A `%{%...%}` result is not checked for balance, so the
            // innermost open scope may be a group; then this closes nothing.
            if s.items[scope_start].kind != Kind::HighlightScope {
                return;
            }
            let hl_pos = usize::try_from(s.items[scope_start].minwid).ok();
            *hl = Some(s.curitem);
            let minwid = hl_pos.map_or(0, |at| s.items[at].minwid);
            s.push_item(StlItem {
                start,
                minwid,
                kind: Kind::Highlight,
                ..StlItem::default()
            });
            let from = hl_pos.map_or(evalstart, |at| at + 1);
            for i in from..scope_start {
                if s.items[i].kind == Kind::HighlightCombining {
                    let minwid = s.items[i].minwid;
                    s.push_item(StlItem {
                        start,
                        minwid,
                        kind: Kind::HighlightCombining,
                        ..StlItem::default()
                    });
                }
            }
        });
    }

    /// The end of a `%{%...%}` block inside a group. When the result wrote
    /// no normal item, empty or not, the whole result counts as one, so
    /// that a result of only highlights does not hide the auto-hiding group
    /// around it (8aa75843da).
    fn close_expression(&mut self) {
        let (start, evalstart) = (self.pos, self.evalstart);
        with_scratch(|s| {
            // A nested block that held no normal items was given one when
            // it closed, so the first `Expression` met is this block's.
            let normal_items = (evalstart..s.curitem)
                .rev()
                .take_while(|&i| s.items[i].kind != Kind::Expression)
                .any(|i| matches!(s.items[i].kind, Kind::Normal | Kind::NormalEmpty));
            if !normal_items {
                s.push(Kind::Normal, start);
            }
        });
    }

    /// `%#name#` and `%$name$` name a highlight group rather than printing
    /// anything, so they record and move on. An unterminated name is
    /// dropped.
    fn highlight_name(&mut self, opt: StlOpt) {
        let from = self.p;
        while self.p < self.fmt.len() && self.fmt[self.p] != opt.letter() {
            self.p += 1;
        }
        if self.p < self.fmt.len() {
            let kind = if opt == StlOpt::HighlightComb {
                Kind::HighlightCombining
            } else {
                Kind::Highlight
            };
            let minwid = -syntax_id(&self.fmt[from..self.p]);
            let start = self.pos;
            let hl = &mut self.st.curr_hl_pos;
            with_scratch(|s| {
                if kind == Kind::Highlight {
                    *hl = Some(s.curitem);
                }
                s.push_item(StlItem {
                    start,
                    minwid,
                    kind,
                    ..StlItem::default()
                });
            });
            self.p += 1;
        }
    }

    /// An item that prints: evaluate it, then lay it out. Stops the walk
    /// when the output is full.
    fn printed(&mut self, opt: StlOpt, spec: &parse::Spec) -> Flow {
        self.text.clear();
        let mut value = Value::default();
        if opt == StlOpt::VimExpr {
            // Evaluating re-enters the editor, so this is the one arm that
            // must not run under a scratch borrow.
            let zeropad = spec.zeropad;
            let Walk {
                env,
                out,
                pos,
                end,
                fmt,
                p,
                text,
                st,
                ..
            } = self;
            match vim_expr(env, out, pos, *end, fmt, p, text, st, zeropad) {
                Expr::Value { num, itemisflag } => {
                    value.num = num;
                    value.itemisflag = itemisflag;
                }
                Expr::Reparse {
                    block_start,
                    result,
                } => {
                    self.splice(block_start, &result);
                    return Flow::Next;
                }
            }
        } else {
            let (env, pos, text) = (self.env, self.pos, &mut self.text);
            value = with_scratch(|s| value_of(env, s, opt, pos, text));
        }
        // The width helpers measure C strings.
        self.text.push(0);

        let Walk {
            out,
            pos,
            end,
            text,
            st,
            fill,
            ..
        } = self;
        let kept = with_scratch(|s| emit(s, out, pos, *end, opt, spec, &value, text, st, fill));
        if kept { Flow::Next } else { Flow::Stop }
    }

    /// Splice a `%{%...%}` block's result in where the block was, close it
    /// with a `%}` so the depth comes back down, and read the format again
    /// from there.
    fn splice(&mut self, block_start: usize, result: &[u8]) {
        let fmt = &self.fmt;
        let mut next = Vec::with_capacity(block_start + result.len() + fmt.len() - self.p + 2);
        next.extend_from_slice(&fmt[..block_start]);
        next.extend_from_slice(result);
        next.extend_from_slice(b"%}");
        next.extend_from_slice(&fmt[self.p..]);
        self.fmt = next;
        self.p = block_start;
        self.st.evaldepth += 1;
        // Where the result starts, which `%}` looks back to.
        let pos = self.pos;
        with_scratch(|s| s.push(Kind::Expression, pos));
    }
}

/// `%{expr}` and `%{%expr%}`: evaluate, and decide whether the result is
/// text, a number, or more format to read. `%0{expr}` (`zeropad`) takes the
/// result verbatim: never a number, never a flag (d214c24129).
#[allow(clippy::too_many_arguments)]
fn vim_expr(
    env: &Env,
    out: &mut [u8],
    pos: &mut usize,
    end: usize,
    fmt: &[u8],
    p: &mut usize,
    text: &mut Vec<u8>,
    st: &State,
    zeropad: bool,
) -> Expr {
    let itemisflag = !zeropad;
    let block_start = *p - 1;
    let reevaluate = *p < fmt.len() && fmt[*p] == b'%';
    if reevaluate {
        *p += 1;
    }

    // Copy the expression into the output buffer, which is where it can be
    // NUL-terminated and handed to the evaluator. The text is rewound
    // afterwards, so nothing of it survives.
    let start = *pos;
    while *p < fmt.len() && !(fmt[*p] == b'}' && (!reevaluate || fmt[*p - 1] == b'%')) && *pos < end
    {
        out[*pos] = fmt[*p];
        *pos += 1;
        *p += 1;
    }
    if *p >= fmt.len() || fmt[*p] != b'}' {
        // Missing `}` or out of space: the item produces nothing.
        return Expr::Value {
            num: -1,
            itemisflag,
        };
    }
    *p += 1;
    if reevaluate && *pos > 0 {
        // Drop the `%` that ends `%{% expr %}`.
        out[*pos - 1] = 0;
    } else {
        out[*pos] = 0;
    }
    *pos = start;

    let Some(result) = env.eval(cstr::in_bytes(&out[start..])) else {
        return Expr::Value {
            num: -1,
            itemisflag,
        };
    };

    // A result made only of digits becomes a number, so that the item's
    // width and zero-padding apply to it.
    if !zeropad && let Some(num) = as_number(&result) {
        return Expr::Value {
            num,
            itemisflag: false,
        };
    }
    // A `%{%...%}` result with items of its own is read as format.
    if reevaluate
        && !result.is_empty()
        && result.contains(&b'%')
        && st.evaldepth < MAX_STL_EVAL_DEPTH
    {
        return Expr::Reparse {
            block_start,
            result,
        };
    }
    text.extend_from_slice(&result);
    Expr::Value {
        num: -1,
        itemisflag,
    }
}

/// A group depth as the index into the group stack it is.
fn as_depth(depth: c_int) -> usize {
    usize::try_from(depth).expect("a closed scope was open")
}

/// Write one item's value into `out`, applying its width, alignment and fill.
///
/// Answers whether the walk can go on: it stops when the item did not fit.
#[allow(clippy::too_many_arguments)]
fn emit(
    s: &mut StlScratch,
    out: &mut [u8],
    pos: &mut usize,
    end: usize,
    opt: StlOpt,
    spec: &parse::Spec,
    v: &Value,
    text: &[u8],
    st: &mut State,
    fill: &Fill,
) -> bool {
    // The item is normal until something below says otherwise, and starts
    // where the write cursor is.
    s.grow();
    let at = s.curitem;
    s.items[at] = StlItem {
        start: *pos,
        kind: Kind::Normal,
        ..StlItem::default()
    };

    let mut minwid = spec.minwid;
    // `text` carries its terminator, so one byte means "nothing".
    let has_text = text.len() > 1;
    if has_text {
        let mut t = 0usize;
        // A flag drops its leading `,` after a non-item, or its leading
        // blank after another flag.
        if v.itemisflag {
            if text[0] != 0
                && text[1] != 0
                && ((!st.prevchar_isitem && text[0] == b',')
                    || (st.prevchar_isflag && text[0] == b' '))
            {
                t = 1;
            }
            st.prevchar_isflag = true;
        }

        let mut l = strsize_at(text, t);
        if l > 0 {
            st.prevchar_isitem = true;
        }
        // Too wide: cut it from the front and mark the cut.
        if l > spec.maxwid {
            while l >= spec.maxwid {
                l -= cells_at(text, t);
                t += char_len_at(text, t);
            }
            if *pos >= end {
                return false;
            }
            out[*pos] = b'<';
            *pos += 1;
        }

        if minwid > 0 {
            // Right-aligned: pad in front.
            while l < minwid && *pos < end {
                // Never put a `-` in front of a digit.
                if l + 1 == minwid && fill.is_dash() && text[t].is_ascii_digit() {
                    out[*pos] = b' ';
                    *pos += 1;
                } else {
                    *pos = fill.put(out, *pos);
                }
                l += 1;
            }
            minwid = 0;
            // The `'statuscolumn'` sign and fold items were recorded before
            // the padding, so move them along with the text.
            if let Some(fs) = v.foldsignitem {
                let (to, from) = (*pos, s.items[fs].start);
                for i in fs..s.curitem {
                    s.items[i].start = s.items[i].start.wrapping_add(to).wrapping_sub(from);
                }
            }
        } else {
            // A negative width says left-aligned; the padding below is what
            // makes it so.
            minwid = -minwid;
        }

        while text[t] != 0 && *pos < end {
            // A blank becomes the fill character, unless the fill is `-` and
            // a digit follows.
            if v.fillable && text[t] == b' ' && (!text[t + 1].is_ascii_digit() || !fill.is_dash()) {
                *pos = fill.put(out, *pos);
            } else {
                out[*pos] = text[t];
                *pos += 1;
            }
            t += 1;
        }

        // A `'statuscolumn'` sign or fold item ends with an item that puts
        // the highlight back.
        if v.foldsignitem.is_some() {
            s.items[at].kind = Kind::Highlight;
            s.items[at].start = *pos;
            s.items[at].minwid = 0;
        }

        // Left-aligned: pad behind.
        while l < minwid && *pos < end {
            *pos = fill.put(out, *pos);
            l += 1;
        }
    } else if v.num >= 0 {
        // A number needs room for its widest form.
        if *pos + 20 > end {
            return false;
        }
        st.prevchar_isitem = true;
        let plan = parse::number_plan(
            opt == StlOpt::VirtColAlt,
            spec.zeropad,
            v.base,
            v.num,
            minwid,
            spec.maxwid,
        );
        *pos = put_number(out, *pos, &plan);
    } else {
        s.items[at].kind = Kind::NormalEmpty;
    }

    if v.num >= 0 || (!v.itemisflag && has_text) {
        st.prevchar_isflag = false;
    }
    s.curitem = at + 1;
    // A left-aligned `'statuscolumn'` number is followed by a separator, so
    // that the slack lands after the number rather than before it.
    if v.left_align_num {
        s.push(Kind::Separate, *pos);
    }
    true
}
