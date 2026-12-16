//! The command frame: one per `normal_execute`, sampling the editor before
//! the command so its end can tell what the command did. Also the typed-key
//! stream and the per-frame payload slice.

#![forbid(unsafe_code)]

use super::capture::atom_capture_cmd;
use super::composite::{atom_composite_end, atom_composite_start, atom_is_user_cmd};
use super::keyclass::{KeyClass, atom_key_class};
use super::visual::atom_visual_span;
use super::{ATOMS, AtomState, CmdAtom, CmdOrigin};
use crate::buffer::{BufRef, buf_get_changedtick};
use crate::context::ctxwin::is_ctx_win;
use crate::ex_docmd::state::EX_NORMAL_BUSY;
use crate::ex_getln::state::CMDLINE_STAR;
use crate::input::state::{EXPR_MAP_LOCK, KEY_TYPED, MAPTICK};
use crate::input::{stuff_empty, typeahead};
use crate::keycodes::{K_SPECIAL, SpecialKey};
use crate::mcursor::{
    mc_buf_has_cursors, mc_clock_edge, mc_following, mc_mark_at, mc_replaying, mc_vsel_refresh,
};
use crate::normal::defs::CmdArg;
use crate::normal::{NvFlags, VisualMode, nv_is, visual_active, visual_anchor, visual_mode};
use crate::ops::OpType;
use crate::register::reg_max_ts;
use crate::state::mode::RESTART_EDIT;
use crate::types::Integer;
use crate::types::time::Timestamp;
use crate::types::{Key, Pos};
use crate::ui::state::DID_BEEP;
use crate::window::win_valid;
use crate::winlayer::{Buf, Win};
use core::ffi::c_int;
use core::ops::Range;

/// The selection as a frame samples it.
#[derive(Clone, Debug)]
pub(super) struct VisualSnap {
    pub(super) active: bool,
    pub(super) start: Pos,
    pub(super) mode: VisualMode,
}

impl VisualSnap {
    pub(super) fn now() -> Self {
        VisualSnap {
            active: visual_active(),
            start: visual_anchor(),
            mode: visual_mode(),
        }
    }
}

/// One executing Normal-mode command: the state before it, diffed at its
/// end.
#[derive(Debug)]
pub(super) struct CmdFrame {
    pub(super) origin: CmdOrigin,
    /// An atom built before the command executed (a prep-exempt operator, a
    /// Visual operator), pushed at the frame's end once `changed` is known.
    pub(super) staged: Option<Box<CmdAtom>>,
    pub(super) visual: VisualSnap,
    pub(super) keytyped: bool,
    /// The class of the command's first key.
    pub(super) keyclass: KeyClass,
    /// `EX_NORMAL_BUSY` at the start.
    pub(super) ex_normal: c_int,
    /// The capture clock at the start.
    pub(super) captures: u64,
    /// The global-operation clock at the start.
    pub(super) global_ops: u64,
    /// The beep count at the start.
    pub(super) beeps: u64,
    pub(super) id: u64,
    /// Follow mode, sampled: a later `q=` applies only to later moves.
    pub(super) follow: bool,
    /// Anything consumed atoms from the buffer at the start.
    pub(super) consumers: bool,
    /// The newest register write at the start, to tell a yank.
    pub(super) reg_ts: Timestamp,
    /// The payload slice of the typed stream, while it is open.
    pub(super) payload: Option<Range<usize>>,
    /// Root frame only: the id of the frame that prepped the redo; 0 for
    /// none.
    pub(super) redo_frame: u64,
    /// Root frame only: the accepted `:` or `<Cmd>` line.
    pub(super) cmdline: Option<Vec<u8>>,
}

/// The frame [`atom_cmd_start`] pushed, to hand to [`atom_cmd_end`].
#[must_use = "a frame must be ended with atom_cmd_end"]
#[derive(Debug)]
pub(crate) struct CmdFrameToken(usize);

impl AtomState {
    /// The executing command's frame.
    pub(super) fn cur(&self) -> Option<&CmdFrame> {
        self.frames.last()
    }

    pub(super) fn cur_mut(&mut self) -> Option<&mut CmdFrame> {
        self.frames.last_mut()
    }

    /// The toplevel frame.
    pub(super) fn root(&self) -> &CmdFrame {
        self.frames
            .first()
            .expect("a root frame while a command executes")
    }

    pub(super) fn root_mut(&mut self) -> &mut CmdFrame {
        self.frames
            .first_mut()
            .expect("a root frame while a command executes")
    }

    /// While a command's `:normal` or `feedkeys("x")` child executes: its
    /// subatoms are not captured, the command is captured as itself.
    pub(super) fn is_child_frame(&self) -> bool {
        let (Some(cur), true) = (self.cur(), self.frames.len() > 1) else {
            return false;
        };
        let root = self.root();
        // Not stuffed keys (the `.` payload, `x` => `dl`): they are already
        // resolved.
        let fed = cur.ex_normal > root.ex_normal;
        // Not keys fed from an event (RPC, a timer): no enclosing command.
        fed && !root.keyclass.has(KeyClass::SYNTHETIC)
    }

    /// While typed keys are collected: during a composite (for its label),
    /// or a frame's payload slice.
    fn typed_collecting(&self) -> bool {
        self.composite.active || self.cur().is_some_and(|f| f.payload.is_some())
    }
}

/// The current buffer, window and cursor.
pub(crate) fn atom_origin() -> CmdOrigin {
    let win = Win::current();
    let buf = win.buffer();
    let pos = win.w_cursor();
    CmdOrigin {
        buf: BufRef::of(buf),
        win: Some(win.id()),
        pos,
        mcursor: mc_mark_at(buf, pos, 0),
        tick: buf_get_changedtick(buf),
        maptick: MAPTICK.get(),
    }
}

/// Whether the buffer was edited; false when it is gone.
pub(crate) fn atom_origin_changed(origin: &CmdOrigin) -> bool {
    origin
        .buf
        .get()
        .is_some_and(|buf| buf_get_changedtick(buf) != origin.tick)
}

/// Whether the cursor moved in the buffer it started in; false when the
/// window or the buffer is gone.
pub(super) fn atom_origin_moved(origin: &CmdOrigin) -> bool {
    let (Some(buf), Some(id)) = (origin.buf.get(), origin.win) else {
        return false;
    };
    // The cheap tests first: a window that is gone, shows another buffer or
    // kept its cursor did not move, whichever tab page it is on. Only a
    // move is checked against the current tab page's list (the current
    // window can be off it: a cross-tab 'statusline' evaluation).
    let Some(win) = id.get() else {
        return false;
    };
    win.buffer() == buf && origin.pos != win.w_cursor() && win_valid(id)
}

/// The buffer's undo state now (`undoseq` as the event reports it), 0 when
/// it is gone.
pub(super) fn atom_origin_undoseq(origin: &CmdOrigin) -> Integer {
    origin
        .buf
        .get()
        .map_or(0, |buf| Integer::from(buf.undo().number()))
}

/// The cursor where the pending atom started, else the cursor when `buffer`
/// is the current buffer, else no position. Undo restores it.
pub(crate) fn atom_origin_pos(buffer: Buf) -> Pos {
    let pending = ATOMS.with(|s| {
        let origin = &s.composite.origin;
        (s.composite.open
            && origin.buf.is(Some(buffer))
            && origin.buf.valid()
            && buf_get_changedtick(buffer) == origin.tick)
            .then_some(origin.pos)
    });
    if let Some(pos) = pending {
        return pos;
    }
    let win = Win::current();
    if win.buffer() != buffer || is_ctx_win(win) {
        return Pos::NOWHERE; // No meaningful cursor.
    }
    win.w_cursor()
}

/// Capture an accepted `:` or `<Cmd>` line as the command's payload.
pub(crate) fn atom_cmdline_set(firstc: Key, line: &[u8]) {
    // Not for nested command lines (`:normal`, macros), nor a prompt from a
    // timer or RPC callback (no command executing).
    if !(firstc.is(':') || firstc == SpecialKey::Command) || !atom_is_user_cmd() {
        return;
    }
    ATOMS.with_mut(|s| {
        if s.frames.is_empty() {
            return;
        }
        // The first accept is the payload, not a second one (the `:put .`
        // => `:put _` translation).
        let root = s.root_mut();
        if root.cmdline.is_none() {
            root.cmdline = Some(line.to_vec());
        }
    });
}

/// Open the frame's payload slice: keys read by `getchar()`, `input()`,
/// ... append to the atom's keys.
pub(crate) fn atom_payload_start() {
    // Not input read while an `<expr>` mapping is evaluated.
    if EXPR_MAP_LOCK.get() != 0 || mc_replaying() {
        return;
    }
    ATOMS.with_mut(|s| {
        let at = s.typed.keys.len();
        if let Some(frame) = s.cur_mut()
            && frame.payload.is_none()
        {
            frame.payload = Some(at..at);
        }
    });
}

/// Close (or extend) the payload slice.
pub(crate) fn atom_payload_end() {
    if EXPR_MAP_LOCK.get() != 0 || mc_replaying() {
        return;
    }
    ATOMS.with_mut(|s| {
        let at = s.typed.keys.len();
        if let Some(payload) = s.cur_mut().and_then(|f| f.payload.as_mut()) {
            payload.end = at;
        }
    });
}

/// Drain frame `idx`'s payload slice into `atom`'s keys.
pub(super) fn atom_payload_append(atom: &mut CmdAtom, idx: usize) {
    let Some(keys) = atom.keys.as_mut() else {
        return;
    };
    ATOMS.with_mut(|s| {
        let AtomState { frames, typed, .. } = s;
        let frame = &mut frames[idx];
        let Some(payload) = frame.payload.clone() else {
            return;
        };
        if payload.is_empty() {
            return;
        }
        // A key given back after the slice was closed can leave it past the
        // stream's end (upstream copies stale bytes from there); take what
        // is still collected.
        let len = typed.keys.len();
        keys.extend_from_slice(&typed.keys[payload.start.min(len)..payload.end.min(len)]);
        frame.payload = None;
    });
}

/// Collect typed keys (from `gotchars`) into the stream.
pub(crate) fn atom_typed_add(chars: &[u8]) {
    // Not `inputsecret()`: a plugin logging the atom's keys must not leak a
    // password.
    if mc_replaying() || CMDLINE_STAR.get() > 0 {
        return;
    }
    if let [K_SPECIAL, second, third] = *chars
        && atom_key_class(Key::from_termcap([second, third]), Key::NUL, Key::NUL)
            .has(KeyClass::SYNTHETIC)
    {
        // Not user input: an <Ignore> from a mapping resolved during a peek,
        // an event, ...
        return;
    }
    ATOMS.with_mut(|s| {
        if s.typed_collecting() {
            s.typed.keys.extend_from_slice(chars);
        }
    });
}

/// Give back the last `len` collected bytes: a key that was read is being
/// put back into the typeahead and will be collected again.
pub(crate) fn atom_typed_del(len: usize) {
    if mc_replaying() {
        return;
    }
    ATOMS.with_mut(|s| {
        if s.typed_collecting() {
            let keep = s.typed.keys.len().saturating_sub(len);
            s.typed.keys.truncate(keep);
        }
    });
}

/// The running command already applied at every cursor: undo, `g CTRL-A`,
/// `Q` itself.
pub(crate) fn atom_did_global_op() {
    if !mc_replaying() {
        ATOMS.with_mut(|s| {
            s.global_ops += 1;
            // Already applied at every cursor: no replay of the label.
            s.composite.queued = true;
        });
    }
}

/// Apply a `q=` change to the current command, and to later moves.
pub(crate) fn atom_follow_changed() {
    if mc_replaying() {
        return;
    }
    let following = mc_following();
    let origins: Vec<CmdOrigin> =
        ATOMS.with(|s| s.frames.iter().map(|f| f.origin.clone()).collect());
    let moved: Vec<bool> = origins.iter().map(atom_origin_moved).collect();
    ATOMS.with_mut(|s| {
        // Innermost first, as upstream walks the parent chain.
        for (frame, moved) in s.frames.iter_mut().zip(moved).rev() {
            if !moved {
                frame.follow = following;
            } else if s.composite.follow.is_none() {
                s.composite.follow = Some(frame.follow);
            }
        }
    });
}

/// The current frame prepped the redo. Not for nested frames (`:normal`).
pub(crate) fn atom_redo_prepped() {
    if atom_is_user_cmd() {
        ATOMS.with_mut(|s| {
            if let Some(id) = s.cur().map(|f| f.id) {
                s.root_mut().redo_frame = id;
            }
        });
    }
}

/// The redo prep was cancelled (an aborted operator).
pub(crate) fn atom_redo_cancel() {
    ATOMS.with_mut(|s| {
        if !s.frames.is_empty() {
            s.root_mut().redo_frame = 0;
        }
    });
}

/// Whether anything consumes atoms from the current buffer. Without a
/// consumer the capture is skipped.
pub(super) fn atom_buf_has_consumers() -> bool {
    mc_buf_has_cursors(Win::current().buffer())
        || crate::autocmd::has_event(crate::autocmd::defs::AutoEvent::CmdAtom)
}

/// Start a command: sample the state before it and push its frame.
pub(crate) fn atom_cmd_start(cmdchar: Key) -> CmdFrameToken {
    let consumers = atom_buf_has_consumers();
    let frame = CmdFrame {
        origin: atom_origin(),
        staged: None,
        visual: VisualSnap::now(),
        keytyped: KEY_TYPED.get(),
        keyclass: atom_key_class(cmdchar, Key::NUL, Key::NUL),
        ex_normal: EX_NORMAL_BUSY.get(),
        captures: 0,
        global_ops: 0,
        beeps: DID_BEEP.get(),
        id: 0,
        follow: mc_following(),
        consumers,
        // Diffed at the end, to tell a register write (a yank).
        reg_ts: if consumers { reg_max_ts(true) } else { 0 },
        payload: None,
        redo_frame: 0,
        cmdline: None,
    };
    let replaying = mc_replaying();
    let user = atom_is_user_cmd();
    let key_typed = KEY_TYPED.get();
    ATOMS.with_mut(|s| {
        s.frame_id += 1;
        let toplevel = s.frames.is_empty();
        s.frames.push(CmdFrame {
            captures: s.captures,
            global_ops: s.global_ops,
            id: s.frame_id,
            ..frame
        });
        if !toplevel {
            return;
        }
        if !s.composite.open {
            s.composite.open = true;
            s.composite.origin = s.frames[0].origin.clone();
            s.composite.follow = None;
        }
        // A deferred composite: start collecting now.
        if !replaying && !s.composite.active && !s.composite.lhs.is_empty() {
            if !key_typed && consumers {
                atom_composite_start(&mut s.composite, None);
                s.typed.map_start = s.typed.keys.len();
                s.composite.follow = None; // Sampled again later.
            } else {
                // Not from the mapping (typed), or no consumers.
                s.composite.lhs.clear();
            }
        }
        // A toplevel user command starts a new typed stream, unless a
        // mapping's slice is still open (its composite spans commands).
        if user && !s.composite.active {
            s.typed.keys.clear();
            s.typed.map_start = 0;
        }
    });
    CmdFrameToken(ATOMS.with(|s| s.frames.len() - 1))
}

/// Complete a command: capture its atom, push its staged one, end the
/// composite at the clock edge. Pops the frame.
pub(crate) fn atom_cmd_end(cmd_arg: &CmdArg, token: CmdFrameToken) {
    let idx = token.0;
    let (origin, follow, toplevel) = ATOMS.with(|s| {
        assert_eq!(
            s.frames.len(),
            idx + 1,
            "command frames end in the order they started"
        );
        let frame = &s.frames[idx];
        (frame.origin.clone(), frame.follow, idx == 0)
    });
    let replaying = mc_replaying();
    if !replaying
        && ATOMS.with(|s| s.composite.follow.is_none())
        && (atom_origin_moved(&origin) || nv_is(cmd_arg.cmdchar, NvFlags::MOTION))
    {
        // The atom's first motion (or cursor move, by the API); the
        // innermost frame wins.
        ATOMS.with_mut(|s| s.composite.follow = Some(follow));
    }
    let refresh_visual = atom_capture_cmd(cmd_arg, idx);
    super::capture::atom_stage_flush(idx);
    ATOMS.with_mut(|s| {
        let read_payload = s.frames[idx]
            .payload
            .as_ref()
            .is_some_and(|p| !p.is_empty());
        if s.composite.active && read_payload {
            // A payload read by eval with no atom to capture it (a Lua
            // mapping's getchar()).
            s.composite.lossy = true;
        }
    });

    // The clock edge. Only at toplevel: cascading from a nested command
    // would recurse. Deferred while a mapping executes, so its commands
    // collapse into one unit, and while stuffed keys are pending (the
    // i_CTRL-O dance, or a stuffed translation deferred under textlock).
    if toplevel && !replaying && typeahead().maplen() == 0 && stuff_empty() {
        let (map_edit, map_moved, follow) = {
            let (map_edit, active, origin, follow) = ATOMS.with(|s| {
                (
                    s.map_edit,
                    s.composite.active,
                    s.composite.origin.clone(),
                    s.composite.follow,
                )
            });
            (
                map_edit,
                active && atom_origin_moved(&origin),
                follow == Some(true),
            )
        };
        mc_clock_edge(map_edit, map_moved, follow);
        ATOMS.with_mut(|s| s.map_edit = false);
        // One atom spans its continuation: while an operator is pending, a
        // selection is up, or Insert mode will resume (i_CTRL-O), it stays
        // open. `,Dw` (`:nnoremap ,D d`) is one atom, keys `dw`.
        if cmd_arg.op().op_type() == OpType::Nop && !visual_active() && RESTART_EDIT.get().is_nul()
        {
            atom_composite_end();
            ATOMS.with_mut(|s| s.composite.open = false); // Resolved.
        }
    }
    if refresh_visual {
        mc_vsel_refresh(&atom_visual_span());
    }
    ATOMS.with_mut(|s| {
        let frame = s.frames.pop().expect("the frame being ended");
        debug_assert!(frame.staged.is_none(), "the staged atom was flushed");
    });
}
