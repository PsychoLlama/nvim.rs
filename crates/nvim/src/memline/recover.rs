//! Surviving a crash: keeping the swap file current, and
//! getting a buffer back out of one.
//!
//! `ml_sync_all` and `ml_preserve` are the writing half — the timer and
//! `:preserve` making sure the swap file is worth recovering from.
//!
//! `ml_recover` is the recovery itself. Everything it reads comes off disk
//! from a file that was, by definition, not written cleanly, so every count
//! and every block number in it is suspect: the walk validates each one, and
//! where it cannot, it appends a `???` marker line and keeps going. Getting
//! *most* of the buffer back is the whole point.

#![forbid(unsafe_code)]

use crate::eval::typval::tv_list_alloc;
use crate::lua::executor::nlua_call_typval;
use crate::types::TypVal;

use crate::autocmd::fire_autocmds_for;
use crate::buffer::{BufFlags, alloc_unregistered_buffer};
use crate::cstr;
use crate::env::{expand_env_within, home_to_tilde};
use crate::fileio::{Loaded, ReadFlags};
use crate::guard::Suppress;
use crate::memfile::{BlockId, MAX_SWAP_PAGE_SIZE, MemFile};
use crate::message_fmt::msg_cstr;
use crate::narrow::len_as_int;
use crate::os::fs::file_info;
use crate::smsg;
use crate::types::{ApiString, Failed};
use core::ffi::{CStr, c_int, c_long, c_uint};
use slot::SlotBox;
use std::ffi::CString;

use super::*;
use crate::memory::ThinCString;
use crate::message::msg_put_ascii;
use crate::option::defs::OptionSetFlags;
use crate::path::MAXPATHL;
use crate::winlayer::{Buf, Win};

/// Read the original file into `CURBUF`, starting after line `from`.
///
/// Both callers name `CURBUF`'s own full path and pass no `:read` command,
/// which is the whole of `readfile`'s precondition; they differ only in the
/// range and in whether the buffer is new.
fn read_original(from: LineNr, skip: i32, lines: i32, flags: c_int) -> Result<Loaded, Failed> {
    // A copy: the read's autocommands may rename the buffer.
    let name = Buf::current().read().name.full().map(CStr::to_owned);
    let flags = ReadFlags::from_bits(flags);
    readfile_named(name.as_deref(), None, from, skip, lines, None, flags, false)
}

/// `name` as a message argument.
fn shown(name: &CStr) -> impl core::fmt::Display + '_ {
    msg_cstr(name)
}

/// What a swap file's block zero says about the buffer it belongs to, kept
/// once the block has gone back to the memfile.
#[derive(Debug)]
struct Recorded {
    /// The edited file's name, as block zero spells it.
    fname: Vec<u8>,
    /// `'fileformat'` + 1, or 0 for none.
    fileformat: c_int,
    /// `'fileencoding'`, when it was recorded.
    fileencoding: Option<Vec<u8>>,
    /// The edited file's modification time, low 32 bits.
    mtime: c_long,
    /// The PID of the Nvim that wrote it.
    pid: c_long,
    /// The view of block zero `swapfile_proc_running` reads.
    block: Vec<u8>,
}

/// Try to recover `CURBUF` from its swap file.
///
/// `checkext`: whether the buffer's own name may itself be a swap file name,
/// as it is for `nvim -r file.swp`.
pub fn ml_recover(checkext: bool) {
    RECOVERYMODE.set(true);
    let called_from_main = !Buf::current().ml().is_open();
    let mut recovery = Recovery {
        owned: None,
        buf: None,
        serious_error: true,
    };
    // Said before anything is put back: the cleanup below fires
    // autocommands.
    if let Err(err) = recovery.run(checkext, called_from_main) {
        err.report();
    }
    MSG_EXT_SKIP_FLUSH.set(false);
    RECOVERYMODE.set(false);
    let serious_error = recovery.serious_error;
    recovery.close();
    if serious_error && called_from_main {
        ml_close(Buf::current(), 1);
    } else {
        // `CURBUF` and its name are read afresh for each event: the
        // first one's autocommands may have changed either.
        for event in [AutoEvent::BufReadPost, AutoEvent::BufWinEnter] {
            let current = Buf::current();
            let name = current.read().name.shown().map(XString::from_cstr);
            fire_autocmds_for(event, None, name, false, Some(current), None);
        }
    }
}

/// [`ml_recover`]'s scratch buffer, and how far it got.
#[derive(Debug)]
struct Recovery {
    /// Who owns what `buf` names. The recovery buffer is not in the
    /// registry, so this frame is its owner; `buf` is only the handle the
    /// memline code works through. Its memline owns the memfile on the old
    /// swap file, and closing that is this frame's job too.
    owned: Option<SlotBox<Buffer>>,
    buf: Option<Buf>,
    /// Nothing was recovered yet, so a failure leaves the buffer with no
    /// memline at all.
    serious_error: bool,
}

impl Recovery {
    /// Find the swap file, check it, and replace `CURBUF`'s lines with
    /// what it holds.
    fn run(&mut self, checkext: bool, called_from_main: bool) -> Result<(), MemlineError> {
        // A copy: the autocommands below may rename the buffer.
        let fname: CString = if Buf::current().read().name.is_unnamed() {
            CString::default()
        } else {
            Buf::current().read().name.shown().unwrap_or(c"").to_owned()
        };
        // A name ending in ".s[a-w][a-z]" is taken to be the swap file
        // itself; otherwise its swap files are searched for.
        let directly = checkext && looks_like_swapfile(fname.as_bytes());
        let fname_used: CString = if directly {
            fname.clone()
        } else {
            choose_swapfile(&fname)?.as_cstr().to_owned()
        };
        // When called from main() the storage structure still needs
        // initialising.
        if called_from_main && ml_open(Buf::current()).is_err() {
            getout(1);
        }

        let buf = self.open_swapfile(&fname_used)?;
        let recorded = read_block_zero(buf, directly)?;

        // Given the swap file's name directly, the buffer takes its name
        // from what the swap file says it belongs to.
        if directly {
            let name = cstr::owned(&recorded.fname);
            let path = expand_env_within(&name, MAXPATHL as usize);
            Buf::current().set_name(Some(&cstr::owned(&path)), None, true)?;
        }

        let swap_name = buf.ml().memfile().fname().unwrap_or(c"").to_owned();
        announce(&swap_name);
        check_dates(&swap_name, &recorded);
        ui_flush();

        let orig_file_status = start_over(&recorded);
        self.serious_error = false;
        let (lnum, error) = recover_lines(buf)?;
        mark_if_changed(lnum, orig_file_status);

        // Drop the original file's lines and the empty buffer's dummy
        // line; they are now past the end of what was recovered.
        while Buf::current().line_count() > lnum && !Buf::current().ml_flags().has(MlFlags::EMPTY) {
            let _ = ml_delete(Buf::current().line_count());
        }
        Buf::current().set_b_flags(Buf::current().b_flags() | BufFlags::RECOVERED);
        check_cursor(Win::current());

        MSG_EXT_SKIP_FLUSH.set(!GOT_INT.get());
        RECOVERYMODE.set(false);
        report_recovery(error, &recorded, &fname_used);
        redraw_curbuf_later(UPD_NOT_VALID);
        Ok(())
    }

    /// A buffer structure for the swap file being recovered, with a memfile
    /// open on it. Only the memline in it is really used, and it is never
    /// registered or put on the buffer list -- see
    /// `alloc_unregistered_buffer`.
    fn open_swapfile(&mut self, fname_used: &CStr) -> Result<Buf, MemlineError> {
        let buf = Buf::owned_by(self.owned.insert(alloc_unregistered_buffer()));
        self.buf = Some(buf);
        buf.ml().stack_clear(); // nothing in the stack
        buf.ml().clear_cache(); // no cached line
        buf.ml().ml_locked = None; // no locked block
        buf.set_ml_flags(MlFlags::NONE);

        let Some(memfile) = MemFile::open(fname_used.to_owned(), libc::O_RDONLY) else {
            return Err(MemlineError::CannotOpen(ThinCString::from_cstr(fname_used)));
        };
        buf.ml().ml_mfp = Some(memfile);
        Ok(buf)
    }

    /// Put back whatever block the walk still held and close the memfile
    /// (the swap file stays), then free the scratch buffer: `Buffer`'s
    /// destructor runs, taking the block stack with it.
    fn close(self) {
        if let Some(buf) = self.buf {
            let unlocked = buf.ml().unlock();
            if let Some(locked) = unlocked {
                buf.ml().put(locked.id, false);
            }
            if let Some(memfile) = buf.ml().ml_mfp.take() {
                memfile.close(false);
            }
        }
        drop(self.owned);
    }
}

/// Say which swap file is recovered into which file.
fn announce(swap_name: &CStr) {
    msg_ext_set_kind(c"wmsg");
    MSG_EXT_SKIP_FLUSH.set(true);
    let path = home_to_tilde(None, swap_name, MAXPATHL as usize, true);
    smsg!(0, "Using swap file \"{}\"", shown(path.as_cstr()));
    let path = match buf_spname(&Buf::current()) {
        Some(special) => XString::from_cstr(&special),
        None => {
            let full = Buf::current().read().name.full().unwrap_or(c"").to_owned();
            home_to_tilde(None, &full, MAXPATHL as usize, true)
        }
    };
    msg_put_ascii(b'\n');
    smsg!(0, "Original file \"{}\"", shown(path.as_cstr()));
    msg_put_ascii(b'\n');
    MSG_EXT_SKIP_FLUSH.set(false);
}

/// Warn when the original file is newer than the swap file, or not the
/// one the swap file recorded.
fn check_dates(swap_name: &CStr, recorded: &Recorded) {
    // Block zero keeps the low 32 bits; so does this.
    let mtime = low32(recorded.mtime).cast_signed();
    let Some(original) = Buf::current().read().name.full().and_then(file_info) else {
        return;
    };
    let swap = file_info(swap_name);
    let newer = swap.is_some_and(|swap| original.stat.st_mtim.tv_sec > swap.stat.st_mtim.tv_sec);
    if newer || original.stat.st_mtim.tv_sec != mtime.into() {
        complain(c"E308: Warning: Original file may have been changed");
    }
}

/// Empty `CURBUF` and read the original file back in, to pick up
/// 'fileformat', 'fileencoding' and friends; then let what the swap file
/// recorded win. Answers how the read went: errors are ignored, and the
/// text itself is used only for the "unchanged?" comparison in
/// [`mark_if_changed`].
fn start_over(recorded: &Recorded) -> Result<Loaded, Failed> {
    while !Buf::current().ml_flags().has(MlFlags::EMPTY) {
        let _ = ml_delete(LineNr::ONE);
    }
    let mut orig_file_status = Err(Failed);
    if Buf::current().read().name.full().is_some() {
        orig_file_status = read_original(LineNr::ZERO, 0, MAXLNUM.get(), READ_NEW.cast_signed());
    }
    if recorded.fileformat != 0 {
        set_fileformat(recorded.fileformat - 1, OptionSetFlags::LOCAL);
    }
    if let Some(fenc) = &recorded.fileencoding {
        set_option_value_give_err(
            OPT_FILEENCODING,
            OptVal::string(ApiString::from_bytes(fenc)),
            OptionSetFlags::LOCAL,
        );
    }
    unchanged(Buf::current(), true, true);
    orig_file_status
}

/// Mark `CURBUF` changed unless the `lnum` recovered lines equal the
/// original file's.
///
/// Lines 1 to `lnum` are what was recovered, lines `lnum` + 1 to
/// `ml_line_count` are the file's, and line `ml_line_count` + 1 is the empty
/// buffer's dummy line.
fn mark_if_changed(lnum: LineNr, orig_file_status: Result<Loaded, Failed>) {
    let mark = || {
        changed_internal(Buf::current());
        buf_inc_changedtick(Buf::current());
    };
    if orig_file_status != Ok(Loaded::Read)
        || Buf::current().line_count() != LineNr::new(lnum.get() * 2 + 1)
    {
        // Recovering an empty file gives two lines of which the first is
        // empty; that is not a modification.
        if !(Buf::current().line_count() == LineNr::new(2)
            && Buf::current().lines().line(LineNr::ONE).is_empty())
        {
            mark();
        }
        return;
    }
    for idx in 1..=lnum.get() {
        // One of the two lines has to be copied: fetching the other
        // flushes the cache the first came out of.
        let recovered = Buf::current().lines().line_copy(LineNr::new(idx));
        if *recovered != *Buf::current().lines().line(lnum + idx) {
            mark();
            return;
        }
    }
}

/// Read and check block zero of the swap file `buf`'s memfile is open on,
/// fixing the memfile's page size from it, and answer what it records, or
/// why the file cannot be recovered from.
///
/// `directly`: the user named the swap file itself, so its recorded file
/// name is wanted.
fn read_block_zero(recovery: Buf, directly: bool) -> Result<Recorded, MemlineError> {
    let swap_name = recovery.ml().memfile().fname().unwrap_or(c"").to_owned();

    // The page size `MemFile::open` picked need not be the one the swap
    // file was written with; the real one is in block zero. Reading
    // block zero needs *a* page size, so use the smallest one a swap
    // file can have, and correct it below.
    recovery.ml().memfile().mf_page_size = MIN_SWAP_PAGE_SIZE;

    msg_ext_set_kind(c"emsg");
    let Some(id) = recovery.ml().memfile().get(0, 1) else {
        return Err(MemlineError::NoBlockZero(ThinCString::from_cstr(
            &swap_name,
        )));
    };
    let recorded = check_block_zero(recovery, id, &swap_name, directly);
    // Release block zero.
    recovery.ml().put(id, false);
    recorded
}

/// [`read_block_zero`] once the block is in memory.
fn check_block_zero(
    recovery: Buf,
    id: BlockId,
    swap_name: &CStr,
    directly: bool,
) -> Result<Recorded, MemlineError> {
    let swap = || ThinCString::from_cstr(swap_name);
    let held = recovery.ml();
    let b0 = ZeroBlock(held.page(id));
    if b0.version().starts_with(b"VIM 3.0") {
        return Err(MemlineError::Vim3(swap()));
    }
    if !ml_check_b0_id(&b0) {
        return Err(MemlineError::NotSwapFile(swap()));
    }
    if b0_magic_wrong(&b0) {
        // Only the host name is wanted, and it is terminated inside its own
        // field so that printing it cannot run off the end of a corrupted
        // one.
        let host = ThinCString::from_bytes(cstr::until_nul(b0.hname()));
        return Err(MemlineError::OtherComputer(Box::new([swap(), host])));
    }

    // The guessed page size was wrong, so the highest block number
    // in the file has to be worked out again.
    let recorded_page_size = low32(b0.page_size());
    drop(held);
    let mut held = recovery.ml();
    let memfile = held.memfile();
    if memfile.mf_page_size != recorded_page_size {
        let previous_page_size = memfile.mf_page_size;
        memfile.set_page_size(recorded_page_size);
        if memfile.mf_page_size < previous_page_size {
            return Err(MemlineError::PageTooSmall(swap()));
        }
        // The largest page `MemFile::open` would ever pick. Block zero's
        // page is reallocated at this size below, so a corrupt header
        // claiming gigabytes must stop here (upstream allocates it).
        if u64::from(memfile.mf_page_size) > MAX_SWAP_PAGE_SIZE {
            return Err(MemlineError::PageTooLarge(swap()));
        }
        let size = memfile.file_size();
        // Zero means no file, or an empty one.
        memfile.mf_blocknr_max = if size <= 0 {
            0
        } else {
            size / FileOffset::from(memfile.mf_page_size)
        };
        memfile.mf_infile_count = memfile.mf_blocknr_max;

        // Block zero's own page was read at the guessed size.
        memfile.resize_page(id, memfile.mf_page_size as usize);
    }
    drop(held);

    let held = recovery.ml();
    let b0 = ZeroBlock(held.page(id));
    // Take 'fileformat' and 'fileencoding' from block zero. The
    // encoding sits at the very end of the name field, behind a NUL,
    // so it is found by scanning back from there.
    let fileencoding = (b0.flags() & B0_HAS_FENC != 0).then(|| {
        let field = &b0.fname()[..B0_FNAME_SIZE_NOCRYPT as usize];
        let from = field.iter().rposition(|&b| b == 0).map_or(0, |at| at + 1);
        field[from..].to_vec()
    });
    Ok(Recorded {
        fname: if directly {
            cstr::until_nul(b0.fname()).to_vec()
        } else {
            Vec::new()
        },
        fileformat: b0.flags() & B0_FF_MASK,
        fileencoding,
        mtime: b0.mtime(),
        pid: b0.pid(),
        block: held.page(id)[..B0_SIZE].to_vec(),
    })
}

/// Whether this name is itself a swap file name: it ends in `.s`, a letter
/// from `a` to `w`, and any letter — the extensions `findswapname` permutes
/// through.
fn looks_like_swapfile(fname: &[u8]) -> bool {
    let len = fname.len();
    len >= 4
        && fname[len - 4..len - 2].eq_ignore_ascii_case(b".s")
        && (b'a'..=b'w').contains(&fname[len - 2].to_ascii_lowercase())
        && fname[len - 1].is_ascii_alphabetic()
}

/// Pick which of `fname`'s swap files to recover from: the only one there
/// is. With several, the user is asked through (asynchronous)
/// `vim.ui.select()`, whose choice comes back as `:recover! {swapfile}`;
/// this recovery then stops here.
///
/// Returns the name, or why there is none.
fn choose_swapfile(fname: &CStr) -> Result<XString, MemlineError> {
    let names = tv_list_alloc(0);
    recover_names(Some(fname), true, &mut names.edit());
    let count = names.read().len();
    if count == 0 {
        return Err(MemlineError::NoSwapFile(ThinCString::from_cstr(fname)));
    }
    if count > 1 {
        let args = [TypVal::list(Some(names))];
        nlua_call_typval("vim._core.swapfile", "select_swap", &args, None);
        return Err(MemlineError::NoneChosen);
    }
    let only = names.read().items()[0]
        .li_tv
        .string_cstr()
        .map(XString::from_cstr);
    only.ok_or(MemlineError::NoneChosen)
}

/// Walk the swap file's block tree and append every line it can find to
/// `CURBUF`, after line 0.
///
/// `buffer` is the scratch buffer whose memline is open on the swap file and
/// whose `ml_stack` records the descent. Nothing in the file is trusted: a
/// count or a block number that cannot be right costs a `???` line and the
/// walk carries on. Returns the number of lines appended and the number of
/// problems found, or why block 1 itself is unusable, which leaves nothing
/// to recover.
///
/// The block the walk is on is the recovery memline's locked block, so that
/// the caller releases it whichever way the walk ends.
fn recover_lines(buffer: Buf) -> Result<(LineNr, c_int), MemlineError> {
    let mut walk = Walk::new(buffer);
    while !GOT_INT.get() {
        if walk.visit()? == Next::Up && !walk.ascend() {
            break; // finished
        }
        line_breakcheck();
    }
    Ok((walk.lnum, walk.error))
}

/// Where [`Walk::visit`] leaves the walk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    /// The next block to visit is already set: the same pointer block at
    /// its next index, or the child it descends into.
    Here,
    /// This block is done with: back up to its parent's next index.
    Up,
}

/// [`recover_lines`]'s position in the swap file's block tree, and what it
/// has appended to `CURBUF` so far.
#[derive(Debug)]
struct Walk {
    /// The scratch buffer whose memline is open on the swap file.
    buffer: Buf,
    /// The swap file's name, for the errors that end the walk.
    swap_name: CString,
    /// The block to visit next, and its size in pages.
    bnum: BlockNr,
    page_count: c_uint,
    /// The entry of a pointer block to visit next.
    idx: usize,
    /// The line count the parent's entry promised for this block.
    line_count: LineNr,
    /// The last line appended to `CURBUF`.
    lnum: LineNr,
    /// Problems found so far.
    error: c_int,
    /// Whether the original file cannot stand in for a block that never
    /// reached the swap file. Without a file to fall back on, such a block
    /// is simply lost.
    cannot_open: bool,
}

impl Walk {
    /// Start at block 1, which is one page, at its first index, appending
    /// after line 0.
    fn new(buffer: Buf) -> Self {
        buffer.ml().stack_clear();
        Walk {
            buffer,
            swap_name: buffer.ml().memfile().fname().unwrap_or(c"").to_owned(),
            bnum: 1,
            page_count: 1,
            idx: 0,
            line_count: LineNr::ZERO,
            lnum: LineNr::ZERO,
            error: 0,
            cannot_open: Buf::current().read().name.full().is_none(),
        }
    }

    /// Append `text` (NUL-terminated) to `CURBUF`.
    fn append(&mut self, text: &[u8]) {
        let _ = ml_append_terminated(self.lnum, text, true);
        self.lnum += 1;
    }

    /// Append a `???` marker line, translated.
    fn note(&mut self, text: &'static CStr) {
        self.append(gettext(text).to_bytes_with_nul());
    }

    /// Count a problem and mark it with a `???` line.
    fn problem(&mut self, text: &'static CStr) {
        self.error += 1;
        self.note(text);
    }

    /// Visit block `bnum`: lock it as the recovery memline's block and
    /// append what it holds. Errs when block 1 itself is unusable.
    fn visit(&mut self) -> Result<Next, MemlineError> {
        let buffer = self.buffer;
        let unlocked = buffer.ml().unlock();
        if let Some(held) = unlocked {
            buffer.ml().put(held.id, false); // release the previous block
        }
        let Some(id) = buffer.ml().memfile().get(self.bnum, self.page_count) else {
            if self.bnum == 1 {
                return Err(MemlineError::NoBlockOne(ThinCString::from_cstr(
                    &self.swap_name,
                )));
            }
            self.problem(c"???MANY LINES MISSING");
            return Ok(Next::Up);
        };
        buffer.ml().lock(id, LineNr::ZERO, LineNr::ZERO);
        if PointerBlock(buffer.ml().page(id)).is_pointer() {
            return Ok(self.visit_pointer_block(id));
        }
        if !DataBlock(buffer.ml().page(id)).is_data() {
            if self.bnum == 1 {
                return Err(MemlineError::BlockOneId(ThinCString::from_cstr(
                    &self.swap_name,
                )));
            }
            self.problem(c"???BLOCK MISSING");
            return Ok(Next::Up);
        }
        self.copy_data_block(id);
        Ok(Next::Up)
    }

    /// A pointer block: check its header, then follow its entry `idx`.
    fn visit_pointer_block(&mut self, id: BlockId) -> Next {
        let buffer = self.buffer;
        // The counts in the header have to fit the page size this build
        // uses, or the entries cannot be walked at all.
        let page_size = buffer.ml().memfile().mf_page_size;
        let count_max = PointerBlock::<&[u8]>::count_max_for(page_size);
        let mut held = buffer.ml();
        let mut pointers = PointerBlock(held.page_mut(id));
        let mut ptr_block_error = false;
        if pointers.count_max() != count_max {
            ptr_block_error = true;
            pointers.set_count_max(count_max);
        }
        if pointers.count() > pointers.count_max() {
            ptr_block_error = true;
            pointers.set_count(pointers.count_max());
        }
        let count = usize::from(pointers.count());
        let line_total = pointers.line_total();
        if ptr_block_error {
            complain(c"E1364: Warning: Pointer block corrupted");
        }

        // The first time down this block, its entries should account for
        // exactly the line count promised above it.
        if self.idx == 0 && self.line_count != LineNr::ZERO {
            self.line_count -= line_total;
            if self.line_count != LineNr::ZERO {
                self.problem(c"???LINE COUNT WRONG");
            }
        }

        if count == 0 {
            self.problem(c"???EMPTY BLOCK");
            return Next::Up;
        }
        if self.idx >= count {
            return Next::Up;
        }
        drop(held);
        let entry = PointerBlock(buffer.ml().page(id)).entry(self.idx);
        if entry.pe_bnum < 0 {
            self.read_unwritten(&entry);
            self.idx += 1; // same block again, for the next index
            return Next::Here;
        }
        self.descend(&entry);
        Next::Here
    }

    /// A data block whose number is still negative was never written out,
    /// so its lines are only in the original file. Reading them back from
    /// there is slow, but it works.
    fn read_unwritten(&mut self, entry: &PointerEntry) {
        if !self.cannot_open {
            self.line_count = LineNr::new(entry.pe_line_count);
            // `pe_line_count` and `pe_old_lnum` come off disk; readfile()
            // must not be handed either of them unchecked.
            if self.line_count <= LineNr::ZERO
                || entry.pe_old_lnum < LineNr::ONE
                || read_original(
                    self.lnum,
                    (entry.pe_old_lnum - 1).get(),
                    self.line_count.get(),
                    0,
                )
                .is_err()
            {
                self.cannot_open = true;
            } else {
                self.lnum += self.line_count.get();
            }
        }
        if self.cannot_open {
            self.problem(c"???LINES MISSING");
        }
    }

    /// One block deeper in the tree, through `entry` — unless the entry's
    /// block cannot be in the file, which skips it.
    fn descend(&mut self, entry: &PointerEntry) {
        let buffer = self.buffer;
        let top = ml_add_stack(buffer);
        let frame = InfoPtr {
            ip_bnum: self.bnum,
            ip_low: LineNr::ZERO,
            ip_high: LineNr::ZERO,
            ip_index: len_as_int(self.idx),
        };
        buffer.ml().stack_set(top, frame);

        self.bnum = entry.pe_bnum;
        self.line_count = LineNr::new(entry.pe_line_count);
        self.page_count = entry.pe_page_count.cast_unsigned();
        // `pe_page_count` sizes the allocation `get` makes, so a bogus
        // value (0x40000000, say) would ask for gigabytes. It must be at
        // least one page, and the block must lie inside the file.
        let blocknr_max = buffer.ml().memfile().mf_blocknr_max;
        if self.page_count < 1 || self.bnum + BlockNr::from(self.page_count) > blocknr_max + 1 {
            self.problem(c"???ILLEGAL BLOCK NUMBER");
            // Skip this entry and pop back up, to recover whatever else
            // there is.
            let ip = buffer.ml().stack_at(top);
            self.idx = ip.ip_index.cast_unsigned() as usize + 1;
            self.bnum = ip.ip_bnum;
            self.page_count = 1;
            buffer.ml().stack_pop();
            return;
        }
        self.idx = 0;
    }

    /// A data block: append every line in it, marking where its header
    /// disagrees with what the pointer block promised.
    fn copy_data_block(&mut self, id: BlockId) {
        let buffer = self.buffer;
        let mut has_error = false;
        let page_size = buffer.ml().memfile().mf_page_size;

        // A cached block keeps the size it was first read with: a crafted
        // swap file pointing at it twice with different page counts would
        // otherwise run the checks below past its end (vim 9.2.0738).
        let actual_pages = buffer.ml().memfile().page_count(id);
        if actual_pages != self.page_count {
            self.problem(c"??? BLOCK PAGE COUNT MISMATCH");
            self.page_count = actual_pages;
        }

        let mut held = buffer.ml();
        let mut data = DataBlock(held.page_mut(id));

        // The block's length has to match the page count the pointer block
        // promised; if it does not, trust the pointer block.
        let end = self.page_count.wrapping_mul(page_size);
        let txt_end_wrong = end != data.txt_end();
        if txt_end_wrong {
            data.set_txt_end(end);
        }

        // A text start inside the header or past the end (vim 9.2.0486).
        let txt_start_wrong =
            (data.txt_start() as usize) < HEADER_SIZE || data.txt_start() > data.txt_end();
        if txt_start_wrong {
            data.set_txt_start(data.txt_end());
        }

        // Make sure the block ends in a NUL, so that copying the last line
        // out of it cannot run past the end.
        let last = data.txt_end() as usize - 1;
        data.write(last, &[0]);

        let block_lines = data.line_count();
        let (txt_start, txt_end) = (data.txt_start() as usize, data.txt_end() as usize);
        drop(held);
        if txt_end_wrong {
            self.problem(c"??? from here until ???END lines may be messed up");
            has_error = true;
        }
        if txt_start_wrong {
            self.problem(c"??? block header corrupted");
            has_error = true;
        }

        // Likewise for the line count.
        if c_long::from(self.line_count) != block_lines {
            self.problem(c"??? from here until ???END lines may have been inserted/deleted");
            has_error = true;
        }

        let mut did_questions = false;
        for i in 0..usize::try_from(block_lines).unwrap_or(0) {
            if DataBlock::<&[u8]>::index_at(i) >= txt_start {
                // The line count must be wrong: the index array has run
                // into the text.
                self.problem(c"??? lines may be missing");
                break;
            }
            let held = buffer.ml();
            let data = DataBlock(held.page(id));
            let start = data.line_start(i) as usize;
            if start <= HEADER_SIZE || start >= txt_end {
                self.error += 1;
                // One "???" for a run of them is enough.
                if did_questions {
                    continue;
                }
                did_questions = true;
                self.append(b"???\0");
            } else {
                did_questions = false;
                // The data block's own NUL-terminated line, ended at the
                // latest by the NUL written above.
                let text = data.text(start, txt_end);
                let len = text.iter().position(|&b| b == 0).unwrap_or(text.len() - 1);
                let line = text[..=len].to_vec();
                self.append(&line);
            }
            drop(held);
        }
        if has_error {
            self.note(c"???END");
        }
    }

    /// One block back up the tree, and on to the next index. False when
    /// the walk is back at the root: it is finished.
    fn ascend(&mut self) -> bool {
        let Some(ip) = self.buffer.ml().stack_pop() else {
            return false;
        };
        self.bnum = ip.ip_bnum;
        self.idx = ip.ip_index.cast_unsigned() as usize + 1;
        self.page_count = 1;
        true
    }
}

/// Say how it went, and what the user should do next.
fn report_recovery(error: c_int, recorded: &Recorded, fname_used: &CStr) {
    if GOT_INT.get() {
        complain(c"E311: Recovery Interrupted");
        return;
    }
    if error != 0 {
        let no_prompt = Suppress::wait_return();
        msg_ext_set_kind(c"emsg");
        msg(c">>>>>>>>>>>>>\n", 0);
        emsg(gettext(
            c"E312: Errors detected while recovering; look for lines starting with ???",
        ));
        drop(no_prompt);
        msg_put_ascii(b'\n');
        tell(c"See \":help E312\" for more information.", 0);
        msg(c"\n>>>>>>>>>>>>>", 0);
        return;
    }

    msg_ext_set_kind(c"wmsg");
    if Buf::current().b_changed() != 0 {
        tell(
            c"Recovery completed. You should check if everything is OK.",
            0,
        );
        msg_str(gettext(
            c"\n(You might want to write out this file under another name\n",
        ));
        msg_str(gettext(
            c"and run diff with the original file to check for changes)",
        ));
    } else {
        tell(
            c"Recovery completed. Buffer contents equals file contents.",
            0,
        );
    }
    say(c"\nYou may want to delete the .swp file now.");
    if swapfile_proc_running(&ZeroBlock(&recorded.block[..]), fname_used) != 0 {
        // There may be a live Nvim on the same file; the user may want to
        // go and kill it.
        say(c"\nNote: process STILL RUNNING: ");
        // `%d`: the 32-bit truncation upstream printed.
        msg_outnum(low32(recorded.pid).cast_signed());
    }
    if !ui_has(UI_MESSAGES) {
        msg_str(c"\n\n");
    }
    CMDLINE_ROW.set(MSG_ROW.get());
}

/// Sync every buffer's memline.
///
/// `check_file`: also check that the original file still exists and is
/// unchanged. `check_char`: stop as soon as a character is typed, having
/// synced at least one block.
pub fn ml_sync_all(check_file: c_int, check_char: c_int, do_fsync: bool) {
    for buf in buffers() {
        if buf
            .ml()
            .ml_mfp
            .as_ref()
            .is_none_or(|memfile| memfile.fname().is_none())
        {
            continue;
        }
        ml_flush_line(buf); // flush the buffered line
        let _ = ml_find_line(buf, LineNr::ZERO, ML_FLUSH); // flush the locked block

        if buf_is_changed(buf)
            && check_file != 0
            && buf.ml().memfile().need_trans()
            && let Some(full) = buf.read().name.full()
        {
            // If the original file is gone or has changed, preserve
            // now, to get rid of all the negative numbered blocks.
            let changed = file_info(full).is_none_or(|info| {
                info.stat.st_mtim.tv_sec != buf.b_mtime_read()
                    || info.stat.st_mtim.tv_nsec != buf.b_mtime_read_ns()
                    || info.stat.st_size != buf.b_orig_size()
            });
            if changed {
                ml_preserve(buf, false, do_fsync);
                DID_CHECK_TIMESTAMPS.set(false);
                NEED_CHECK_TIMESTAMPS.set(true); // give the message later
            }
        }

        if buf.ml().memfile().mf_dirty == MfDirty::Yes {
            // Best effort: `ml_sync_all` writes what it can and leaves
            // the rest dirty.
            let stop = if check_char != 0 { MFS_STOP } else { 0 };
            let flush = if do_fsync && buf_is_changed(buf) {
                MFS_FLUSH
            } else {
                0
            };
            let _ = buf.ml().memfile().sync(stop | flush);
            if check_char != 0 && os_char_avail() {
                break; // a character is available now
            }
        }
    }
}

/// Sync one buffer, including its negative numbered blocks, so that
/// afterwards everything is in the swap file.
///
/// This is `:preserve`, and what happens when the original file has been
/// changed or deleted. `message` reports whether it worked.
pub fn ml_preserve(buffer: Buf, message: bool, do_fsync: bool) {
    let preserved = preserve(buffer, do_fsync);
    if !message {
        return;
    }
    match preserved {
        Ok(()) => tell(c"File preserved", 0),
        Err(err) => err.report(),
    }
}

/// [`ml_preserve`]'s work, answering why it did not take.
fn preserve(buffer: Buf, do_fsync: bool) -> Result<(), MemlineError> {
    if buffer
        .ml()
        .ml_mfp
        .as_ref()
        .is_none_or(|memfile| memfile.fname().is_none())
    {
        return Err(MemlineError::NothingToPreserve);
    }

    // Only an interrupt from here on counts, not one from before.
    let got_int_save = GOT_INT.get();
    GOT_INT.set(false);

    ml_flush_line(buffer); // flush the buffered line
    let _ = ml_find_line(buffer, LineNr::ZERO, ML_FLUSH); // flush the locked block
    let sync_flags = MFS_ALL | if do_fsync { MFS_FLUSH } else { 0 };
    let mut status = buffer
        .ml()
        .memfile()
        .sync(sync_flags)
        .map_err(|_| MemlineError::PreserveFailed);
    buffer.ml().stack_clear(); // the stack is invalid after MFS_ALL

    // Some data blocks may have gone from a negative to a positive block
    // number, which means the pointer blocks referring to them need
    // updating. Which pointer blocks those are is not recorded, so every
    // data block is visited until no translations are left (or the end of
    // the file is reached, which can only happen when a write failed —
    // a full file system, say). `ml_find_line` does the work, translating
    // the negative numbers as it fetches each block's first line.
    if buffer.ml().memfile().need_trans()
        && !GOT_INT.get()
        && let Err(err) = update_pointer_blocks(buffer, sync_flags)
    {
        status = Err(err);
    }
    GOT_INT.set(GOT_INT.get() | got_int_save);
    status
}

/// Visit `buffer`'s data blocks until the memfile has no block number
/// translations left, or the buffer ends, then sync the pointer blocks that
/// were updated. Errs when a block cannot be fetched (nothing more is done
/// then) or the sync fails.
fn update_pointer_blocks(buffer: Buf, sync_flags: c_int) -> Result<(), MemlineError> {
    let mut lnum: LineNr = LineNr::ONE;
    let need_trans = || buffer.ml().memfile().need_trans();
    while need_trans() && lnum <= buffer.line_count() {
        if ml_find_line(buffer, lnum, ML_FIND).is_none() {
            return Err(MemlineError::PreserveFailed);
        }
        lnum = buffer.ml().locked_high() + 1;
    }
    let _ = ml_find_line(buffer, LineNr::ZERO, ML_FLUSH); // flush the locked block
    let synced = buffer.ml().memfile().sync(sync_flags);
    buffer.ml().stack_clear(); // the stack is invalid now
    synced.map_err(|_| MemlineError::PreserveFailed)
}
