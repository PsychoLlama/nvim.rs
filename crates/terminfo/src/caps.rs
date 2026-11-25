//! Capability names: the typed keys every lookup in this crate takes.
//!
//! There are two families, because there are two things to look in:
//!
//! - A [`Description`](crate::Description) is the system database's whole
//!   record, and is addressed the way the compiled format is laid out: by
//!   position in terminfo's standard order. [`BoolCap`], [`NumCap`] and
//!   [`StrCap`] are those positions, with a named constant for each one this
//!   crate reads itself and `from_index` for the rest.
//! - An [`Entry`](crate::Entry) is the working subset a screen-painting
//!   program needs, and is addressed by [`Cap`] (the sequences it writes),
//!   [`KeyCap`] (the special keys the terminal sends) and a function-key
//!   number. Each enum and the table that says where its values come from
//!   are one macro invocation, so the two cannot drift apart.

#![forbid(unsafe_code)]

/// How many of each kind terminfo's standard set defines, which is also how
/// many a [`Description`](crate::Description) stores.
pub(crate) const BOOL_COUNT: usize = 44;
pub(crate) const NUM_COUNT: usize = 39;
pub(crate) const STR_COUNT: usize = 414;

/// A standard boolean capability, by its position in terminfo's order.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct BoolCap(u8);

impl BoolCap {
    /// `bce`: erasing fills with the current background colour.
    pub const BACK_COLOR_ERASE: Self = Self(28);

    /// The capability at `index` of the compiled format's boolean section
    /// (`auto_left_margin` is 0), or `None` past the standard set.
    pub fn from_index(index: usize) -> Option<Self> {
        u8::try_from(index)
            .ok()
            .filter(|_| index < BOOL_COUNT)
            .map(Self)
    }

    pub(crate) fn index(self) -> usize {
        usize::from(self.0)
    }
}

/// A standard numeric capability, by its position in terminfo's order.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct NumCap(u8);

impl NumCap {
    /// `cols`: the screen's width.
    pub const COLUMNS: Self = Self(0);
    /// `lines`: the screen's height.
    pub const LINES: Self = Self(2);
    /// `colors`: how many colours the terminal has.
    pub const MAX_COLORS: Self = Self(13);

    /// The capability at `index` of the compiled format's number section
    /// (`columns` is 0), or `None` past the standard set.
    pub fn from_index(index: usize) -> Option<Self> {
        u8::try_from(index)
            .ok()
            .filter(|_| index < NUM_COUNT)
            .map(Self)
    }

    pub(crate) fn index(self) -> usize {
        usize::from(self.0)
    }
}

/// A standard string capability, by its position in terminfo's order.
///
/// The named constants are the ones an [`Entry`](crate::Entry) is built
/// from; [`StrCap::from_index`] and [`StrCap::key_f`] reach the others.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct StrCap(u16);

#[allow(missing_docs, reason = "each is the terminfo long name it spells")]
impl StrCap {
    pub const CARRIAGE_RETURN: Self = Self(2);
    pub const CHANGE_SCROLL_REGION: Self = Self(3);
    pub const CLEAR_SCREEN: Self = Self(5);
    pub const CLR_EOL: Self = Self(6);
    pub const CLR_EOS: Self = Self(7);
    pub const CURSOR_ADDRESS: Self = Self(10);
    pub const CURSOR_DOWN: Self = Self(11);
    pub const CURSOR_HOME: Self = Self(12);
    pub const CURSOR_INVISIBLE: Self = Self(13);
    pub const CURSOR_LEFT: Self = Self(14);
    pub const CURSOR_NORMAL: Self = Self(16);
    pub const CURSOR_RIGHT: Self = Self(17);
    pub const CURSOR_UP: Self = Self(19);
    pub const DELETE_LINE: Self = Self(22);
    pub const ENTER_BLINK_MODE: Self = Self(26);
    pub const ENTER_BOLD_MODE: Self = Self(27);
    pub const ENTER_CA_MODE: Self = Self(28);
    pub const ENTER_DIM_MODE: Self = Self(30);
    pub const ENTER_SECURE_MODE: Self = Self(32);
    pub const ENTER_REVERSE_MODE: Self = Self(34);
    pub const ENTER_STANDOUT_MODE: Self = Self(35);
    pub const ENTER_UNDERLINE_MODE: Self = Self(36);
    pub const ERASE_CHARS: Self = Self(37);
    pub const EXIT_ATTRIBUTE_MODE: Self = Self(39);
    pub const EXIT_CA_MODE: Self = Self(40);
    pub const FROM_STATUS_LINE: Self = Self(47);
    pub const INSERT_LINE: Self = Self(53);
    pub const KEY_BACKSPACE: Self = Self(55);
    pub const KEY_CLEAR: Self = Self(57);
    pub const KEY_DC: Self = Self(59);
    pub const KEY_HOME: Self = Self(76);
    pub const KEY_IC: Self = Self(77);
    pub const KEY_LEFT: Self = Self(79);
    pub const KEY_NPAGE: Self = Self(81);
    pub const KEY_PPAGE: Self = Self(82);
    pub const KEY_RIGHT: Self = Self(83);
    pub const KEYPAD_LOCAL: Self = Self(88);
    pub const KEYPAD_XMIT: Self = Self(89);
    pub const PARM_DELETE_LINE: Self = Self(106);
    pub const PARM_DOWN_CURSOR: Self = Self(107);
    pub const PARM_INSERT_LINE: Self = Self(110);
    pub const PARM_LEFT_CURSOR: Self = Self(111);
    pub const PARM_RIGHT_CURSOR: Self = Self(112);
    pub const PARM_UP_CURSOR: Self = Self(114);
    pub const SET_ATTRIBUTES: Self = Self(131);
    pub const TO_STATUS_LINE: Self = Self(135);
    pub const KEY_BTAB: Self = Self(148);
    pub const KEY_BEG: Self = Self(158);
    pub const KEY_END: Self = Self(164);
    pub const KEY_FIND: Self = Self(167);
    pub const KEY_SUSPEND: Self = Self(184);
    pub const KEY_UNDO: Self = Self(185);
    pub const KEY_SBEG: Self = Self(186);
    pub const KEY_SDC: Self = Self(191);
    pub const KEY_SELECT: Self = Self(193);
    pub const KEY_SEND: Self = Self(194);
    pub const KEY_SFIND: Self = Self(197);
    pub const KEY_SHOME: Self = Self(199);
    pub const KEY_SIC: Self = Self(200);
    pub const KEY_SLEFT: Self = Self(201);
    pub const KEY_SRIGHT: Self = Self(210);
    pub const KEY_SSUSPEND: Self = Self(213);
    pub const KEY_SUNDO: Self = Self(214);
    pub const ENTER_ITALICS_MODE: Self = Self(311);
    pub const SET_A_FOREGROUND: Self = Self(359);
    pub const SET_A_BACKGROUND: Self = Self(360);
    pub const SET_LR_MARGIN: Self = Self(368);
}

impl StrCap {
    /// The capability at `index` of the compiled format's string section
    /// (`back_tab` is 0), or `None` past the standard set.
    pub fn from_index(index: usize) -> Option<Self> {
        u16::try_from(index)
            .ok()
            .filter(|_| index < STR_COUNT)
            .map(Self)
    }

    /// `key_f<number>`, for 1 through [`MAX_FUNCTION_KEY`]; `None` outside
    /// that.
    ///
    /// terminfo grew its function keys in three goes, so they sit in three
    /// places: `key_f1`, then `key_f10`, then 2 to 9, and 11 upward much
    /// later.
    pub fn key_f(number: usize) -> Option<Self> {
        let index = match number {
            1 => 66,
            10 => 67,
            2..=9 => 68 + (number - 2),
            11..=MAX_FUNCTION_KEY => 216 + (number - 11),
            _ => return None,
        };
        Self::from_index(index)
    }

    pub(crate) fn index(self) -> usize {
        usize::from(self.0)
    }
}

/// The highest `key_f<N>` capability terminfo defines.
pub const MAX_FUNCTION_KEY: usize = 63;

macro_rules! caps {
    (
        standard { $($std:ident = $std_name:literal @ $std_cap:ident,)* }
        extension { $($ext:ident = $ext_name:literal / $ext_short:literal,)* }
    ) => {
        /// A sequence an [`Entry`](crate::Entry) can hold: something the
        /// program writes to make the terminal do a thing.
        ///
        /// The first 41 are terminfo's standard capabilities. The last
        /// eight ([`Cap::ResetCursorStyle`] on) are extensions: terminfo has
        /// no number for them, so a description carries them by a short name
        /// of its own ([`Cap::extension_name`]).
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub enum Cap {
            $(#[doc = concat!("`", $std_name, "`.")] $std,)*
            $(#[doc = concat!("`", $ext_name, "`: the `", $ext_short, "` extension.")] $ext,)*
        }

        impl Cap {
            /// Every capability, in declaration order.
            pub const ALL: &'static [Cap] = &[$(Cap::$std,)* $(Cap::$ext,)*];

            /// The capability's long name, as terminfo spells it (for the
            /// standard ones) or as nvim does (for the extensions).
            pub const fn name(self) -> &'static str {
                match self {
                    $(Cap::$std => $std_name,)*
                    $(Cap::$ext => $ext_name,)*
                }
            }

            /// The name a terminal description gives an extension
            /// capability; `None` for a standard one.
            pub const fn extension_name(self) -> Option<&'static str> {
                match self {
                    $(Cap::$ext => Some($ext_short),)*
                    _ => None,
                }
            }

            /// Where the database keeps a standard capability; `None` for
            /// an extension, which it keeps by name.
            pub(crate) const fn standard(self) -> Option<StrCap> {
                match self {
                    $(Cap::$std => Some(StrCap::$std_cap),)*
                    _ => None,
                }
            }
        }
    };
}

caps! {
    standard {
        CarriageReturn = "carriage_return" @ CARRIAGE_RETURN,
        ChangeScrollRegion = "change_scroll_region" @ CHANGE_SCROLL_REGION,
        ClearScreen = "clear_screen" @ CLEAR_SCREEN,
        ClrEol = "clr_eol" @ CLR_EOL,
        ClrEos = "clr_eos" @ CLR_EOS,
        CursorAddress = "cursor_address" @ CURSOR_ADDRESS,
        CursorDown = "cursor_down" @ CURSOR_DOWN,
        CursorInvisible = "cursor_invisible" @ CURSOR_INVISIBLE,
        CursorLeft = "cursor_left" @ CURSOR_LEFT,
        CursorHome = "cursor_home" @ CURSOR_HOME,
        CursorNormal = "cursor_normal" @ CURSOR_NORMAL,
        CursorUp = "cursor_up" @ CURSOR_UP,
        CursorRight = "cursor_right" @ CURSOR_RIGHT,
        DeleteLine = "delete_line" @ DELETE_LINE,
        EnterBlinkMode = "enter_blink_mode" @ ENTER_BLINK_MODE,
        EnterBoldMode = "enter_bold_mode" @ ENTER_BOLD_MODE,
        EnterCaMode = "enter_ca_mode" @ ENTER_CA_MODE,
        EnterDimMode = "enter_dim_mode" @ ENTER_DIM_MODE,
        EnterItalicsMode = "enter_italics_mode" @ ENTER_ITALICS_MODE,
        EnterReverseMode = "enter_reverse_mode" @ ENTER_REVERSE_MODE,
        EnterSecureMode = "enter_secure_mode" @ ENTER_SECURE_MODE,
        EnterStandoutMode = "enter_standout_mode" @ ENTER_STANDOUT_MODE,
        EnterUnderlineMode = "enter_underline_mode" @ ENTER_UNDERLINE_MODE,
        EraseChars = "erase_chars" @ ERASE_CHARS,
        ExitAttributeMode = "exit_attribute_mode" @ EXIT_ATTRIBUTE_MODE,
        ExitCaMode = "exit_ca_mode" @ EXIT_CA_MODE,
        FromStatusLine = "from_status_line" @ FROM_STATUS_LINE,
        InsertLine = "insert_line" @ INSERT_LINE,
        KeypadLocal = "keypad_local" @ KEYPAD_LOCAL,
        KeypadXmit = "keypad_xmit" @ KEYPAD_XMIT,
        ParmDeleteLine = "parm_delete_line" @ PARM_DELETE_LINE,
        ParmDownCursor = "parm_down_cursor" @ PARM_DOWN_CURSOR,
        ParmInsertLine = "parm_insert_line" @ PARM_INSERT_LINE,
        ParmLeftCursor = "parm_left_cursor" @ PARM_LEFT_CURSOR,
        ParmRightCursor = "parm_right_cursor" @ PARM_RIGHT_CURSOR,
        ParmUpCursor = "parm_up_cursor" @ PARM_UP_CURSOR,
        SetABackground = "set_a_background" @ SET_A_BACKGROUND,
        SetAForeground = "set_a_foreground" @ SET_A_FOREGROUND,
        SetAttributes = "set_attributes" @ SET_ATTRIBUTES,
        SetLrMargin = "set_lr_margin" @ SET_LR_MARGIN,
        ToStatusLine = "to_status_line" @ TO_STATUS_LINE,
    }
    extension {
        ResetCursorStyle = "reset_cursor_style" / "Se",
        SetCursorStyle = "set_cursor_style" / "Ss",
        EnterStrikethroughMode = "enter_strikethrough_mode" / "smxx",
        SetRgbForeground = "set_rgb_foreground" / "setrgbf",
        SetRgbBackground = "set_rgb_background" / "setrgbb",
        SetCursorColor = "set_cursor_color" / "Cs",
        ResetCursorColor = "reset_cursor_color" / "Cr",
        SetUnderlineStyle = "set_underline_style" / "Smulx",
    }
}

impl Cap {
    /// How many capabilities there are.
    pub const COUNT: usize = Self::ALL.len();

    /// This capability's slot in an entry.
    pub(crate) const fn index(self) -> usize {
        self as usize
    }
}

macro_rules! keys {
    ($($key:ident = $stem:literal @ $cap:ident $(, $shifted:ident)?;)*) => {
        /// A special key an [`Entry`](crate::Entry) can hold the sequence
        /// of, with its shifted variant where terminfo describes one.
        ///
        /// The variants are terminfo's stems: [`KeyCap::Dc`] is `key_dc`
        /// (delete character), [`KeyCap::Ic`] `key_ic` (insert), and so on.
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub enum KeyCap {
            $(#[doc = concat!("`key_", $stem, "`.")] $key,)*
        }

        impl KeyCap {
            /// Every key, in declaration order.
            pub const ALL: &'static [KeyCap] = &[$(KeyCap::$key,)*];

            /// The bare key name: the capability is `key_<stem>`, its
            /// shifted form `key_s<stem>`.
            pub const fn stem(self) -> &'static str {
                match self {
                    $(KeyCap::$key => $stem,)*
                }
            }

            /// The capability's long name, `key_<stem>`.
            pub const fn name(self) -> &'static str {
                match self {
                    $(KeyCap::$key => concat!("key_", $stem),)*
                }
            }

            /// The shifted variant's long name, `key_s<stem>` -- spelled
            /// even for a key terminfo defines no shifted form of.
            pub const fn shifted_name(self) -> &'static str {
                match self {
                    $(KeyCap::$key => concat!("key_s", $stem),)*
                }
            }

            /// Where the database keeps the key's sequence.
            pub(crate) const fn standard(self) -> StrCap {
                match self {
                    $(KeyCap::$key => StrCap::$cap,)*
                }
            }

            /// Where the database keeps the shifted variant; `None` when
            /// terminfo has no shifted form of this key.
            pub(crate) const fn shifted(self) -> Option<StrCap> {
                match self {
                    $(KeyCap::$key => keys!(@shifted $($shifted)?),)*
                }
            }
        }
    };
    (@shifted) => { None };
    (@shifted $shifted:ident) => { Some(StrCap::$shifted) };
}

keys! {
    Backspace = "backspace" @ KEY_BACKSPACE;
    Beg = "beg" @ KEY_BEG, KEY_SBEG;
    Btab = "btab" @ KEY_BTAB;
    Clear = "clear" @ KEY_CLEAR;
    Dc = "dc" @ KEY_DC, KEY_SDC;
    End = "end" @ KEY_END, KEY_SEND;
    Find = "find" @ KEY_FIND, KEY_SFIND;
    Home = "home" @ KEY_HOME, KEY_SHOME;
    Ic = "ic" @ KEY_IC, KEY_SIC;
    Npage = "npage" @ KEY_NPAGE;
    Ppage = "ppage" @ KEY_PPAGE;
    Select = "select" @ KEY_SELECT;
    Suspend = "suspend" @ KEY_SUSPEND, KEY_SSUSPEND;
    Undo = "undo" @ KEY_UNDO, KEY_SUNDO;
    Left = "left" @ KEY_LEFT, KEY_SLEFT;
    Right = "right" @ KEY_RIGHT, KEY_SRIGHT;
}

impl KeyCap {
    /// How many special keys there are.
    pub const COUNT: usize = Self::ALL.len();

    /// This key's slot in an entry.
    pub(crate) const fn index(self) -> usize {
        self as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ALL` and the discriminants are two readings of one list.
    #[test]
    fn all_is_in_slot_order() {
        for (slot, cap) in Cap::ALL.iter().enumerate() {
            assert_eq!(cap.index(), slot, "{}", cap.name());
        }
        for (slot, key) in KeyCap::ALL.iter().enumerate() {
            assert_eq!(key.index(), slot, "{}", key.name());
        }
        assert_eq!(Cap::COUNT, 49);
        assert_eq!(KeyCap::COUNT, 16);
    }

    /// The extensions are the tail of the list, and only they have a short
    /// name.
    #[test]
    fn extensions_follow_the_standard_capabilities() {
        let first = Cap::ResetCursorStyle.index();
        assert_eq!(first, 41);
        for cap in Cap::ALL {
            let is_extension = cap.index() >= first;
            assert_eq!(cap.extension_name().is_some(), is_extension);
            assert_eq!(cap.standard().is_none(), is_extension);
        }
        assert_eq!(Cap::SetUnderlineStyle.extension_name(), Some("Smulx"));
    }

    /// The numbers unibilium gave these capabilities, less the start of its
    /// string range: what this table was derived from.
    #[test]
    fn positions_match_terminfo_order() {
        assert_eq!(StrCap::CARRIAGE_RETURN.index(), 88 - 86);
        assert_eq!(StrCap::SET_A_FOREGROUND.index(), 445 - 86);
        assert_eq!(StrCap::key_f(1).map(StrCap::index), Some(152 - 86));
        assert_eq!(StrCap::key_f(9).map(StrCap::index), Some(161 - 86));
        assert_eq!(StrCap::key_f(10).map(StrCap::index), Some(153 - 86));
        assert_eq!(StrCap::key_f(11).map(StrCap::index), Some(302 - 86));
        assert_eq!(StrCap::key_f(63).map(StrCap::index), Some(354 - 86));
        assert_eq!(StrCap::key_f(0), None);
        assert_eq!(StrCap::key_f(64), None);
        assert_eq!(BoolCap::BACK_COLOR_ERASE.index(), 29 - 1);
        assert_eq!(NumCap::MAX_COLORS.index(), 59 - 46);
        assert_eq!(NumCap::LINES.index(), 48 - 46);
        assert_eq!(NumCap::COLUMNS.index(), 46 - 46);
        assert_eq!(StrCap::from_index(413).map(StrCap::index), Some(413));
        assert_eq!(StrCap::from_index(414), None);
        assert_eq!(BoolCap::from_index(44), None);
        assert_eq!(NumCap::from_index(39), None);
    }

    #[test]
    fn key_names_follow_their_stems() {
        assert_eq!(KeyCap::Backspace.name(), "key_backspace");
        assert_eq!(KeyCap::Dc.shifted_name(), "key_sdc");
        assert_eq!(KeyCap::Btab.shifted(), None);
        assert_eq!(KeyCap::Left.shifted(), Some(StrCap::KEY_SLEFT));
    }
}
