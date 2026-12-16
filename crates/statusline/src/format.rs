//! The letters and numbers of a format.

#![forbid(unsafe_code)]

/// An item that says something about a window or its buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    /// `%f`: the file name, as it was typed.
    Name,
    /// `%F`: the file name, in full.
    FullName,
    /// `%t`: the file name's last component.
    Tail,
    /// `%c`: the cursor's byte column.
    Column,
    /// `%v`: the cursor's screen column.
    ScreenColumn,
    /// `%V`: the screen column, shown only when it differs from the byte column.
    OtherScreenColumn,
    /// `%l`: the cursor's line number.
    Line,
    /// `%L`: how many lines the buffer has.
    LineCount,
    /// `%n`: the buffer number.
    Buffer,
    /// `%k`: the value of `'keymap'`.
    Keymap,
    /// `%o`: the cursor's byte offset in the buffer.
    Offset,
    /// `%O`: [`Offset`](Item::Offset) in hexadecimal.
    OffsetHex,
    /// `%b`: the byte under the cursor.
    Char,
    /// `%B`: [`Char`](Item::Char) in hexadecimal.
    CharHex,
    /// `%r`: `[RO]` when the buffer is `'readonly'`.
    ReadOnly,
    /// `%R`: [`ReadOnly`](Item::ReadOnly), abbreviated.
    ReadOnlyShort,
    /// `%h`: `[Help]` in a help buffer.
    Help,
    /// `%H`: [`Help`](Item::Help), abbreviated.
    HelpShort,
    /// `%y`: `'filetype'`, in brackets.
    FileType,
    /// `%Y`: `'filetype'`, upper-cased and bare.
    FileTypeShort,
    /// `%w`: `[Preview]` in the preview window.
    Preview,
    /// `%W`: [`Preview`](Item::Preview), abbreviated.
    PreviewShort,
    /// `%m`: `[+]` when the buffer is changed.
    Modified,
    /// `%M`: [`Modified`](Item::Modified) without the brackets.
    ModifiedShort,
    /// `%q`: `[Quickfix List]` or `[Location List]`.
    Quickfix,
    /// `%p`: how far down the buffer the cursor is.
    Percentage,
    /// `%P`: how much of the buffer the window shows.
    Position,
    /// `%a`: `(file N of M)` for the argument list.
    Argument,
    /// `%N`: the page number, for `'printheader'`.
    Page,
    /// `%S`: the pending command, as `'showcmd'` draws it.
    PendingCommand,
    /// `%C`: the fold column.
    FoldColumn,
    /// `%s`: the sign column.
    SignColumn,
}

impl Item {
    /// The item `letter` stands for.
    pub(crate) fn from_letter(letter: u8) -> Option<Item> {
        Some(match letter {
            b'f' => Item::Name,
            b'F' => Item::FullName,
            b't' => Item::Tail,
            b'c' => Item::Column,
            b'v' => Item::ScreenColumn,
            b'V' => Item::OtherScreenColumn,
            b'l' => Item::Line,
            b'L' => Item::LineCount,
            b'n' => Item::Buffer,
            b'k' => Item::Keymap,
            b'o' => Item::Offset,
            b'O' => Item::OffsetHex,
            b'b' => Item::Char,
            b'B' => Item::CharHex,
            b'r' => Item::ReadOnly,
            b'R' => Item::ReadOnlyShort,
            b'h' => Item::Help,
            b'H' => Item::HelpShort,
            b'y' => Item::FileType,
            b'Y' => Item::FileTypeShort,
            b'w' => Item::Preview,
            b'W' => Item::PreviewShort,
            b'm' => Item::Modified,
            b'M' => Item::ModifiedShort,
            b'q' => Item::Quickfix,
            b'p' => Item::Percentage,
            b'P' => Item::Position,
            b'a' => Item::Argument,
            b'N' => Item::Page,
            b'S' => Item::PendingCommand,
            b'C' => Item::FoldColumn,
            b's' => Item::SignColumn,
            _ => return None,
        })
    }
}

/// The greatest width of an item that does not give one.
const DEFAULT_MAX: usize = 9999;

/// The greatest width of an item that gives 0, or one no `int` holds.
const FALLBACK_MAX: usize = 50;

/// The widths in front of an item's letter: `0`, `-`, a number, and another
/// after a dot. For some items the first number means something else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Widths {
    /// Put zeros in front of a number, not blanks.
    pub(crate) zeros: bool,
    /// Put what it lacks in width behind it.
    pub(crate) left: bool,
    pub(crate) min: usize,
    pub(crate) max: usize,
}

impl Widths {
    /// Read up to the dot, from `at` on.
    pub(crate) fn read(format: &[u8], at: &mut usize) -> Widths {
        let zeros = skip(format, at, b'0');
        let left = skip(format, at, b'-');
        Widths {
            zeros,
            left,
            min: number(format, at).flatten().unwrap_or(0),
            max: DEFAULT_MAX,
        }
    }

    /// Read the dot and the number after it, if they are there.
    pub(crate) fn read_max(&mut self, format: &[u8], at: &mut usize) {
        if skip(format, at, b'.')
            && let Some(max) = number(format, at)
        {
            self.max = max.filter(|&max| max > 0).unwrap_or(FALLBACK_MAX);
        }
    }

    /// The first number, for an item that it is an argument of.
    pub(crate) fn argument(&self) -> i32 {
        i32::try_from(self.min).expect("only a number that fits is read")
    }
}

/// Step over `byte` if it is there.
fn skip(format: &[u8], at: &mut usize, byte: u8) -> bool {
    let there = format.get(*at) == Some(&byte);
    *at += usize::from(there);
    there
}

/// Read a number. `None` when there is none, and `Some(None)` when it is too
/// large for an `i32`.
fn number(format: &[u8], at: &mut usize) -> Option<Option<usize>> {
    let digits = format[*at..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count();
    let text = format
        .get(*at..*at + digits)
        .filter(|text| !text.is_empty())?;
    *at += digits;
    Some(decimal(text).and_then(|number| usize::try_from(number).ok()))
}

/// The number `digits` spells, if an `i32` holds it. They are all digits.
pub(crate) fn decimal(digits: &[u8]) -> Option<i32> {
    digits.iter().try_fold(0_i32, |number, b| {
        number.checked_mul(10)?.checked_add(i32::from(b - b'0'))
    })
}

/// `number` as an item prints it. One that is wider than `widths.max` loses
/// digits at the end, and says how many after a `>`: 14532 in four cells is
/// `14>3`.
pub(crate) fn print_number(
    number: u32,
    hexadecimal: bool,
    dash: bool,
    widths: &Widths,
    room: usize,
) -> String {
    let base = if hexadecimal { 16 } else { 10 };
    let digits = |number: u32| {
        if hexadecimal {
            format!("{number:X}")
        } else {
            number.to_string()
        }
    };
    let sign = if dash { "-" } else { "" };
    let printed = digits(number);
    let width = printed.len() + sign.len();
    if width > widths.max {
        let lost = width + 2 - widths.max;
        let left = (0..lost).fold(number, |number, _| number / base);
        let lost = u32::try_from(lost).expect("fewer than a number has digits");
        return format!("{sign}{}>{}", digits(left), digits(lost));
    }

    // The dash counts towards a width on the right. On the left it makes the
    // width one more instead of one less, as upstream has it.
    let min = if widths.left {
        widths.min + sign.len()
    } else {
        widths.min.saturating_sub(sign.len())
    };
    let min = min.min(room);
    match (widths.left, widths.zeros) {
        (true, _) => format!("{sign}{printed:<min$}"),
        (false, true) => format!("{sign}{printed:0>min$}"),
        (false, false) => format!("{sign}{printed:>min$}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn widths(format: &str) -> (Widths, usize) {
        let mut at = 0;
        let mut widths = Widths::read(format.as_bytes(), &mut at);
        widths.read_max(format.as_bytes(), &mut at);
        (widths, at)
    }

    #[test]
    fn widths_are_read_in_order() {
        let (read, at) = widths("0-12.34x");
        assert!(read.zeros && read.left);
        assert_eq!((read.min, read.max, at), (12, 34, 7));
        let (read, at) = widths("7f");
        assert!(!read.zeros && !read.left);
        assert_eq!((read.min, read.max, at), (7, DEFAULT_MAX, 1));
    }

    #[test]
    fn a_number_that_is_too_large_is_none() {
        assert_eq!(widths("2147483647f").0.min, 2_147_483_647);
        assert_eq!(widths("2147483648f").0.min, 0);
        assert_eq!(widths("12345678901234567890f").0.min, 0);
        for format in [".0f", ".2147483648f"] {
            assert_eq!(widths(format).0.max, FALLBACK_MAX, "{format}");
        }
        assert_eq!(widths(".f").0.max, DEFAULT_MAX);
    }

    #[test]
    fn numbers_print_in_their_width() {
        let print = |number, dash, format: &str| {
            let hexadecimal = format.ends_with('x');
            print_number(number, hexadecimal, dash, &widths(format).0, 20)
        };
        assert_eq!(print(42, false, "4d"), "  42");
        assert_eq!(print(42, false, "04d"), "0042");
        assert_eq!(print(42, false, "-4d"), "42  ");
        assert_eq!(print(42, false, "0-4d"), "42  ");
        assert_eq!(print(255, false, "04x"), "00FF");
        assert_eq!(print(14532, false, ".4d"), "14>3");
        assert_eq!(print(7, true, "3d"), "- 7");
        assert_eq!(print(7, true, "d"), "-7");
        assert_eq!(print(7, true, "-3d"), "-7   ");
        assert_eq!(print(7, false, "99999d").len(), 20);
    }
}
