# Adventure Mods

**Set up mods for Sonic Adventure DX, Sonic Adventure 2 and Shadow Recompiled on Linux.**

Adventure Mods finds your games, downloads community mods and sets up SA Mod Manager. You can use each game on its own.

<p align="center">
  <img src="data/screenshots/welcome.png" alt="Shadow Recompiled selected alongside Sonic Adventure DX and Sonic Adventure 2" width="400">
  &nbsp;&nbsp;
  <img src="data/screenshots/mod-selection.png" alt="Choose Mods showing the Shadow Reloaded preset, mod preview and download size" width="400">
</p>

## Before you start

Install Steam and **Proton 10.0** from **Library** → **Tools**. SA Mod Manager needs Proton 10.0. It can stop running with Proton 11, Experimental or Hotfix.

- **Sonic Adventure DX or Sonic Adventure 2**. Install the game in Steam. Force Proton 10.0 under **Properties** → **Compatibility**. Launch the game once and close it.
- **Shadow Recompiled**. Install the [official Linux or Flatpak release](https://github.com/FoxWorkshop/ShadowRecomp/releases/latest) and follow its installer to supply your own game data. Only the mod manager uses Proton. You can play Shadow Recompiled directly on Linux.

## ⬇️ Install

**Flatpak (recommended)**

[Install Adventure Mods](https://flatpak.4st.li/apps/io.github.astrovm.AdventureMods/install/), or use the terminal:

```sh
flatpak install https://flatpak.4st.li/io.github.astrovm.AdventureMods.flatpakref
```

**AppImage**

Download the latest AppImage from [GitHub Releases](https://github.com/astrovm/AdventureMods/releases/latest).

**Snap**

Download the `.snap` for your computer from [GitHub Releases](https://github.com/astrovm/AdventureMods/releases/latest), then install it:

```sh
sudo snap install --dangerous AdventureMods-*.snap
```

The Snap needs access to your Steam folder. For Shadow Recompiled, select **Choose Steam Folder** during setup. Select the Steam folder that contains `config` and `userdata` so Adventure Mods can add a shortcut and a separate Proton prefix. For the two Sonic games, select **Grant Access** or connect the Snap interfaces in a terminal.

```sh
snap connect adventure-mods:steam-config && snap connect adventure-mods:steam-games
```

## 🚀 Use

Open **Adventure Mods** from your application menu and follow the setup wizard.

It works with a controller too, so you can use it from the couch or in Steam Deck's Game Mode (add it to Steam as a non-Steam game). The D-pad or left stick moves, **A** selects, **B** goes back and **Start** continues.

### Shadow Recompiled

1. Sign in to the Steam account you want to use. Exit Steam completely so it can read the new shortcut when it starts again. On Steam Deck, do this in **Desktop Mode**.
2. Open Adventure Mods and select **Shadow Recompiled**. If Adventure Mods found the game, select **Set Up**. If there are multiple copies, select one under **Installation** first.
3. If your game is missing, select **Choose Folder**. For the Linux download, select the folder containing the actual `ShadowRecomp` executable. For Flatpak, select `~/.var/app/io.github.foxworkshop.shadowrecomp/data`. Press **Ctrl+H** to show hidden folders in the file chooser. Adventure Mods remembers the folder and opens setup.
4. If you have more than one Steam installation or need to grant access, select **Choose Steam Folder**. Choose the Steam folder that contains `config` and `userdata`. If Proton 10.0 is on another drive, select **Choose Steam Folder** again and choose the Steam library on that drive.
5. Select **Continue**, choose a preset or individual mods, then select **Install**. If you see **Confirm Access**, check that Steam has exited. For Flatpak Steam, also check the permissions below. The game keeps its own language and display settings.
6. Start the game directly or select **Open Manager**. In Steam, the shortcut opens SA Mod Manager under Proton 10.0. If Adventure Mods cannot open the selected Steam client, open the shortcut from that client's library. Use **Save & Play** to apply changes and start the native game.

#### If Steam is a Flatpak

Steam and Adventure Mods need separate access to the game. Exit Steam. In [Flatseal](https://flathub.org/apps/com.github.tchx84.Flatseal), select **Steam** → **Filesystem** → **Other files**. Grant only the folders for the copy you use.

1. For a native game, give Steam read and write access to the game folder, for example `~/Games/ShadowRecomp`.
2. For a Flatpak game, give Steam read and write access to `~/.var/app/io.github.foxworkshop.shadowrecomp/data`. SA Mod Manager also checks for the game binary. Add `~/.local/share/flatpak/app/io.github.foxworkshop.shadowrecomp:ro` for a user installation or `/var/lib/flatpak/app/io.github.foxworkshop.shadowrecomp:ro` for a system installation. Run `flatpak info --show-location io.github.foxworkshop.shadowrecomp` to see which one you have.
3. Return to Adventure Mods. Select **Check Again**. If the sandbox cannot check the grant, select **Confirm Access** after you set it. To play a Flatpak game, use **Save** in the manager and open Shadow Recompiled from the desktop.

#### Choose mods

| Preset | Included mods |
| --- | --- |
| **Shadow Reloaded** (default) | [Shadow Reloaded](https://gamebanana.com/mods/741459), which reworks missions and includes Model Fixes, plus the three shared mods below |
| **Original Enhanced** | [UI Fixes](https://gamebanana.com/mods/745199), [Model Fixes](https://gamebanana.com/mods/744779), [A Rank Stars Fix](https://gamebanana.com/mods/754989) and the three shared mods below |
| Both presets | [SFX Overhaul](https://gamebanana.com/mods/753099), [High(er) Res Textures](https://gamebanana.com/mods/742607) and [Remastered Flashbacks](https://gamebanana.com/mods/747389) |

You can add [Adventure Camera](https://gamebanana.com/mods/742645) and [Shadow Retranslated](https://gamebanana.com/mods/745724) to **Original Enhanced**. Choosing a mod turns off conflicting mods. Remastered Flashbacks uses the closest available screen ratio, including 16:10 on Steam Deck.

The native and Flatpak games have separate shortcuts. Before moving the game to another drive, select **Restore** and rename the old shortcut in Steam. If you already moved the game, Adventure Mods can recognize an unchanged profile even after a rename. If it cannot find a unique match, it keeps the backup and leaves the profiles alone. Adventure Mods does not overwrite conflicting shortcuts.

Adventure Mods leaves manual mods and their activation alone. If a manual mod uses a folder needed by the selection, deselect the mod in Adventure Mods or move the manual copy out of `mods` first. If an enabled manual mod conflicts with setup or restore, disable it in SA Mod Manager and try again.

Close Shadow Recompiled and SA Mod Manager before changing mods. Updates keep your settings, saves and added files. If a new release would overwrite a personal file, setup stops and shows the file name. Move that file outside the mod folder and try again. If a save changes during an update, check the extra copy at the path shown in the warning before you retry.

To repair missing mod files or an incomplete .NET installation, reconnect to the internet and run setup again. If a newer .NET host blocks the manager from starting, repair the version shown in the error first.

**Restore** returns the catalog mods to their previous state in each profile you changed. It keeps personal mods, downloads, the manager and its Steam shortcut. The native executable stays in place.

## Features

- **Finds your games.** Detects SADX and SA2 in Steam libraries. For Shadow Recompiled, it checks common Linux folders, Flatpak data and the active Steam account’s non-Steam shortcuts.
- **Lots of mods.** Includes 30 SADX mods, 16 SA2 mods and 9 Shadow Recompiled mods.
- **SADX presets.** DX Enhanced and Dreamcast Restoration.
- **One step.** Installs mod managers, mods and dependencies together.
- **Good settings.** Configures screen resolution and window mode for both Sonic games.
- **Your languages.** Saves the subtitle and voice languages for each Sonic game.
- **Couch friendly.** Big text and buttons, with full controller support.
- **Speaks your language.** English, Spanish, French, German, Italian and Japanese, following your system language.

## CLI (optional)

<p align="center">
  <img src="data/screenshots/cli.png" alt="The terminal setup wizard lists all three games and highlights Shadow Recompiled" width="600">
</p>

The graphical app is recommended for most people. From a terminal, start with the interactive setup wizard:

```sh
flatpak run io.github.astrovm.AdventureMods setup
```

- **Interactive by default.** It walks you through game selection, mods and install steps.
- **Scriptable.** Leave out game or mod flags to stay interactive. Pass them only for a fully non-interactive run.

<details>
<summary><b>Other commands</b></summary>

| Command                      | What it does                                                                      |
| ---------------------------- | --------------------------------------------------------------------------------- |
| `detect`                     | Show detected game installs, their Proton status and inaccessible Steam libraries |
| `list-mods --game sadx\|sa2\|shadow` | List available presets and mods for a game                                        |

```sh
flatpak run io.github.astrovm.AdventureMods detect
flatpak run io.github.astrovm.AdventureMods list-mods --game sadx
flatpak run io.github.astrovm.AdventureMods --help
```

</details>

<details>
<summary><b>Non-interactive setup options</b></summary>

Use these with `setup` for scripting. When game, path or mod selection is left out, `setup` stays interactive.

| Flag                         | What it does                                 |
| ---------------------------- | -------------------------------------------- |
| `--game sadx\|sa2\|shadow`           | Select the game                              |
| `--game-path /path`          | Select an installation folder                     |
| `--preset "Name"`            | Named preset (SADX or Shadow Recompiled)                     |
| `--all-mods`                 | Install all recommended SADX or SA2 mods                 |
| `--mods slug1,slug2`         | Select mods by slug, or `none` for Shadow                |
| `--subtitle-language`        | Select subtitles                             |
| `--voice-language`           | Select `japanese` or `english` voices        |
| `--width`, `--height`        | Set resolution or choose the Flashbacks variant             |
| `--libraryfolders-vdf /path` | Use a specific `libraryfolders.vdf` file     |
| `--steam-library /path`      | Add a Steam library or select the Steam client folder for Shadow |
| `--steam-access-confirmed`   | Confirm that Steam has exited and has folder access when Adventure Mods cannot check |

For Shadow Recompiled, use `--game-path` to choose between installations. If Proton 10 is in another library, repeat `--steam-library` with that library's path. Steam must list the library in `libraryfolders.vdf`.

If a sandbox hides the game folder from Adventure Mods, use **Choose Folder** once to grant access. You can also grant access for one command. For the Steam Flatpak, [grant Steam access separately](#if-steam-is-a-flatpak). The confirmation flag does not change permissions or bypass a failed access check.

```sh
flatpak run --filesystem="$HOME/.var/app/io.github.foxworkshop.shadowrecomp/data" \
  io.github.astrovm.AdventureMods detect
```

The two Sonic games support these subtitle languages.

| Game | Languages                                                         |
| ---- | ----------------------------------------------------------------- |
| SADX | `japanese`, `english`, `french`, `spanish`, `german`              |
| SA2  | `english`, `german`, `spanish`, `french`, `italian`, `japanese`   |

```sh
flatpak run io.github.astrovm.AdventureMods setup --game sadx --preset "DX Enhanced"
flatpak run io.github.astrovm.AdventureMods list-mods --game shadow
flatpak run io.github.astrovm.AdventureMods setup --game shadow --preset "Original Enhanced"
flatpak run io.github.astrovm.AdventureMods setup --game shadow --mods none
flatpak run io.github.astrovm.AdventureMods restore --game shadow
flatpak run io.github.astrovm.AdventureMods setup --help
```

</details>

<details>
<summary><b>Development</b></summary>

**Flatpak** (Devel manifest, installs for the current user)

```sh
make flatpak
```

Production manifest: `make flatpak FLATPAK_MANIFEST=build-aux/io.github.astrovm.AdventureMods.json` (needs Flatpak 1.18 or newer for its controller permission)

It builds offline, like Flathub: `build-aux/flatpak/cargo-sources.sh` first lists every crate in `Cargo.lock` (it needs `uv`), and 7-Zip and HDiffPatch build from source.

**AppImage** (Podman + `ubuntu:22.04`, matching CI, so it runs on any distro with glibc 2.35 or newer)

```sh
make appimage
```

Output: `appimage-build/AdventureMods-v<version>-<arch>.AppImage` and `.zsync`.

Builds match the host architecture (x86_64 or aarch64). GitHub Releases publish both.

**From source** (`cargo run`)

Every package bundles two tools that `cargo run` needs on your PATH:

- `7zz` from [7-Zip](https://github.com/ip7z/7zip). Distro packages often name it `7z` and leave out RAR support, which some mods need.
- `hpatchz` from [HDiffPatch](https://github.com/sisong/HDiffPatch). SADX setup uses it to make the 2004 version.

`build-aux/build-tools.sh ~/.local/bin` builds both from source, the same way every package does (needs `make` and a C++ compiler). To use copies elsewhere, set `ADVENTURE_MODS_7ZZ` and `ADVENTURE_MODS_HPATCHZ` to their paths.

**Fuzzing** (needs nightly Rust and `cargo install cargo-fuzz`)

```sh
cd fuzz && cargo +nightly fuzz run vdf
```

It feeds random text to the parser for Steam's `.vdf` files.

**Mutation testing** (needs `cargo-mutants` 27.1.0 and `cargo-nextest`; the window tests need a display, so use `xvfb-run` without one)

```sh
scripts/mutants.sh diff origin/main   # the lines of src/ this branch changed
scripts/mutants.sh shard 3/64         # the 4th of 64 equal parts of every mutant
```

[cargo-mutants](https://mutants.rs) changes the code in small ways, such as flipping a comparison or emptying a function, and runs the tests for each change. A change no test notices is a missed mutant: code whose behavior nothing checks. Results land in `build/mutants/mutants.out` (`missed.txt`, `caught.txt`, `timeout.txt` and a log per mutant).

It never blocks a merge. On a pull request that changes `src/`, the `Mutants` workflow mutates the changed lines and keeps one comment listing what no test caught; the comment goes away once everything is caught. Each one is a lead for a follow-up PR, unless the change doesn't alter behavior. A pull request that changes the mutation setup also runs part 0 of 64, so a broken setup shows before the weekly run. Every Saturday it runs a quarter of all mutants, 16 of the 64 parts, and lists what survived in the open "Missed mutants" issue.

</details>

<details>
<summary><b>Translations</b></summary>

The app's text lives in gettext catalogs in `po/`, built into the binary.

- **Fix a translation.** Edit `po/<language>.po`.
- **Add a language.** Add its code to `po/LINGUAS`, run `msginit -i po/adventure-mods.pot -l <code> -o po/<code>.po --no-translator`, then add it to `LANGUAGES` in `src/i18n.rs` with its plural rule.
- **Changed the app's text?** Run `sh build-aux/update-po.sh` (GNU gettext 0.24 or newer). CI fails if the catalogs are out of date.
- **Japanese text changed?** Run `sh build-aux/subset-japanese-fonts.sh` so the font has every character.

Mark text in code with `tr!`, `trc!` (with a context), `trf!` (with `{name}` values) or `trn!` (with a count).

</details>

## Credits

The Shadow Recompiled cover uses [Raphael Drew Boltman’s artwork on SteamGridDB](https://www.steamgriddb.com/hero/9097) and [Deep-Sea Berry’s project logo](https://github.com/FoxWorkshop/ShadowRecompResources/blob/master/images/logo/logo.png). The mod previews come from the authors’ GameBanana pages linked above.
