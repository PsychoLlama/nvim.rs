//! The builtin groups: the ones the editor's own screen is drawn with, by
//! number (`HLF_*`, upstream's names) and by name ([`HLF_NAMES`]).

#![forbid(unsafe_code)]

use core::ffi::CStr;

/// Index into `HIGHLIGHT_ATTR[]`: the builtin UI highlight groups.
///
/// The names the indices resolve to are in `HLF_NAMES`; the two must stay
/// in step. `HLF_COUNT` is the length of both.
/// no UI highlight active
pub const HLF_NONE: i32 = 0;
/// `SpecialKey`: Meta & special keys listed with ":map", text that is displayed different from what it is
pub const HLF_8: i32 = 1;
/// `EndOfBuffer`: after the last line in the buffer
pub const HLF_EOB: i32 = 2;
/// `NonText`: @ characters at end of screen, characters that don't really exist in the text
pub const HLF_AT: i32 = 4;
/// `Directory`: directories in CTRL-D listing
pub const HLF_D: i32 = 5;
/// `ErrorMsg`: error messages
pub const HLF_E: i32 = 6;
/// `IncSearch`: incremental search
pub const HLF_I: i32 = 7;
/// `Search`: last search string
pub const HLF_L: i32 = 8;
/// `CurSearch`: current search match
pub const HLF_LC: i32 = 9;
/// `MoreMsg`: "--More--" message
pub const HLF_M: i32 = 10;
/// `ModeMsg`: Mode (e.g., "-- INSERT --")
pub const HLF_CM: i32 = 11;
/// `LineNr`: line number for ":number" and ":#" commands
pub const HLF_N: i32 = 12;
/// `LineNrAbove`: LineNrAbove
pub const HLF_LNA: i32 = 13;
/// `LineNrBelow`: LineNrBelow
pub const HLF_LNB: i32 = 14;
/// `CursorLineNr`: current line number when 'cursorline' is set
pub const HLF_CLN: i32 = 15;
/// `CursorLineSign`: current line sign column
pub const HLF_CLS: i32 = 16;
/// `CursorLineFold`: current line fold
pub const HLF_CLF: i32 = 17;
/// `Question`: return to continue message and yes/no questions
pub const HLF_R: i32 = 18;
/// `StatusLine`: status lines
pub const HLF_S: i32 = 19;
/// `StatusLineNC`: status lines of not-current windows
pub const HLF_SNC: i32 = 20;
/// `WinSeparator`: window split separators
pub const HLF_C: i32 = 21;
/// `Title`: Titles for output from ":set all", ":autocmd" etc.
pub const HLF_T: i32 = 23;
/// `Visual`: Visual mode
pub const HLF_V: i32 = 24;
/// `WarningMsg`: warning messages
pub const HLF_W: i32 = 26;
/// `WildMenu`: Wildmenu highlight
pub const HLF_WM: i32 = 27;
/// `Folded`: Folded line
pub const HLF_FL: i32 = 28;
/// `FoldColumn`: Fold column
pub const HLF_FC: i32 = 29;
/// `DiffAdd`: Added diff line
pub const HLF_ADD: i32 = 30;
/// `DiffChange`: Changed diff line
pub const HLF_CHD: i32 = 31;
/// `DiffDelete`: Deleted diff line
pub const HLF_DED: i32 = 32;
/// `DiffText`: Text Changed in diff line
pub const HLF_TXD: i32 = 33;
/// `DiffTextAdd`: Text Added in changed diff line
pub const HLF_TXA: i32 = 34;
/// `SignColumn`: Sign column
pub const HLF_SC: i32 = 35;
/// Concealed text
pub const HLF_CONCEAL: i32 = 36;
/// `SpellBad`: SpellBad
pub const HLF_SPB: i32 = 37;
/// `SpellCap`: SpellCap
pub const HLF_SPC: i32 = 38;
/// `SpellRare`: SpellRare
pub const HLF_SPR: i32 = 39;
/// `SpellLocal`: SpellLocal
pub const HLF_SPL: i32 = 40;
/// `Pmenu`: popup menu normal item
pub const HLF_PNI: i32 = 41;
/// `PmenuSel`: popup menu selected item
pub const HLF_PSI: i32 = 42;
/// `PmenuMatch`: popup menu matched text in normal item
pub const HLF_PMNI: i32 = 43;
/// `PmenuMatchSel`: popup menu matched text in selected item
pub const HLF_PMSI: i32 = 44;
/// `PmenuKind`: popup menu normal item "kind"
pub const HLF_PNK: i32 = 45;
/// `PmenuKindSel`: popup menu selected item "kind"
pub const HLF_PSK: i32 = 46;
/// `PmenuExtra`: popup menu normal item "menu" (extra text)
pub const HLF_PNX: i32 = 47;
/// `PmenuExtraSel`: popup menu selected item "menu" (extra text)
pub const HLF_PSX: i32 = 48;
/// `PmenuSbar`: popup menu scrollbar
pub const HLF_PSB: i32 = 49;
/// `PmenuThumb`: popup menu scrollbar thumb
pub const HLF_PST: i32 = 50;
/// `PmenuBorder`: popup menu border
pub const HLF_PBR: i32 = 51;
/// `TabLine`: tabpage line
pub const HLF_TP: i32 = 52;
/// `TabLineSel`: tabpage line selected
pub const HLF_TPS: i32 = 53;
/// `TabLineFill`: tabpage line filler
pub const HLF_TPF: i32 = 54;
/// `CursorColumn`: 'cursorcolumn'
pub const HLF_CUC: i32 = 55;
/// `CursorLine`: 'cursorline'
pub const HLF_CUL: i32 = 56;
/// `ColorColumn`: 'colorcolumn'
pub const HLF_MC: i32 = 57;
/// `QuickFixLine`: selected quickfix line
pub const HLF_QFL: i32 = 58;
/// `Whitespace`: Whitespace
pub const HLF_0: i32 = 59;
/// `NormalNC`: NormalNC: Normal text in non-current windows
pub const HLF_INACTIVE: i32 = 60;
/// `MsgSeparator`: message separator line
pub const HLF_MSGSEP: i32 = 61;
/// `NormalFloat`: Floating window
pub const HLF_NFLOAT: i32 = 62;
/// `MsgArea`: Message area
pub const HLF_MSG: i32 = 63;
/// `FloatBorder`: Floating window border
pub const HLF_BORDER: i32 = 64;
/// `WinBar`: Window bars
pub const HLF_WBR: i32 = 65;
/// `WinBarNC`: Window bars of not-current windows
pub const HLF_WBRNC: i32 = 66;
/// `FloatTitle`: Float Border Title
pub const HLF_BTITLE: i32 = 68;
/// `FloatFooter`: Float Border Footer
pub const HLF_BFOOTER: i32 = 69;
/// `StderrMsg`: stderr messages (from shell)
pub const HLF_SE: i32 = 72;
/// `StdoutMsg`: stdout messages (from shell)
pub const HLF_SO: i32 = 73;
/// One past the last group.
pub const HLF_COUNT: i32 = 76;

/// The group each `HLF_*` index names.
///
/// Index 0 (`HLF_NONE`) is the empty name: the sentinel is not a group
/// (upstream's NULL there, which its readers turn into an empty string).
pub static HLF_NAMES: [&CStr; HLF_COUNT as usize] = [
    c"",
    c"SpecialKey",
    c"EndOfBuffer",
    c"TermCursor",
    c"NonText",
    c"Directory",
    c"ErrorMsg",
    c"IncSearch",
    c"Search",
    c"CurSearch",
    c"MoreMsg",
    c"ModeMsg",
    c"LineNr",
    c"LineNrAbove",
    c"LineNrBelow",
    c"CursorLineNr",
    c"CursorLineSign",
    c"CursorLineFold",
    c"Question",
    c"StatusLine",
    c"StatusLineNC",
    c"WinSeparator",
    c"VertSplit",
    c"Title",
    c"Visual",
    c"VisualNC",
    c"WarningMsg",
    c"WildMenu",
    c"Folded",
    c"FoldColumn",
    c"DiffAdd",
    c"DiffChange",
    c"DiffDelete",
    c"DiffText",
    c"DiffTextAdd",
    c"SignColumn",
    c"Conceal",
    c"SpellBad",
    c"SpellCap",
    c"SpellRare",
    c"SpellLocal",
    c"Pmenu",
    c"PmenuSel",
    c"PmenuMatch",
    c"PmenuMatchSel",
    c"PmenuKind",
    c"PmenuKindSel",
    c"PmenuExtra",
    c"PmenuExtraSel",
    c"PmenuSbar",
    c"PmenuThumb",
    c"PmenuBorder",
    c"TabLine",
    c"TabLineSel",
    c"TabLineFill",
    c"CursorColumn",
    c"CursorLine",
    c"ColorColumn",
    c"QuickFixLine",
    c"Whitespace",
    c"NormalNC",
    c"MsgSeparator",
    c"NormalFloat",
    c"MsgArea",
    c"FloatBorder",
    c"WinBar",
    c"WinBarNC",
    c"Cursor",
    c"FloatTitle",
    c"FloatFooter",
    c"StatusLineTerm",
    c"StatusLineTermNC",
    c"StderrMsg",
    c"StdoutMsg",
    c"OkMsg",
    c"PreInsert",
];
