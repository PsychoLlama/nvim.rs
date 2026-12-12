//! The `CmdAtom` event: an atom's data dictionary, deferred to the next
//! event-loop tick.

#![forbid(unsafe_code)]

use super::CmdAtom;
use crate::autocmd::defs::AutoEvent;
use crate::autocmd::{AUGROUP_ALL, aucmd_defer, has_event};
use crate::input::up_to_nul;
use crate::keycodes::{ModMask, SpecialKey, key_notation};
use crate::mbyte::encode_char;
use crate::types::{ApiString, DictBuilder, Integer, Key, Object};
use crate::winlayer::Win;

/// A command, operand or operator character as the event shows it: key
/// notation for a special key or a control character, else UTF-8; nothing
/// for NUL and for a Lua mapping's key.
fn atom_key_name(c: Key) -> Vec<u8> {
    if c.is_nul() || c == SpecialKey::Lua {
        return Vec::new();
    }
    if c.is_special() || c < Key::SPACE {
        // <Tab>, <NL>, <CR>, <Esc> and the controls (as `<C-A>`).
        return key_notation(c, ModMask::NONE).as_bytes().to_vec();
    }
    if c == Key::DEL {
        // The key names know K_DEL, not the ASCII byte.
        return b"<Del>".to_vec();
    }
    let mut buf = [0u8; unicode::MB_MAXBYTES + 1];
    let len = c.codepoint().map_or(0, |code| encode_char(code, &mut buf));
    buf[..len].to_vec()
}

/// A string object of raw bytes, read up to the first NUL as the C string
/// it was.
fn bytes_obj(bytes: &[u8]) -> Object {
    Object::string(ApiString::from(up_to_nul(bytes)))
}

/// An atom's event data. Fields that do not apply are left out, not
/// defaulted.
fn atom_dict(atom: &CmdAtom) -> DictBuilder {
    let spec = &atom.spec;
    let mut d = DictBuilder::with_capacity(15);
    // The operator can be a control character (`g<C-A>`: CTRL-A).
    let mut op = atom_key_name(spec.op);
    if !spec.op_extra.is_nul() {
        op.extend(atom_key_name(spec.op_extra));
    }
    let mut cmd = atom_key_name(spec.cmd);
    if !spec.cmd2.is_nul() {
        // A two-character command name (`gJ`, `iw`, `gn`).
        cmd.extend(atom_key_name(spec.cmd2));
    }
    let cmdarg = atom_key_name(spec.cmdarg);
    if !cmdarg.is_empty() {
        d.insert("cmdarg", bytes_obj(&cmdarg));
    }
    d.insert("changed", Object::boolean(atom.changed));
    if !cmd.is_empty() {
        d.insert("cmd", bytes_obj(&cmd));
    }
    if spec.count > 0 {
        d.insert("count", Object::integer(Integer::from(spec.count)));
    }
    // An insert-session span has no origin: its cursor effect is undefined.
    if atom.origin.pos.lnum.get() > 0 {
        d.insert("moved", Object::boolean(atom.moved));
        let pos = vec![
            Object::integer(Integer::from(atom.origin.pos.lnum.get())),
            Object::integer(Integer::from(atom.origin.pos.col.get())),
        ];
        d.insert("pos", Object::array(pos));
        d.insert("undoseq", Object::integer(atom.undoseq));
    }
    // The keys and the label are raw bytes, in typeahead encoding.
    let keys = atom.keys.as_deref().unwrap_or_default();
    if !atom.remap {
        d.insert("keys", bytes_obj(keys));
    }
    let lhs = atom.lhs.as_deref().filter(|lhs| !up_to_nul(lhs).is_empty());
    d.insert("lhs", bytes_obj(lhs.unwrap_or(keys)));
    if spec.motion_force == Key::CTRL_V {
        d.insert("motionforce", bytes_obj(b"<C-V>"));
    } else if let Some(force) = spec.motion_force.as_byte().filter(|&b| b != 0) {
        d.insert("motionforce", bytes_obj(&[force]));
    }
    if !op.is_empty() {
        d.insert("operator", bytes_obj(&op));
    }
    if !spec.regname.is_unnamed() {
        d.insert("reg", bytes_obj(&[spec.regname.byte()]));
    }
    if let Some(text) = atom.text.as_deref().filter(|t| !up_to_nul(t).is_empty()) {
        d.insert("text", bytes_obj(text));
    }
    d.insert("type", Object::string(ApiString::from(atom.kind.name())));
    d
}

/// Queue a `CmdAtom` event for `atom`.
pub(super) fn atom_emit(atom: &CmdAtom) {
    if !has_event(AutoEvent::CmdAtom) {
        return;
    }
    let buf = if atom.origin.is_set() {
        // Upstream reads the handle of the buffer even when it is gone; the
        // deferred event then finds no buffer and does not fire.
        match atom.origin.buf.get() {
            Some(buf) => buf,
            None => return,
        }
    } else {
        Win::current().buffer()
    };
    let mut data = atom_dict(atom);
    if !atom.atoms.is_empty() {
        let atoms: Vec<Object> = atom
            .atoms
            .iter()
            .map(|a| Object::dict(atom_dict(a)))
            .collect();
        data.insert("atoms", Object::array(atoms));
    }
    aucmd_defer(
        AutoEvent::CmdAtom,
        Some(atom.kind.name()),
        None,
        AUGROUP_ALL,
        buf,
        Some(&Object::dict(data)),
    );
}
