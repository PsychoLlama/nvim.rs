//! The editor as the engines' [`Host`]: a buffer's lines and 'iskeyword', a
//! window's cursor, the global character options, CTRL-C and the messages.

#![forbid(unsafe_code)]

use ::regexp::{CursorAt, Env, Host, Problem};

use super::{E_PATTERN_USES_MORE_MEMORY_THAN_MAXMEMPATTERN, REG_PREV_SUB};
use crate::arabic::arabic_combine;
use crate::charset::{vim_is_ident_char, vim_isfilec, vim_isprintc};
use crate::input::state::GOT_INT;
use crate::mark::{MARK_BUF_LOCAL, mark_get};
use crate::mbyte::{CaseMap, Codepoint};
use crate::memline::HeldLines;
use crate::message::{E_NULL, E_RE_CORR, emsg, iemsg, internal_error};
use crate::normal::{VisualMode, visual_ever_started, visual_selection};
use crate::option::cpo_has;
use crate::option::defs::CpoFlag;
use crate::option::vars::{P_SEL, p_mmp};
use crate::os::input::fast_breakcheck;
use crate::plines::win_linetabsize;
use crate::pos::lt;
use crate::profile::profile_passed_limit;
use crate::siemsg;
use crate::types::{ColNr, LPos, LineNr, ProfTime};
use crate::winlayer::{Buf, Win};
use i18n::gettext;
use unicode::WordSet;

/// The character policy of `buf`: its 'iskeyword', and the global options.
/// What a compile reads.
#[derive(Clone, Copy, Debug)]
pub(crate) struct EditorEnv(pub(crate) Buf);

/// The global half of the policy, which both hosts answer alike.
macro_rules! editor_policy {
    () => {
        #[inline(always)]
        fn is_ident(&self, c: Codepoint) -> bool {
            vim_is_ident_char(c)
        }
        #[inline(always)]
        fn is_fname(&self, c: Codepoint) -> bool {
            vim_isfilec(c)
        }
        #[inline(always)]
        fn is_print(&self, c: Codepoint) -> bool {
            vim_isprintc(c)
        }
        #[inline(always)]
        fn to_upper(&self, c: Codepoint) -> Codepoint {
            CaseMap::to_upper(c)
        }
        #[inline(always)]
        fn to_lower(&self, c: Codepoint) -> Codepoint {
            CaseMap::to_lower(c)
        }
        #[inline(always)]
        fn is_upper(&self, c: Codepoint) -> bool {
            CaseMap::is_upper(c)
        }
        #[inline(always)]
        fn is_lower(&self, c: Codepoint) -> bool {
            CaseMap::is_lower(c)
        }
        #[inline(always)]
        fn joins(&self, c1: Codepoint, c2: Codepoint) -> bool {
            arabic_combine(c1, c2)
        }
        fn collection_backslash_literal(&self) -> bool {
            cpo_has(CpoFlag::LITERAL)
        }
        fn previous_substitute(&self) -> Option<Vec<u8>> {
            REG_PREV_SUB.with(|sub| sub.as_ref().map(|sub| sub.to_vec()))
        }
        fn cursor_at(&self) -> CursorAt {
            let win = Win::current();
            CursorAt {
                lnum: win.cursor().lnum(),
                col: win.cursor().col(),
                vcol: win.virtual_vcol_span_at(win.w_cursor()).1,
            }
        }
    };
}

impl Env for EditorEnv {
    #[inline(always)]
    fn words(&self) -> WordSet {
        WordSet(self.0.b_chartab())
    }
    editor_policy!();
}

/// One match against the editor: the buffer whose lines a buffer match
/// reads (and whose 'iskeyword' either kind reads), the window it runs in
/// if it has one, and the caller's deadline.
#[derive(Debug)]
pub(crate) struct EditorHost {
    buf: Buf,
    win: Option<Win>,
    /// The buffer's lines, held for as long as the host: a line the match
    /// was handed stays where it is until the match is over.
    lines: HeldLines,
    deadline: Option<ProfTime>,
    /// The keyword characters, when they are not the buffer's own:
    /// `:syntax iskeyword` while a syntax pattern matches.
    words: Option<WordSet>,
}

impl EditorHost {
    #[inline(always)]
    pub(crate) fn new(buffer: Buf, win: Option<Win>, deadline: Option<ProfTime>) -> EditorHost {
        EditorHost {
            buf: buffer,
            win,
            lines: HeldLines::new(buffer),
            deadline,
            words: None,
        }
    }

    /// The host matching with `words` for its keyword characters.
    #[inline(always)]
    pub(crate) fn with_words(self, words: Option<WordSet>) -> EditorHost {
        EditorHost { words, ..self }
    }

    /// The window the match runs in, or the current one for a match that
    /// has none.
    fn window(&self) -> Win {
        self.win.unwrap_or_else(Win::current)
    }
}

impl Env for EditorHost {
    #[inline(always)]
    fn words(&self) -> WordSet {
        self.words.unwrap_or_else(|| WordSet(self.buf.b_chartab()))
    }
    editor_policy!();
}

impl Host for EditorHost {
    #[inline(always)]
    fn line(&self, lnum: LineNr) -> &[u8] {
        self.lines.line(lnum)
    }

    #[inline(always)]
    fn line_count(&self) -> LineNr {
        self.buf.line_count()
    }

    fn cursor(&self) -> Option<LPos> {
        self.win.map(|win| {
            let cursor = win.w_cursor();
            LPos {
                lnum: cursor.lnum,
                col: cursor.col,
            }
        })
    }

    fn virtual_col(&self, lnum: Option<LineNr>, line: &[u8], col: ColNr) -> ColNr {
        let wp = self.window();
        // A string match has no line numbers, and a buffer match may be
        // running over a line that has since been deleted.
        let lnum = lnum
            .filter(|&lnum| lnum > LineNr::ZERO && lnum <= wp.buffer().line_count())
            .unwrap_or(LineNr::ONE);
        ColNr::new(win_linetabsize(wp, lnum, line, col))
    }

    fn tabstop(&self) -> i64 {
        self.window().buffer().b_p_ts()
    }

    fn mark(&self, name: u8) -> Option<LPos> {
        // `mark_get` computes a motion mark (`'{`, `'(`) on the spot.
        mark_get(self.buf, Win::current(), MARK_BUF_LOCAL, name).map(|fm| LPos {
            lnum: fm.mark.lnum,
            col: fm.mark.col,
        })
    }

    fn in_visual(&self, lnum: LineNr, col: ColNr, line: &[u8]) -> bool {
        let wp = self.window();
        // `\%V` only applies to a match in the current buffer.
        if Some(self.buf) != Buf::current_or_none() || !visual_ever_started() {
            return false;
        }

        let (top, bot, mode, curswant) = if let Some(sel) = visual_selection() {
            let (top, bot) = if lt(sel.anchor, wp.w_cursor()) {
                (sel.anchor, wp.w_cursor())
            } else {
                (wp.w_cursor(), sel.anchor)
            };
            (top, bot, sel.mode, wp.w_curswant())
        } else {
            let buf = Buf::current();
            let (start, end) = (buf.b_visual().vi_start, buf.b_visual().vi_end);
            let (top, mut bot) = if lt(start, end) {
                (start, end)
            } else {
                (end, start)
            };
            bot.lnum = bot.lnum.min(buf.line_count());
            (
                top,
                bot,
                VisualMode::from_raw(buf.b_visual().vi_mode),
                buf.b_visual().vi_curswant,
            )
        };

        if lnum < top.lnum || lnum > bot.lnum {
            return false;
        }
        if mode.is_char() {
            // 'selection' decides whether the last character is included.
            let inclusive = i32::from(P_SEL.first_byte() != b'e');
            !((lnum == top.lnum && col < top.col)
                || (lnum == bot.lnum && col >= bot.col + inclusive))
        } else if mode.is_block() {
            let (start, end) = wp.virtual_vcol_span_at(top);
            let (start2, end2) = wp.virtual_vcol_span_at(bot);
            let start = start.min(start2);
            let mut end = end.max(end2);
            // `$` in blockwise Visual stretches the block to end of line.
            if top.col == ColNr::MAX || bot.col == ColNr::MAX || curswant == ColNr::MAX {
                end = ColNr::MAX;
            }
            let cols = win_linetabsize(wp, lnum, line, col);
            cols >= start.get() && cols <= (end - i32::from(P_SEL.first_byte() == b'e')).get()
        } else {
            true
        }
    }

    // Not `#[inline]`: an inline method of a trait impl is shippable to
    // other crates, and a shipped body exports the cell it names
    // (docs/exported-cells.md). It is one load; LLVM inlines it here anyway.
    fn interrupted(&self) -> bool {
        GOT_INT.get()
    }

    #[inline(always)]
    fn breakcheck(&self) {
        fast_breakcheck();
    }

    #[inline(always)]
    fn has_deadline(&self) -> bool {
        self.deadline.is_some()
    }

    fn deadline_passed(&self) -> bool {
        self.deadline.is_some_and(profile_passed_limit)
    }

    fn max_pattern_kb(&self) -> i64 {
        p_mmp()
    }

    #[cold]
    fn report(&self, problem: Problem) {
        match problem {
            Problem::OutOfMemory => {
                emsg(gettext(E_PATTERN_USES_MORE_MEMORY_THAN_MAXMEMPATTERN));
            }
            Problem::Corrupt => {
                emsg(gettext(E_RE_CORR));
            }
            Problem::CorruptInternal => iemsg(gettext(E_RE_CORR)),
            Problem::Null => iemsg(gettext(E_NULL)),
            Problem::BraceLimits => internal_error(c"BRACE_LIMITS"),
            Problem::InvalidClass(class) => {
                siemsg!("E877: (NFA regexp) Invalid character class: {}", class);
            }
        }
    }
}
