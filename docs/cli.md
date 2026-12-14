# Command line

[Prepare your game](../README.md#quick-start), then start interactive setup. The examples use Flatpak.

```sh
flatpak run io.github.astrovm.AdventureMods setup
```

## Find games and mods

`detect` shows installations, Proton status and Steam libraries that need access. Use `list-mods` to find preset names and mod IDs for `sadx`, `sa2` or `shadow`.

```sh
flatpak run io.github.astrovm.AdventureMods detect
flatpak run io.github.astrovm.AdventureMods list-mods --game sadx
flatpak run io.github.astrovm.AdventureMods list-mods --game shadow
flatpak run io.github.astrovm.AdventureMods --help
flatpak run io.github.astrovm.AdventureMods setup --help
```

## Choose mods

For Sonic Adventure DX, choose `DX Enhanced` or `Dreamcast Restoration`. For Shadow, [compare the presets](shadow-recompiled.md#choose-mods) or use `--mods none` to set up the manager without catalog mods.

```sh
flatpak run io.github.astrovm.AdventureMods setup --game sadx --preset "DX Enhanced"
```

For a script without prompts, supply `--game`, `--game-path` and **one** of `--preset`, `--mods` or `--all-mods`. Adjust the path to match your installation. Exit Steam before setting up Shadow.

```sh
flatpak run io.github.astrovm.AdventureMods setup --game shadow \
  --game-path "$HOME/Games/ShadowRecomp" --preset "Original Enhanced"
```

## Setup options

| Option | Use |
| --- | --- |
| `--game` | `sadx`, `sa2` or `shadow` |
| `--game-path` | Choose a specific game folder |
| `--preset` | Choose a named preset for Sonic Adventure DX or Shadow |
| `--all-mods` | Install all recommended mods for either Sonic game |
| `--mods` | Pass comma-separated mod IDs or `none` for Shadow |
| `--subtitle-language` | For either Sonic game, use `english`, `japanese`, `french`, `spanish` or `german`. Sonic Adventure 2 also supports `italian`. |
| `--voice-language` | `english` or `japanese` for either Sonic game |
| `--width`, `--height` | Set the Sonic resolution or choose the Shadow Flashbacks aspect ratio |
| `--libraryfolders-vdf` | Read a specific `libraryfolders.vdf` file |
| `--steam-library` | Add a Steam library or select the Steam client folder for Shadow |
| `--steam-access-confirmed` | Confirm that Steam has exited and can access Shadow if the app cannot check |

## Folder access

If Proton 10.0 is on another drive, repeat `--steam-library` with that library's path. Steam must list the library in `libraryfolders.vdf`.

For Shadow, use **Choose Folder** in the app to grant access, or allow access for one command.

```sh
flatpak run --filesystem="$HOME/.var/app/io.github.foxworkshop.shadowrecomp/data" \
  io.github.astrovm.AdventureMods detect
```

[Flatpak Steam needs separate permission](shadow-recompiled.md#if-steam-is-a-flatpak). The confirmation flag cannot grant access or override a failed check.

## Restore

This command restores the previous Shadow mod selection.

```sh
flatpak run io.github.astrovm.AdventureMods restore --game shadow
```

Use `--game-path` to select a copy if you have more than one.
