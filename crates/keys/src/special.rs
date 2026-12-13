//! [`SpecialKey`]: the keys that are not characters, by name.
//!
//! A key that is not a character is a negative number made of two bytes: a
//! `KS_*` byte or the first letter of a termcap name in the low half, a
//! second byte in the high half, the whole negated. Most keys use `KS_EXTRA`
//! plus a code of their own ([`extra`](crate::extra)); the rest carry a
//! two-character termcap name. In a byte stream the same key is `K_SPECIAL`
//! followed by those two bytes.

#![forbid(unsafe_code)]

use crate::encoding::{KE_FILLER, KS_EXTRA, KS_ZERO};
use crate::extra::*;

/// First bytes used by keys that are neither `KS_EXTRA` nor a termcap name.
const KS_MOUSE: u8 = 251;
const KS_VER_SCROLLBAR: u8 = 249;
const KS_HOR_SCROLLBAR: u8 = 248;
const KS_SELECT: u8 = 245;

/// The key code of a `KS_EXTRA` key.
pub(crate) const fn extra(code: u8) -> i32 {
    termcap(KS_EXTRA, code)
}

/// The key code of a two-character termcap name (C's `TERMCAP2KEY`).
pub(crate) const fn termcap(first: u8, second: u8) -> i32 {
    -i32::from_le_bytes([first, second, 0, 0])
}

/// A key that is not a character: everything the `<>` notation has a name
/// for and no code point stands for.
///
/// The discriminants are the key codes themselves, written the way
/// upstream writes them -- a `KS_EXTRA` byte plus a code of
/// [`extra`](crate::extra), or a two-character termcap name -- so the enum
/// *is* the definition and not a second copy of it. They are all negative,
/// which is what [`Key::is_special`](crate::Key::is_special) tests and what
/// lets a key and a character share one `i32`; [`SpecialKey::from_code`] is
/// the seam between them. Raw bytes stay bytes; only the *named* codes are
/// in here.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
#[repr(i32)]
pub enum SpecialKey {
    // The "extra" keys: everything with no termcap name of its own, which
    // is most of what a modern terminal sends.
    /// `<Cmd>`.
    Command = extra(KE_COMMAND),
    /// `<C-End>`.
    CEnd = extra(KE_C_END),
    /// `<C-Home>`.
    CHome = extra(KE_C_HOME),
    /// `<C-Left>`.
    CLeft = extra(KE_C_LEFT),
    /// `<C-Right>`.
    CRight = extra(KE_C_RIGHT),
    /// An event is waiting: what a read answers when it was woken by
    /// something other than a key.
    Event = extra(KE_EVENT),
    /// `<Ignore>`.
    Ignore = extra(KE_IGNORE),
    /// `<kDel>` (also `<KPPeriod>`).
    Kdel = extra(KE_KDEL),
    /// `<kInsert>` (also `<KP0>`).
    Kins = extra(KE_KINS),
    /// `<LeftDrag>`.
    Leftdrag = extra(KE_LEFTDRAG),
    /// `<LeftMouse>`.
    Leftmouse = extra(KE_LEFTMOUSE),
    /// `<LeftMouseNM>`.
    LeftmouseNm = extra(KE_LEFTMOUSE_NM),
    /// `<LeftRelease>`.
    Leftrelease = extra(KE_LEFTRELEASE),
    /// `<LeftReleaseNM>`.
    LeftreleaseNm = extra(KE_LEFTRELEASE_NM),
    /// The right-hand side of a mapping that is a Lua function.
    Lua = extra(KE_LUA),
    /// `<MiddleDrag>`.
    Middledrag = extra(KE_MIDDLEDRAG),
    /// `<MiddleMouse>`.
    Middlemouse = extra(KE_MIDDLEMOUSE),
    /// `<MiddleRelease>`.
    Middlerelease = extra(KE_MIDDLERELEASE),
    /// `<ScrollWheelUp>` (also `<MouseDown>`).
    Mousedown = extra(KE_MOUSEDOWN),
    /// `<ScrollWheelRight>`.
    Mouseleft = extra(KE_MOUSELEFT),
    /// `<MouseMove>`.
    Mousemove = extra(KE_MOUSEMOVE),
    /// `<ScrollWheelLeft>`.
    Mouseright = extra(KE_MOUSERIGHT),
    /// `<ScrollWheelDown>` (also `<MouseUp>`).
    Mouseup = extra(KE_MOUSEUP),
    /// A key that does nothing, put in the input to wake a reader.
    Nop = extra(KE_NOP),
    /// `<RightDrag>`.
    Rightdrag = extra(KE_RIGHTDRAG),
    /// `<RightMouse>`.
    Rightmouse = extra(KE_RIGHTMOUSE),
    /// `<RightRelease>`.
    Rightrelease = extra(KE_RIGHTRELEASE),
    /// `<Plug>`: the prefix of a mapping no key types.
    Plug = extra(KE_PLUG),
    /// `<SNR>`: the prefix of a script-local function's name.
    Snr = extra(KE_SNR),
    /// `<Tab>` as a special key: what `<S-Tab>` is without its shift.
    Tab = extra(KE_TAB),
    /// `<S-Down>`.
    SDown = extra(KE_S_DOWN),
    /// `<S-F1>`.
    SF1 = extra(KE_S_F1),
    /// `<S-F2>`.
    SF2 = extra(KE_S_F2),
    /// `<S-F3>`.
    SF3 = extra(KE_S_F3),
    /// `<S-F4>`.
    SF4 = extra(KE_S_F4),
    /// `<S-F5>`.
    SF5 = extra(KE_S_F5),
    /// `<S-F6>`.
    SF6 = extra(KE_S_F6),
    /// `<S-F7>`.
    SF7 = extra(KE_S_F7),
    /// `<S-F8>`.
    SF8 = extra(KE_S_F8),
    /// `<S-F9>`.
    SF9 = extra(KE_S_F9),
    /// `<S-F10>`.
    SF10 = extra(KE_S_F10),
    /// `<S-F11>`.
    SF11 = extra(KE_S_F11),
    /// `<S-F12>`.
    SF12 = extra(KE_S_F12),
    /// `<S-Up>`.
    SUp = extra(KE_S_UP),
    /// `<S-xF1>`.
    SXf1 = extra(KE_S_XF1),
    /// `<S-xF2>`.
    SXf2 = extra(KE_S_XF2),
    /// `<S-xF3>`.
    SXf3 = extra(KE_S_XF3),
    /// `<S-xF4>`.
    SXf4 = extra(KE_S_XF4),
    /// `<X1Drag>`.
    X1drag = extra(KE_X1DRAG),
    /// `<X1Mouse>`.
    X1mouse = extra(KE_X1MOUSE),
    /// `<X1Release>`.
    X1release = extra(KE_X1RELEASE),
    /// `<X2Drag>`.
    X2drag = extra(KE_X2DRAG),
    /// `<X2Mouse>`.
    X2mouse = extra(KE_X2MOUSE),
    /// `<X2Release>`.
    X2release = extra(KE_X2RELEASE),
    /// `<xDown>`.
    Xdown = extra(KE_XDOWN),
    /// `<xEnd>`.
    Xend = extra(KE_XEND),
    /// `<xF1>`.
    Xf1 = extra(KE_XF1),
    /// `<xF2>`.
    Xf2 = extra(KE_XF2),
    /// `<xF3>`.
    Xf3 = extra(KE_XF3),
    /// `<xF4>`.
    Xf4 = extra(KE_XF4),
    /// `<xHome>`.
    Xhome = extra(KE_XHOME),
    /// `<xLeft>`.
    Xleft = extra(KE_XLEFT),
    /// `<xRight>`.
    Xright = extra(KE_XRIGHT),
    /// `<xUp>`.
    Xup = extra(KE_XUP),
    /// The 'wildchar' key, as command-line completion feeds it to itself.
    Wild = extra(KE_WILD),
    /// `'autocompletedelay'` expired: the input wait feeds it to Insert
    /// mode, which then shows the completion menu.
    CompleteDelay = extra(KE_COMPLETE_DELAY),
    /// `<zEnd>`.
    Zend = extra(KE_ZEND),
    /// `<zHome>`.
    Zhome = extra(KE_ZHOME),

    // The keys named by a two-character termcap entry.
    /// `<BS>` (also `<BackSpace>`).
    Bs = termcap(b'k', b'b'),
    /// `<Del>` (also `<Delete>`).
    Del = termcap(b'k', b'D'),
    /// `<Down>`.
    Down = termcap(b'k', b'd'),
    /// `<End>`.
    End = termcap(b'@', b'7'),
    /// `<F1>`.
    F1 = termcap(b'k', b'1'),
    /// `<F2>`.
    F2 = termcap(b'k', b'2'),
    /// `<F3>`.
    F3 = termcap(b'k', b'3'),
    /// `<F4>`.
    F4 = termcap(b'k', b'4'),
    /// `<F5>`.
    F5 = termcap(b'k', b'5'),
    /// `<F6>`.
    F6 = termcap(b'k', b'6'),
    /// `<F7>`.
    F7 = termcap(b'k', b'7'),
    /// `<F8>`.
    F8 = termcap(b'k', b'8'),
    /// `<F9>`.
    F9 = termcap(b'k', b'9'),
    /// `<F10>`.
    F10 = termcap(b'k', b';'),
    /// `<F11>`.
    F11 = termcap(b'F', b'1'),
    /// `<F12>`.
    F12 = termcap(b'F', b'2'),
    /// `<F13>`.
    F13 = termcap(b'F', b'3'),
    /// `<F14>`.
    F14 = termcap(b'F', b'4'),
    /// `<F15>`.
    F15 = termcap(b'F', b'5'),
    /// `<F16>`.
    F16 = termcap(b'F', b'6'),
    /// `<F17>`.
    F17 = termcap(b'F', b'7'),
    /// `<F18>`.
    F18 = termcap(b'F', b'8'),
    /// `<F19>`.
    F19 = termcap(b'F', b'9'),
    /// `<F20>`.
    F20 = termcap(b'F', b'A'),
    /// `<F21>`.
    F21 = termcap(b'F', b'B'),
    /// `<F22>`.
    F22 = termcap(b'F', b'C'),
    /// `<F23>`.
    F23 = termcap(b'F', b'D'),
    /// `<F24>`.
    F24 = termcap(b'F', b'E'),
    /// `<F25>`.
    F25 = termcap(b'F', b'F'),
    /// `<F26>`.
    F26 = termcap(b'F', b'G'),
    /// `<F27>`.
    F27 = termcap(b'F', b'H'),
    /// `<F28>`.
    F28 = termcap(b'F', b'I'),
    /// `<F29>`.
    F29 = termcap(b'F', b'J'),
    /// `<F30>`.
    F30 = termcap(b'F', b'K'),
    /// `<F31>`.
    F31 = termcap(b'F', b'L'),
    /// `<F32>`.
    F32 = termcap(b'F', b'M'),
    /// `<F33>`.
    F33 = termcap(b'F', b'N'),
    /// `<F34>`.
    F34 = termcap(b'F', b'O'),
    /// `<F35>`.
    F35 = termcap(b'F', b'P'),
    /// `<F36>`.
    F36 = termcap(b'F', b'Q'),
    /// `<F37>`.
    F37 = termcap(b'F', b'R'),
    /// `<F38>`.
    F38 = termcap(b'F', b'S'),
    /// `<F39>`.
    F39 = termcap(b'F', b'T'),
    /// `<F40>`.
    F40 = termcap(b'F', b'U'),
    /// `<F41>`.
    F41 = termcap(b'F', b'V'),
    /// `<F42>`.
    F42 = termcap(b'F', b'W'),
    /// `<F43>`.
    F43 = termcap(b'F', b'X'),
    /// `<F44>`.
    F44 = termcap(b'F', b'Y'),
    /// `<F45>`.
    F45 = termcap(b'F', b'Z'),
    /// `<F46>`.
    F46 = termcap(b'F', b'a'),
    /// `<F47>`.
    F47 = termcap(b'F', b'b'),
    /// `<F48>`.
    F48 = termcap(b'F', b'c'),
    /// `<F49>`.
    F49 = termcap(b'F', b'd'),
    /// `<F50>`.
    F50 = termcap(b'F', b'e'),
    /// `<F51>`.
    F51 = termcap(b'F', b'f'),
    /// `<F52>`.
    F52 = termcap(b'F', b'g'),
    /// `<F53>`.
    F53 = termcap(b'F', b'h'),
    /// `<F54>`.
    F54 = termcap(b'F', b'i'),
    /// `<F55>`.
    F55 = termcap(b'F', b'j'),
    /// `<F56>`.
    F56 = termcap(b'F', b'k'),
    /// `<F57>`.
    F57 = termcap(b'F', b'l'),
    /// `<F58>`.
    F58 = termcap(b'F', b'm'),
    /// `<F59>`.
    F59 = termcap(b'F', b'n'),
    /// `<F60>`.
    F60 = termcap(b'F', b'o'),
    /// `<F61>`.
    F61 = termcap(b'F', b'p'),
    /// `<F62>`.
    F62 = termcap(b'F', b'q'),
    /// `<F63>`.
    F63 = termcap(b'F', b'r'),
    /// `<Find>`.
    Find = termcap(b'@', b'0'),
    /// `<Help>`.
    Help = termcap(b'%', b'1'),
    /// `<Home>`.
    Home = termcap(b'k', b'h'),
    /// A horizontal scrollbar event.
    HorScrollbar = termcap(KS_HOR_SCROLLBAR, KE_FILLER),
    /// `<Insert>` (also `<Ins>`).
    Ins = termcap(b'k', b'I'),
    /// `<k0>`.
    K0 = termcap(b'K', b'C'),
    /// `<k1>`.
    K1 = termcap(b'K', b'D'),
    /// `<k2>`.
    K2 = termcap(b'K', b'E'),
    /// `<k3>`.
    K3 = termcap(b'K', b'F'),
    /// `<k4>`.
    K4 = termcap(b'K', b'G'),
    /// `<k5>`.
    K5 = termcap(b'K', b'H'),
    /// `<k6>`.
    K6 = termcap(b'K', b'I'),
    /// `<k7>`.
    K7 = termcap(b'K', b'J'),
    /// `<k8>`.
    K8 = termcap(b'K', b'K'),
    /// `<k9>`.
    K9 = termcap(b'K', b'L'),
    /// `<kComma>` (also `<KPComma>`).
    Kcomma = termcap(b'K', b'M'),
    /// `<kDivide>` (also `<KPDiv>`).
    Kdivide = termcap(b'K', b'8'),
    /// `<kDown>` (also `<KP2>`).
    Kdown = termcap(b'K', b'd'),
    /// `<kEnd>` (also `<KP1>`).
    Kend = termcap(b'K', b'4'),
    /// `<kEnter>` (also `<KPEnter>`).
    Kenter = termcap(b'K', b'A'),
    /// `<kEqual>` (also `<KPEquals>`).
    Kequal = termcap(b'K', b'N'),
    /// `<kHome>` (also `<KP7>`).
    Khome = termcap(b'K', b'1'),
    /// `<kLeft>` (also `<KP4>`).
    Kleft = termcap(b'K', b'l'),
    /// `<kMinus>` (also `<KPMinus>`).
    Kminus = termcap(b'K', b'7'),
    /// `<kMultiply>` (also `<KPMult>`).
    Kmultiply = termcap(b'K', b'9'),
    /// `<kOrigin>` (also `<KP5>`).
    Korigin = termcap(b'K', b'2'),
    /// `<kPageDown>` (also `<KP3>`).
    Kpagedown = termcap(b'K', b'5'),
    /// `<kPageUp>` (also `<KP9>`).
    Kpageup = termcap(b'K', b'3'),
    /// `<kPlus>` (also `<KPPlus>`).
    Kplus = termcap(b'K', b'6'),
    /// `<kPoint>`.
    Kpoint = termcap(b'K', b'B'),
    /// `<kRight>` (also `<KP6>`).
    Kright = termcap(b'K', b'r'),
    /// `<Select>`.
    Kselect = termcap(b'*', b'6'),
    /// `<kUp>` (also `<KP8>`).
    Kup = termcap(b'K', b'u'),
    /// `<Left>`.
    Left = termcap(b'k', b'l'),
    /// `<Mouse>`.
    Mouse = termcap(KS_MOUSE, KE_FILLER),
    /// `<PageDown>`.
    Pagedown = termcap(b'k', b'N'),
    /// `<PageUp>`.
    Pageup = termcap(b'k', b'P'),
    /// A bracketed paste ends.
    PasteEnd = termcap(b'P', b'E'),
    /// A bracketed paste begins.
    PasteStart = termcap(b'P', b'S'),
    /// `<Right>`.
    Right = termcap(b'k', b'r'),
    /// The selection key of a GUI.
    Select = termcap(KS_SELECT, KE_FILLER),
    /// `<S-End>`.
    SEnd = termcap(b'*', b'7'),
    /// `<S-Home>`.
    SHome = termcap(b'#', b'2'),
    /// `<S-Left>`.
    SLeft = termcap(b'#', b'4'),
    /// `<S-Right>`.
    SRight = termcap(b'%', b'i'),
    /// `<S-Tab>`.
    STab = termcap(b'k', b'B'),
    /// `<Undo>`.
    Undo = termcap(b'&', b'8'),
    /// `<Up>`.
    Up = termcap(b'k', b'u'),
    /// A vertical scrollbar event.
    VerScrollbar = termcap(KS_VER_SCROLLBAR, KE_FILLER),
    /// `<Nul>`: the NUL character as a key, which a NUL-terminated stream
    /// cannot carry as itself.
    Zero = termcap(KS_ZERO, KE_FILLER),
}

impl SpecialKey {
    /// Every key, in *code* order, which is why the list reads as though it
    /// were shuffled: the codes run from `Up`'s termcap name down to the
    /// highest `KE_*` byte, and nothing else about the order means anything.
    /// It is the table [`SpecialKey::from_code`] binary searches, and the `const`
    /// block below fails the build if it ever stops being sorted.
    pub const ALL: [SpecialKey; 185] = [
        SpecialKey::Up,
        SpecialKey::Kup,
        SpecialKey::Right,
        SpecialKey::Kright,
        SpecialKey::F63,
        SpecialKey::F62,
        SpecialKey::F61,
        SpecialKey::F60,
        SpecialKey::CompleteDelay,
        SpecialKey::F59,
        SpecialKey::F58,
        SpecialKey::Wild,
        SpecialKey::Left,
        SpecialKey::Kleft,
        SpecialKey::F57,
        SpecialKey::F56,
        SpecialKey::F55,
        SpecialKey::F54,
        SpecialKey::SRight,
        SpecialKey::Command,
        SpecialKey::Home,
        SpecialKey::F53,
        SpecialKey::Lua,
        SpecialKey::F52,
        SpecialKey::Event,
        SpecialKey::F51,
        SpecialKey::F50,
        SpecialKey::Mousemove,
        SpecialKey::Down,
        SpecialKey::Kdown,
        SpecialKey::F49,
        SpecialKey::F48,
        SpecialKey::Bs,
        SpecialKey::F47,
        SpecialKey::Nop,
        SpecialKey::F46,
        SpecialKey::X2release,
        SpecialKey::X2drag,
        SpecialKey::X2mouse,
        SpecialKey::X1release,
        SpecialKey::X1drag,
        SpecialKey::F45,
        SpecialKey::X1mouse,
        SpecialKey::F44,
        SpecialKey::Zero,
        SpecialKey::CEnd,
        SpecialKey::Mouse,
        SpecialKey::VerScrollbar,
        SpecialKey::HorScrollbar,
        SpecialKey::Select,
        SpecialKey::F43,
        SpecialKey::CHome,
        SpecialKey::F42,
        SpecialKey::CRight,
        SpecialKey::F41,
        SpecialKey::CLeft,
        SpecialKey::F40,
        SpecialKey::F39,
        SpecialKey::Plug,
        SpecialKey::PasteStart,
        SpecialKey::F38,
        SpecialKey::Snr,
        SpecialKey::F37,
        SpecialKey::F36,
        SpecialKey::Kdel,
        SpecialKey::Pageup,
        SpecialKey::F35,
        SpecialKey::Kins,
        SpecialKey::F34,
        SpecialKey::Mouseright,
        SpecialKey::Pagedown,
        SpecialKey::Kequal,
        SpecialKey::F33,
        SpecialKey::Mouseleft,
        SpecialKey::Kcomma,
        SpecialKey::F32,
        SpecialKey::Mouseup,
        SpecialKey::K9,
        SpecialKey::F31,
        SpecialKey::Mousedown,
        SpecialKey::K8,
        SpecialKey::F30,
        SpecialKey::SXf4,
        SpecialKey::K7,
        SpecialKey::F29,
        SpecialKey::SXf3,
        SpecialKey::Ins,
        SpecialKey::K6,
        SpecialKey::F28,
        SpecialKey::SXf2,
        SpecialKey::K5,
        SpecialKey::F27,
        SpecialKey::SXf1,
        SpecialKey::K4,
        SpecialKey::F26,
        SpecialKey::LeftreleaseNm,
        SpecialKey::K3,
        SpecialKey::F25,
        SpecialKey::LeftmouseNm,
        SpecialKey::PasteEnd,
        SpecialKey::K2,
        SpecialKey::F24,
        SpecialKey::Xright,
        SpecialKey::Del,
        SpecialKey::K1,
        SpecialKey::F23,
        SpecialKey::Xleft,
        SpecialKey::K0,
        SpecialKey::F22,
        SpecialKey::Xdown,
        SpecialKey::STab,
        SpecialKey::Kpoint,
        SpecialKey::F21,
        SpecialKey::Xup,
        SpecialKey::Kenter,
        SpecialKey::F20,
        SpecialKey::Zhome,
        SpecialKey::Xhome,
        SpecialKey::Zend,
        SpecialKey::Xend,
        SpecialKey::Xf4,
        SpecialKey::Xf3,
        SpecialKey::F10,
        SpecialKey::Xf2,
        SpecialKey::Xf1,
        SpecialKey::F9,
        SpecialKey::Kmultiply,
        SpecialKey::F19,
        SpecialKey::F8,
        SpecialKey::Kdivide,
        SpecialKey::F18,
        SpecialKey::Undo,
        SpecialKey::F7,
        SpecialKey::Kminus,
        SpecialKey::F17,
        SpecialKey::End,
        SpecialKey::SEnd,
        SpecialKey::Tab,
        SpecialKey::F6,
        SpecialKey::Kplus,
        SpecialKey::F16,
        SpecialKey::Kselect,
        SpecialKey::Ignore,
        SpecialKey::F5,
        SpecialKey::Kpagedown,
        SpecialKey::F15,
        SpecialKey::Rightrelease,
        SpecialKey::F4,
        SpecialKey::Kend,
        SpecialKey::F14,
        SpecialKey::SLeft,
        SpecialKey::Rightdrag,
        SpecialKey::F3,
        SpecialKey::Kpageup,
        SpecialKey::F13,
        SpecialKey::Rightmouse,
        SpecialKey::F2,
        SpecialKey::Korigin,
        SpecialKey::F12,
        SpecialKey::SHome,
        SpecialKey::Middlerelease,
        SpecialKey::F1,
        SpecialKey::Khome,
        SpecialKey::F11,
        SpecialKey::Help,
        SpecialKey::Middledrag,
        SpecialKey::Find,
        SpecialKey::Middlemouse,
        SpecialKey::Leftrelease,
        SpecialKey::Leftdrag,
        SpecialKey::Leftmouse,
        SpecialKey::SF12,
        SpecialKey::SF11,
        SpecialKey::SF10,
        SpecialKey::SF9,
        SpecialKey::SF8,
        SpecialKey::SF7,
        SpecialKey::SF6,
        SpecialKey::SF5,
        SpecialKey::SF4,
        SpecialKey::SF3,
        SpecialKey::SF2,
        SpecialKey::SF1,
        SpecialKey::SDown,
        SpecialKey::SUp,
    ];

    /// The key code itself, for the many places that still carry one as a
    /// `i32` beside the characters.
    #[inline]
    pub const fn code(self) -> i32 {
        self as i32
    }
}

/// [`SpecialKey::ALL`] has to stay sorted for the binary search below, and the
/// assertion is here rather than in a test because a `const` can check it.
const _: () = {
    let mut i = 1;
    while i < SpecialKey::ALL.len() {
        assert!(
            SpecialKey::ALL[i - 1].code() < SpecialKey::ALL[i].code(),
            "SpecialKey::ALL is out of order"
        );
        i += 1;
    }
};

impl SpecialKey {
    /// The named key whose code is `code`, if any: most numbers are
    /// characters, which share the space.
    #[inline]
    pub fn from_code(code: i32) -> Option<SpecialKey> {
        SpecialKey::ALL
            .binary_search_by_key(&code, |key| key.code())
            .ok()
            .map(|i| SpecialKey::ALL[i])
    }
}
