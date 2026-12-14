# Contributing to Adventure Mods

## Run from source

Install Rust and add two tools to your `PATH` before running `cargo run`. The published packages bundle both.

- [7-Zip](https://github.com/ip7z/7zip) provides `7zz`. Some mods need RAR support, which distribution builds of `7z` may omit.
- [HDiffPatch](https://github.com/sisong/HDiffPatch) provides `hpatchz` to convert Sonic Adventure DX to the 2004 version.

With `make` and a C++ compiler installed, build the tools the same way the packages do.

```sh
build-aux/build-tools.sh ~/.local/bin
cargo run
```

To use tools elsewhere, set `ADVENTURE_MODS_7ZZ` and `ADVENTURE_MODS_HPATCHZ` to their executable paths.

## Build packages

### Flatpak

Run `make flatpak` to install the development build for the current user. The production manifest requires Flatpak 1.18 or newer for controller access.

```sh
make flatpak FLATPAK_MANIFEST=build-aux/io.github.astrovm.AdventureMods.json
```

The build uses `uv` to generate the crate list from `Cargo.lock` with `build-aux/flatpak/cargo-sources.sh`. Flatpak builds offline, including 7-Zip and HDiffPatch from source.

### AppImage

Run `make appimage` with Podman. The build uses `ubuntu:22.04` for compatibility with glibc 2.35 or newer. Look for `appimage-build/AdventureMods-v<version>-<arch>.AppImage` and its `.zsync` file. Local builds use the host architecture. GitHub Releases include both x86_64 and aarch64.

## Test

### Fuzzing

Install nightly Rust, then run `cargo install cargo-fuzz`. This command tests the Steam VDF parser with random text.

```sh
cd fuzz && cargo +nightly fuzz run vdf
```

### Mutation testing

Install `cargo-mutants` 27.1.0 and `cargo-nextest`. Use `xvfb-run` for window tests without a display.

```sh
scripts/mutants.sh diff origin/main   # Changed lines in src/
scripts/mutants.sh shard 3/64         # Fourth of 64 parts
```

[cargo-mutants](https://mutants.rs) changes code and reruns the tests. Check `build/mutants/mutants.out/` for `missed.txt`, `caught.txt`, `timeout.txt` and individual logs. For each missed change, check whether it alters behavior before adding a test.

The **Mutants** workflow reports results without blocking merges.

- For changes to `src/`, it comments on missed changes and removes the comment when tests catch them all.
- For changes to the mutation setup, it also runs part 0 of 64.
- Each Saturday it runs 16 of 64 parts and reports survivors in the **Missed mutants** issue.

## Translations

Adventure Mods follows the system language and supports English, Spanish, French, German, Italian and Japanese. It embeds the gettext catalogs from `po/`. Mark text with `tr!`, `trc!` (context), `trf!` (named values) or `trn!` (count).

- **Fix a translation** in `po/<language>.po`.
- **Add a language** to `po/LINGUAS`. Run `msginit -i po/adventure-mods.pot -l <code> -o po/<code>.po --no-translator`, then add its code and plural rule to `LANGUAGES` in `src/i18n.rs`.
- **After changing app text**, run `sh build-aux/update-po.sh` with GNU gettext 0.24 or newer. CI checks for stale catalogs.
- **After changing Japanese text**, run `sh build-aux/subset-japanese-fonts.sh` to include all required characters.
