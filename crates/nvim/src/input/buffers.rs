//! The key buffers: the two readahead ("stuff") buffers and the recording,
//! and every function that fills them. The redo pair is `redo.rs`'s.
//!
//! All of them hold keys in *typeahead encoding*: `K_SPECIAL` introduces a
//! special key (two more bytes follow), and a literal `K_SPECIAL` or NUL is
//! spelled as such a three-byte sequence too, so the bytes never hold a NUL.
//!
//! The readahead buffers are [`StuffBuf`]s, consumed from the front. The
//! recording is only ever appended to and copied out whole, so it is a plain
//! byte string.
//!
//! # What changed against upstream
//!
//! Nothing of substance: this is upstream's `StuffBuf` (a `StringBuilder`
//! with `read`/`insert` offsets) and its `StringBuilder` recording.
//! Upstream's `E222` ("Add to read buffer") went with the block chain: there
//! is no "read out and freed" state left to add to.

#![forbid(unsafe_code)]

use super::*;
use crate::input::cmdatom::atom_composite_abort;
use crate::keycodes::{K_SPECIAL, key_escape};
use crate::mbyte::MB_MAXBYTES;
use crate::mbyte::{char_at, char_len, encode_char};
use crate::mcursor::mc_replaying;
use crate::normal::{VISUAL_NEED_END, visual_active};
use crate::types::Key;
use core::ffi::{c_int, c_uint};

/// A readahead buffer: a queue of keys in typeahead encoding.
///
/// `keys[read..]` is what has not been read yet. New keys go in at
/// `insert`, which is the end of the buffer -- except after
/// [`start_stuff`], which moves it back to `read`, so that keys stuffed
/// while the buffer is being read are read *before* what was already
/// waiting (`"x"` stuffs `"dl"`, and that has to run before the rest of a
/// mapping). Every insert moves `insert` past what it put in, so a run of
/// stuffs keeps its order, and reading never leaves `insert` behind `read`.
/// Reading the last byte empties the buffer, keeping its allocation, and
/// with that `insert` is the end again.
#[derive(Debug, Default)]
pub(crate) struct StuffBuf {
    keys: Vec<u8>,
    /// How far reading has got: `keys[..read]` is spent.
    read: usize,
    /// Where the next keys go: `keys.len()`, or the reader's position as
    /// of [`start_stuff`] and wherever inserts have moved it on from there.
    insert: usize,
}

impl StuffBuf {
    /// The state both readahead buffers start in, and the one
    /// `GlobalCell::take` leaves behind. A `const` as well as a
    /// [`Default`], because the cells themselves are `static`s.
    pub(crate) const EMPTY: Self = StuffBuf {
        keys: Vec::new(),
        read: 0,
        insert: 0,
    };

    /// Whether nothing is waiting to be read.
    pub(crate) fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Put `s` in at the insertion point and move the point past it.
    fn insert(&mut self, s: &[u8]) {
        let end = self.keys.len();
        self.keys.extend_from_slice(s);
        if self.insert < end {
            // Ahead of keys not yet read: move them up, `s` into the gap.
            self.keys
                .copy_within(self.insert..end, self.insert + s.len());
            self.keys[self.insert..self.insert + s.len()].copy_from_slice(s);
        }
        self.insert += s.len();
    }

    /// The next byte, or NUL when there is none; spent when `advance` is
    /// set.
    fn read(&mut self, advance: bool) -> u8 {
        let Some(&c) = self.keys.get(self.read) else {
            return 0;
        };
        if advance {
            self.read += 1;
            if self.read == self.keys.len() {
                // Drained: start over, keeping the allocation.
                self.keys.clear();
                self.read = 0;
                self.insert = 0;
            } else {
                self.insert = self.insert.max(self.read);
            }
        }
        c
    }

    /// Make what is inserted next be read before what is waiting.
    fn insert_at_reader(&mut self) {
        self.insert = self.read;
    }
}

/// Somewhere keys in typeahead encoding can be appended. The escaping
/// helpers are written once against this, for the readahead buffers and
/// the plain byte strings alike.
pub(crate) trait KeySink {
    /// Append `bytes`, which are already in typeahead encoding.
    fn put(&mut self, bytes: &[u8]);

    /// Append the decimal spelling of `n`.
    fn put_num(&mut self, n: c_int) {
        let mut number = [0u8; 32];
        let len = write_int(&mut number, n);
        self.put(&number[..len]);
    }

    /// Append byte or special key `c`, escaping special keys, NUL and
    /// `K_SPECIAL`.
    fn put_byte(&mut self, c: Key) {
        if c.is_special() || c == Key::byte(K_SPECIAL) || c.is_nul() {
            self.put(&key_escape(c));
        } else {
            // The low byte, as upstream's `char` store keeps it.
            self.put(&[c.raw().to_le_bytes()[0]]);
        }
    }

    /// Append character `c`, escaping special keys, NUL and `K_SPECIAL`
    /// and splitting a codepoint into its UTF-8 bytes.
    fn put_char(&mut self, c: Key) {
        let Some(code) = c.codepoint() else {
            // A special key is one unit; it has no UTF-8 spelling.
            self.put_byte(c);
            return;
        };
        let mut bytes = [0u8; MB_MAXBYTES + 1];
        let len = encode_char(code, &mut bytes);
        for &byte in &bytes[..len] {
            self.put_byte(Key::byte(byte));
        }
    }
}

impl KeySink for Vec<u8> {
    fn put(&mut self, bytes: &[u8]) {
        self.extend_from_slice(bytes);
    }
}

impl KeySink for StuffBuf {
    fn put(&mut self, bytes: &[u8]) {
        self.insert(bytes);
    }
}

/// A byte string's bytes up to its first NUL, as upstream's `char *`
/// arguments are read.
pub(crate) fn up_to_nul(s: &[u8]) -> &[u8] {
    s.iter().position(|&b| b == 0).map_or(s, |end| &s[..end])
}

/// One of the five key buffers, *named* rather than pointed at.
///
/// `Copy`, and holding a `&'static` to the cell rather than a pointer into
/// it, so making one needs no `unsafe` and every operation takes its own
/// short borrow. Each method is a leaf: nothing in here reaches user code.
#[derive(Debug)]
pub(crate) struct KeysRef<T: 'static>(&'static GlobalCell<T>);

impl<T> Clone for KeysRef<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for KeysRef<T> {}

/// The register being recorded into by `q`.
pub(crate) fn recordbuff() -> KeysRef<Vec<u8>> {
    KeysRef(&RECORDBUFF)
}

/// First readahead buffer: command translations (`x` stuffs `dl`). Read
/// before `readbuf2`.
pub(crate) fn readbuf1() -> KeysRef<StuffBuf> {
    KeysRef(&READBUF1)
}

/// Second readahead buffer: what `.` replays.
pub(crate) fn readbuf2() -> KeysRef<StuffBuf> {
    KeysRef(&READBUF2)
}

impl<T: KeySink> KeysRef<T> {
    /// Append `bytes`, which must already be in typeahead encoding.
    pub(crate) fn add_bytes(self, bytes: &[u8]) {
        if !bytes.is_empty() {
            self.0.with_mut(|buf| buf.put(bytes));
        }
    }

    /// Append the decimal spelling of `n`.
    pub(crate) fn add_num(self, n: c_int) {
        self.0.with_mut(|buf| buf.put_num(n));
    }

    /// Append byte or special key `c`; see [`KeySink::put_byte`].
    pub(crate) fn add_byte(self, c: Key) {
        self.0.with_mut(|buf| buf.put_byte(c));
    }

    /// Append character `c`; see [`KeySink::put_char`].
    pub(crate) fn add_char(self, c: Key) {
        self.0.with_mut(|buf| buf.put_char(c));
    }
}

impl<T: Default> KeysRef<T> {
    /// Move the buffer out of its cell, leaving an empty one behind.
    pub(crate) fn take(self) -> T {
        self.0.take()
    }

    /// Install `buf`, dropping whatever the cell held.
    pub(crate) fn set(self, buf: T) {
        self.0.set(buf);
    }
}

impl KeysRef<StuffBuf> {
    /// The next byte, or NUL when there is none; see [`StuffBuf`].
    fn read(self, advance: bool) -> u8 {
        self.0.with_mut(|buf| buf.read(advance))
    }

    /// Whether nothing is waiting to be read.
    fn is_empty(self) -> bool {
        self.0.with(StuffBuf::is_empty)
    }
}

impl KeysRef<Vec<u8>> {
    /// A copy of the contents.
    #[cfg(test)]
    pub(crate) fn bytes(self) -> Vec<u8> {
        self.0.with(Vec::clone)
    }

    /// How many bytes it holds.
    pub(crate) fn len(self) -> usize {
        self.0.with(Vec::len)
    }

    /// Delete the last `len` bytes, if there are that many.
    pub(crate) fn delete_tail(self, len: usize) {
        self.0.with_mut(|buf| {
            if let Some(keep) = buf.len().checked_sub(len) {
                buf.truncate(keep);
            }
        });
    }
}

/// The contents of the record buffer, clearing the buffer.
///
/// `K_SPECIAL` in the answer is escaped.
pub fn get_recorded() -> Vec<u8> {
    let mut recorded = recordbuff().take();

    // Drop the characters added last, which must be the (possibly mapped)
    // keys that stopped the recording.
    let mut len = recorded.len();
    if len >= LAST_RECORDED_LEN.get() {
        len -= LAST_RECORDED_LEN.get();
    }
    // Stopping a recording from Insert mode with CTRL-O q also leaves the
    // CTRL-O behind.
    if len > 0 && !RESTART_EDIT.get().is_nul() && Key::byte(recorded[len - 1]) == Key::ctrl(b'O') {
        len -= 1;
    }
    recorded.truncate(len);
    recorded
}

/// Write `n` into `out` as decimal digits and answer how many there are.
///
/// `out` is upstream's 32-byte scratch array, which no `c_int` can overrun.
fn write_int(out: &mut [u8; 32], n: c_int) -> usize {
    let negative = n < 0;
    // Build the digits backwards, on the magnitude as a u32 so that
    // `c_int::MIN` is representable.
    let mut magnitude = n.unsigned_abs();
    let mut at = out.len();
    loop {
        at -= 1;
        out[at] = b'0' + u8::try_from(magnitude % 10).expect("a digit");
        magnitude /= 10;
        if magnitude == 0 {
            break;
        }
    }
    if negative {
        at -= 1;
        out[at] = b'-';
    }
    let len = out.len() - at;
    out.copy_within(at.., 0);
    len
}

/// One byte from the read buffers, `readbuf1` first. No translation is done,
/// so `K_SPECIAL` is still escaped.
pub(crate) fn read_readbuffers(advance: bool) -> u8 {
    let c = readbuf1().read(advance);
    if c == 0 { readbuf2().read(advance) } else { c }
}

/// Make the next stuffed keys be read before the readahead already waiting.
pub(crate) fn start_stuff() {
    READBUF1.with_mut(StuffBuf::insert_at_reader);
    READBUF2.with_mut(StuffBuf::insert_at_reader);
}

/// Whether the stuff buffer is empty.
pub fn stuff_empty() -> bool {
    readbuf1().is_empty() && readbuf2().is_empty()
}

/// Whether `readbuf1` is empty. There may still be redo characters in
/// `readbuf2`.
pub fn readbuf1_empty() -> bool {
    readbuf1().is_empty()
}

/// Set a typeahead character that `flush_buffers` will not throw away.
pub fn typeahead_noflush(c: u8) {
    TYPEAHEAD_CHAR.set(c);
}

/// Throw away the stuff buffer and the mapped characters in the typeahead
/// buffer, as an error does.
///
/// `FLUSH_INPUT` additionally drains everything the OS has for us, which is
/// what a CTRL-C wants: an escape sequence arrives one byte at a time and
/// leaving half of it behind would make the rest read as literal keys.
pub fn flush_buffers(flush_typeahead: FlushBuffers) {
    init_typebuf();

    if typeahead().maplen() > 0 {
        // Discarding a mapping's unconsumed keys: the mapping will never
        // complete, so neither will its composite.
        atom_composite_abort();
    }
    if !readbuf2().is_empty() && visual_active() {
        // This discards the keys of a `.`, the operator that would end the
        // selection among them. Visual mode ends when the command does, not
        // here, where its autocommands would run inside a message or the
        // typeahead read.
        VISUAL_NEED_END.set(true);
    }
    // Emptied outright, not read until a NUL: a NUL byte in either would
    // otherwise stop the drain and leave what follows it to run.
    drop(READBUF1.take());
    drop(READBUF2.take());

    if flush_typeahead == FLUSH_INPUT {
        // Drain what the OS has for us as well, into a buffer as long as
        // the typeahead's storage, which is what upstream reads into.
        let mut drain = vec![0; typeahead().buflen()];
        while inchar(&mut drain, 10) != Some(0) {}
    }
    flush_typebuf(flush_typeahead == FLUSH_MINIMAL);
}

/// Hide keys from `vim.on_key()` callbacks: keys that are not editor input,
/// read by `getchar()` (#40010) or executed internally (a multicursor dry
/// run). Nests; undone by [`unblock_on_key`].
pub(crate) fn block_on_key() {
    ON_KEY_BLOCKED.set(ON_KEY_BLOCKED.get() + 1);
}

/// Undo one [`block_on_key`].
pub(crate) fn unblock_on_key() {
    ON_KEY_BLOCKED.set(ON_KEY_BLOCKED.get() - 1);
}

/// Flush the map and typeahead buffers and beep about an error.
pub fn beep_flush() {
    // Not during a multicursor replay: a failed motion (`vt;` with no `;`)
    // must not eat the keys typed after it.
    if EMSG_SILENT.get() == 0 && !mc_replaying() {
        flush_buffers(FLUSH_MINIMAL);
    }
    // Counted as a silent beep under `:silent!`.
    vim_beep(OPT_BO_FLAG_ERROR as c_uint);
}

/// Stuff `s` into `readbuf1`, to be read back as keys. It is read up to its
/// first NUL, as upstream's `char *` is.
pub fn stuff_readbuf(s: &[u8]) {
    readbuf1().add_bytes(up_to_nul(s));
}

/// Stuff `s` into the redo read buffer, up to its first NUL.
pub fn stuff_redo_readbuf(s: &[u8]) {
    readbuf2().add_bytes(up_to_nul(s));
}

/// Stuff `s` into `readbuf1` whole, NULs and all: upstream's
/// `stuffReadbuffLen`, for a caller that holds a length.
///
/// The outermost `".` put that has TextPutPre/TextPutPost to fire also
/// keeps a copy (see [`StuffCapture`]).
pub fn stuff_readbuf_len(s: &[u8]) {
    STUFF_CAPTURE.with_mut(|capture| {
        // A nested `".` put stuffs keys of its own; only the outermost one's
        // are its text.
        if capture.depth == 1 {
            capture.text.extend_from_slice(s);
        }
    });
    readbuf1().add_bytes(s);
}

/// What a `".` put stuffed, for its TextPutPre/TextPutPost `regcontents`:
/// upstream's `last_insert_ga` and `add_last_insert`.
///
/// The put does not insert anything itself: it stuffs the keys of the last
/// insert for the main loop to type, so the text the autocommands see is
/// what [`stuff_readbuf_len`] was handed while `depth` was 1.
#[derive(Debug, Default)]
struct StuffCapture {
    /// How many `".` puts with TextPut* autocommands are in flight; 0 when
    /// nothing is captured.
    depth: u32,
    text: Vec<u8>,
}

static STUFF_CAPTURE: GlobalCell<StuffCapture> = GlobalCell::new(StuffCapture {
    depth: 0,
    text: Vec::new(),
});

/// Start capturing what [`stuff_readbuf_len`] stuffs, for a `".` put.
pub(crate) fn begin_stuff_capture() {
    STUFF_CAPTURE.with_mut(|capture| capture.depth += 1);
}

/// End a [`begin_stuff_capture`]; the outermost one drops the text.
pub(crate) fn end_stuff_capture() {
    STUFF_CAPTURE.with_mut(|capture| {
        capture.depth = capture
            .depth
            .checked_sub(1)
            .expect("end_stuff_capture pairs with begin_stuff_capture");
        if capture.depth == 0 {
            capture.text = Vec::new();
        }
    });
}

/// Run `f` with the capture off, for keys a `".` put stuffs that are not
/// part of its text.
pub(crate) fn without_stuff_capture<R>(f: impl FnOnce() -> R) -> R {
    let depth = STUFF_CAPTURE.with_mut(|capture| core::mem::take(&mut capture.depth));
    let out = f();
    STUFF_CAPTURE.with_mut(|capture| capture.depth = depth);
    out
}

/// The text captured so far, or `None` when nothing was.
pub(crate) fn captured_stuff() -> Option<Vec<u8>> {
    STUFF_CAPTURE.with(|capture| (!capture.text.is_empty()).then(|| capture.text.clone()))
}

/// Stuff `s` into `readbuf1`, replacing the characters that would end a
/// command line — CR, NL and ESC — with a space. `s` is read up to its
/// first NUL.
///
/// Used for `:normal` and for the `@` register: an embedded CR would
/// terminate whatever is reading the stuffed text.
pub fn stuff_readbuf_one_line(s: &[u8]) {
    let mut s = up_to_nul(s);
    while let Some(&first) = s.first() {
        if first == K_SPECIAL && s.len() >= 3 {
            // Copy an escaped key code through untouched.
            stuff_readbuf_len(&s[..3]);
            s = &s[3..];
        } else {
            let c = Key::from_code(char_at(s));
            s = &s[char_len(s)..];
            stuff_readbuf_char(if c == Key::CAR || c == Key::NL || c == Key::ESC {
                Key::ascii(b' ')
            } else {
                c
            });
        }
    }
}

/// Stuff one character into `readbuf1`.
pub fn stuff_readbuf_char(c: Key) {
    readbuf1().add_char(c);
}

/// Stuff the decimal spelling of `n` into `readbuf1`.
pub fn stuff_readbuf_number(n: c_int) {
    readbuf1().add_num(n);
}

/// Stuff `arg` into `readbuf1`, one printable run at a time. `arg` is read
/// up to its first NUL.
///
/// With `literally` set, a control character is preceded by CTRL-V so that
/// whatever reads the keys inserts it rather than acting on it; `K_SPECIAL`
/// is then left alone as well, because the text really contains that byte.
pub fn stuffescaped(arg: &[u8], literally: bool) {
    let mut arg = up_to_nul(arg);
    while !arg.is_empty() {
        // Stuff a run of ordinary characters in one go.
        let run = arg
            .iter()
            .position(|&b| !((b' '..0x7f).contains(&b) || (b == K_SPECIAL && !literally)))
            .unwrap_or(arg.len());
        if run > 0 {
            stuff_readbuf_len(&arg[..run]);
        }
        arg = &arg[run..];

        // Then the character that stopped it, one at a time.
        if !arg.is_empty() {
            let c = Key::from_code(char_at(arg));
            arg = &arg[char_len(arg)..];
            if literally && ((c < Key::SPACE && c != Key::TAB) || c == Key::DEL) {
                stuff_readbuf_char(Key::ctrl(b'V'));
            }
            stuff_readbuf_char(c);
        }
    }
}

#[cfg(test)]
mod tests {
    //! The key buffers' semantics -- above all the readahead buffers'
    //! insertion point -- observed through the entry points the editor uses.
    //! Written against the block chain these buffers used to be, and kept
    //! passing across the change to one contiguous buffer.

    use super::*;
    use crate::global_cell::{editor_state::Held, editor_state_lock};
    use crate::keycodes::SpecialKey;

    #[derive(Debug)]
    struct Fresh(#[allow(dead_code, reason = "held for its drop")] Held);

    impl Fresh {
        fn new() -> Self {
            let held = editor_state_lock();
            clear();
            Fresh(held)
        }
    }

    impl Drop for Fresh {
        fn drop(&mut self) {
            clear();
        }
    }

    fn clear() {
        start_stuff();
        while read_readbuffers(true) != 0 {}
        recordbuff().set(Vec::new());
    }

    fn drain() -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let c = read_readbuffers(true);
            if c == 0 {
                return out;
            }
            out.push(c);
        }
    }

    #[test]
    fn text_stuffed_mid_read_is_read_first() {
        let _fresh = Fresh::new();
        stuff_readbuf(b"abc");
        start_stuff();
        assert_eq!(read_readbuffers(true), b'a');
        // Stuffed while reading: in front of what is left, in order.
        stuff_readbuf(b"XY");
        stuff_readbuf(b"Z");
        assert_eq!(read_readbuffers(false), b'X');
        assert_eq!(drain(), b"XYZbc");
    }

    #[test]
    fn a_nul_ends_what_is_stuffed() {
        let _fresh = Fresh::new();
        stuff_readbuf(b"ab\0cd");
        stuff_redo_readbuf(b"r\0s");
        assert_eq!(drain(), b"abr");
    }

    #[test]
    fn delete_tail_takes_back_any_tail_it_has() {
        let _fresh = Fresh::new();
        recordbuff().add_bytes(&[b'a'; 19]);
        recordbuff().add_bytes(b"xyz");
        // Reaching back past the last add (the block chain kept these
        // when they straddled a block boundary).
        recordbuff().delete_tail(4);
        assert_eq!(recordbuff().bytes(), [b'a'; 18]);
        // More than there is: nothing happens.
        recordbuff().delete_tail(19);
        assert_eq!(recordbuff().bytes(), [b'a'; 18]);
        recordbuff().delete_tail(18);
        assert_eq!(recordbuff().len(), 0);
    }

    #[test]
    fn escaped_runs_and_one_line_stuffing() {
        let _fresh = Fresh::new();
        stuffescaped(b"ab\x01c\x80\xfe\x58", true);
        assert_eq!(drain(), b"ab\x16\x01c\xc2\x80\xfe\x58\xc3\xbeX");
        stuff_readbuf_one_line(b"a\rb\x1b\x80kl\n");
        assert_eq!(drain(), b"a b \x80kl ");
    }

    /// Read `n` bytes out of the read buffers.
    fn take(n: usize) -> Vec<u8> {
        (0..n).map(|_| read_readbuffers(true)).collect()
    }

    #[test]
    fn without_start_stuff_text_goes_at_the_end() {
        let _fresh = Fresh::new();
        stuff_readbuf(b"abc");
        assert_eq!(take(1), b"a");
        stuff_readbuf(b"de");
        assert_eq!(drain(), b"bcde");
    }

    #[test]
    fn the_insertion_point_follows_the_reader_past_stuffed_text() {
        let _fresh = Fresh::new();
        stuff_readbuf(b"abcdef");
        assert_eq!(take(1), b"a");
        start_stuff();
        stuff_readbuf(b"XY");
        // A partial read of what was stuffed leaves the point after it.
        assert_eq!(take(1), b"X");
        stuff_readbuf(b"Z");
        assert_eq!(take(3), b"YZb");
        // Read past the stuffed text into the old: the point is the reader.
        stuff_readbuf(b"Q");
        stuff_readbuf(b"R");
        assert_eq!(drain(), b"QRcdef");
    }

    #[test]
    fn start_stuff_before_any_read_puts_text_in_front() {
        let _fresh = Fresh::new();
        stuff_readbuf(b"abc");
        start_stuff();
        stuff_readbuf(b"1");
        stuff_readbuf(b"2");
        // Another start_stuff rewinds the point to the reader again.
        start_stuff();
        stuff_readbuf(b"0");
        assert_eq!(drain(), b"012abc");
    }

    #[test]
    fn start_stuff_with_nothing_read_keeps_its_effect_over_reads() {
        let _fresh = Fresh::new();
        stuff_readbuf(b"abcd");
        start_stuff();
        // Reads with no stuffing between: the point stays with the reader.
        assert_eq!(take(2), b"ab");
        stuff_readbuf(b"X");
        assert_eq!(drain(), b"Xcd");
    }

    #[test]
    fn stuffing_mid_read_crosses_block_sizes() {
        let _fresh = Fresh::new();
        let old: Vec<u8> = (0..50u8).map(|i| b'a' + i % 26).collect();
        for chunk in old.chunks(7) {
            stuff_readbuf_len(chunk);
        }
        assert_eq!(take(3), old[..3]);
        start_stuff();
        let new: Vec<u8> = (0..45u8).map(|i| b'A' + i % 26).collect();
        for chunk in new.chunks(11) {
            stuff_readbuf_len(chunk);
        }
        let mut expected = new.clone();
        expected.extend_from_slice(&old[3..]);
        assert_eq!(drain(), expected);
    }

    #[test]
    fn an_emptied_buffer_starts_over() {
        let _fresh = Fresh::new();
        stuff_readbuf(b"ab");
        start_stuff();
        assert_eq!(drain(), b"ab");
        assert!(stuff_empty());
        // start_stuff on an empty buffer changes nothing.
        start_stuff();
        stuff_readbuf(b"c");
        stuff_readbuf(b"d");
        assert_eq!(take(1), b"c");
        stuff_readbuf(b"e");
        assert_eq!(drain(), b"de");
    }

    #[test]
    fn readbuf1_drains_before_readbuf2() {
        let _fresh = Fresh::new();
        stuff_redo_readbuf(b"rs");
        stuff_readbuf(b"a");
        assert!(!readbuf1_empty());
        assert_eq!(take(2), b"ar");
        assert!(readbuf1_empty());
        assert!(!stuff_empty());
        // A translation stuffed while redo is being read comes first.
        start_stuff();
        stuff_readbuf(b"T");
        stuff_redo_readbuf(b"U");
        assert_eq!(read_readbuffers(false), b'T');
        assert_eq!(drain(), b"TUs");
        assert!(stuff_empty());
    }

    #[test]
    fn special_keys_stuffed_across_block_sizes() {
        let _fresh = Fresh::new();
        let mut expected = Vec::new();
        for i in 0..19u8 {
            stuff_readbuf_char(Key::byte(b'a' + i));
            expected.push(b'a' + i);
        }
        // Three escaped bytes after 19: past a block's 20.
        // U+0080: its second UTF-8 byte is the escape byte itself.
        stuff_readbuf_char(Key::byte(K_SPECIAL));
        expected.push(0xC2);
        expected.extend_from_slice(&key_escape(Key::byte(K_SPECIAL)));
        stuff_readbuf_char(Key::NUL);
        expected.extend_from_slice(&key_escape(Key::NUL));
        stuff_readbuf_char(Key::from_char('€'));
        expected.extend_from_slice("€".as_bytes());
        stuff_readbuf_number(-2_147_483_648);
        expected.extend_from_slice(b"-2147483648");
        assert_eq!(take(20), expected[..20]);
        start_stuff();
        stuff_readbuf_char(SpecialKey::Left.into());
        let mut rest = key_escape(SpecialKey::Left.into()).to_vec();
        rest.extend_from_slice(&expected[20..]);
        assert_eq!(drain(), rest);
    }

    #[test]
    fn saved_typeahead_nests_and_keeps_the_insertion_point() {
        let _fresh = Fresh::new();
        stuff_readbuf(b"abc");
        stuff_redo_readbuf(b"r");
        start_stuff();
        assert_eq!(take(1), b"a");
        let mut outer = TypeaheadSave::default();
        save_typeahead(&mut outer);
        assert!(stuff_empty());
        stuff_readbuf(b"in");
        assert_eq!(take(1), b"i");
        let mut inner = TypeaheadSave::default();
        save_typeahead(&mut inner);
        assert!(stuff_empty());
        stuff_readbuf(b"deep");
        restore_typeahead(&mut inner);
        assert_eq!(drain(), b"n");
        restore_typeahead(&mut outer);
        // What was saved mid-read is still read from where it was, and the
        // insertion point is still the reader's.
        stuff_readbuf(b"X");
        assert_eq!(drain(), b"Xbcr");
    }

    /// Empty the redo pair.
    fn clear_redo() {
        restore_redobuff(&mut RedoState::default());
    }

    /// The previous change's keys, as `CTRL-O .` would replay them.
    fn old_redo_keys() -> Vec<u8> {
        if start_redo(0, true).is_err() {
            return Vec::new();
        }
        drain()
    }

    #[test]
    fn saved_redo_nests_as_copies() {
        let _fresh = Fresh::new();
        clear_redo();
        redo_new(CmdSpec::EMPTY);
        redo_append_str(b"dw");
        redo_new(CmdSpec::EMPTY);
        redo_append_str(b"x");
        let mut outer = RedoState::default();
        save_redobuff(&mut outer);
        // A copy of the current one is left behind; the old one is moved.
        assert_eq!(redo_keys(None), b"x");
        assert!(old_redo_keys().is_empty());
        redo_append_str(b"y");
        let mut inner = RedoState::default();
        save_redobuff(&mut inner);
        assert_eq!(redo_keys(None), b"xy");
        redo_append_str(&[b'z'; 40]);
        restore_redobuff(&mut inner);
        assert_eq!(redo_keys(None), b"xy");
        restore_redobuff(&mut outer);
        assert_eq!(redo_keys(None), b"x");
        assert_eq!(old_redo_keys(), b"dw");
        clear_redo();
    }

    #[test]
    fn redo_holds_escaped_keys_across_block_sizes() {
        let _fresh = Fresh::new();
        clear_redo();
        redo_new(CmdSpec::EMPTY);
        let mut expected = Vec::new();
        for _ in 0..12 {
            redo_append_char(Key::from_char('é'));
            redo_append_char(Key::byte(K_SPECIAL));
            redo_append_str(b"42");
            expected.extend_from_slice("é".as_bytes());
            expected.push(0xC2);
            expected.extend_from_slice(&key_escape(Key::byte(K_SPECIAL)));
            expected.extend_from_slice(b"42");
        }
        assert_eq!(redo_keys(None), expected);
        clear_redo();
        assert!(redo_keys(None).is_empty());
    }

    #[test]
    fn recorded_bytes_split_across_block_sizes() {
        let _fresh = Fresh::new();
        let mut expected = vec![b'a'; 18];
        recordbuff().add_bytes(&expected);
        // A special key added a byte at a time, straddling 20.
        for &b in &key_escape(Key::byte(K_SPECIAL)) {
            recordbuff().add_bytes(&[b]);
        }
        expected.extend_from_slice(&key_escape(Key::byte(K_SPECIAL)));
        // Taking back the last add, which fits where it was added.
        recordbuff().add_bytes(b"xyz");
        recordbuff().delete_tail(3);
        LAST_RECORDED_LEN.set(0);
        assert_eq!(get_recorded(), expected);
        assert_eq!(recordbuff().len(), 0);
    }

    #[test]
    fn recorded_keys_drop_what_stopped_the_recording() {
        let _fresh = Fresh::new();
        recordbuff().add_bytes(b"ihello");
        recordbuff().add_bytes(b"q");
        LAST_RECORDED_LEN.set(1);
        assert_eq!(get_recorded(), b"ihello");
        // Read out: nothing recorded is still a string.
        LAST_RECORDED_LEN.set(0);
        assert_eq!(get_recorded(), b"");
    }
}
