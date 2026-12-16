//! Highlight groups as the editor puts them into its table of attributes: how
//! a colour is listed the way it was given, the names of a terminal's colours,
//! links between groups, and what a UI with `ext_hlstate` is told.

#![cfg(not(miri))]

use crate::support::{Probe, Sandbox};
use neovim::highlight::{HlAttrs, clear_hl_tables, highlight_use_hlstate};
use neovim::highlight::{
    hl_add_url, hl_combine_attr, hl_get_syn_attr, hl_get_url, hl_inspect, syn_attr2entry,
};

#[test]
fn a_colour_is_listed_the_way_it_was_given() {
    let sandbox = Sandbox::globals();
    let fx = Probe::new(sandbox.editor());
    fx.run("highlight XColour guifg=seagreen4 guibg=#00FFaa guisp=fg");
    fx.check(
        "execute('highlight XColour')->split('xxx ')[-1]",
        "'guifg=SeaGreen4 guibg=#00ffaa guisp=fg'",
    );
    for (what, want) in [("fg", "'SeaGreen4'"), ("bg#", "'#00ffaa'"), ("sp", "'fg'")] {
        let ask = format!("synIDattr(hlID('XColour'), '{what}', 'gui')");
        fx.check(&ask, want);
    }
    fx.run("highlight clear XColour");
}

#[test]
fn a_terminal_colour_is_listed_by_number() {
    let sandbox = Sandbox::globals();
    let fx = Probe::new(sandbox.editor());
    let listed = "execute('highlight XNumber')->split('xxx ')[-1]";
    fx.run("highlight XNumber ctermfg=LightBlue ctermbg=darkred");
    fx.check(listed, "'ctermfg=81 ctermbg=1'");
    fx.run("highlight XNumber ctermfg=NONE");
    fx.check(listed, "'ctermbg=1'");
    fx.check_error(
        "highlight XNumber ctermfg=Blu",
        "E421: Color name or number not recognized: ctermfg=Blu",
    );
    fx.run("highlight clear XNumber");
}

/// The parts of a combination are named, until the table is cleared and every
/// number with it.
#[test]
fn a_combination_is_told_as_its_parts() {
    let sandbox = Sandbox::globals();
    let fx = Probe::new(sandbox.editor());
    fx.run("highlight XUnder guifg=Red | highlight XOver guibg=Blue");
    let id = |name: &str| fx.eval(&format!("hlID('{name}')")).parse().unwrap();
    let make = || {
        let red = HlAttrs {
            rgb_fg_color: 0xff0000,
            ..HlAttrs::NONE
        };
        let blue = HlAttrs {
            rgb_bg_color: 0x0000ff,
            ..HlAttrs::NONE
        };
        let under = hl_get_syn_attr(0, id("XUnder"), red);
        hl_combine_attr(under, hl_get_syn_attr(0, id("XOver"), blue))
    };
    let attrs = syn_attr2entry(make());
    assert_eq!((attrs.rgb_fg_color, attrs.rgb_bg_color), (0xff0000, 0xff));
    // Nobody asked to be told.
    assert!(hl_inspect(make()).is_empty());

    assert!(highlight_use_hlstate());
    assert!(!highlight_use_hlstate());
    assert_eq!(hl_inspect(make()).len(), 2);

    let linked = syn_attr2entry(hl_add_url(make(), c"https://a"));
    let url = hl_get_url(linked.url).expect("just added");
    assert_eq!(url.as_bytes(), b"https://a");
    clear_hl_tables(true);
    assert!(hl_get_url(linked.url).is_none());
    assert_eq!(hl_get_syn_attr(0, 1, HlAttrs::NONE), 0);
    fx.run("highlight clear XUnder | highlight clear XOver");
}
