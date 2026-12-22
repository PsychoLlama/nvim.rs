//! One highlight group: what `:highlight` gave it, and where that came from.

#![forbid(unsafe_code)]

use core::ffi::CStr;
use core::fmt::Debug;

use attrtable::color::Spelling;
use cells::{HlAttrFlags, HlAttrs, RgbValue};

/// Where a setting came from: the editor's script context. A group keeps
/// two, so that `:verbose highlight` can name the script and line.
pub trait Origin: Copy + PartialEq + Debug {
    /// No script: what a group nobody has set carries.
    const NONE: Self;
    /// Whether `self` and `other` name the same script, whatever the line.
    fn same_script(&self, other: &Self) -> bool;
}

/// Which parts of a group were given explicitly, as opposed to by the
/// compiled-in defaults or a colour scheme's `init` run, which never
/// overwrite them.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Given {
    /// `cterm=`, `ctermfg=` or `ctermbg=`.
    pub cterm: bool,
    /// `gui=`, `guifg=`, `guibg=`, `guisp=` or `font=`.
    pub gui: bool,
    /// `:highlight link`.
    pub link: bool,
}

impl Given {
    /// Nothing given.
    pub const NONE: Self = Self {
        cterm: false,
        gui: false,
        link: false,
    };

    /// Whether anything was.
    pub fn any(self) -> bool {
        self.cterm || self.gui || self.link
    }
}

/// An RGB colour and how it was spelled. The spelling says whether it is
/// set at all, and lets `:highlight` print back `fg` or `Red` instead of
/// a number.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GuiColor {
    /// The colour; -1 for none.
    pub value: RgbValue,
    /// How it was given.
    pub spelling: Spelling,
}

impl GuiColor {
    /// Not given.
    pub const UNSET: Self = Self {
        value: -1,
        spelling: Spelling::Unset,
    };

    /// The colour, or -1 when none was given. A group is created with
    /// zeroes, so the value alone cannot say.
    pub fn resolved(self) -> RgbValue {
        if self.spelling == Spelling::Unset {
            -1
        } else {
            self.value
        }
    }
}

/// Information about one highlight group.
#[derive(Clone, PartialEq, Debug)]
pub struct Group<O> {
    /// The name as written.
    pub name: &'static CStr,
    /// The same name uppercased: the key groups are looked up by.
    pub name_u: &'static CStr,
    /// `:hi clear` was used, or the entry was created by a lookup and never
    /// given settings.
    pub cleared: bool,
    /// The number in the attribute table the group resolves to.
    pub attr: i32,
    /// The group this one links to, or 0.
    pub link: i32,
    /// The link `:hi default link` set; [`Group::clear`] restores it.
    pub deflink: i32,
    /// Which parts have been given explicitly.
    pub given: Given,
    /// Where the default link was set.
    pub deflink_origin: O,
    /// Where the group was last set.
    pub origin: O,
    /// `cterm=` attributes.
    pub cterm: HlAttrFlags,
    /// `ctermfg=` colour number plus one, 0 for unset.
    pub cterm_fg: i32,
    /// `ctermbg=` colour number plus one, 0 for unset.
    pub cterm_bg: i32,
    /// `bold` was set to reach a light colour on an 8-colour terminal, so a
    /// later `ctermfg=` has to take it away again.
    pub cterm_bold: bool,
    /// `gui=` attributes.
    pub gui: HlAttrFlags,
    /// `guifg=`.
    pub gui_fg: GuiColor,
    /// `guibg=`.
    pub gui_bg: GuiColor,
    /// `guisp=`.
    pub gui_sp: GuiColor,
    /// `blend=`, 0..=100, or -1 for unset.
    pub blend: i32,
    /// `font=`: the editor's index for the font, or -1 for unset.
    pub font: i32,
    /// For `@nested.group`, the id of `@nested`.
    pub parent: i32,
}

impl<O: Origin> Group<O> {
    /// The all-zero entry: what upstream's `CLEAR_POINTER` leaves behind, and
    /// not the same thing as a freshly added group (whose colours start at
    /// -1). The table's scratch entries are these.
    pub const ZEROED: Self = Self {
        name: c"",
        name_u: c"",
        cleared: false,
        attr: 0,
        link: 0,
        deflink: 0,
        given: Given::NONE,
        deflink_origin: O::NONE,
        origin: O::NONE,
        cterm: HlAttrFlags::NONE,
        cterm_fg: 0,
        cterm_bg: 0,
        cterm_bold: false,
        gui: HlAttrFlags::NONE,
        gui_fg: GuiColor {
            value: 0,
            spelling: Spelling::Name(0),
        },
        gui_bg: GuiColor {
            value: 0,
            spelling: Spelling::Name(0),
        },
        gui_sp: GuiColor {
            value: 0,
            spelling: Spelling::Name(0),
        },
        blend: 0,
        // Upstream's NULL `sg_font`; 0 would name a font.
        font: -1,
        parent: 0,
    };

    /// A group that exists but has no settings yet.
    pub(crate) fn new(name: &'static CStr, name_u: &'static CStr, parent: i32) -> Self {
        Self {
            name,
            name_u,
            cleared: true,
            gui_fg: GuiColor::UNSET,
            gui_bg: GuiColor::UNSET,
            gui_sp: GuiColor::UNSET,
            blend: -1,
            parent,
            ..Self::ZEROED
        }
    }

    /// Whether this is `Normal`, whose colours are the screen's.
    pub fn is_normal(&self) -> bool {
        self.name_u == c"NORMAL"
    }

    /// True if the group carries any highlighting of its own; `check_link`
    /// also counts an explicit `:highlight link`.
    pub fn has_settings(&self, check_link: bool) -> bool {
        !self.cleared
            && (self.attr != 0
                || self.cterm_fg != 0
                || self.cterm_bg != 0
                || self.gui_fg.spelling != Spelling::Unset
                || self.gui_bg.spelling != Spelling::Unset
                || self.gui_sp.spelling != Spelling::Unset
                || (check_link && self.given.link))
    }

    /// Forgets everything the group was given, keeping only its default
    /// link -- and where that link was set, so that `:verbose hi` still
    /// names it.
    pub fn clear(&mut self) {
        *self = Self {
            cleared: true,
            link: self.deflink,
            origin: self.deflink_origin,
            attr: 0,
            cterm: HlAttrFlags::NONE,
            cterm_bold: false,
            cterm_fg: 0,
            cterm_bg: 0,
            gui: HlAttrFlags::NONE,
            gui_fg: GuiColor::UNSET,
            gui_bg: GuiColor::UNSET,
            gui_sp: GuiColor::UNSET,
            blend: -1,
            font: -1,
            ..*self
        };
    }

    /// The attributes the group's settings describe, for the attribute
    /// table to number.
    pub fn attrs(&self) -> HlAttrs {
        HlAttrs {
            cterm_ae_attr: self.cterm,
            // `:highlight ctermfg=N` takes any number; upstream's
            // `(int16_t)` keeps the low 16 bits, and so does this.
            cterm_fg_color: low_16(self.cterm_fg),
            cterm_bg_color: low_16(self.cterm_bg),
            rgb_ae_attr: self.gui,
            rgb_fg_color: self.gui_fg.resolved(),
            rgb_bg_color: self.gui_bg.resolved(),
            rgb_sp_color: self.gui_sp.resolved(),
            hl_blend: self.blend,
            font: self.font,
            ..HlAttrs::NONE
        }
    }

    /// Re-reads `guifg=fg`-style colours after `Normal`'s moved: they are
    /// stored as spelled and resolved here.
    pub fn follow_normal(&mut self, normal_fg: RgbValue, normal_bg: RgbValue) {
        for color in [&mut self.gui_bg, &mut self.gui_fg, &mut self.gui_sp] {
            if color.spelling == Spelling::Foreground {
                color.value = normal_fg;
            } else if color.spelling == Spelling::Background {
                color.value = normal_bg;
            }
        }
    }

    /// `self` with the difference between `user` and `stl` applied: how a
    /// `User1`..`User9` item looks in a window that is not current, made
    /// from `StatusLineNC` (`self`), the `User` group and `StatusLine`.
    pub fn with_difference(mut self, user: &Self, stl: &Self) -> Self {
        self.link = 0;
        // An exclusive-or over the whole word, which is not a set
        // operation, so it goes through the bits.
        self.cterm =
            HlAttrFlags::from_bits(self.cterm.bits() ^ user.cterm.bits() ^ stl.cterm.bits());
        if user.cterm_fg != stl.cterm_fg {
            self.cterm_fg = user.cterm_fg;
        }
        if user.cterm_bg != stl.cterm_bg {
            self.cterm_bg = user.cterm_bg;
        }
        self.gui = HlAttrFlags::from_bits(self.gui.bits() ^ user.gui.bits() ^ stl.gui.bits());
        if user.gui_fg.value != stl.gui_fg.value {
            self.gui_fg.value = user.gui_fg.value;
        }
        if user.gui_bg.value != stl.gui_bg.value {
            self.gui_bg.value = user.gui_bg.value;
        }
        if user.gui_sp.value != stl.gui_sp.value {
            self.gui_sp.value = user.gui_sp.value;
        }
        self
    }
}

/// The low 16 bits of `n`, as C's `(int16_t)` keeps them.
fn low_16(n: i32) -> i16 {
    let low = u16::try_from(n & 0xffff).expect("masked to 16 bits");
    low.cast_signed()
}
