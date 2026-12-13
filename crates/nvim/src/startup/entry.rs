//! Process entry, and the order the startup does things in.
//!
//! [`run`] is the sequence itself. It reads as a list of phases because
//! that is what it is, and the ordering between them is load-bearing:
//! options before buffers, buffers before windows, windows before the UI,
//! the UI before `VimEnter`. The `time_msg_at` calls between the phases are
//! the seams `--startuptime` reports.

#![forbid(unsafe_code)]

use crate::arglist::ArgListId;
use crate::autocmd::defs::AutoEvent;
use crate::env::appname_is_valid;
use crate::eval::vars::vim_var_bytes;
use crate::mcursor::mc_init;
use crate::memory::ThinCString;
use crate::os::env::process_id;
use crate::startup::args::has_stdin;
use crate::types::Key;
use crate::winlayer::Buf;
use core::ffi::{CStr, c_int};
use eventloop::queue::ChildQueue;
use std::ffi::CString;
use uv::{UV_NAMED_PIPE, UV_TCP, uv_guess_handle};

use crate::api::ui::remote_ui_wait_for_attach;
use crate::arglist::alist_count;
use crate::autocmd::{autocmd_init, fire_autocmds};
use crate::buffer::do_autochdir;
use crate::channel::defs::CallbackReader;
use crate::channel::{channel_from_stdio, channel_init, channel_teardown};
use crate::debugger::state::DEBUG_BREAK_LEVEL;
use crate::diff::diff_win_options;
use crate::drawscreen::state::{CMDLINE_ROW, REDRAWING_DISABLED};
use crate::drawscreen::{
    UPD_NOT_VALID, UPD_VALID, default_grid_alloc, redraw_all_later, redraw_later, screenclear,
};
use crate::eval::typval::tv_list_alloc;
use crate::eval::vars::{
    get_vim_var_list_handle, set_reg_var, set_vim_var_list, set_vim_var_nr, set_vim_var_string,
    vim_var_string,
};
use crate::eval::{eval_has_provider, eval_init, set_argv_var, timer_teardown};
use crate::event::r#loop::close_main_loop;
use crate::event::proc::{job_control_close, job_control_init, proc_teardown};
use crate::ex_docmd::{do_cmdline_cmd, filetype_maybe_enable, filetype_plugin_enable};
use crate::ex_getln::cmdline_init;
use crate::fileio::shorten_fnames;
use crate::highlight::highlight_init;
use crate::highlight_group::init_highlight;
use crate::input::state::SCRIPTOUT;
use crate::input::{open_scriptin, stuff_readbuf_char};
use crate::keycodes::KE_NOP;
use crate::log::{LOGLVL_DBG, LOGLVL_INF, log_init, logmsg};
use crate::lua::executor::nlua_call_typval;
use crate::lua::executor::{nlua_exec_file, nlua_init, nlua_init_defaults, nlua_run_script};
use crate::mark::setpcmark;
use crate::memline::list_swap_files;
use crate::message::msg_put_ascii;
use crate::message::state::{MSG_DIDOUT, MSG_ROW, MSG_SCROLL, NO_WAIT_RETURN};
use crate::mouse::setmouse;
use crate::r#move::update_topline;
use crate::msgpack_rpc::server::{server_init, server_teardown};
use crate::normal::{check_scrollbind, normal_enter};
use crate::option::vars::{CB_FLAGS, P_LPL, P_SHADA, P_UC, P_UT, p_ch};
use crate::option::{set_init_1, set_init_2, set_init_3, set_init_tablocal};
use crate::os::cshim::{gettext, unbuffer_c_stdout, write_c_stderr};
use crate::os::env::{env_init, init_homedir, os_hint_priority};
use crate::os::fs::CFile;
use crate::os::lang::{init_locale, set_lang_var};
use crate::os::signal::{signal_init, signal_teardown};
use crate::os::time::os_realtime;
use crate::profile::time_msg_at;
use crate::quickfix::{qf_init_stack, qf_jump_to_current};
use crate::register::get_default_register_name;
use crate::runtime::{estack_init, load_plugins};
use crate::shada::shada_read_everything;
use crate::startup::args::{
    check_and_set_isatty, command_line_scan, edit_stdin, init_path, init_startuptime,
    set_window_layout,
};
use crate::startup::buffers::{
    create_windows, edit_buffers, handle_quickfix, handle_tag, read_stdin, set_argf_var,
};
use crate::startup::config::{exe_commands, exe_pre_commands, source_startup_scripts};
use crate::startup::exit::{getout, os_exit};
use crate::startup::out_of_memory::take_reserve;
use crate::startup::panic_hook::install_panic_hook;
use crate::startup::remote::remote_request;
use crate::startup::usage::{mainerr, print_mainerr};
use crate::startup::{
    APPENDBIN, ARGV0, EDIT_QF, EDIT_STDIN, EMBEDDED_MODE, ERR_ARG_MISSING, HEADLESS_MODE,
    MainParams, NO_BUFFERS, OPT_CB_FLAG_UNNAMED, OPT_CB_FLAG_UNNAMEDPLUS, RECOVERYMODE,
    SILENT_MODE, STDERR_ISATTY, STDIN_ISATTY, STDOUT_ISATTY, UI_CLIENT_CHANNEL_ID,
    UI_CLIENT_FORWARD_STDIN, WRITEBIN, starting,
};
use crate::state::mode::RESTART_EDIT;
use crate::syntax::syn_maybe_enable;
use crate::terminal::{terminal_init, terminal_teardown};
use crate::types::TypVal;
use crate::types::{OptInt, VarNumber, Vv};
use crate::ui::state::{RESIZE_EVENTS, ROWS};
use crate::ui::{do_autocmd_uienter_all, ui_init};
use crate::ui_client::{ui_client_run, ui_client_start_server};
use crate::ui_compositor::ui_comp_syn_init;
use crate::window::{win_alloc_first, win_init_size, win_new_screensize};
use crate::winlayer::{Win, first_window, windows};

/// Bring up the event loop and everything that hangs off it.
///
/// Exported (`harness.rs`): the unit tests build an editor without a `main`.
pub fn event_init() {
    eventloop::init();
    job_control_init();
    env_init();
    RESIZE_EVENTS.set(Some(ChildQueue::of_main_loop()));
    autocmd_init();
    signal_init();
    channel_init();
    terminal_init();
    ui_init();
    time_msg_at(c"event init");
}

/// Take the event loop back down, in the reverse order.
///
/// Answers whether it came down cleanly; [`os_exit`] turns a `false` into a
/// non-zero exit status.
pub(crate) fn event_teardown() -> bool {
    if !eventloop::is_up() {
        // Never came up; there is nothing to drain.
        return true;
    }
    // Drain what is already queued before pulling the loop out.
    eventloop::drain();
    server_teardown();
    channel_teardown();
    proc_teardown();
    timer_teardown();
    signal_teardown();
    terminal_teardown();
    job_control_close();
    close_main_loop()
}

/// The initialisation that has to happen before the command line is even
/// looked at: the option defaults, the first window, the runtime paths.
/// `clean` is `--clean`, which has to be known before any config is read.
///
/// Exported (`harness.rs`): the unit tests build an editor without a `main`.
pub fn early_init(clean: bool) {
    os_hint_priority();
    estack_init();
    cmdline_init();
    eval_init();
    set_vim_var_nr(Vv::Starttime, os_realtime());

    init_path(ARGV0.get().unwrap_or(c"nvim"));
    highlight_init();
    mc_init();
    time_msg_at(c"early init");

    init_locale();
    set_init_tablocal();
    win_alloc_first();
    time_msg_at(c"init first window");

    init_homedir();
    set_init_1(clean);
    log_init();
    time_msg_at(c"inits 1");

    set_lang_var();
    qf_init_stack();
}

/// The startup, in order, over the process's command line.
///
/// Never returns: it ends in `normal_enter`, which is the editor's main
/// loop, or in one of the exits along the way.
pub(crate) fn run(argv: Vec<CString>) -> c_int {
    let mut params = read_command_line(argv);

    // The first file argument decides whether `-r` lists the swap files or
    // recovers one.
    let has_fname = alist_count(ArgListId::GLOBAL) > 0;
    if RECOVERYMODE.get() && !has_fname {
        // `-r` with no file only lists the swap files.
        HEADLESS_MODE.set(true);
    }

    let has_term = STDIN_ISATTY.get() || STDOUT_ISATTY.get() || STDERR_ISATTY.get();
    let use_builtin_ui =
        has_term && !HEADLESS_MODE.get() && !EMBEDDED_MODE.get() && !SILENT_MODE.get();
    hand_over_to_ui_client(&mut params, use_builtin_ui);

    if let Err(reason) = server_init(params.listen_addr.as_deref()) {
        mainerr(&reason, None, None);
    }
    time_msg_at(c"expanding arguments");

    init_screen(&mut params);

    // `--embed` without `--headless`: the client attaches a UI, and the
    // startup waits for it so the first redraw has somewhere to go.
    let use_remote_ui = EMBEDDED_MODE.get() && !HEADLESS_MODE.get();
    if use_remote_ui {
        if !params.stdio_rpc {
            let addr = vim_var_bytes(Vv::Servername);
            write_c_stderr(
                &[
                    format!(
                        "Nvim server (pid: {}) waiting for UI, listening on: \"",
                        process_id()
                    )
                    .as_bytes(),
                    &addr,
                    b"\"\n",
                ]
                .concat(),
            );
        }
        time_msg_at(c"waiting for UI");
        remote_ui_wait_for_attach();
        time_msg_at(c"done waiting for UI");
        first_win().set_w_prev_height(first_win().w_height());
    }

    starting.set(NO_BUFFERS);
    screenclear();
    win_new_screensize();
    time_msg_at(c"clear screen");

    open_script_files(&mut params);
    load_config(&mut params);

    if RECOVERYMODE.get() && !has_fname {
        // `-r` with no file: list the swap files and leave.
        let names = tv_list_alloc(0);
        list_swap_files(&mut names.edit());
        let args = [TypVal::list(Some(names))];
        nlua_call_typval("vim._core.swapfile", "list_swaps", &args, None);
        os_exit(0);
    }

    load_saved_state(&params);
    open_buffers(&mut params);
    enter_editor(use_remote_ui);

    if let Some(lua_script) = params.lua_script.as_deref() {
        run_lua_script(lua_script);
    } else if SILENT_MODE.get() {
        run_silent_mode(&params);
    }

    if params.exmode {
        // Interactive Ex mode (`-e`/`-E`): the command-line window REPL.
        let _ = do_cmdline_cmd(c"exmode");
    }

    time_msg_at(c"before starting main loop");
    logmsg!(LOGLVL_INF, c"main", 689, "starting main loop");

    // Never returns.
    normal_enter();
    0
}

/// The first phase: `argv[0]`, `-ll`, the arguments scanned into the
/// startup's parameters, the event loop, the early options and the Lua
/// interpreter, and an `--embed` process's RPC channel.
fn read_command_line(argv: Vec<CString>) -> MainParams {
    // `argv[0]` is asked for by the error messages until the process ends.
    let name = argv
        .first()
        .map(|name| &*Box::leak(name.clone().into_boxed_c_str()));
    ARGV0.set(name);
    if !appname_is_valid() {
        write_c_stderr(b"$NVIM_APPNAME must be a name or relative path.\n");
        std::process::exit(1);
    }

    // `-ll` is handled before anything else: it is a bare Lua
    // interpreter with none of the editor behind it.
    if argv
        .get(1)
        .is_some_and(|arg| arg.to_bytes().eq_ignore_ascii_case(b"-ll"))
    {
        if argv.len() == 2 {
            print_mainerr(ERR_ARG_MISSING, Some(&argv[1]), None);
            std::process::exit(1);
        }
        nlua_run_script(&argv, 3);
    }

    let mut params = MainParams::new(argv);
    init_startuptime(&params);

    // `--clean` has to be known before `early_init` reads any config.
    let clean = |arg: &CString| arg.to_bytes().eq_ignore_ascii_case(b"--clean");
    params.clean = params.argv.iter().skip(1).any(clean);

    event_init();
    early_init(params.clean);
    let args: Vec<&CStr> = params.argv.iter().map(CString::as_c_str).collect();
    set_argv_var(&args);
    check_and_set_isatty();
    command_line_scan(&mut params);
    set_argf_var();

    nlua_init(&params.argv, params.script_args_at);
    time_msg_at(c"init lua interpreter");

    // `--embed --listen …` uses stdio as the RPC channel only if stdin is a
    // pipe or socket; otherwise (a tty, /dev/null, EOF) it waits for a UI.
    let stdin_type = uv_guess_handle(0);
    params.stdio_rpc =
        params.listen_addr.is_none() || stdin_type == UV_NAMED_PIPE || stdin_type == UV_TCP;
    if EMBEDDED_MODE.get()
        && params.stdio_rpc
        && channel_from_stdio(true, CallbackReader::none()).is_err()
    {
        // stdin/stdout were to become the RPC channel.
        std::process::abort();
    }
    params
}

/// `--remote*`, and the built-in UI: a process that is to be a UI starts
/// (or reaches) a server and becomes that server's client, never returning
/// here.
fn hand_over_to_ui_client(params: &mut MainParams, use_builtin_ui: bool) {
    if params.remote_at != 0 {
        let at = params.remote_at;
        remote_request(params, at, use_builtin_ui);
    }

    // A `--remote-ui` handled above already has a channel; otherwise the
    // built-in UI starts a server of its own and re-executes into it.
    let remote_ui = UI_CLIENT_CHANNEL_ID.get() != 0;
    if use_builtin_ui && !remote_ui {
        UI_CLIENT_FORWARD_STDIN.set(!STDIN_ISATTY.get());
        let progpath = vim_var_string(Vv::Progpath).unwrap_or_else(ThinCString::empty);
        let chan = ui_client_start_server(progpath.as_cstr(), &params.argv);
        if chan == 0 {
            write_c_stderr(b"Failed to start Nvim server!\n");
            os_exit(1);
        }
        UI_CLIENT_CHANNEL_ID.set(chan);
    }
    if UI_CLIENT_CHANNEL_ID.get() != 0 {
        // This process is now a UI, not an editor; it does not return.
        // The address a `--server` client reached the server by, which it
        // tells the server; one the client started itself has none.
        let server_addr = remote_ui.then_some(params.server_addr.as_deref()).flatten();
        ui_client_run(server_addr);
    }
    debug_assert!(
        UI_CLIENT_CHANNEL_ID.get() == 0 && !use_builtin_ui,
        "a UI client reached the editor startup"
    );
}

/// The screen: its size, the default grid, the second round of options
/// and the highlight groups.
fn init_screen(params: &mut MainParams) {
    if params.diff_mode && params.window_count == -1 {
        // Diff mode wants one window per file.
        params.window_count = 0;
    }

    REDRAWING_DISABLED.set(REDRAWING_DISABLED.get() + 1);
    unbuffer_c_stdout();

    win_init_size();
    if params.diff_mode {
        diff_win_options(first_win(), false);
    }

    debug_assert!(
        p_ch() >= 0
            && OptInt::from(ROWS.get()) >= p_ch()
            && OptInt::from(ROWS.get()) - p_ch() <= OptInt::from(c_int::MAX),
        "'cmdheight' does not fit in the screen"
    );
    CMDLINE_ROW.set(ROWS.get() - c_int::try_from(p_ch()).expect("checked against the screen"));
    MSG_ROW.set(CMDLINE_ROW.get());
    default_grid_alloc();

    set_init_2(HEADLESS_MODE.get());
    time_msg_at(c"inits 2");

    MSG_SCROLL.set(1);
    NO_WAIT_RETURN.set(1);
    init_highlight(true, false);
    ui_comp_syn_init();
    time_msg_at(c"init highlight");

    DEBUG_BREAK_LEVEL.set(params.debug_break_at);
}

/// Standard input as the file to edit (`-`), and the `-s`/`-w` script
/// files. A script file that will not open ends the process.
fn open_script_files(params: &mut MainParams) {
    if edit_stdin(params) {
        params.edit_type = EDIT_STDIN.cast_signed();
    }
    // `-s -` reads stdin only if it is readable (`has_stdin`).
    if let Some(scriptin) = params.scriptin.as_deref()
        && (has_stdin() || scriptin != c"-")
        && !open_scriptin(scriptin)
    {
        os_exit(2);
    }
    if let Some(name) = params.scriptout.as_deref() {
        let mode = if params.scriptout_append {
            APPENDBIN
        } else {
            WRITEBIN
        };
        SCRIPTOUT.set(CFile::open(name, mode));
        if SCRIPTOUT.with(Option::is_none) {
            let what = gettext(c"Cannot open for script output: \"").to_bytes();
            write_c_stderr(&[what, name.to_bytes(), b"\"\n"].concat());
            os_exit(2);
        }
    }
}

/// The defaults, `--cmd`, the user's config, filetype and syntax, and the
/// plugins; then the window layout the arguments asked for.
fn load_config(params: &mut MainParams) {
    nlua_init_defaults();
    time_msg_at(c"init default mappings & autocommands");

    // `-u NONE` also turns the plugins off, before `--cmd` can turn them
    // back on. `--clean` keeps them (unless `--noplugin` was given too).
    let vimrc_none = params.vimrc.as_deref() == Some(c"NONE");
    if vimrc_none && !params.clean {
        P_LPL.set(false);
    }

    exe_pre_commands(params);
    if !vimrc_none || params.clean {
        filetype_plugin_enable();
    }
    source_startup_scripts(params);
    if !vimrc_none || params.clean {
        filetype_maybe_enable();
        syn_maybe_enable();
    }

    set_vim_var_nr(Vv::VimDidInit, 1 as VarNumber);
    load_plugins();
    set_window_layout(params);
}

/// The last round of options, the ShaDa file and `-q`'s error file.
fn load_saved_state(params: &MainParams) {
    set_init_3();
    time_msg_at(c"inits 3");

    if params.no_swap_file {
        P_UC.set(0 as OptInt);
    }
    if SILENT_MODE.get() {
        P_UT.set(1 as OptInt);
    }

    if P_SHADA.first_byte() != 0 {
        shada_read_everything(None, false, true);
        time_msg_at(c"reading ShaDa");
    }
    if get_vim_var_list_handle(Vv::Oldfiles).is_none() {
        set_vim_var_list(Vv::Oldfiles, Some(tv_list_alloc(0)));
    }

    handle_quickfix(params);
}

/// Standard input read in, the windows opened and the buffers loaded into
/// them, then `-t` and the `-c` commands.
fn open_buffers(params: &mut MainParams) {
    starting.set(NO_BUFFERS);
    NO_WAIT_RETURN.set(0);
    MSG_SCROLL.set(0);

    if params.edit_type == EDIT_STDIN.cast_signed() && !RECOVERYMODE.get() {
        read_stdin();
    }

    setmouse();
    redraw_later(Win::current(), UPD_VALID);
    NO_WAIT_RETURN.set(1);

    create_windows(params);
    time_msg_at(c"opening buffers");

    // The swap command has served its purpose; the ATTENTION prompts
    // from here on are the user's own doing.
    set_vim_var_string(Vv::Swapcommand, None);

    // Ex mode starts at the last line of the file.
    if params.exmode {
        Win::current()
            .cursor()
            .set_lnum(Buf::current().line_count());
    }
    fire_autocmds(AutoEvent::BufEnter, false, Buf::current_or_none());
    time_msg_at(c"BufEnter autocommands");
    setpcmark();

    if params.edit_type == EDIT_QF.cast_signed() {
        qf_jump_to_current();
        time_msg_at(c"jump to first error");
    }

    edit_buffers(params);

    if params.diff_mode {
        for wp in windows() {
            if !wp.w_arg_idx_invalid() {
                diff_win_options(wp, true);
            }
        }
    }

    shorten_fnames(false);
    handle_tag(params.tag.as_deref());
    if !params.commands.is_empty() {
        exe_commands(params);
    }
}

/// The startup is over: redraw, `VimEnter` and `UIEnter`, and what has to
/// be ready before the first key.
fn enter_editor(use_remote_ui: bool) {
    starting.set(0);
    REDRAWING_DISABLED.set(0);
    redraw_all_later(UPD_NOT_VALID);
    NO_WAIT_RETURN.set(0);
    do_autochdir();

    set_vim_var_nr(Vv::VimDidEnter, 1 as VarNumber);
    fire_autocmds(AutoEvent::VimEnter, false, Buf::current_or_none());
    time_msg_at(c"VimEnter autocommands");
    if use_remote_ui {
        do_autocmd_uienter_all();
        time_msg_at(c"UIEnter autocommands");
    }

    set_reg_var(get_default_register_name().byte());

    if Win::current().wo_diff() != 0 && Win::current().wo_scb() != 0 {
        update_topline(Win::current());
        check_scrollbind(0, 0);
        time_msg_at(c"diff scrollbinding");
    }

    if !RESTART_EDIT.get().is_nul() {
        // A `-c startinsert` and friends: push the key that gets there.
        stuff_readbuf_char(Key::from_raw(-(253 + (c_int::from(KE_NOP) << 8))));
    }

    if CB_FLAGS.get() & (OPT_CB_FLAG_UNNAMED | OPT_CB_FLAG_UNNAMEDPLUS) != 0 {
        // Warm the clipboard provider so the first yank is not slow.
        eval_has_provider(c"clipboard");
    }
}

/// `-l`: run the script and leave, with its status.
fn run_lua_script(lua_script: &CStr) -> ! {
    MSG_SCROLL.set(1);
    logmsg!(LOGLVL_DBG, c"main", 678, "executing Lua -l script");
    let lua_ok = nlua_exec_file(lua_script).is_ok();
    time_msg_at(c"executing Lua -l script");
    if MSG_DIDOUT.get() {
        msg_put_ascii(b'\n');
        MSG_DIDOUT.set(false);
    }
    getout(if lua_ok { 0 } else { 1 })
}

/// Non-interactive Ex mode (`-es`): `vim._core.exmode.run()` runs the Ex
/// commands standard input holds, then the editor exits.
fn run_silent_mode(params: &MainParams) -> ! {
    MSG_SCROLL.set(1);
    // No hit-enter prompts in batch mode, e.g. after `-V1` messages.
    NO_WAIT_RETURN.set(NO_WAIT_RETURN.get() + 1);
    // Standard input is commands only when it is a pipe or a file: `nvim -es
    // +cmd` in a terminal runs and exits, it waits for no input. (`-Es`
    // reads it as text; `read_stdin` already took it.)
    if !params.input_is_text && !STDIN_ISATTY.get() {
        logmsg!(LOGLVL_DBG, c"main", 678, "executing stdin as Ex commands");
        nlua_call_typval("vim._core.exmode", "run", &[], None);
    }
    if MSG_DIDOUT.get() {
        // End the last output line.
        msg_put_ascii(b'\n');
        MSG_DIDOUT.set(false);
    }
    // `getout` adds `EX_EXITVAL` for `-es`.
    getout(0)
}

/// The process entry point: the command line, owned, handed to [`run`],
/// which does not return.
///
/// The words are the operating system's bytes, whatever their encoding: a
/// file name need not be UTF-8.
pub fn main() {
    use std::os::unix::ffi::OsStringExt;
    // Before anything that could panic: a panic ends the process, and the
    // hook is what preserves the swap files on the way out.
    install_panic_hook();
    // Before the first allocation that could fail: the room the
    // out-of-memory exit frees to run in.
    take_reserve();
    let argv: Vec<CString> = std::env::args_os()
        .map(|arg| CString::new(arg.into_vec()).expect("an argument holds no NUL"))
        .collect();
    std::process::exit(run(argv));
}

/// The first window of the current tab page, which exists from the moment
/// startup makes it until exit.
fn first_win() -> Win {
    first_window().expect("the editor always has a window")
}
