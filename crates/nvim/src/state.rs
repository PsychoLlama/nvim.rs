#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

//! The editor's mode: the loop every modal state machine runs on, and the
//! `mode()` string that names where it currently is.
//!
//! A [`ModeState`] names which of the four machines is running — normal,
//! insert, terminal or command-line — and [`state_enter`] is the loop that
//! alternates its `check` (before each key) and its `execute` (for the key).
//! The loop is what makes `K_EVENT` (an event-queue wakeup rather than a
//! key) look like input to all of them.

pub(crate) mod mode;
use crate::autocmd::defs::AutoEvent;
use crate::cstr;
use crate::keycodes::{SpecialKey, key_notation};
use crate::memory::XString;
use crate::types::{Key, SaveVEvent};
use crate::winlayer::Buf;
use core::ffi::{CStr, c_int};

use crate::autocmd::{apply_autocmds, has_event};
use crate::debugger::state::DEBUG_MODE;
use crate::drawscreen::state::CMDLINE_ROW;
use crate::drawscreen::state::MUST_REDRAW;
use crate::drawscreen::{setcursor, update_screen};
use crate::eval::gc::MAY_GARBAGE_COLLECT;
use crate::eval::typval::DictTab;
use crate::eval::{get_v_event, restore_v_event};
use crate::ex_docmd::state::{EX_NORMAL_BUSY, GLOBAL_BUSY};
use crate::ex_getln::Cc;
use crate::ex_getln::cmdline_overstrike;
use crate::ex_getln::{CommandLineState, command_line_check, command_line_execute};
use crate::global_cell::GlobalCell;
use crate::guard::Suppress;
use crate::input::state::{GOT_INT, MOD_MASK};
use crate::input::{
    char_avail, check_end_reg_executing, may_sync_undo, safe_vgetc, stuff_empty, typeahead,
    using_script, vpeekc,
};
use crate::insert::{InsertState, insert_check, insert_execute};
use crate::insexpand::{ctrl_x_mode_not_defined_yet, ins_compl_active};
use crate::log::{LOG_DEBUG, LOGLVL_DBG, logmsg};
use crate::message::state::MSG_ROW;
use crate::message::state::NEED_WAIT_RETURN;
use crate::message_fmt::{msg_bytes, msg_cstr};
use crate::normal::VISUAL_RESTART_SELECT;
use crate::normal::{
    NormalState, normal_check, normal_execute, visual_active, visual_mode, visual_select,
};
use crate::option::get_ve_flags;
use crate::options::{OPT_VE_FLAG_ALL, OPT_VE_FLAG_BLOCK, OPT_VE_FLAG_INSERT, OptVeFlags};
use crate::os::input::{
    InputEvents, input_available, input_get, main_loop_has_events, os_char_avail,
};
use crate::state::mode::{
    EXMODE_ACTIVE, FINISH_OP, LAST_MODE, MOTION_FORCE, RESTART_EDIT, STATE, STATE_WAITING,
    VIRTUAL_OP,
};
use crate::terminal::{TerminalState, terminal_check, terminal_execute};
use crate::ui::ui_flush;
use crate::winlayer::Win;
use eventloop::run_next_main_event;

/// The editor-mode bitmask `State` carries, and the masks that read it.
pub type ModeFlags = c_int;
pub const MODE_SHOWMATCH: ModeFlags = 24592;
pub const MODE_EXTERNCMD: ModeFlags = 20480;
pub const MODE_SETWSIZE: ModeFlags = 16384;
pub const MODE_ASKMORE: ModeFlags = 12288;
pub const MODE_HITRETURN: ModeFlags = 8193;
pub const MODE_NORMAL_BUSY: ModeFlags = 4097;
pub const MODE_LREPLACE: ModeFlags = 288;
pub const MODE_VREPLACE: ModeFlags = 784;
pub const VREPLACE_FLAG: ModeFlags = 512;
pub const MODE_REPLACE: ModeFlags = 272;
pub const REPLACE_FLAG: ModeFlags = 256;
pub const MAP_ALL_MODES: ModeFlags = 255;
pub const MODE_TERMINAL: ModeFlags = 128;
pub const MODE_SELECT: ModeFlags = 64;
pub const MODE_LANGMAP: ModeFlags = 32;
pub const MODE_INSERT: ModeFlags = 16;
pub const MODE_CMDLINE: ModeFlags = 8;
pub const MODE_OP_PENDING: ModeFlags = 4;
pub const MODE_VISUAL: ModeFlags = 2;
pub const MODE_NORMAL: ModeFlags = 1;

/// Which modal state machine [`state_enter`] is driving, and where its state
/// is.
///
/// Upstream makes the loop polymorphic by putting a `VimState` — a `check`
/// and an `execute` function pointer — first in every state struct, handing
/// the loop a `*mut VimState` and casting it back to the struct's own type
/// inside each callback. That is what the four `#[repr(C)]` attributes were
/// for, and the one thing that made the cast sound was a field order nothing
/// checked. Naming the machine instead makes the dispatch a `match` and the
/// layout nobody's business.
///
/// Every mode's state is lent for the length of the loop: no global names
/// insert mode's or terminal mode's (a terminal's own state is reached
/// through its handle, which the session holds, not through the session),
/// the one global that reaches into a normal-mode frame (`op_pending`) reads
/// its operator, which the frame table owns, and the command line's
/// completion, which the Vimscript functions read, belongs to the command
/// line rather than to its key loop.
#[derive(Debug)]
pub(crate) struct ModeState<'a>(Machine<'a>);

/// What a mode's `check` or `execute` asks [`state_enter`] to do next --
/// upstream's `0`/`-1`/`1` answers.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) enum Step {
    /// End the state: the mode is left.
    Leave,
    /// Run the same half again: `check` once more (something it did
    /// invalidated what came after), or `execute` with the next key (this
    /// one is ignored).
    Again,
    /// Go on to the other half: read a key after `check`, run `check`
    /// again after `execute`.
    Go,
}

/// [`ModeState`]'s arms. Private, so the only way to make one is through
/// one of its constructors.
#[derive(Debug)]
enum Machine<'a> {
    Normal(&'a mut NormalState),
    Insert(&'a mut InsertState),
    CommandLine(&'a mut CommandLineState),
    Terminal(&'a mut TerminalState),
}

impl<'a> ModeState<'a> {
    /// Normal mode's state, lent for the loop: the global that reaches into
    /// a normal-mode frame (`op_pending`) reads the operator, which lives in
    /// the frame table and not in here.
    pub(crate) const fn normal(s: &'a mut NormalState) -> Self {
        Self(Machine::Normal(s))
    }

    /// Insert mode's state, which nothing else reaches while the loop runs.
    pub(crate) const fn insert(s: &'a mut InsertState) -> Self {
        Self(Machine::Insert(s))
    }

    /// The command line's key-loop state, lent for the loop.
    pub(crate) const fn command_line(s: &'a mut CommandLineState) -> Self {
        Self(Machine::CommandLine(s))
    }

    /// Terminal mode's session, a handle the terminal took the liveness
    /// promise for when it made it.
    pub(crate) const fn terminal(s: &'a mut TerminalState) -> Self {
        Self(Machine::Terminal(s))
    }

    /// Before each key.
    fn check(&mut self) -> Step {
        match &mut self.0 {
            Machine::Normal(s) => normal_check(s),
            Machine::Insert(s) => insert_check(s),
            Machine::CommandLine(s) => command_line_check(s),
            Machine::Terminal(s) => terminal_check(s),
        }
    }

    /// Whether the state prompts for a caller (`input()`, a number prompt):
    /// CTRL-C there interrupts the caller rather than being a key.
    fn prompt(&self) -> bool {
        match &self.0 {
            Machine::CommandLine(s) => s.prompt,
            Machine::Normal(_) | Machine::Insert(_) | Machine::Terminal(_) => false,
        }
    }

    /// The key, answered the same three ways as [`Self::check`].
    fn execute(&mut self, key: Key) -> Step {
        match &mut self.0 {
            Machine::Normal(s) => normal_execute(s, key),
            Machine::Insert(s) => insert_execute(s, key),
            Machine::CommandLine(s) => command_line_execute(s, key),
            Machine::Terminal(s) => terminal_execute(s, key),
        }
    }
}

/// Run `s` until its `execute` says to stop.
pub(crate) fn state_enter(mut s: ModeState<'_>) {
    'state: loop {
        // `check` counts as waiting: it may peek for typed keys, e.g.
        // `ins_redraw`.
        let waiting = !s.prompt() && is_safe_now();
        let saved = STATE_WAITING.replace(waiting);
        let checked = s.check();
        STATE_WAITING.set(saved);
        match checked {
            Step::Leave => break,
            Step::Again => continue,
            Step::Go => {}
        }
        loop {
            let saved = STATE_WAITING.replace(waiting);
            let key = next_key();
            STATE_WAITING.set(saved);
            if waiting {
                // Absorb the interrupt: a state waiting for input reads it as
                // the CTRL-C key.
                GOT_INT.set(false);
            }
            if key == SpecialKey::Event {
                // The queue is about to run arbitrary code, so anything the
                // key-reading side was in the middle of has to be settled.
                check_end_reg_executing(true);
                may_sync_undo();
            }
            // Upstream's `#ifdef NVIM_LOG_DEBUG`: the key's name is rendered
            // only for a build that logs it.
            if LOG_DEBUG {
                let keyname_buf;
                let keyname: &[u8] = if key == SpecialKey::Event {
                    b"K_EVENT"
                } else {
                    keyname_buf = key_notation(key, MOD_MASK.get());
                    keyname_buf.as_bytes()
                };
                let keyname = msg_bytes(keyname);
                logmsg!(LOGLVL_DBG, c"state_enter", 97, "input: {keyname}");
            }
            match s.execute(key) {
                Step::Leave => break 'state,
                Step::Again => {}
                Step::Go => break,
            }
        }
    }
}

/// The next key for [`state_enter`], which may be the pseudo-key `K_EVENT`:
/// either the queue already has work, or waiting for input woke us with
/// work and no key.
fn next_key() -> Key {
    loop {
        if !vpeekc().is_nul() || !typeahead().is_empty() {
            return safe_vgetc();
        }
        if main_loop_has_events() {
            ui_flush();
            return Key::from(SpecialKey::Event);
        }
        // Nothing to do but wait, so show what has been decided first.
        if MUST_REDRAW.get() != 0 && !NEED_WAIT_RETURN.get() && STATE.get() & MODE_CMDLINE == 0 {
            let _ = update_screen();
            setcursor();
        }
        if wait_key_or_event() {
            continue;
        }
        return Key::from(SpecialKey::Event);
    }
}

/// Block until a key is typed or an event (`vim.schedule()`, a timer, an RPC
/// request) is queued. Answers whether a key is there (a wakeup with neither
/// counts as one: the caller looks again), false when only an event is.
fn wait_key_or_event() -> bool {
    ui_flush(); // show what has been drawn before blocking
    // Straight to `input_get`: wait for input or events without consuming
    // any input or running the mapping engine.
    input_get(&mut [], -1, typeahead().change_cnt(), InputEvents::MainLoop);
    input_available() != 0 || !main_loop_has_events()
}

/// Wait for a key, running events (`vim.schedule()`, timers, RPC requests)
/// meanwhile, for a prompt that reads keys outside [`state_enter`] (which
/// hands events to its state as `K_EVENT`).
///
/// Legacy UI (no `ext_messages`): a message from an event overwrites the
/// prompt's line and does not prompt again.
///
/// Answers true when a key is there; false when events ran instead, and the
/// caller restores its prompt and calls again.
pub(crate) fn state_wait_key() -> bool {
    if char_avail() || wait_key_or_event() {
        return true;
    }
    CMDLINE_ROW.set(MSG_ROW.get());
    MAY_GARBAGE_COLLECT.set(false); // see nv_event()
    let no_wait_return = Suppress::wait_return();
    state_handle_k_event(true);
    drop(no_wait_return);
    false
}

/// Run everything the event queue is holding, unless input or an interrupt
/// arrives first. What [`state_enter`]'s `K_EVENT` dispatches to; `prompt`
/// says the caller prompts for another (`ModeState::prompt`), so a CTRL-C
/// typed meanwhile interrupts rather than being a key.
pub fn state_handle_k_event(prompt: bool) {
    loop {
        // Don't check for input before returning: the caller goes back to
        // its loop, which handles input already.
        if run_next_main_event() || GOT_INT.get() {
            return;
        }
        // Still waiting for user input.
        let saved = STATE_WAITING.replace(!prompt && is_safe_now());
        os_char_avail();
        STATE_WAITING.set(saved);
        if input_available() != 0 {
            return;
        }
    }
}

/// Whether the cursor may sit where there is no character, in `window`.
pub(crate) fn virtual_active(window: Win) -> bool {
    if STATE.get() & MODE_TERMINAL != 0 {
        return true;
    }
    let flags = get_ve_flags(window);
    // `ve=all`, and `ve=insert` in Insert mode, hold even inside an
    // operator: a change operator's Insert mode needs them (vim 9.2.0515).
    if ve_flags_allow(flags, STATE.get(), false, 0) {
        return true;
    }
    // Inside an operator, the operator's own answer stands: Visual mode
    // has already ended, so "block" cannot be checked.
    if let Some(active) = VIRTUAL_OP.get() {
        return active;
    }
    ve_flags_allow(flags, STATE.get(), visual_active(), visual_mode().raw())
}

/// The `'virtualedit'` half of [`virtual_active`], as a function of the
/// window's flags alone.
///
/// `ve=all` is the *whole* value, not one bit of it, exactly as the C spells
/// it -- which matters because upstream's `Block` (5) and `Insert` (6) both
/// *contain* `All` (4), so a masked test would answer differently for
/// `ve=all,onemore`.
fn ve_flags_allow(
    flags: OptVeFlags,
    state: ModeFlags,
    visual_active: bool,
    visual_mode: c_int,
) -> bool {
    let has = |flag: OptVeFlags| flags & flag != 0;
    flags == OPT_VE_FLAG_ALL
        || has(OPT_VE_FLAG_BLOCK) && visual_active && visual_mode == Key::CTRL_V.raw()
        || has(OPT_VE_FLAG_INSERT) && state & MODE_INSERT != 0
}

/// `State`, with the visual and operator-pending distinctions `State` alone
/// does not carry.
pub(crate) fn get_real_state() -> c_int {
    real_state(
        STATE.get(),
        visual_active(),
        visual_select(),
        FINISH_OP.get(),
    )
}

/// [`get_real_state`] over a snapshot. Only normal mode is refined: the
/// distinctions live in globals `State` has no bit for.
fn real_state(
    state: ModeFlags,
    visual_active: bool,
    visual_select: bool,
    op_pending: bool,
) -> c_int {
    if state & MODE_NORMAL != 0 {
        if visual_active {
            if visual_select {
                return MODE_SELECT;
            }
            return MODE_VISUAL;
        } else if op_pending {
            return MODE_OP_PENDING;
        }
    }
    state
}

/// One to three mode letters, NUL-padded — upstream's `char[MODE_MAX_LENGTH]`.
type ModeName = [u8; 4];

/// The letters of a mode name, without the NUL padding.
fn letters(mode: &ModeName) -> &[u8] {
    let len = mode.iter().position(|&c| c == 0).unwrap_or(mode.len());
    &mode[..len]
}

/// Appends to a [`ModeName`] as upstream's `buf[i++] = ...` did.
#[derive(Debug)]
struct ModeWriter {
    name: ModeName,
    len: usize,
}

impl ModeWriter {
    fn push(&mut self, letter: u8) {
        self.name[self.len] = letter;
        self.len += 1;
    }

    /// A letter upstream computes rather than spells: the visual mode's own
    /// key, or `MOTION_FORCE`. Both are single bytes by construction.
    fn push_key(&mut self, key: c_int) {
        let [byte, ..] = key.to_le_bytes();
        self.push(byte);
    }
}

/// The `RESTART_EDIT` values that report as insert mode: the three
/// `:startinsert`-family letters.
fn is_restart_key(key: Key) -> bool {
    key.is('I') || key.is('R') || key.is('V')
}

/// Everything [`mode_name`]'s decision tree reads, snapshotted from the
/// editor's globals in one place so the tree itself touches none of them.
#[derive(Debug)]
struct ModeInputs {
    /// The `State` bitmask.
    state: ModeFlags,
    /// The command line is prompting for a single keypress.
    cmdline_one_key: bool,
    /// The command line is overstriking rather than inserting.
    cmdline_overstrike: bool,
    /// Non-interactive Ex mode (`-es`).
    exmode_active: bool,
    /// A completion menu is up.
    ins_compl_active: bool,
    /// `CTRL-X` was typed and the sub-mode key has not been.
    ctrl_x_pending: bool,
    visual_active: bool,
    visual_select: bool,
    /// `v`, `V` or `CTRL-V`.
    visual_mode: c_int,
    /// Select mode resumes once the current operator finishes.
    restart_visual_select: bool,
    /// The current buffer is a terminal buffer.
    terminal_buffer: bool,
    /// An operator is waiting for its motion.
    finish_op: bool,
    /// The `v`/`V`/`CTRL-V` that forced the pending operator's motion kind.
    motion_force: Key,
    /// The `:startinsert`-family letter insert mode will resume with, or NUL.
    restart_edit: Key,
}

/// How far a visual mode's key is above the select mode's: `v` - `s`, which
/// takes `v`/`V`/CTRL-V to `s`/`S`/CTRL-S.
const VISUAL_TO_SELECT: c_int = Key::ascii(b'v').raw() - Key::ascii(b's').raw();

/// The mode `m` describes, as `mode(1)` spells it.
///
/// Upstream fills a caller-provided `char[MODE_MAX_LENGTH]`; answering the
/// array is the same thing without the raw pointer, and the NUL padding it
/// carries makes it a C string wherever one is still wanted.
fn mode_name(m: &ModeInputs) -> ModeName {
    let state = m.state;
    let mut out = ModeWriter {
        name: [0; 4],
        len: 0,
    };

    if state == MODE_HITRETURN
        || state == MODE_ASKMORE
        || state == MODE_SETWSIZE
        || m.cmdline_one_key
    {
        out.push(b'r');
        if state == MODE_ASKMORE {
            out.push(b'm');
        } else if state & MODE_CMDLINE != 0 {
            out.push(b'?');
        }
    } else if state == MODE_EXTERNCMD {
        out.push(b'!');
    } else if state & MODE_INSERT != 0 {
        if state & VREPLACE_FLAG != 0 {
            out.push(b'R');
            out.push(b'v');
        } else if state & REPLACE_FLAG != 0 {
            out.push(b'R');
        } else {
            out.push(b'i');
        }
        if m.ins_compl_active {
            out.push(b'c');
        } else if m.ctrl_x_pending {
            out.push(b'x');
        }
    } else if state & MODE_CMDLINE != 0 || m.exmode_active {
        out.push(b'c');
        if m.exmode_active {
            out.push(b'v');
        }
        if state & MODE_CMDLINE != 0 && m.cmdline_overstrike {
            out.push(b'r');
        }
    } else if state & MODE_TERMINAL != 0 {
        out.push(b't');
    } else if m.visual_active {
        if m.visual_select {
            // `v`/`V`/`CTRL-V` shifted into the select-mode letters.
            out.push_key(m.visual_mode - VISUAL_TO_SELECT);
        } else {
            out.push_key(m.visual_mode);
            if m.restart_visual_select {
                out.push(b's');
            }
        }
    } else {
        out.push(b'n');
        if m.finish_op {
            out.push(b'o');
            // `v`, `V`, CTRL-V or NUL: a byte each.
            out.push(m.motion_force.as_byte().unwrap_or(0));
        } else if m.terminal_buffer {
            out.push(b't');
            if m.restart_edit.is('I') {
                out.push(b'T');
            }
        } else if is_restart_key(m.restart_edit) {
            out.push(b'i');
            out.push_key(m.restart_edit.raw());
        }
    }
    out.name
}

/// The current mode as `mode(1)` spells it.
pub fn get_mode() -> ModeName {
    let state = STATE.get();
    let in_cmdline = state & MODE_CMDLINE != 0;
    mode_name(&ModeInputs {
        state,
        cmdline_one_key: in_cmdline && Cc::current().one_key(),
        cmdline_overstrike: in_cmdline && cmdline_overstrike(),
        exmode_active: EXMODE_ACTIVE.get(),
        ins_compl_active: ins_compl_active(),
        ctrl_x_pending: ctrl_x_mode_not_defined_yet(),
        visual_active: visual_active(),
        visual_select: visual_select(),
        visual_mode: visual_mode().raw(),
        restart_visual_select: VISUAL_RESTART_SELECT.get() != 0,
        terminal_buffer: Buf::current().terminal().is_some(),
        finish_op: FINISH_OP.get(),
        motion_force: MOTION_FORCE.get(),
        restart_edit: RESTART_EDIT.get(),
    })
}

/// The `ModeChanged` autocommand pattern: `old:new`, NUL-padded.
///
/// Both halves are at most three letters, so the eight bytes upstream sizes
/// this at are exactly enough and it never truncates.
fn modechanged_pattern(old: &ModeName, new: &ModeName) -> [u8; 2 * size_of::<ModeName>()] {
    let mut pattern = [0u8; 2 * size_of::<ModeName>()];
    let colon = *b":";
    let joined = letters(old).iter().chain(&colon).chain(letters(new));
    for (slot, &letter) in pattern.iter_mut().zip(joined) {
        *slot = letter;
    }
    pattern
}

/// Fire `ModeChanged` if the mode string has changed since the last time
/// this ran. Called from wherever a mode transition finishes.
pub fn may_trigger_modechanged() {
    if !has_event(AutoEvent::ModeChanged) || GOT_INT.get() {
        return;
    }
    let old_mode = LAST_MODE.get();
    let curr_mode = get_mode();
    if letters(&old_mode) == letters(&curr_mode) {
        return;
    }

    let pattern = modechanged_pattern(&old_mode, &curr_mode);

    let mut save_v_event = SaveVEvent {
        sve_did_save: false,
        sve_hashtab: DictTab::new(),
    };
    let v_event = get_v_event(&mut save_v_event);
    let new_mode = letters(&curr_mode);
    let _ = v_event.edit().add_str_len(b"new_mode", Some(new_mode));
    let old_mode = letters(&old_mode);
    let _ = v_event.edit().add_str_len(b"old_mode", Some(old_mode));
    v_event.edit().set_keys_readonly();
    let buf = Buf::current_or_none();
    apply_autocmds(
        AutoEvent::ModeChanged,
        Some(XString::from_cstr(cstr::in_bytes(&pattern))),
        None,
        false,
        buf,
    );
    LAST_MODE.set(curr_mode);
    restore_v_event(v_event, &mut save_v_event);
}

/// Whether `SafeState` has been announced and not yet withdrawn.
static WAS_SAFE: GlobalCell<bool> = GlobalCell::new(false);

/// Nothing is pending (typeahead, `:normal`, `:global`, ...) before waiting
/// for user input: `SafeState`'s condition, the mode-specific half being
/// [`may_trigger_safestate`]'s `safe`.
fn is_safe_now() -> bool {
    stuff_empty()
        && typeahead().is_empty()
        && using_script() == 0
        && GLOBAL_BUSY.get() == 0
        && EX_NORMAL_BUSY.get() == 0
        && !DEBUG_MODE.get()
}

/// Fire `SafeState` when the editor has come to rest. `safe` is the caller's
/// half of the answer: it knows whether *it* is in the middle of something.
pub fn may_trigger_safestate(safe: bool) {
    let is_safe = safe && is_safe_now();
    if WAS_SAFE.get() != is_safe {
        let what = if is_safe {
            c"SafeState: Start triggering"
        } else {
            c"SafeState: Stop triggering"
        };
        let what = msg_cstr(what);
        logmsg!(LOGLVL_DBG, c"may_trigger_safestate", 305, "{what}");
    }
    if is_safe {
        // SAFETY: the editor is initialized, so `CURBUF` is live.
        let buf = Buf::current_or_none();
        apply_autocmds(AutoEvent::SafeState, None, None, false, buf);
    }
    WAS_SAFE.set(is_safe);
}

/// Withdraw `SafeState`: something is pending again. `reason` is logged.
pub(crate) fn state_no_longer_safe(reason: Option<&CStr>) {
    if WAS_SAFE.get()
        && let Some(reason) = reason
    {
        logmsg!(
            LOGLVL_DBG,
            c"state_no_longer_safe",
            319,
            "SafeState reset: {}",
            reason.to_string_lossy()
        );
    }
    WAS_SAFE.set(false);
}

/// Whether `SafeState` currently stands. Read by `state()`.
pub fn get_was_safe_state() -> bool {
    WAS_SAFE.get()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::OPT_VE_FLAG_ONEMORE;

    /// A [`ModeName`] from its letters, NUL-padded as the writer leaves it.
    fn name(letters: &str) -> ModeName {
        let mut out = [0u8; 4];
        for (slot, byte) in out.iter_mut().zip(letters.bytes()) {
            *slot = byte;
        }
        out
    }

    /// The letters of a mode name, as text.
    fn text(mode: &ModeName) -> String {
        letters(mode).iter().map(|&c| char::from(c)).collect()
    }

    /// A quiescent editor in `state`: nothing pending anywhere.
    fn quiet(state: ModeFlags) -> ModeInputs {
        ModeInputs {
            state,
            cmdline_one_key: false,
            cmdline_overstrike: false,
            exmode_active: false,
            ins_compl_active: false,
            ctrl_x_pending: false,
            visual_active: false,
            visual_select: false,
            visual_mode: 0,
            restart_visual_select: false,
            terminal_buffer: false,
            finish_op: false,
            motion_force: Key::NUL,
            restart_edit: Key::NUL,
        }
    }

    /// The name stops at the first NUL, and a name that fills the array has
    /// no NUL to stop at.
    #[test]
    fn letters_stop_at_the_padding() {
        assert_eq!(letters(&name("")), &[] as &[u8]);
        assert_eq!(text(&name("no")), "no");
        assert_eq!(text(&[b'n'; 4]), "nnnn");
    }

    /// `push_key` takes the low byte of a key, which is all a mode letter
    /// ever is.
    #[test]
    fn a_pushed_key_is_its_low_byte() {
        let mut out = ModeWriter {
            name: [0; 4],
            len: 0,
        };
        out.push(b'n');
        out.push_key(Key::ascii(b'o').raw());
        // `CTRL-V` is 22, and `MOTION_FORCE` may hold it.
        out.push_key(Key::CTRL_V.raw());
        assert_eq!(out.name, [110, 111, 22, 0]);
    }

    /// Only the three `:startinsert`-family letters resume insert mode; the
    /// idle value 0 must not.
    #[test]
    fn only_irv_restart_insert_mode() {
        for key in *b"IRV" {
            assert!(is_restart_key(Key::byte(key)));
        }
        for key in [
            Key::NUL,
            Key::ascii(b'i'),
            Key::ascii(b'n'),
            Key::ascii(b'T'),
        ] {
            assert!(!is_restart_key(key));
        }
    }

    /// Normal mode is the only one the visual/operator distinctions refine;
    /// every other `State` is answered unchanged.
    #[test]
    fn real_state_refines_normal_mode_only() {
        assert_eq!(real_state(MODE_NORMAL, false, false, false), MODE_NORMAL);
        assert_eq!(real_state(MODE_NORMAL, true, false, false), MODE_VISUAL);
        assert_eq!(real_state(MODE_NORMAL, true, true, false), MODE_SELECT);
        assert_eq!(real_state(MODE_NORMAL, false, false, true), MODE_OP_PENDING);
        // Visual wins over a pending operator, as the nesting says.
        assert_eq!(real_state(MODE_NORMAL, true, false, true), MODE_VISUAL);
        for state in [MODE_INSERT, MODE_CMDLINE, MODE_TERMINAL, MODE_REPLACE] {
            assert_eq!(real_state(state, true, true, true), state);
        }
        // `MODE_NORMAL_BUSY` carries `MODE_NORMAL`'s bit, so it refines too.
        assert_eq!(
            real_state(MODE_NORMAL_BUSY, true, false, false),
            MODE_VISUAL
        );
    }

    /// The first arm is `==`, not a mask test, because upstream's flag
    /// values are not disjoint bits: `Block` (5) and `Insert` (6) both
    /// *contain* `All` (4). `ve=all,onemore` is the value that tells the two
    /// spellings apart -- it is not `All`, so nothing but block-visual or
    /// insert mode may make it true.
    #[test]
    fn ve_all_is_the_whole_value() {
        let all_onemore = OPT_VE_FLAG_ALL | OPT_VE_FLAG_ONEMORE;
        assert!(ve_flags_allow(OPT_VE_FLAG_ALL, MODE_NORMAL, false, 0));
        assert!(!ve_flags_allow(all_onemore, MODE_NORMAL, false, 0));
        assert!(!ve_flags_allow(
            all_onemore,
            MODE_NORMAL,
            true,
            Key::CTRL_V.raw() - 1
        ));
        assert!(ve_flags_allow(
            all_onemore,
            MODE_NORMAL,
            true,
            Key::CTRL_V.raw()
        ));
        assert!(ve_flags_allow(all_onemore, MODE_INSERT, false, 0));
        // `onemore` alone shares no bit with any of the three.
        assert!(!ve_flags_allow(
            OPT_VE_FLAG_ONEMORE,
            MODE_INSERT,
            true,
            Key::CTRL_V.raw()
        ));
    }

    /// `ve=block` only counts in block-visual, `ve=insert` only in insert.
    #[test]
    fn ve_block_and_insert_need_their_mode() {
        assert!(!ve_flags_allow(OPT_VE_FLAG_BLOCK, MODE_NORMAL, false, 0));
        assert!(!ve_flags_allow(OPT_VE_FLAG_BLOCK, MODE_NORMAL, true, 0));
        assert!(ve_flags_allow(
            OPT_VE_FLAG_BLOCK,
            MODE_NORMAL,
            true,
            Key::CTRL_V.raw()
        ));
        assert!(!ve_flags_allow(OPT_VE_FLAG_INSERT, MODE_NORMAL, false, 0));
        assert!(ve_flags_allow(OPT_VE_FLAG_INSERT, MODE_INSERT, false, 0));
    }

    /// The prompting modes, which are whole `State` values rather than
    /// bits -- and `r?` is the command line asking for one key.
    #[test]
    fn the_prompt_modes_answer_r() {
        assert_eq!(text(&mode_name(&quiet(MODE_HITRETURN))), "r");
        assert_eq!(text(&mode_name(&quiet(MODE_ASKMORE))), "rm");
        assert_eq!(text(&mode_name(&quiet(MODE_SETWSIZE))), "r");
        assert_eq!(text(&mode_name(&quiet(MODE_EXTERNCMD))), "!");
        let one_key = ModeInputs {
            cmdline_one_key: true,
            ..quiet(MODE_CMDLINE)
        };
        assert_eq!(text(&mode_name(&one_key)), "r?");
    }

    /// Insert, replace and virtual replace, each with the completion
    /// suffixes that can follow.
    #[test]
    fn the_insert_family_and_its_suffixes() {
        assert_eq!(text(&mode_name(&quiet(MODE_INSERT))), "i");
        assert_eq!(text(&mode_name(&quiet(MODE_REPLACE))), "R");
        assert_eq!(text(&mode_name(&quiet(MODE_VREPLACE))), "Rv");
        for (state, expected) in [
            (MODE_INSERT, ("ic", "ix")),
            (MODE_REPLACE, ("Rc", "Rx")),
            (MODE_VREPLACE, ("Rvc", "Rvx")),
        ] {
            let completing = ModeInputs {
                ins_compl_active: true,
                ctrl_x_pending: true,
                ..quiet(state)
            };
            assert_eq!(text(&mode_name(&completing)), expected.0);
            let ctrl_x = ModeInputs {
                ctrl_x_pending: true,
                ..quiet(state)
            };
            assert_eq!(text(&mode_name(&ctrl_x)), expected.1);
        }
    }

    /// The command line, Ex mode, and the two together.
    #[test]
    fn the_cmdline_family() {
        assert_eq!(text(&mode_name(&quiet(MODE_CMDLINE))), "c");
        let overstrike = ModeInputs {
            cmdline_overstrike: true,
            ..quiet(MODE_CMDLINE)
        };
        assert_eq!(text(&mode_name(&overstrike)), "cr");
        let ex = ModeInputs {
            exmode_active: true,
            ..quiet(MODE_NORMAL)
        };
        assert_eq!(text(&mode_name(&ex)), "cv");
        // Overstrike is a command-line property: Ex mode alone cannot show
        // it, because there is no command line to overstrike.
        let ex_overstrike = ModeInputs {
            exmode_active: true,
            cmdline_overstrike: true,
            ..quiet(MODE_NORMAL)
        };
        assert_eq!(text(&mode_name(&ex_overstrike)), "cv");
        let both = ModeInputs {
            exmode_active: true,
            cmdline_overstrike: true,
            ..quiet(MODE_CMDLINE)
        };
        assert_eq!(text(&mode_name(&both)), "cvr");
    }

    /// Visual mode is named by its own key; select mode shifts that key by
    /// `s - v`, which is what turns `v`/`V`/`CTRL-V` into `s`/`S`/`CTRL-S`.
    #[test]
    fn visual_and_select_are_named_by_their_key() {
        for key in *b"vV" {
            let visual = ModeInputs {
                visual_active: true,
                visual_mode: c_int::from(key),
                ..quiet(MODE_NORMAL)
            };
            assert_eq!(mode_name(&visual), name(&String::from(char::from(key))));
            let select = ModeInputs {
                visual_select: true,
                ..visual
            };
            let shifted = c_int::from(key) - VISUAL_TO_SELECT;
            assert_eq!(c_int::from(select_letter(&select)), shifted);
        }
        // `CTRL-V` (22) becomes `CTRL-S` (19), neither of them printable.
        let blockwise = ModeInputs {
            visual_active: true,
            visual_select: true,
            visual_mode: Key::CTRL_V.raw(),
            ..quiet(MODE_NORMAL)
        };
        assert_eq!(mode_name(&blockwise), [19, 0, 0, 0]);
    }

    /// The single letter a select-mode name is.
    fn select_letter(inputs: &ModeInputs) -> u8 {
        let mode = mode_name(inputs);
        assert_eq!(letters(&mode).len(), 1);
        mode[0]
    }

    /// A visual mode the operator will return to appends `s`; select mode
    /// never does, because it is already there.
    #[test]
    fn a_resuming_select_mode_appends_s() {
        let resuming = ModeInputs {
            visual_active: true,
            visual_mode: Key::ascii(b'V').raw(),
            restart_visual_select: true,
            ..quiet(MODE_NORMAL)
        };
        assert_eq!(text(&mode_name(&resuming)), "Vs");
        let already = ModeInputs {
            visual_select: true,
            ..resuming
        };
        assert_eq!(text(&mode_name(&already)), "S");
    }

    /// Normal mode's four shapes: plain, operator-pending with its forced
    /// motion, a terminal buffer, and insert resuming after a `CTRL-O`.
    #[test]
    fn normal_mode_and_what_hangs_off_it() {
        assert_eq!(text(&mode_name(&quiet(MODE_NORMAL))), "n");
        let pending = ModeInputs {
            finish_op: true,
            motion_force: Key::ascii(b'v'),
            ..quiet(MODE_NORMAL)
        };
        assert_eq!(text(&mode_name(&pending)), "nov");
        // An unforced motion pads with the NUL `MOTION_FORCE` holds, so the
        // name is the two letters `no`.
        let unforced = ModeInputs {
            motion_force: Key::NUL,
            ..pending
        };
        assert_eq!(text(&mode_name(&unforced)), "no");
        assert_eq!(mode_name(&unforced), name("no"));

        let terminal = ModeInputs {
            terminal_buffer: true,
            ..quiet(MODE_NORMAL)
        };
        assert_eq!(text(&mode_name(&terminal)), "nt");
        let terminal_insert = ModeInputs {
            restart_edit: Key::ascii(b'I'),
            ..terminal
        };
        assert_eq!(text(&mode_name(&terminal_insert)), "ntT");

        for key in *b"IRV" {
            let restarting = ModeInputs {
                restart_edit: Key::byte(key),
                ..quiet(MODE_NORMAL)
            };
            // `CTRL-O`'s mode: normal mode, inside the insert it resumes.
            let expected = format!("ni{}", char::from(key));
            assert_eq!(text(&mode_name(&restarting)), expected);
        }
        // Anything else in `RESTART_EDIT` is not a restart at all.
        let idle = ModeInputs {
            restart_edit: Key::ascii(b'i'),
            ..quiet(MODE_NORMAL)
        };
        assert_eq!(text(&mode_name(&idle)), "n");
    }

    /// A terminal buffer in normal mode is `nt`; `MODE_TERMINAL` -- the
    /// terminal's *own* mode -- is `t`, and it is checked first.
    #[test]
    fn terminal_mode_outranks_a_terminal_buffer() {
        let inputs = ModeInputs {
            terminal_buffer: true,
            visual_active: true,
            ..quiet(MODE_TERMINAL)
        };
        assert_eq!(text(&mode_name(&inputs)), "t");
    }

    /// No mode name is longer than three letters, so none of them overruns
    /// the array `get_mode` answers -- upstream's `MODE_MAX_LENGTH`.
    #[test]
    fn no_name_fills_the_array() {
        let states = [
            MODE_NORMAL,
            MODE_VISUAL,
            MODE_INSERT,
            MODE_REPLACE,
            MODE_VREPLACE,
            MODE_CMDLINE,
            MODE_TERMINAL,
            MODE_HITRETURN,
            MODE_ASKMORE,
            MODE_SETWSIZE,
            MODE_EXTERNCMD,
            MODE_NORMAL_BUSY,
            MODE_SHOWMATCH,
            MODE_OP_PENDING,
            MODE_SELECT,
            MODE_LREPLACE,
        ];
        let flags = [false, true];
        let mut longest = 0;
        for state in states {
            for one_key in flags {
                for compl in flags {
                    for visual in flags {
                        for finish in flags {
                            let inputs = ModeInputs {
                                cmdline_one_key: one_key,
                                cmdline_overstrike: true,
                                exmode_active: one_key,
                                ins_compl_active: compl,
                                ctrl_x_pending: true,
                                visual_active: visual,
                                visual_select: compl,
                                visual_mode: Key::ascii(b'V').raw(),
                                restart_visual_select: true,
                                terminal_buffer: finish,
                                finish_op: finish,
                                motion_force: Key::ascii(b'V'),
                                restart_edit: Key::ascii(b'I'),
                                ..quiet(state)
                            };
                            let mode = mode_name(&inputs);
                            longest = longest.max(letters(&mode).len());
                            assert_eq!(mode[3], 0, "{mode:?} left no room for the NUL");
                        }
                    }
                }
            }
        }
        assert_eq!(longest, 3);
    }

    /// `old:new`, and the longest pair still fits the eight bytes upstream
    /// sizes the pattern at.
    #[test]
    fn the_modechanged_pattern_joins_with_a_colon() {
        assert_eq!(modechanged_pattern(&name("n"), &name("i")), name2("n:i"));
        assert_eq!(
            modechanged_pattern(&name("no"), &name("Rvc")),
            name2("no:Rvc")
        );
        // Three letters each side is 3 + 1 + 3 = 7 of the 8 bytes.
        let full = modechanged_pattern(&name("Rvc"), &name("ntT"));
        assert_eq!(full, name2("Rvc:ntT"));
        assert_eq!(full[7], 0);
        // An empty old mode is what the very first `ModeChanged` sees.
        assert_eq!(modechanged_pattern(&name(""), &name("n")), name2(":n"));
    }

    /// A pattern from its letters, NUL-padded.
    fn name2(letters: &str) -> [u8; 2 * size_of::<ModeName>()] {
        let mut out = [0u8; 2 * size_of::<ModeName>()];
        for (slot, byte) in out.iter_mut().zip(letters.bytes()) {
            *slot = byte;
        }
        out
    }
}
