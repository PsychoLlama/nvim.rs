//! Translated from libvterm's suite (`t/*.test`), by way of neovim's
//! `test/unit/vterm_spec.lua`.

#![forbid(unsafe_code)]

use super::Charset;

/// A UTF-8 decoder carried from one input to the next, and what the last
/// input decoded to.
struct Enc {
    data: [u8; 16],
    out: String,
}

impl Enc {
    fn new() -> Enc {
        let mut data = [0; 16];
        Charset::Utf8.init(&mut data);
        Enc {
            data,
            out: String::new(),
        }
    }

    fn encin(&mut self, input: &[u8]) {
        let mut codepoints = vec![0; input.len()];
        let (len, _) = Charset::Utf8.decode(&mut self.data, input, &mut codepoints);
        let hex: Vec<String> = codepoints[..len].iter().map(|c| format!("{c:x}")).collect();
        self.out = if len > 0 {
            format!("encout {}\n", hex.join(","))
        } else {
            String::new()
        };
    }

    #[track_caller]
    fn decodes(&mut self, expected: &[u8]) {
        let want = format!("{}\n", String::from_utf8_lossy(expected));
        assert_eq!(want, core::mem::take(&mut self.out), "decoder output");
    }
}

#[test]
fn t03encoding_utf8() {
    let mut enc = Enc::new();
    // Low
    enc.encin(b"123");
    enc.decodes(b"encout 31,32,33");
    // We want to prove the UTF-8 parser correctly handles all the sequences.
    // Easy way to do this is to check it does low/high boundary cases, as that
    // leaves only two for each sequence length
    //
    // These ranges are therefore:
    //
    // Two bytes:
    // U+0080 = 000 10000000 =>    00010   000000
    //                       => 11000010 10000000 = C2 80
    // U+07FF = 111 11111111 =>    11111   111111
    //                       => 11011111 10111111 = DF BF
    //
    // Three bytes:
    // U+0800 = 00001000 00000000 =>     0000   100000   000000
    //                            => 11100000 10100000 10000000 = E0 A0 80
    // U+FFFD = 11111111 11111101 =>     1111   111111   111101
    //                            => 11101111 10111111 10111101 = EF BF BD
    // (We avoid U+FFFE and U+FFFF as they're invalid codepoints)
    //
    // Four bytes:
    // U+10000  = 00001 00000000 00000000 =>      000   010000   000000   000000
    //                                    => 11110000 10010000 10000000 10000000 = F0 90 80 80
    // U+1FFFFF = 11111 11111111 11111111 =>      111   111111   111111   111111
    //                                    => 11110111 10111111 10111111 10111111 = F7 BF BF BF
    // 2 byte
    enc.encin(b"\xc2\x80\xdf\xbf");
    enc.decodes(b"encout 80,7ff");
    // 3 byte
    enc.encin(b"\xe0\xa0\x80\xef\xbf\xbd");
    enc.decodes(b"encout 800,fffd");
    // 4 byte
    enc.encin(b"\xf0\x90\x80\x80\xf7\xbf\xbf\xbf");
    enc.decodes(b"encout 10000,1fffff");
    // Next up, we check some invalid sequences
    //  + Early termination (back to low bytes too soon)
    //  + Early restart (another sequence introduction before the previous one was finished)
    // Early termination
    enc.encin(b"\xc2!");
    enc.decodes(b"encout fffd,21");
    enc.encin(b"\xe0!\xe0\xa0!");
    enc.decodes(b"encout fffd,21,fffd,21");
    enc.encin(b"\xf0!\xf0\x90!\xf0\x90\x80!");
    enc.decodes(b"encout fffd,21,fffd,21,fffd,21");
    // Early restart
    enc.encin(b"\xc2\xc2\x90");
    enc.decodes(b"encout fffd,90");
    enc.encin(b"\xe0\xc2\x90\xe0\xa0\xc2\x90");
    enc.decodes(b"encout fffd,90,fffd,90");
    enc.encin(b"\xf0\xc2\x90\xf0\x90\xc2\x90\xf0\x90\x80\xc2\x90");
    enc.decodes(b"encout fffd,90,fffd,90,fffd,90");
    // Test the overlong sequences by giving an overlong encoding of U+0000 and
    // an encoding of the highest codepoint still too short
    //
    // Two bytes:
    // U+0000 = C0 80
    // U+007F = 000 01111111 =>    00001   111111 =>
    //                       => 11000001 10111111 => C1 BF
    //
    // Three bytes:
    // U+0000 = E0 80 80
    // U+07FF = 00000111 11111111 =>     0000   011111   111111
    //                            => 11100000 10011111 10111111 = E0 9F BF
    //
    // Four bytes:
    // U+0000 = F0 80 80 80
    // U+FFFF = 11111111 11111111 =>      000   001111   111111   111111
    //                            => 11110000 10001111 10111111 10111111 = F0 8F BF BF
    // Overlong
    enc.encin(b"\xc0\x80\xc1\xbf");
    enc.decodes(b"encout fffd,fffd");
    enc.encin(b"\xe0\x80\x80\xe0\x9f\xbf");
    enc.decodes(b"encout fffd,fffd");
    enc.encin(b"\xf0\x80\x80\x80\xf0\x8f\xbf\xbf");
    enc.decodes(b"encout fffd,fffd");
    // UTF-16 surrogates U+D800 and U+DFFF
    // UTF-16 Surrogates
    enc.encin(b"\xed\xa0\x80\xed\xbf\xbf");
    enc.decodes(b"encout fffd,fffd");
    // Split write
    enc.encin(b"\xc2");
    enc.encin(b"\xa0");
    enc.decodes(b"encout a0");
    enc.encin(b"\xe0");
    enc.encin(b"\xa0\x80");
    enc.decodes(b"encout 800");
    enc.encin(b"\xe0\xa0");
    enc.encin(b"\x80");
    enc.decodes(b"encout 800");
    enc.encin(b"\xf0");
    enc.encin(b"\x90\x80\x80");
    enc.decodes(b"encout 10000");
    enc.encin(b"\xf0\x90");
    enc.encin(b"\x80\x80");
    enc.decodes(b"encout 10000");
    enc.encin(b"\xf0\x90\x80");
    enc.encin(b"\x80");
    enc.decodes(b"encout 10000");
}
