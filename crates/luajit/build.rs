//! Links the static LuaJIT, luv and lpeg from the prebuilt C dependencies.
//!
//! Nix owns those (`nix/deps.nix`) and exports where they are as
//! `NVIM_DEPS_PREFIX`, from the package and from the dev shell alike; there
//! is deliberately no fallback that downloads and compiles C here.
//!
//! The order is the static linker's: `luv` and `lpeg` call into LuaJIT, so
//! they come before it, and LuaJIT needs `m` and `dl`. `luv` also needs
//! libuv, which `nvim-uv` links: a dependency's library lands after this
//! crate's own.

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
    for lib in ["luv", "lpeg", "luajit-5.1"] {
        println!("cargo:rustc-link-lib=static={lib}");
    }
    println!("cargo:rustc-link-lib=dylib=m");
    println!("cargo:rustc-link-lib=dylib=dl");
}
