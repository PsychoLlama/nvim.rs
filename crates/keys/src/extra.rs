//! The third byte of a `KS_EXTRA` key: `K_SPECIAL KS_EXTRA <code>` in a byte
//! stream. Upstream's `enum key_extra`.
//!
//! Most keys a modern terminal sends have no termcap name of their own and
//! are told apart by one of these. Each constant is named for the key it
//! makes -- `KE_S_UP` is `<S-Up>`, [`SpecialKey::SUp`](crate::SpecialKey::SUp)
//! -- and a reader of key bytes matches on them; anything else wants
//! [`SpecialKey`](crate::SpecialKey). The numbers are upstream's and have
//! gaps where it retired a key.

#![forbid(unsafe_code)]
// A line of documentation on each would say what its name does.
#![allow(missing_docs)]

pub const KE_S_UP: u8 = 4;
pub const KE_S_DOWN: u8 = 5;
pub const KE_S_F1: u8 = 6;
pub const KE_S_F2: u8 = 7;
pub const KE_S_F3: u8 = 8;
pub const KE_S_F4: u8 = 9;
pub const KE_S_F5: u8 = 10;
pub const KE_S_F6: u8 = 11;
pub const KE_S_F7: u8 = 12;
pub const KE_S_F8: u8 = 13;
pub const KE_S_F9: u8 = 14;
pub const KE_S_F10: u8 = 15;
pub const KE_S_F11: u8 = 16;
pub const KE_S_F12: u8 = 17;
pub const KE_S_F13: u8 = 18;
pub const KE_S_F14: u8 = 19;
pub const KE_S_F15: u8 = 20;
pub const KE_S_F16: u8 = 21;
pub const KE_S_F17: u8 = 22;
pub const KE_S_F18: u8 = 23;
pub const KE_S_F19: u8 = 24;
pub const KE_S_F20: u8 = 25;
pub const KE_S_F21: u8 = 26;
pub const KE_S_F22: u8 = 27;
pub const KE_S_F23: u8 = 28;
pub const KE_S_F24: u8 = 29;
pub const KE_S_F25: u8 = 30;
pub const KE_S_F26: u8 = 31;
pub const KE_S_F27: u8 = 32;
pub const KE_S_F28: u8 = 33;
pub const KE_S_F29: u8 = 34;
pub const KE_S_F30: u8 = 35;
pub const KE_S_F31: u8 = 36;
pub const KE_S_F32: u8 = 37;
pub const KE_S_F33: u8 = 38;
pub const KE_S_F34: u8 = 39;
pub const KE_S_F35: u8 = 40;
pub const KE_S_F36: u8 = 41;
pub const KE_S_F37: u8 = 42;
pub const KE_LEFTMOUSE: u8 = 44;
pub const KE_LEFTDRAG: u8 = 45;
pub const KE_LEFTRELEASE: u8 = 46;
pub const KE_MIDDLEMOUSE: u8 = 47;
pub const KE_MIDDLEDRAG: u8 = 48;
pub const KE_MIDDLERELEASE: u8 = 49;
pub const KE_RIGHTMOUSE: u8 = 50;
pub const KE_RIGHTDRAG: u8 = 51;
pub const KE_RIGHTRELEASE: u8 = 52;
pub const KE_IGNORE: u8 = 53;
pub const KE_TAB: u8 = 54;
pub const KE_XF1: u8 = 57;
pub const KE_XF2: u8 = 58;
pub const KE_XF3: u8 = 59;
pub const KE_XF4: u8 = 60;
pub const KE_XEND: u8 = 61;
pub const KE_ZEND: u8 = 62;
pub const KE_XHOME: u8 = 63;
pub const KE_ZHOME: u8 = 64;
pub const KE_XUP: u8 = 65;
pub const KE_XDOWN: u8 = 66;
pub const KE_XLEFT: u8 = 67;
pub const KE_XRIGHT: u8 = 68;
pub const KE_LEFTMOUSE_NM: u8 = 69;
pub const KE_LEFTRELEASE_NM: u8 = 70;
pub const KE_S_XF1: u8 = 71;
pub const KE_S_XF2: u8 = 72;
pub const KE_S_XF3: u8 = 73;
pub const KE_S_XF4: u8 = 74;
pub const KE_MOUSEDOWN: u8 = 75;
pub const KE_MOUSEUP: u8 = 76;
pub const KE_MOUSELEFT: u8 = 77;
pub const KE_MOUSERIGHT: u8 = 78;
pub const KE_KINS: u8 = 79;
pub const KE_KDEL: u8 = 80;
pub const KE_SNR: u8 = 82;
pub const KE_PLUG: u8 = 83;
pub const KE_C_LEFT: u8 = 85;
pub const KE_C_RIGHT: u8 = 86;
pub const KE_C_HOME: u8 = 87;
pub const KE_C_END: u8 = 88;
pub const KE_X1MOUSE: u8 = 89;
pub const KE_X1DRAG: u8 = 90;
pub const KE_X1RELEASE: u8 = 91;
pub const KE_X2MOUSE: u8 = 92;
pub const KE_X2DRAG: u8 = 93;
pub const KE_X2RELEASE: u8 = 94;
pub const KE_DROP: u8 = 95;
// 84 was `KE_CMDWIN`: the command-line window is an ordinary window now.
pub const KE_NOP: u8 = 97;
pub const KE_MOUSEMOVE: u8 = 100;
pub const KE_EVENT: u8 = 102;
pub const KE_LUA: u8 = 103;
pub const KE_COMMAND: u8 = 104;
pub const KE_WILD: u8 = 108;
// 109 is Vim's `KE_OSC`.
/// `'autocompletedelay'` expired.
pub(crate) const KE_COMPLETE_DELAY: u8 = 110;
