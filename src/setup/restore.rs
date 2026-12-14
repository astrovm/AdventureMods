//! Undo what setup changed in a game folder so Steam launches the unmodded game.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::steam::game::{Game, GameKind};
use crate::{tr, trf};

use super::common::{find_file_icase, sadx_data_dir};

/// Steam launch executables that setup backs up as `<name>.bak` before putting
/// SA Mod Manager in their place.
const LAUNCH_EXECUTABLES: [&str; 2] = ["Launcher.exe", "Sonic Adventure DX.exe"];

#[derive(Debug, Default, PartialEq, Eq)]
pub struct RestoreReport {
    /// Human-readable list of what was put back or removed.
    pub changes: Vec<String>,
    /// SADX was converted to the 2004 layout, which only Steam can undo by
    /// verifying the game files.
    pub needs_steam_verify: bool,
}

/// Left by a restore that needs Steam to repair the converted game files.
/// Steam does not report when a verification finishes, so the next successful
/// 2004 conversion clears it instead.
const STEAM_REPAIR_MARKER: &str = ".adventure-mods-steam-repair";

/// Whether the game still waits for Steam to repair files a restore could
/// not put back, so it must not be treated as an untouched Steam install.
pub fn needs_steam_repair(game_path: &Path) -> bool {
    game_path.join(STEAM_REPAIR_MARKER).is_file()
}

/// Forget a pending Steam repair once the game files are known to be good.
pub fn clear_steam_repair(game_path: &Path) -> Result<()> {
    match std::fs::remove_file(game_path.join(STEAM_REPAIR_MARKER)) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
            Err(err).context("Failed to clear the Steam repair marker")
        }
        _ => Ok(()),
    }
}

/// Whether setup has modified this game folder.
pub fn is_modded(game_path: &Path, game_kind: GameKind) -> bool {
    if game_kind == GameKind::Shadow {
        return super::shadow_profile::is_managed(game_path);
    }
    LAUNCH_EXECUTABLES
        .iter()
        .any(|exe| backup_path(&game_path.join(exe)).exists())
        || data_dll_paths(game_path, game_kind).is_some_and(|(_, orig)| orig.is_file())
        || game_path.join("mods/.modloader").is_dir()
        || is_converted_to_2004(game_path, game_kind)
}

/// Keep the restore bound to the selected folder even if a parent changes
/// while the confirmation dialog is open or the worker is running.
pub(crate) fn restore_confirmed(
    game: &Game,
    restore: fn(&Path, GameKind) -> Result<RestoreReport>,
) -> Result<RestoreReport> {
    let Some(location) = &game.shadow_location else {
        return restore(&game.path, game.kind);
    };
    let dir = super::shadow_profile::open_dir(&game.path)?;
    let root = super::shadow_profile::directory(&dir).join(".");
    location.verify(&game.path, &root)?;
    restore(&root, game.kind)
}

/// Put back the original launcher and data DLL and remove the mod loader.
///
/// Installed mods in `mods/` are kept so a later setup can reuse them; they do
/// nothing without the loader.
pub fn restore_original_game(game_path: &Path, game_kind: GameKind) -> Result<RestoreReport> {
    let mut report = RestoreReport::default();
    if game_kind == GameKind::Shadow {
        if super::shadow_profile::restore(game_path)? {
            report.changes.push(tr!("Restored the previous Shadow mod selection. The manager and downloaded mods were kept.").to_owned());
        }
        return Ok(report);
    }

    for exe in LAUNCH_EXECUTABLES {
        let exe_path = game_path.join(exe);
        let backup = backup_path(&exe_path);
        if backup.is_file() {
            std::fs::rename(&backup, &exe_path)
                .with_context(|| format!("Failed to restore {}", exe_path.display()))?;
            report.changes.push(trf!("Restored {file}", file = exe));
        }
    }

    let manager_copy = game_path.join("SAModManager.exe");
    if manager_copy.is_file() {
        removal_result(std::fs::remove_file(&manager_copy), &manager_copy)?;
        report
            .changes
            .push(trf!("Removed {file}", file = "SAModManager.exe"));
    }

    if let Some((data_dll, orig_dll)) = data_dll_paths(game_path, game_kind)
        && orig_dll.is_file()
    {
        std::fs::rename(&orig_dll, &data_dll)
            .with_context(|| format!("Failed to restore {}", data_dll.display()))?;
        report.changes.push(trf!(
            "Restored {file}",
            file = data_dll
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        ));
    }

    // Without the manager, its recorded release means nothing.
    let _ = std::fs::remove_file(game_path.join(super::common::MANAGER_SOURCE_FILE));

    let loader_dir = game_path.join("mods/.modloader");
    if loader_dir.is_dir() {
        removal_result(std::fs::remove_dir_all(&loader_dir), &loader_dir)?;
        report
            .changes
            .push(tr!("Removed the mod loader").to_owned());
    }

    // Steam verification brings back the Steam files but leaves sonic.exe,
    // which setup and is_modded() read as "already converted". Remove it so
    // a later setup converts again, and mark the game as waiting for Steam
    // to repair the other converted files.
    if is_converted_to_2004(game_path, game_kind) {
        std::fs::write(game_path.join(STEAM_REPAIR_MARKER), "")
            .context("Failed to mark the game as waiting for a Steam repair")?;
        std::fs::remove_file(game_path.join("sonic.exe")).context("Failed to remove sonic.exe")?;
        report
            .changes
            .push(trf!("Removed {file}", file = "sonic.exe"));
    }
    // Also true when an earlier restore already removed sonic.exe but Steam
    // has not repaired the files yet.
    report.needs_steam_verify = needs_steam_repair(game_path);
    tracing::info!(
        "Restored {} at {}: {:?}",
        game_kind.name(),
        game_path.display(),
        report
    );
    Ok(report)
}

/// `steam://` link that asks Steam to verify (and repair) the game's files.
pub fn steam_verify_uri(game_kind: GameKind) -> Option<String> {
    game_kind
        .app_id()
        .map(|id| format!("steam://validate/{id}"))
}

/// The outcome of removing what setup added at `path`, naming it on failure.
fn removal_result(result: std::io::Result<()>, path: &Path) -> Result<()> {
    result.with_context(|| format!("Failed to remove {}", path.display()))
}

fn backup_path(exe: &Path) -> PathBuf {
    exe.with_extension("exe.bak")
}

fn is_converted_to_2004(game_path: &Path, game_kind: GameKind) -> bool {
    game_kind == GameKind::SADX && game_path.join("sonic.exe").is_file()
}

/// The data DLL the mod loader replaces, and where its original is kept.
fn data_dll_paths(game_path: &Path, game_kind: GameKind) -> Option<(PathBuf, PathBuf)> {
    let (dir, name, orig_name) = match game_kind {
        GameKind::SADX => (
            sadx_data_dir(game_path)?,
            "CHRMODELS.dll",
            "CHRMODELS_orig.dll",
        ),
        GameKind::Shadow => return None,
        GameKind::SA2 => (
            game_path.join("resource/gd_PC/DLL/Win32"),
            "Data_DLL.dll",
            "Data_DLL_orig.dll",
        ),
    };
    let orig = find_file_icase(&dir, orig_name)?;
    let dll = find_file_icase(&dir, name).unwrap_or_else(|| dir.join(name));
    Some((dll, orig))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, contents: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    #[test]
    fn restores_sa2_launcher_and_data_dll() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();
        let dll_dir = game.join("resource/gd_PC/DLL/Win32");
        write(&game.join("Launcher.exe"), "manager");
        write(&game.join("Launcher.exe.bak"), "launcher");
        write(&dll_dir.join("Data_DLL.dll"), "loader");
        write(&dll_dir.join("Data_DLL_orig.dll"), "data");
        write(&game.join("mods/.modloader/SA2ModLoader.dll"), "loader");
        write(&game.join("mods/SomeMod/mod.ini"), "[mod]");
        write(&game.join(".adventure-mods-manager-source"), "url=x");

        assert!(is_modded(game, GameKind::SA2));
        let report = restore_original_game(game, GameKind::SA2).unwrap();

        assert_eq!(
            std::fs::read_to_string(game.join("Launcher.exe")).unwrap(),
            "launcher"
        );
        assert_eq!(
            std::fs::read_to_string(dll_dir.join("Data_DLL.dll")).unwrap(),
            "data"
        );
        assert!(!dll_dir.join("Data_DLL_orig.dll").exists());
        assert!(!game.join("mods/.modloader").exists());
        assert!(game.join("mods/SomeMod/mod.ini").exists());
        assert!(!game.join(".adventure-mods-manager-source").exists());
        assert!(!report.needs_steam_verify);
        assert_eq!(report.changes.len(), 3);
        assert!(!is_modded(game, GameKind::SA2));
    }

    #[test]
    fn restores_sadx_and_asks_for_steam_verify_after_conversion() {
        let capture = crate::test_log::LogCapture::start();
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();
        write(&game.join("Sonic Adventure DX.exe"), "manager");
        write(&game.join("Sonic Adventure DX.exe.bak"), "launcher");
        write(&game.join("SAModManager.exe"), "manager");
        write(&game.join("system/CHRMODELS.dll"), "loader");
        write(&game.join("system/CHRMODELS_orig.dll"), "chr");
        write(&game.join("sonic.exe"), "2004");

        assert!(is_modded(game, GameKind::SADX));
        let report = restore_original_game(game, GameKind::SADX).unwrap();

        assert_eq!(
            std::fs::read_to_string(game.join("Sonic Adventure DX.exe")).unwrap(),
            "launcher"
        );
        assert!(!game.join("SAModManager.exe").exists());
        assert_eq!(
            std::fs::read_to_string(game.join("system/CHRMODELS.dll")).unwrap(),
            "chr"
        );
        assert!(report.needs_steam_verify);
        assert!(capture.contents().contains(&format!(
            "Restored Sonic Adventure DX at {}",
            game.display()
        )));
        assert!(!game.join("sonic.exe").exists());
        assert!(!is_modded(game, GameKind::SADX));
        // Until a conversion succeeds again, the files still need Steam.
        assert!(needs_steam_repair(game));
        // Restoring again still asks for the Steam repair.
        let again = restore_original_game(game, GameKind::SADX).unwrap();
        assert!(again.changes.is_empty());
        assert!(again.needs_steam_verify);

        clear_steam_repair(game).unwrap();
        assert!(!needs_steam_repair(game));
        clear_steam_repair(game).unwrap();
        assert_eq!(
            restore_original_game(game, GameKind::SADX).unwrap(),
            RestoreReport::default()
        );
        assert_eq!(
            steam_verify_uri(GameKind::SADX).as_deref(),
            Some("steam://validate/71250")
        );
        assert_eq!(steam_verify_uri(GameKind::Shadow), None);
    }

    #[test]
    fn restore_leaves_the_data_dll_when_its_original_is_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();
        write(&game.join("Sonic Adventure DX.exe.bak"), "launcher");
        write(&game.join("system/CHRMODELS.dll"), "chr");

        let report = restore_original_game(game, GameKind::SADX).unwrap();

        assert_eq!(
            std::fs::read_to_string(game.join("system/CHRMODELS.dll")).unwrap(),
            "chr"
        );
        assert_eq!(
            report.changes,
            vec!["Restored Sonic Adventure DX.exe".to_string()]
        );
    }

    #[test]
    fn unmodded_game_restores_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        write(&tmp.path().join("Launcher.exe"), "launcher");

        assert!(!is_modded(tmp.path(), GameKind::SA2));
        let report = restore_original_game(tmp.path(), GameKind::SA2).unwrap();
        assert_eq!(report, RestoreReport::default());
    }

    #[test]
    fn is_modded_detects_each_setup_marker_on_its_own() {
        let loader = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(loader.path().join("mods/.modloader")).unwrap();
        assert!(is_modded(loader.path(), GameKind::SA2));

        let data_dll = tempfile::tempdir().unwrap();
        write(
            &data_dll
                .path()
                .join("resource/gd_PC/DLL/Win32/Data_DLL_orig.dll"),
            "data",
        );
        assert!(is_modded(data_dll.path(), GameKind::SA2));

        let converted = tempfile::tempdir().unwrap();
        write(&converted.path().join("sonic.exe"), "2004");
        assert!(is_modded(converted.path(), GameKind::SADX));
        assert!(!is_modded(converted.path(), GameKind::SA2));
    }

    #[test]
    fn restores_data_dll_when_the_loader_dll_is_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let dll_dir = tmp.path().join("resource/gd_PC/DLL/Win32");
        write(&dll_dir.join("data_dll_orig.DLL"), "data");

        let report = restore_original_game(tmp.path(), GameKind::SA2).unwrap();

        assert_eq!(
            std::fs::read_to_string(dll_dir.join("Data_DLL.dll")).unwrap(),
            "data"
        );
        assert_eq!(report.changes, ["Restored Data_DLL.dll"]);
    }

    #[test]
    fn restore_fails_when_the_launcher_cannot_be_put_back() {
        let tmp = tempfile::tempdir().unwrap();
        write(&tmp.path().join("Launcher.exe.bak"), "launcher");
        write(&tmp.path().join("Launcher.exe/blocker"), "not a file");

        let err = restore_original_game(tmp.path(), GameKind::SA2).unwrap_err();

        assert!(err.to_string().starts_with("Failed to restore"), "{err}");
    }

    #[test]
    fn restore_fails_when_the_data_dll_cannot_be_put_back() {
        let tmp = tempfile::tempdir().unwrap();
        let dll_dir = tmp.path().join("resource/gd_PC/DLL/Win32");
        write(&dll_dir.join("Data_DLL_orig.dll"), "data");
        write(&dll_dir.join("Data_DLL.dll/blocker"), "not a file");

        let err = restore_original_game(tmp.path(), GameKind::SA2).unwrap_err();

        assert!(err.to_string().contains("Data_DLL.dll"), "{err}");
    }

    #[test]
    fn clearing_the_steam_repair_marker_reports_failures() {
        let tmp = tempfile::tempdir().unwrap();
        // Something other than the marker file is in its place.
        write(&tmp.path().join(STEAM_REPAIR_MARKER).join("blocker"), "");

        let err = clear_steam_repair(tmp.path()).unwrap_err();

        assert_eq!(err.to_string(), "Failed to clear the Steam repair marker");
        assert!(tmp.path().join(STEAM_REPAIR_MARKER).is_dir());
    }

    #[test]
    fn removal_failures_name_what_could_not_be_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let gone = tmp.path().join("SAModManager.exe");

        let file_err = removal_result(std::fs::remove_file(&gone), &gone).unwrap_err();
        let dir_err = removal_result(std::fs::remove_dir_all(&gone), &gone).unwrap_err();

        let expected = format!("Failed to remove {}", gone.display());
        assert_eq!(file_err.to_string(), expected);
        assert_eq!(dir_err.to_string(), expected);
    }

    #[test]
    fn shadow_restores_only_the_managed_profile_and_only_once() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let game = tmp.path();
        let kind = GameKind::Shadow;
        assert!(data_dll_paths(game, kind).is_none());
        let user_files = [
            "mods/.modloader/codes.txt",
            "SAModManager.exe",
            "Launcher.exe.bak",
            "sonic.exe",
        ];
        for name in user_files {
            write(&game.join(name), "unchanged");
        }
        assert!(!is_modded(game, kind));
        assert!(restore_original_game(game, kind)?.changes.is_empty());
        crate::setup::shadow_profile::apply(game, &["High-Res"], &["High-Res"])?;
        assert!(is_modded(game, kind));
        let result = restore_original_game(game, kind)?;
        assert_eq!(result.changes.len(), 1);
        assert!(!result.needs_steam_verify);
        assert!(!is_modded(game, kind));
        assert!(restore_original_game(game, kind)?.changes.is_empty());
        for name in user_files {
            assert_eq!(std::fs::read_to_string(game.join(name))?, "unchanged");
        }
        Ok(())
    }
}
