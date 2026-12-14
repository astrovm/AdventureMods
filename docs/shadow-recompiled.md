# Shadow Recompiled

[Prepare the game and Steam](../README.md#quick-start) before setup. Shadow runs natively on Linux. Only SA Mod Manager uses Proton 10.0.

## Set up the game

1. Close Shadow Recompiled, SA Mod Manager and Steam. On Steam Deck, switch to **Desktop Mode**.
2. In Adventure Mods, select **Shadow Recompiled** → **Set Up**. If you have multiple copies, choose one under **Installation** first.
3. Check the [Steam folders](#steam-folders) if prompted. If you use Steam as a Flatpak, [grant it access](#if-steam-is-a-flatpak).
4. Select **Continue**, [choose your mods](#choose-mods) and select **Install**. Shadow keeps its own language and display settings.

Launch Shadow directly to play. To change mods, select **Open Manager** or open the new shortcut in the Steam library for the account you used during setup.

- **Native game**. Use **Save & Play** in SA Mod Manager.
- **Flatpak game**. Use **Save**, then launch Shadow from the desktop.

## Missing game

Select **Choose Folder**. Press **Ctrl+H** to show hidden folders. Adventure Mods remembers your choice.

| Installation | Folder to select |
| --- | --- |
| Linux download | The folder containing the actual `ShadowRecomp` executable |
| Flatpak | `~/.var/app/io.github.foxworkshop.shadowrecomp/data` |

## Steam folders

For Snap, multiple Steam clients or a folder access prompt, select **Choose Steam Folder**. Choose the Steam folder containing `config` and `userdata`. Adventure Mods adds a shortcut and creates a separate Proton prefix for the manager.

If Proton 10.0 is on another drive, use **Choose Steam Folder** again to select that Steam library. Before selecting **Confirm Access**, check that Steam has exited and can access the game.

## If Steam is a Flatpak

Steam needs its own permissions, even if Adventure Mods can see the game. Exit Steam. In [Flatseal](https://flathub.org/apps/com.github.tchx84.Flatseal), select **Steam** → **Filesystem** → **Other files**.

- **Native game**. Give Steam read and write access to the game folder, for example `~/Games/ShadowRecomp`.
- **Flatpak game**. Give Steam read and write access to `~/.var/app/io.github.foxworkshop.shadowrecomp/data`. The manager also needs read access to the game executable. Run `flatpak info --show-location io.github.foxworkshop.shadowrecomp` and add only the matching entry below.

| Flatpak game location | Read-only permission |
| --- | --- |
| User | `~/.local/share/flatpak/app/io.github.foxworkshop.shadowrecomp:ro` |
| System | `/var/lib/flatpak/app/io.github.foxworkshop.shadowrecomp:ro` |

In Adventure Mods, select **Check Again**. If the app cannot verify the permissions, select **Confirm Access** after granting them.

## Choose mods

Both presets include [SFX Overhaul](https://gamebanana.com/mods/753099), [High(er) Res Textures](https://gamebanana.com/mods/742607) and [Remastered Flashbacks](https://gamebanana.com/mods/747389). Flashbacks uses the closest available aspect ratio, including 16:10 on Steam Deck.

- **Shadow Reloaded** (default) reworks missions and speeds up progression. [Shadow Reloaded](https://gamebanana.com/mods/741459) includes Model Fixes.
- **Original Enhanced** keeps the original missions and adds [UI Fixes](https://gamebanana.com/mods/745199), [Model Fixes](https://gamebanana.com/mods/744779) and [A Rank Stars Fix](https://gamebanana.com/mods/754989). You can also add [Adventure Camera](https://gamebanana.com/mods/742645) and [Shadow Retranslated](https://gamebanana.com/mods/745724).

Choosing a mod turns off conflicting selections. To install just the manager, deselect all mods.

## Updates and recovery

Close the game and manager before changing mods. **Restore** returns the catalog mods to their previous state in each affected profile. It keeps manual mods, downloads, the game executable, the manager and its shortcut.

- **Manual mods**. If a manual copy occupies a folder needed by setup, deselect that mod or move the manual copy outside `mods`. Disable conflicting manual mods in SA Mod Manager before setup or restore.
- **Personal files**. Updates keep settings, saves and added files. If setup reports a filename conflict, move the personal file outside the mod folder. If a save changed during an update, check the extra copy at the path in the warning before retrying.
- **Missing files**. Run setup again while online to repair mod files or an incomplete .NET installation. If a newer .NET host blocks startup, repair the version in the error first.
- **Moving the game**. Select **Restore** and rename the old Steam shortcut before moving the game. Native and Flatpak installations have separate shortcuts. Adventure Mods leaves conflicting shortcuts alone. After a move, it can match an unchanged profile even if you renamed it. If the match is ambiguous, it keeps the backup and leaves the profiles unchanged.
