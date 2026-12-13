//! The native game is independent of Steam. Only the manager needs Proton.
use std::collections::HashSet;
use std::fs::{File, TryLockError};
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, ensure};

use super::game::{Game, GameKind};
use super::{library, shortcut};
use crate::external::proton;
use crate::setup::config;
use crate::{tr, trf};

pub(crate) const FLATPAK_DATA: &str = ".var/app/io.github.foxworkshop.shadowrecomp/data";
const MANAGER_DIR: &str = ".adventure-mods/manager";

/// Steam and Wine need the host path, even when Adventure Mods sees a portal grant.
pub(crate) fn host_path(path: &Path) -> PathBuf {
    library::portal_host_path(path).unwrap_or_else(|| library::try_canonicalize(path))
}

pub fn is_install(path: &Path) -> bool {
    if path.join("game").is_dir() && host_path(path).ends_with(FLATPAK_DATA) {
        return true;
    }
    let executable = path.join("ShadowRecomp");
    let mut magic = [0; 4];
    executable.is_file()
        && File::open(executable)
            .and_then(|mut file| file.read_exact(&mut magic))
            .is_ok()
        && magic == *b"\x7fELF"
}

pub(crate) fn detect(home: Option<&Path>, granted: &[PathBuf]) -> Vec<Game> {
    let defaults = home.into_iter().flat_map(|home| {
        [
            "Games/ShadowRecomp",
            "Games/Shadow Recompiled",
            "ShadowRecomp",
            FLATPAK_DATA,
        ]
        .map(|dir| home.join(dir))
    });
    let mut seen = HashSet::new();
    granted
        .iter()
        .cloned()
        .chain(defaults)
        .filter(|path| is_install(path) && seen.insert(host_path(path)))
        .map(|path| Game {
            kind: GameKind::Shadow,
            path: library::try_canonicalize(&path),
        })
        .collect()
}

pub(crate) fn manager_dir(game: &Path) -> PathBuf {
    game.join(MANAGER_DIR)
}

fn manager_exe(game: &Path) -> PathBuf {
    manager_dir(&host_path(game)).join("SAModManager.exe")
}

/// Steam holds shared locks on its logs while running. An exclusive lock probe
/// works even inside Flatpak, where a host PID is not visible. Never write a log.
fn steam_running(root: &Path) -> bool {
    ["connection_log.txt", "compat_log.txt"].iter().any(|log| {
        let Ok(file) = File::open(root.join("logs").join(log)) else {
            return false;
        };
        matches!(file.try_lock(), Err(TryLockError::WouldBlock))
    })
}

pub(crate) const STEAM_FOLDER: &str = "shadow-steam-folder";

#[derive(Debug)]
pub(crate) struct Client {
    pub root: PathBuf,
    pub registered: bool,
}

pub(crate) fn is_client(root: &Path) -> bool {
    root.join("config/config.vdf").is_file() && root.join("userdata").is_dir()
}

fn steam_root(roots: impl IntoIterator<Item = PathBuf>, manager: &Path) -> Result<Client> {
    let mut seen = HashSet::new();
    let mut selected = None;
    let mut error = anyhow!(tr!(
        "Sign in to Steam, install Proton 10.0 from Tools, then exit Steam."
    ));
    for root in roots {
        if !is_client(&root) || !seen.insert(host_path(&root)) {
            continue;
        }
        if !proton::has_proton_10(&root) {
            error = anyhow!(tr!(
                "Install Proton 10.0 from Tools in your Steam library, then exit Steam."
            ));
            continue;
        }
        ensure!(
            !steam_running(&root),
            "{}",
            tr!(
                "Exit Steam so Adventure Mods can add the manager shortcut. On Steam Deck, use Desktop Mode."
            )
        );
        let registered = match shortcut::validate(&root, manager) {
            Ok(registered) => registered,
            Err(err) => {
                error = err.context(tr!(
                    "Check the Steam account and manager shortcut, then try again."
                ));
                continue;
            }
        };
        ensure!(
            selected.is_none(),
            "{}",
            tr!(
                "Multiple Steam installations found. Use Choose Steam Folder or --steam-library to select one."
            )
        );
        selected = Some(Client { root, registered });
    }
    selected.ok_or(error)
}

/// A folder explicitly selected for Shadow takes precedence over auto-detection.
/// Portal grants for Steam may be the only usable path in a confined app.
fn clients(explicit: &[PathBuf]) -> Vec<PathBuf> {
    if !explicit.is_empty() {
        return explicit.to_vec();
    }
    let settings = config::app_settings();
    if let Some(path) = settings.as_ref().and_then(|s| s.string(STEAM_FOLDER)) {
        return vec![path.into()];
    }
    let mut roots = config::load_extra_library_paths(settings.as_ref());
    roots.retain(|path| path.join("steamapps").is_dir());
    roots.extend(library::steam_roots());
    roots
}

pub(crate) fn check_setup(game: &Path, explicit: &[PathBuf]) -> Result<Client> {
    ensure!(is_install(game), "{}", folder_hint());
    let manager = manager_dir(game);
    for path in [
        game.join("mods"),
        game.join(".adventure-mods"),
        manager.clone(),
        manager.join("SAManager"),
        manager.join("SAManager/Manager.json"),
        manager.join("SAModManager.exe"),
        manager.join(crate::setup::common::MANAGER_SOURCE_FILE),
    ] {
        ensure!(
            !path.is_symlink(),
            "{}",
            trf!(
                "Cannot install the manager through a symbolic link at {path}.",
                path = path.display()
            )
        );
    }
    crate::setup::shadow_profile::validate(game)?;
    steam_root(clients(explicit), &manager_exe(game))
}

pub fn folder_hint() -> &'static str {
    tr!("Choose the folder that contains ShadowRecomp or the Flatpak data folder.")
}

pub fn setup_message() -> &'static str {
    tr!(
        "Keep Steam closed during setup. Adventure Mods will add SA Mod Manager to Steam with Proton 10.0. The game stays native."
    )
}

pub fn finish_message() -> &'static str {
    tr!("Open SA Mod Manager in Steam to change mods, or start Shadow Recompiled directly.")
}

pub(crate) fn compat_data(game: &Path, explicit: &[PathBuf]) -> Result<PathBuf> {
    let root = check_setup(game, explicit)?.root;
    let id = shortcut::app_id(&manager_exe(game))?;
    Ok(root.join("steamapps/compatdata").join(id.to_string()))
}

pub(crate) fn register(game: &Path, client: Client) -> Result<()> {
    // Recheck after downloads. Steam may have started while setup was running.
    ensure!(
        !steam_running(&client.root),
        "{}",
        tr!(
            "Exit Steam so Adventure Mods can add the manager shortcut. On Steam Deck, use Desktop Mode."
        )
    );
    shortcut::register(&client.root, &manager_exe(game))
}

pub(crate) fn launch_id(game: &Path) -> Result<u64> {
    // A non-Steam CGameID stores the shortcut ID in the upper word and type 2 below.
    let id = shortcut::app_id(&manager_exe(game))?;
    Ok((u64::from(id) << 32) | 0x0200_0000)
}

#[cfg(test)]
#[path = "shadow_tests.rs"]
mod tests;
