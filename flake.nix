{
  description = "Port of Neovim to Rust";

  # `fenix.toolchainOf` reads the channel manifest out of a derivation.
  nixConfig.allow-import-from-derivation = true;

  inputs = {
    # Linux-only: the build.rs link line (`-lrt`, `-ldl`/`-lutil`,
    # `--export-dynamic`) and the ported sources are GNU/Linux-bound,
    # so there is nothing buildable to advertise on Darwin.
    systems.url = "github:nix-systems/default-linux";
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

    fenix = {
      url = "github:nix-community/fenix";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      fenix,
      systems,
    }:

    let
      inherit (nixpkgs) lib;

      eachSystem = lib.flip lib.mapAttrs (
        lib.genAttrs (import systems) (
          system:
          import nixpkgs {
            inherit system;
            overlays = [ fenix.overlays.default ];
          }
        )
      );

      # The toolchain everything builds with: the devshell, the package, CI
      # and the release workflow. Stable since c-variadic definitions
      # (`os/cshim.rs`'s Miri `snprintf`) stopped needing a feature gate.
      mkToolchain =
        pkgs:
        (pkgs.fenix.toolchainOf {
          channel = "1.100.0";
          sha256 = "sha256-MFHoWVcPZKjFrLnQnodCXbUsfZcofGfo9tV9fTTvklg=";
        }).withComponents
          [
            "cargo"
            "clippy"
            "rust-analyzer"
            "rust-src"
            "rustc"
            "rustfmt"
          ];

      # The second toolchain, for the three lanes that need unstable compiler
      # flags and nothing else: `just miri*` (Miri), `just asan *`
      # (`-Zsanitizer`, `-Zbuild-std`) and `just randomize-layout`
      # (`-Zrandomize-layout`). It is not on the devshell's PATH; each of those
      # recipes puts `$RUST_NIGHTLY/bin` in front of it for its own commands.
      mkNightlyToolchain =
        pkgs:
        (pkgs.fenix.toolchainOf {
          channel = "nightly";
          date = "2026-07-24";
          sha256 = "sha256-qd4wSkwz4JclURPHYV67uLzYcreME2kmkVGogQIzvMM=";
        }).withComponents
          [
            "cargo"
            "miri"
            "rust-src"
            "rustc"
          ];
    in

    {
      packages = eachSystem (
        system: pkgs:

        let
          toolchain = mkToolchain pkgs;
        in

        rec {
          default = nvim;

          nvim-deps = pkgs.callPackage ./nix/deps.nix {
            src = lib.fileset.toSource {
              root = ./.;
              fileset = lib.fileset.unions [
                ./cmake.deps
                ./cmake
              ];
            };
          };

          nvim = pkgs.callPackage ./nix/package.nix {
            inherit nvim-deps;

            # `src` below is a filtered store path with no `.git`, so build.rs
            # cannot work the version out for itself. Only the flake knows the
            # revision — and only as a sha: a release tag is invisible here, so
            # this always reads as a development build. Releases are cut by
            # `just package <version>`, which states the tag outright.
            # `shortRev` exists only for a clean checkout; a dirty tree has
            # `dirtyShortRev` (already suffixed `-dirty`), and a plain path
            # source has neither.
            nvimRsVersion = "dev-${self.shortRev or self.dirtyShortRev or "unknown"}";

            rustPlatform = pkgs.makeRustPlatform {
              cargo = toolchain;
              rustc = toolchain;
            };

            src = lib.fileset.toSource {
              root = ./.;
              fileset = lib.fileset.unions [
                ./Cargo.toml
                ./Cargo.lock
                ./crates
                ./runtime
                # postInstall installs the license texts next to the binary.
                ./LICENSE.txt
                ./licenses
                # postInstall generates runtime files (syntax tables) with it.
                ./scripts/gen.sh
              ];
            };
          };
        }
      );

      devShells = eachSystem (
        system: pkgs: {
          default = pkgs.mkShell {
            # Link against the same Nix-built C deps as the package; build.rs
            # requires this to be set.
            NVIM_DEPS_PREFIX = "${self.packages.${system}.nvim-deps}";

            # Phase 5 drove the warning count to zero; fail fast on any
            # regression. CI inherits this through `nix develop`, so this is
            # the single source of truth. Opt out for a mid-refactor build
            # with `RUSTFLAGS= cargo build`; `just asan` overrides it with
            # the sanitizer flags (uninstrumented lint parity is fine there).
            RUSTFLAGS = "-D warnings";

            # Where the nightly toolchain lives (see `mkNightlyToolchain`).
            # Only the miri, asan and randomize-layout recipes read it.
            RUST_NIGHTLY = "${mkNightlyToolchain pkgs}";

            # `runtime/doc/tags` is a generated artifact (gitignored): upstream's
            # CMake build produced it, and the package regenerates it in
            # postInstall. A dev binary bakes the in-tree `runtime/` as its
            # runtime dir, so generate the tags here too, once, if missing —
            # otherwise `:help` fails with "E433: No tags file". The tags format
            # is stable, so nixpkgs' nvim yields the same output as ours without
            # needing a compiled binary to bootstrap from.
            shellHook = ''
              if [ -d runtime/doc ] && [ ! -f runtime/doc/tags ]; then
                ${pkgs.neovim}/bin/nvim --headless -u NONE \
                  -c 'helptags runtime/doc' -c 'qa!'
              fi

              # Set up git hooks.
              git config set extensions.worktreeConfig true
              git config set --worktree include.path "$(git rev-parse --show-toplevel)/.gitconfig"
            '';

            packages = [
              (mkToolchain pkgs)
              pkgs.just
              # Runs tests/unit, a process per case (`just cargo-unit`).
              pkgs.cargo-nextest
              # Fans the functional suite out over spec files
              # (`just functionaltest --jobs=N`, scripts/run-tests.sh).
              pkgs.parallel
              # `valgrind --tool=cachegrind|callgrind` is how a perf claim in
              # this tree is settled: instruction counts are deterministic
              # where wall clock on this machine drifts several percent
              # between sessions. test/benchmark/ab/README.md is the method.
              pkgs.valgrind
              # `plugin/zip_spec` drives the zip plugin, which shells out to
              # both, as upstream's CI provides them.
              pkgs.unzip
              pkgs.zip
              pkgs.cmake
              pkgs.ninja
              pkgs.pkg-config
              pkgs.nixfmt
              pkgs.prettier
              pkgs.ruff
              pkgs.stylua
              pkgs.treefmt
              pkgs.luaPackages.luacheck
              pkgs.lua-language-server
            ];
          };
        }
      );
    };
}
