#![forbid(unsafe_code)]

//! The CSI driver's fixed key tables.
//!
//! Upstream filled four mutable globals at first use through a `register_keys`
//! function of some 380 `register_*` calls, guarded by an "initialised" flag.
//! Nothing ever registered a key at runtime, so they are constants here.
//!
//! Ported from libtermkey, Copyright (c) 2007-2011 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libtermkey-LICENSE.txt.

use crate::key::{Modifiers, Sym};
use crate::keyinfo::KeyInfo;

/// Final bytes and SS3 commands live in 0x40..0x80, so the tables are indexed
/// by the byte less this.
pub(crate) const CSI_FINAL_BASE: u8 = 0x40;

/// How many `CSI N ~` function numbers are recognised.
pub(crate) const CSI_FUNC_COUNT: usize = 35;

const fn sym(sym: Sym) -> Option<KeyInfo> {
    Some(KeyInfo::sym(sym))
}

/// A numbered function key.
const fn func(number: u8) -> Option<KeyInfo> {
    Some(KeyInfo::function(number))
}

pub(crate) const fn slot(final_byte: u8) -> usize {
    (final_byte - CSI_FINAL_BASE) as usize
}

/// Keys named by a CSI final byte (`CSI A`), which double as SS3 commands
/// (`SS3 A`). Also reachable with modifiers as `CSI 1;<mod> A`.
pub(crate) static CSI_SS3: [Option<KeyInfo>; 64] = {
    let mut table = [None; 64];
    table[slot(b'A')] = sym(Sym::Up);
    table[slot(b'B')] = sym(Sym::Down);
    table[slot(b'C')] = sym(Sym::Right);
    table[slot(b'D')] = sym(Sym::Left);
    table[slot(b'E')] = sym(Sym::Begin);
    table[slot(b'F')] = sym(Sym::End);
    table[slot(b'H')] = sym(Sym::Home);
    table[slot(b'P')] = func(1);
    table[slot(b'Q')] = func(2);
    table[slot(b'R')] = func(3);
    table[slot(b'S')] = func(4);
    table[slot(b'Z')] = Some(KeyInfo::sym_with(Sym::Tab, Modifiers::SHIFT.bits()));
    table
};

/// Keypad keys, reachable only through SS3 (`SS3 p` is keypad 0). Kept apart
/// from `CSI_SS3` because the same bytes mean different keys there.
pub(crate) static SS3: [Option<KeyInfo>; 64] = {
    let mut table = [None; 64];
    table[slot(b'M')] = sym(Sym::KpEnter);
    table[slot(b'X')] = sym(Sym::KpEquals);
    table[slot(b'j')] = sym(Sym::KpMult);
    table[slot(b'k')] = sym(Sym::KpPlus);
    table[slot(b'l')] = sym(Sym::KpComma);
    table[slot(b'm')] = sym(Sym::KpMinus);
    table[slot(b'n')] = sym(Sym::KpPeriod);
    table[slot(b'o')] = sym(Sym::KpDiv);
    table[slot(b'p')] = sym(Sym::Kp0);
    table[slot(b'q')] = sym(Sym::Kp1);
    table[slot(b'r')] = sym(Sym::Kp2);
    table[slot(b's')] = sym(Sym::Kp3);
    table[slot(b't')] = sym(Sym::Kp4);
    table[slot(b'u')] = sym(Sym::Kp5);
    table[slot(b'v')] = sym(Sym::Kp6);
    table[slot(b'w')] = sym(Sym::Kp7);
    table[slot(b'x')] = sym(Sym::Kp8);
    table[slot(b'y')] = sym(Sym::Kp9);
    table
};

/// The plain character each keypad key stands for, reported instead of the
/// keypad symbol under [`Flags::CONVERTKP`](crate::Flags::CONVERTKP). Zero where there is none.
pub(crate) static SS3_KEYPAD_ALT: [u8; 64] = {
    let mut table = [0; 64];
    table[slot(b'X')] = b'=';
    table[slot(b'j')] = b'*';
    table[slot(b'k')] = b'+';
    table[slot(b'l')] = b',';
    table[slot(b'm')] = b'-';
    table[slot(b'n')] = b'.';
    table[slot(b'o')] = b'/';
    table[slot(b'p')] = b'0';
    table[slot(b'q')] = b'1';
    table[slot(b'r')] = b'2';
    table[slot(b's')] = b'3';
    table[slot(b't')] = b'4';
    table[slot(b'u')] = b'5';
    table[slot(b'v')] = b'6';
    table[slot(b'w')] = b'7';
    table[slot(b'x')] = b'8';
    table[slot(b'y')] = b'9';
    table
};

/// Keys named by number in `CSI N ~`.
pub(crate) static CSI_FUNCS: [Option<KeyInfo>; CSI_FUNC_COUNT] = {
    let mut table = [None; CSI_FUNC_COUNT];
    table[1] = sym(Sym::Find);
    table[2] = sym(Sym::Insert);
    table[3] = sym(Sym::Delete);
    table[4] = sym(Sym::Select);
    table[5] = sym(Sym::PageUp);
    table[6] = sym(Sym::PageDown);
    table[7] = sym(Sym::Home);
    table[8] = sym(Sym::End);
    // 11..34 are the function keys, with three gaps (9, 10, 16, 22, 27, 30)
    // where historical terminals disagreed; upstream leaves those unclaimed.
    table[11] = func(1);
    table[12] = func(2);
    table[13] = func(3);
    table[14] = func(4);
    table[15] = func(5);
    table[17] = func(6);
    table[18] = func(7);
    table[19] = func(8);
    table[20] = func(9);
    table[21] = func(10);
    table[23] = func(11);
    table[24] = func(12);
    table[25] = func(13);
    table[26] = func(14);
    table[28] = func(15);
    table[29] = func(16);
    table[31] = func(17);
    table[32] = func(18);
    table[33] = func(19);
    table[34] = func(20);
    table
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyinfo::Named;

    #[test]
    fn csi_finals_and_ss3_commands_name_different_keys() {
        assert_eq!(CSI_SS3[slot(b'A')], sym(Sym::Up));
        assert_eq!(CSI_SS3[slot(b'u')], None);
        assert_eq!(SS3[slot(b'u')], sym(Sym::Kp5));
        assert_eq!(SS3[slot(b'A')], None);
    }

    #[test]
    fn shift_tab_is_the_only_final_byte_carrying_a_modifier() {
        let with_mods: Vec<usize> = (0..64)
            .filter(|&i| CSI_SS3[i].is_some_and(|info| info.modifier_set != 0))
            .collect();
        assert_eq!(with_mods, [slot(b'Z')]);
        assert_eq!(
            CSI_SS3[slot(b'Z')].map(|info| info.key),
            Some(Named::Sym(Sym::Tab))
        );
    }

    #[test]
    fn function_keys_are_named_by_number() {
        assert_eq!(
            CSI_SS3[slot(b'P')].map(|info| info.key),
            Some(Named::Function(1))
        );
        assert_eq!(CSI_FUNCS[34], func(20));
    }

    #[test]
    fn the_gaps_in_the_numbered_keys_stay_unclaimed() {
        for gap in [0, 9, 10, 16, 22, 27, 30] {
            assert_eq!(CSI_FUNCS[gap], None, "CSI {gap} ~");
        }
    }

    #[test]
    fn keypad_enter_has_no_plain_character_but_the_digits_do() {
        assert_eq!(SS3_KEYPAD_ALT[slot(b'M')], 0);
        assert_eq!(SS3_KEYPAD_ALT[slot(b'p')], b'0');
        assert_eq!(SS3_KEYPAD_ALT[slot(b'y')], b'9');
    }
}
