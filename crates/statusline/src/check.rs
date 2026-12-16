//! Is a format valid?

#![forbid(unsafe_code)]

use core::fmt;

use crate::format::Item;

/// What is wrong with a format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Invalid {
    /// No item has this letter. `None` is the end of the format.
    Letter(Option<u8>),
    /// A `%{` that nothing closes.
    UnclosedExpression,
    /// A `%(` or `%#(` that nothing closes, or the other way around.
    Unbalanced,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Invalid::Letter(Some(letter)) => write!(f, "no item {:?}", char::from(*letter)),
            Invalid::Letter(None) => f.write_str("an item without a letter"),
            Invalid::UnclosedExpression => f.write_str("an expression that is not closed"),
            Invalid::Unbalanced => f.write_str("groups that are not balanced"),
        }
    }
}

/// What is open.
#[derive(PartialEq, Eq)]
enum Scope {
    Group,
    Highlight,
}

/// Check that `format` is valid, as far as that can be told without evaluating
/// its expressions.
pub fn check(format: &[u8]) -> Result<(), Invalid> {
    let mut open = Vec::new();
    let close = |open: &mut Vec<Scope>, scope: Scope| {
        (open.pop() == Some(scope))
            .then_some(())
            .ok_or(Invalid::Unbalanced)
    };
    let digits = |text: &[u8]| text.iter().take_while(|b| b.is_ascii_digit()).count();

    let mut rest = format;
    while let Some(at) = rest.iter().position(|&b| b == b'%') {
        rest = &rest[at + 1..];
        // What takes no widths.
        match *rest {
            [b'%' | b'<' | b'=', ..] => {
                rest = &rest[1..];
                continue;
            }
            [b')', ..] => {
                rest = &rest[1..];
                close(&mut open, Scope::Group)?;
                continue;
            }
            [b'#', b'(', ..] => {
                rest = &rest[2..];
                open.push(Scope::Highlight);
                continue;
            }
            [b'#', b')', ..] => {
                rest = &rest[2..];
                close(&mut open, Scope::Highlight)?;
                continue;
            }
            [b'#', ..] => {
                let name = rest[1..].iter().position(|&b| b == b'#');
                rest = name.map_or(&[], |len| &rest[len + 2..]);
                continue;
            }
            _ => {}
        }

        rest = rest.strip_prefix(b"-").unwrap_or(rest);
        rest = &rest[digits(rest)..];
        if rest.first() == Some(&b'*') {
            continue;
        }
        if let Some(after) = rest.strip_prefix(b".") {
            rest = &after[digits(after)..];
        }
        match *rest {
            [] => return Err(Invalid::Letter(None)),
            [b'(', ..] => {
                rest = &rest[1..];
                open.push(Scope::Group);
            }
            // The end of `%{%` `%}` is two characters.
            [b'{', b'%', b'}', ..] => return Err(Invalid::Letter(Some(b'}'))),
            [b'{', b'%', ..] => {
                let end = rest[2..].windows(2).position(|two| two == b"%}");
                rest = &rest[end.ok_or(Invalid::UnclosedExpression)? + 3..];
            }
            [b'{', ..] => {
                let end = rest.iter().position(|&b| b == b'}');
                rest = &rest[end.ok_or(Invalid::UnclosedExpression)?..];
            }
            // The ones that take no widths are nothing with them, but valid.
            [b'*' | b'$' | b'#' | b'<' | b'=' | b'T' | b'X' | b'@', ..] => {}
            [letter, ..] if Item::from_letter(letter).is_some() => {}
            [letter, ..] => return Err(Invalid::Letter(Some(letter))),
        }
    }
    if open.is_empty() {
        Ok(())
    } else {
        Err(Invalid::Unbalanced)
    }
}
