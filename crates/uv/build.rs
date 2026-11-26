//! Links the static libuv from the prebuilt C dependencies.
//!
//! Nix owns those (`nix/deps.nix`) and exports where they are as
//! `NVIM_DEPS_PREFIX`, from the package and from the dev shell alike; there
//! is deliberately no fallback that downloads and compiles C here.
//!
//! libuv's own needs on Linux follow it: `dl` for `uv_dlopen`, `rt` for the
//! clocks on an old glibc, and the threads libc already carries.

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=NVIM_DEPS_PREFIX");
    let prefix = PathBuf::from(std::env::var("NVIM_DEPS_PREFIX").expect(
        "NVIM_DEPS_PREFIX must point at the built C-deps prefix; \
         build with `nix build` or from inside the flake dev shell",
    ));
    for libdir in ["lib", "lib64"] {
        println!(
            "cargo:rustc-link-search=native={}",
            prefix.join(libdir).display()
        );
    }
    println!("cargo:rustc-link-lib=static=uv");
    println!("cargo:rustc-link-lib=dylib=dl");
    println!("cargo:rustc-link-lib=dylib=rt");
}
