//! `nvim_buf_set_extmark()`: placing a mark and its decoration.
//!
//! The keyset this takes is the whole decoration surface: an id, an end
//! position, a highlight (or a list of them), a sign, virtual text with a
//! position and a highlight mode, virtual lines, conceal, spell, a url, a
//! priority and the gravity of both ends.  Each key is validated and packed
//! into a [`Decoration`], which then either goes to the redraw that asked
//! for it (`ephemeral`) or is stored in the buffer as a mark.

#![forbid(unsafe_code)]

use super::*;
use crate::api::private::validate::{
    Bad, err_bad_number, err_bad_value, err_expected, err_invalid, err_out_of_range,
};
use crate::decoration::{NO_ENTRY, decor_drawing_window};
use crate::narrow::number_as_col;
use crate::narrow::number_as_int;
use crate::narrow::number_as_lnum;
use crate::narrow::number_as_u16;
use crate::narrow::number_as_u32;
use crate::types::ScreenChar;
use crate::winlayer::Buf;

/// The keyset this call was handed.
type Opts = KeyDict_set_extmark;

/// The largest `priority` and `_subpriority` a mark may carry.
const MAX_PRIORITY: Integer = 65535;

/// The decoration one call builds, before anything has taken it over.
///
/// Everything below is this call's until the mark or the redraw's decor
/// state takes it; a refusal on the way drops it.
#[derive(Debug)]
struct Decoration {
    hl: DecorHighlightInline,
    sign: DecorSignHighlight,
    virt_text: DecorVirtText,
    virt_lines: DecorVirtText,
    /// The `url` key's copy.
    url: Option<::std::ffi::CString>,
    /// Whether anything went into `hl`.
    has_hl: bool,
    /// Whether `hl_group` named more than one group, which needs a chain of
    /// its own beside the inline highlight.
    has_hl_multiple: bool,
}

impl Decoration {
    /// Nothing set: what every key below writes into.
    fn new() -> Decoration {
        Decoration {
            hl: DECOR_HIGHLIGHT_INLINE_INIT,
            sign: DECOR_SIGN_HIGHLIGHT_INIT,
            virt_text: blank_virt(false),
            virt_lines: blank_virt(true),
            url: None,
            has_hl: false,
            has_hl_multiple: false,
        }
    }

    /// The `hl_group` key: one group, or a stack of them where only the
    /// first is the inline highlight.
    fn highlight_group(&mut self, opts: &Opts) -> Result<(), Error> {
        let Some(given) = opts.hl_group.as_ref() else {
            return Ok(());
        };
        match given.as_array() {
            None => self.hl.hl_id = object_to_hl_id(given, c"hl_group")?,
            Some(groups) => {
                for (n, group) in groups.iter().enumerate() {
                    let hl_id = object_to_hl_id(group, c"hl_group item")?;
                    if n == 0 {
                        self.hl.hl_id = hl_id;
                    } else if hl_id != 0 {
                        self.has_hl_multiple = true;
                    }
                }
            }
        }
        self.has_hl = self.hl.hl_id > 0;
        Ok(())
    }

    /// The four sign highlight keys, any of which makes this a sign.
    fn sign_highlights(&mut self, opts: &Opts) {
        self.sign.hl_id = number_as_int(opts.sign_hl_group.unwrap_or(0));
        self.sign.cursorline_hl_id = number_as_int(opts.cursorline_hl_group.unwrap_or(0));
        self.sign.number_hl_id = number_as_int(opts.number_hl_group.unwrap_or(0));
        self.sign.line_hl_id = number_as_int(opts.line_hl_group.unwrap_or(0));
        if self.sign.hl_id != 0
            || self.sign.cursorline_hl_id != 0
            || self.sign.number_hl_id != 0
            || self.sign.line_hl_id != 0
        {
            self.sign.flags |= SH_IS_SIGN;
        }
    }

    /// The `conceal` and `conceal_lines` keys.
    fn conceal(&mut self, opts: &Opts) -> Result<(), Error> {
        match opts.conceal.as_ref() {
            None => {}
            Some(Object::Boolean(on)) => {
                self.has_hl = true;
                self.hl.flags |= if *on { SH_CONCEAL } else { SH_CONCEAL_OFF };
            }
            Some(Object::String(conceal)) => {
                self.has_hl = true;
                self.hl.flags |= SH_CONCEAL;
                if !conceal.is_empty() {
                    let bytes = conceal.as_bytes();
                    let cluster = crate::mbyte::c_cluster_cells(bytes);
                    if !(cluster.value >= 0x20 && cluster.cells <= 2) {
                        return Err(Error::validation(c"conceal char must be printable"));
                    }
                    self.hl.conceal_char = c_cluster_schar(bytes).0;
                }
            }
            Some(other) => {
                let got = api_typename(other.kind());
                return Err(err_expected(c"conceal", c"String or Boolean", Some(got)));
            }
        }
        if opts._conceal_continuation.unwrap_or(false) {
            if self.hl.flags & SH_CONCEAL == 0 {
                let why = c"_conceal_continuation requires conceal";
                return Err(Error::validation(why));
            }
            self.hl.flags |= SH_CONCEAL_CONT;
        }
        if let Some(conceal_lines) = opts.conceal_lines.as_ref() {
            self.hl.flags |= SH_CONCEAL_LINES;
            self.has_hl = true;
            if conceal_lines.as_bytes().first().is_some_and(|&b| b != 0) {
                return Err(Error::validation(
                    c"conceal_lines has to be an empty string",
                ));
            }
        }
        Ok(())
    }

    /// The `virt_text` key, where it sits, and how it blends.
    fn virtual_text(&mut self, opts: &Opts) -> Result<(), Error> {
        if let Some(given) = opts.virt_text.as_ref() {
            let mut width = 0;
            let text = parse_virt_text(given, Some(&mut width), false)?;
            self.virt_text.width = width;
            *self.virt_text.data.text_mut() = text;
        }
        if let Some(pos) = opts.virt_text_pos.as_ref() {
            self.virt_text.pos = match pos.as_cstr().to_bytes() {
                b"eol" => V_POS_END_OF_LINE,
                b"overlay" => V_POS_OVERLAY,
                b"right_align" => V_POS_RIGHT_ALIGN,
                b"eol_right_align" => V_POS_END_OF_LINE_RIGHT_ALIGN,
                b"inline" => V_POS_INLINE,
                _ => return Err(err_bad_value(c"virt_text_pos", pos.as_cstr())),
            };
        }
        if let Some(win_col) = opts.virt_text_win_col {
            self.virt_text.col = number_as_int(win_col);
            self.virt_text.pos = V_POS_WIN_COL;
        }
        if opts.hl_eol.unwrap_or(false) {
            self.hl.flags |= SH_HL_EOL;
        }
        if opts.virt_text_hide.unwrap_or(false) {
            self.virt_text.flags |= VT_HIDE as uint8_t;
        }
        if opts.virt_text_repeat_linebreak.unwrap_or(false) {
            self.virt_text.flags |= VT_REPEAT_LINEBREAK as uint8_t;
        }
        if let Some(mode) = opts.hl_mode.as_ref() {
            self.virt_text.hl_mode = match mode.as_cstr().to_bytes() {
                b"replace" => HL_MODE_REPLACE,
                b"combine" => HL_MODE_COMBINE,
                b"blend" => {
                    if self.virt_text.pos == V_POS_INLINE {
                        let why = c"cannot use 'blend' hl_mode with inline virtual text";
                        return Err(Error::validation(why));
                    }
                    HL_MODE_BLEND
                }
                _ => return Err(err_bad_value(c"hl_mode", mode.as_cstr())),
            };
        }
        Ok(())
    }

    /// The `virt_lines` key and the three that shape it.
    fn virtual_lines(&mut self, opts: &Opts) -> Result<(), Error> {
        let flags: ::core::ffi::c_int = if opts.virt_lines_leftcol.unwrap_or(false) {
            VL_LEFTCOL as ::core::ffi::c_int
        } else {
            0
        };
        let mut overflow = VirtLineOverflow::Trunc;
        if let Some(given) = opts.virt_lines_overflow.as_ref() {
            overflow = match given.as_cstr().to_bytes() {
                b"scroll" => VirtLineOverflow::Scroll,
                b"wrap" => VirtLineOverflow::Wrap,
                b"auto" => VirtLineOverflow::Auto,
                b"trunc" => VirtLineOverflow::Trunc,
                _ => return Err(err_bad_value(c"virt_lines_overflow", given.as_cstr())),
            };
        }
        if let Some(given) = opts.virt_lines.as_ref() {
            for item in given.iter() {
                let Object::Array(chunks) = item else {
                    let want = api_typename(OBJECT_TYPE_ARRAY);
                    let got = api_typename(item.kind());
                    return Err(err_expected(c"virt_text_line", want, Some(got)));
                };
                let line = VirtLine {
                    line: parse_virt_text(chunks, None, false)?,
                    flags,
                    overflow,
                };
                self.virt_lines.data.lines_mut().push(line);
            }
        }
        if opts.virt_lines_above.unwrap_or(false) {
            self.virt_lines.flags |= VT_LINES_ABOVE as uint8_t;
        }
        Ok(())
    }

    /// The `priority` key, which every part of the decoration shares.
    fn priority(&mut self, opts: &Opts) -> Result<(), Error> {
        let Some(given) = opts.priority else {
            return Ok(());
        };
        if !(0..=MAX_PRIORITY).contains(&given) {
            return Err(err_out_of_range(c"priority"));
        }
        let priority = number_as_u16(given);
        self.hl.priority = priority;
        self.sign.priority = priority;
        self.virt_text.priority = priority;
        self.virt_lines.priority = priority;
        Ok(())
    }

    /// The `sign_text` key: one or two cells of the sign column.
    fn sign_text(&mut self, opts: &Opts) -> Result<(), Error> {
        let Some(given) = opts.sign_text.as_ref() else {
            return Ok(());
        };
        self.sign.text[0] = ScreenChar::EMPTY;
        // Up to a NUL, as upstream's `strlen` reads it; no unescaping.
        let text = crate::cstr::until_nul(given.as_bytes());
        if init_sign_text(text, &mut self.sign.text).is_err() {
            return Err(err_invalid(c"sign_text", Bad::Unsaid));
        }
        self.sign.flags |= SH_IS_SIGN;
        Ok(())
    }

    /// The `spell`, `url` and `ui_watched` keys, each of which is a
    /// highlight even when no group was named.
    fn highlight_extras(&mut self, opts: &Opts) {
        if let Some(spell) = opts.spell {
            self.hl.flags |= if spell { SH_SPELL_ON } else { SH_SPELL_OFF };
            self.has_hl = true;
        }
        if let Some(given) = opts.url.as_ref() {
            // Up to a NUL, as the C string upstream copies reads it.
            let url = crate::cstr::until_nul(given.as_bytes());
            self.url = Some(::std::ffi::CString::new(url).expect("cut at the first NUL"));
            self.has_hl = true;
        }
        if opts.ui_watched.unwrap_or(false) {
            self.hl.flags |= SHUI_WATCHED;
            if self.virt_text.pos == V_POS_OVERLAY {
                self.hl.flags |= SHUI_WATCHED_OVERLAY;
            }
            self.has_hl = true;
        }
    }

    /// Hand the decoration to the redraw that asked for it, rather than
    /// storing a mark: what `ephemeral` means.
    fn add_to_redraw(
        &mut self,
        at: Range,
        opts: &Opts,
        ns_id: Integer,
        id: uint32_t,
    ) -> Result<(), Error> {
        // An ephemeral mark with no end covers the one position it names.
        let (row, col) = (number_as_int(at.line), number_as_col(at.col));
        let (end_row, end_col) = if at.line2 == -1 {
            (row, col)
        } else {
            (at.line2, at.col2)
        };
        let mut subpriority: DecorPriority = 0;
        if let Some(given) = opts._subpriority {
            if !(0..=MAX_PRIORITY).contains(&given) {
                return Err(err_out_of_range(c"_subpriority"));
            }
            subpriority = number_as_u16(given);
        }
        // Each part of the decoration is handed over exactly once.
        if !self.virt_text.data.text().is_empty() {
            let vt = decor_put_vt(take_virt(&mut self.virt_text), NO_ENTRY);
            decor_range_add_virt(row, col.get(), end_row, end_col.get(), vt, true);
        }
        if !self.virt_lines.data.lines().is_empty() {
            let vt = decor_put_vt(take_virt(&mut self.virt_lines), NO_ENTRY);
            decor_range_add_virt(row, col.get(), end_row, end_col.get(), vt, true);
        }
        if self.has_hl {
            let mut sh = HlSource::inline(self.hl);
            if let Some(url) = self.url.take() {
                // The range takes the store entry holding the URL over.
                sh.url = decor_put_sh(DecorSignHighlight {
                    url: Some(url),
                    ..DECOR_SIGN_HIGHLIGHT_INIT
                });
            }
            decor_range_add_sh(
                row,
                col.get(),
                end_row,
                end_col.get(),
                sh,
                true,
                number_as_u32(ns_id),
                id,
                subpriority,
            );
        }
        Ok(())
    }

    /// Store the mark, packing the decoration inline where it fits and into
    /// the allocated chains where it does not.
    fn store(
        &mut self,
        buffer: Buf,
        at: Range,
        opts: &Opts,
        ns_id: Integer,
        id: &mut uint32_t,
        right_gravity: bool,
    ) {
        let mut decor_flags = MarkFlags::NONE;
        let mut decor_alloc = NO_ENTRY;
        if !self.virt_text.data.text().is_empty() {
            if self.virt_text.pos == V_POS_INLINE {
                decor_flags |= mark_tag::DECOR_VIRT_TEXT_INLINE;
            }
            decor_alloc = decor_put_vt(take_virt(&mut self.virt_text), decor_alloc);
        }
        if !self.virt_lines.data.lines().is_empty() {
            decor_alloc = decor_put_vt(take_virt(&mut self.virt_lines), decor_alloc);
            decor_flags |= mark_tag::DECOR_VIRT_LINES;
        }
        let mut decor_indexed: uint32_t = NO_ENTRY;
        if self.sign.flags & SH_IS_SIGN != 0 {
            if self.sign.text[0] != ScreenChar::EMPTY {
                decor_flags |= mark_tag::DECOR_SIGNTEXT;
            }
            if self.sign.number_hl_id != 0
                || self.sign.line_hl_id != 0
                || self.sign.cursorline_hl_id != 0
            {
                decor_flags |= mark_tag::DECOR_SIGNHL;
            }
            self.sign.next = decor_indexed;
            decor_indexed = decor_put_sh(self.sign.clone());
        }
        if self.has_hl_multiple {
            let Some(groups) = opts.hl_group.as_ref().and_then(Object::as_array) else {
                unreachable!("`has_hl_multiple` is set only under an Array")
            };
            // Backwards, and without the first: the chain is read from its
            // tail, and group zero is the inline highlight.
            for group in groups.iter().skip(1).rev() {
                // The same objects resolved above, so a refusal here is
                // impossible; zero is the id an unresolvable name would have
                // got.
                let hl_id = object_to_hl_id(group, c"hl_group item");
                let hl_id = hl_id.unwrap_or(0);
                if hl_id > 0 {
                    let mut sh: DecorSignHighlight = DECOR_SIGN_HIGHLIGHT_INIT;
                    sh.hl_id = hl_id;
                    sh.flags = if opts.hl_eol.unwrap_or(false) {
                        SH_HL_EOL
                    } else {
                        0
                    };
                    sh.next = decor_indexed;
                    decor_indexed = decor_put_sh(sh);
                    decor_flags |= mark_tag::DECOR_HL;
                }
            }
        }
        if self.hl.flags & SH_CONCEAL != 0 {
            decor_flags |= mark_tag::DECOR_CONCEAL;
        }
        if self.hl.flags & SH_CONCEAL_LINES != 0 {
            decor_flags |= mark_tag::DECOR_CONCEAL_LINES;
        }
        let decor = if decor_alloc != NO_ENTRY
            || decor_indexed != NO_ENTRY
            || self.url.is_some()
            || self.hl.conceal_char.is_interned()
        {
            if self.has_hl {
                let mut sh: DecorSignHighlight = decor_sh_from_inline(self.hl);
                sh.url = self.url.take();
                sh.next = decor_indexed;
                decor_indexed = decor_put_sh(sh);
            }
            DecorInline::Ext(DecorExt {
                sh_idx: decor_indexed,
                vt_idx: decor_alloc,
            })
        } else {
            DecorInline::Hl(self.hl)
        };
        if self.has_hl {
            decor_flags |= mark_tag::DECOR_HL;
        }
        // The mark takes over the decoration this call owned.
        buffer.set_extmark(
            number_as_u32(ns_id),
            Some(id),
            number_as_int(at.line),
            number_as_col(at.col),
            at.line2,
            at.col2,
            decor,
            decor_flags,
            right_gravity,
            opts.end_right_gravity.unwrap_or(false),
            !opts.undo_restore.unwrap_or(true),
            opts.invalidate.unwrap_or(false),
        );
    }
}

/// An unset virtual text, or block of virtual lines when `lines`.
fn blank_virt(lines: bool) -> DecorVirtText {
    DecorVirtText {
        flags: if lines { VT_IS_LINES as uint8_t } else { 0 },
        hl_mode: HL_MODE_UNKNOWN,
        priority: DECOR_PRIORITY_BASE,
        width: 0,
        col: 0,
        pos: V_POS_END_OF_LINE,
        data: if lines {
            DecorVirtText_data::Lines(Vec::new())
        } else {
            DecorVirtText_data::Text(VirtText::new())
        },
        next: NO_ENTRY,
    }
}

/// The link `vt` holds, leaving an unset one of the same kind: the store
/// takes it over.
fn take_virt(vt: &mut DecorVirtText) -> DecorVirtText {
    let lines = matches!(vt.data, DecorVirtText_data::Lines(_));
    core::mem::replace(vt, blank_virt(lines))
}

/// Where the mark goes, once both ends have been clamped against the buffer.
///
/// `line2`/`col2` are `-1` for a mark with no end.
#[derive(Debug)]
struct Range {
    line: Integer,
    col: Integer,
    line2: ::core::ffi::c_int,
    col2: ColNr,
}

pub fn nvim_buf_set_extmark(
    buf: BufferHandle,
    ns_id: Integer,
    line: Integer,
    col: Integer,
    opts: &mut KeyDict_set_extmark,
) -> Result<Integer, Error> {
    let Some(b) = find_buffer_by_handle(buf)? else {
        return Ok(0);
    };
    if !ns_initialized(number_as_u32(ns_id)) {
        return Err(err_bad_number(c"ns_id", ns_id));
    }
    // A refusal drops the half-built decoration, which nothing took over.
    let mut decor = Decoration::new();
    set_extmark(&mut decor, b, ns_id, line, col, opts)
}

/// Read every key into `decor`, clamp the positions, and place the mark.
///
/// A refusal leaves `decor` for the caller to release: no key that can refuse
/// runs after the first thing the redraw or the mark takes over.
fn set_extmark(
    decor: &mut Decoration,
    b: Buf,
    ns_id: Integer,
    line: Integer,
    col: Integer,
    opts: &mut Opts,
) -> Result<Integer, Error> {
    let mut id: uint32_t = 0;
    if let Some(given) = opts.id {
        if given <= 0 {
            return Err(err_expected(c"id", c"positive Integer", None));
        }
        id = number_as_u32(given);
    }
    let strict = opts.strict.unwrap_or(true);
    let (line2, col2) = end_position(opts, b, strict)?;
    decor.highlight_group(opts)?;
    decor.sign_highlights(opts);
    decor.conceal(opts)?;
    decor.virtual_text(opts)?;
    decor.virtual_lines(opts)?;
    decor.priority(opts)?;
    decor.sign_text(opts)?;
    let right_gravity = opts.right_gravity.unwrap_or(true);
    if line2 == -1 && col2 == ColNr::NONE && opts.end_right_gravity.is_some() {
        let why = c"cannot set end_right_gravity without end_row or end_col";
        return Err(Error::validation(why));
    }
    decor.highlight_extras(opts);

    let ephemeral = opts.ephemeral.unwrap_or(false);
    let at = clamp(b, line, col, line2, col2, strict, ephemeral)?;

    if ephemeral {
        // A provider is running exactly when the redraw has a window, and it
        // has to be drawing this buffer.
        let drawing = decor_drawing_window().is_some_and(|win| win.buffer() == b);
        if !drawing {
            let why = c"cannot set emphemeral mark outside of a decoration provider";
            return Err(Error::exception(why));
        }
        decor.add_to_redraw(at, opts, ns_id, id)?;
    } else {
        decor.store(b, at, opts, ns_id, &mut id, right_gravity);
    }
    Ok(Integer::from(id))
}

/// The `end_row`/`end_line`/`end_col` keys, as the mark's end position.
///
/// `(-1, -1)` is a mark with no end at all.
fn end_position(
    opts: &mut Opts,
    b: Buf,
    strict: bool,
) -> Result<(::core::ffi::c_int, ColNr), Error> {
    if let Some(end_line) = opts.end_line {
        if opts.end_row.is_some() {
            return Err(Error::validation(
                c"cannot use both 'end_row' and 'end_line'",
            ));
        }
        opts.end_row = Some(end_line);
    }
    let mut line2 = -1;
    // `end_line` wrote `end_row` above, so one test covers both.
    if let Some(given) = opts.end_row {
        if given < 0 || (given > i64::from(b.line_count()) && strict) {
            return Err(err_out_of_range(c"end_row"));
        }
        line2 = number_as_int(given);
    }
    let mut col2: ColNr = ColNr::NONE;
    if let Some(given) = opts.end_col {
        if !(-1..=Integer::from(MAXCOL)).contains(&given) {
            return Err(err_out_of_range(c"end_col"));
        }
        // `-1` is "to the end of the line", which is what `MAXCOL` says.
        col2 = if given == -1 {
            ColNr::MAX
        } else {
            number_as_col(given)
        };
    }
    Ok((line2, col2))
}

/// Both ends of the mark against the buffer's lines.
///
/// `strict` refuses a position past the end rather than pulling it back; an
/// `ephemeral` mark measures every line as `MAXCOL`, because the redraw is
/// mid-change and the stored lengths are not what is being drawn.
///
fn clamp(
    b: Buf,
    mut line: Integer,
    mut col: Integer,
    mut line2: ::core::ffi::c_int,
    mut col2: ColNr,
    strict: bool,
    ephemeral: bool,
) -> Result<Range, Error> {
    let line_len = |at: LineNr| -> ColNr {
        if ephemeral {
            ColNr::MAX
        } else {
            b.line_len_raw(at)
        }
    };
    if line < 0 {
        return Err(err_out_of_range(c"line"));
    }
    let mut len: ColNr = ColNr::ZERO;
    if line > i64::from(b.line_count()) {
        if strict {
            return Err(err_out_of_range(c"line"));
        }
        line = i64::from(b.line_count());
    } else if line < i64::from(b.line_count()) {
        len = line_len(number_as_lnum(line) + 1);
    }
    if col == -1 {
        col = Integer::from(len);
    } else if col > Integer::from(len) {
        if strict {
            return Err(err_out_of_range(c"col"));
        }
        col = Integer::from(len);
    } else if col < -1 {
        return Err(err_out_of_range(c"col"));
    }
    if col2 >= ColNr::ZERO {
        if line2 >= 0 && LineNr::new(line2) < b.line_count() {
            len = line_len(LineNr::new(line2) + 1);
        } else if LineNr::new(line2) == b.line_count() {
            len = ColNr::ZERO;
        } else {
            // An end column with no end row is on the mark's own line.
            line2 = number_as_int(line);
        }
        if col2 > len {
            if strict {
                return Err(err_out_of_range(c"end_col"));
            }
            col2 = len;
        }
    } else if line2 >= 0 {
        col2 = ColNr::ZERO;
    }
    Ok(Range {
        line,
        col,
        line2,
        col2,
    })
}
