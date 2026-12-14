# Adventure Mods

Install mods for **Sonic Adventure DX**, **Sonic Adventure 2** and **Shadow Recompiled** on Linux and Steam Deck. Adventure Mods finds your games and sets up SA Mod Manager.

**[Install with Flatpak](https://flatpak.4st.li/apps/io.github.astrovm.AdventureMods/install/)** (recommended) · [Download AppImage or Snap](https://github.com/astrovm/AdventureMods/releases/latest)

<p align="center">
  <img src="data/screenshots/welcome.png" alt="Shadow Recompiled selected alongside Sonic Adventure DX and Sonic Adventure 2" width="400">
  &nbsp;&nbsp;
  <img src="data/screenshots/mod-selection.png" alt="Choose Mods showing the Shadow Reloaded preset, mod preview and download size" width="400">
</p>

<details>
<summary>Flatpak and Snap install commands</summary>

**Flatpak**

```sh
flatpak install https://flatpak.4st.li/io.github.astrovm.AdventureMods.flatpakref
```

**Snap**

Download the `.snap` for your architecture from GitHub Releases. Run this command in the download folder.

```sh
sudo snap install --dangerous AdventureMods-*.snap
```

For Sonic, select **Grant Access** in the app or connect the Steam folders manually.

```sh
snap connect adventure-mods:steam-config && snap connect adventure-mods:steam-games
```

For Shadow, use [**Choose Steam Folder**](docs/shadow-recompiled.md#steam-folders) during setup.

</details>

## Quick start

In Steam, install **Proton 10.0** from **Library** → **Tools**. SA Mod Manager can fail with Proton 11, Experimental or Hotfix.

| Game | Before setup |
| --- | --- |
| **Sonic Adventure DX** or **Sonic Adventure 2** | Install the game in Steam. Force **Proton 10.0** under **Properties** → **Compatibility**. Launch the game once and close it. |
| **Shadow Recompiled** | Run the [Linux or Flatpak installer](https://github.com/FoxWorkshop/ShadowRecomp/releases/latest) with your own game data. Sign in to Steam, then exit Steam completely. On Steam Deck, use **Desktop Mode**. |

Open **Adventure Mods**, select your game and choose **Set Up**. Pick your mods and follow the prompts.

If Shadow is missing, select **Choose Folder**. The [Shadow guide](docs/shadow-recompiled.md) covers Flatpak Steam permissions, presets and recovery.

For Steam Deck **Game Mode**, add Adventure Mods to Steam as a non-Steam game. Move with the D-pad or left stick. Press **A** to select, **B** to go back or **Start** to continue.

## Command line

Start interactive setup with Flatpak or see the [command reference](docs/cli.md) for scripts.

```sh
flatpak run io.github.astrovm.AdventureMods setup
```

<p align="center">
  <img src="data/screenshots/cli.png" alt="The terminal setup wizard lists all three games and highlights Shadow Recompiled" width="600">
</p>

## Contributing

[Build, test or translate Adventure Mods](CONTRIBUTING.md).

## Credits

Shadow Recompiled cover by [Raphael Drew Boltman](https://www.steamgriddb.com/hero/9097) with the [logo by Deep-Sea Berry](https://github.com/FoxWorkshop/ShadowRecompResources/blob/master/images/logo/logo.png). Mod previews by the [mod authors](docs/shadow-recompiled.md#choose-mods).
