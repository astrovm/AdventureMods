//! The native game is independent of Steam. Only the manager needs Proton.
use std::collections::{BTreeSet, HashSet};
use std::fs::{File, TryLockError};
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, ensure};

use super::game::{Game, GameKind};
use super::{library, shortcut};
use crate::external::{proton, runtime_installer};
use crate::setup::config;
use crate::{tr, trf};

pub(crate) const FLATPAK_DATA: &str = ".var/app/io.github.foxworkshop.shadowrecomp/data";
const MANAGER_DIR: &str = ".adventure-mods/manager";

/// Steam and Wine need the host path, even when Adventure Mods sees a portal grant.
pub(crate) fn host_path(path: &Path) -> PathBuf {
    if let Some(host) = pinned_portal_host(path) {
        return host;
    }
    let canonical = library::try_canonicalize(path);
    library::portal_host_path(&canonical).unwrap_or(canonical)
}

// The document portal can expire a directory entry during a download. Linux
// then adds " (deleted)" to readlink, so canonicalization fails even though
// the open directory still provides its host path and accepts writes.
fn pinned_portal_host(path: &Path) -> Option<PathBuf> {
    let descriptors = PathBuf::from(format!("/proc/{}/fd", std::process::id()));
    let mut suffix = path.strip_prefix(&descriptors).ok()?.components();
    let root = descriptors.join(suffix.next()?);
    if !library::has_document_ancestor(&root.read_link().ok()?) {
        return None;
    }
    let mut host = library::document_portal_host_path(&root)?;
    host.extend(suffix);
    Some(host)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Location {
    pub host: PathBuf,
    directory: Option<(u64, u64)>,
}

fn directory_id(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    path.metadata().ok().map(|meta| (meta.dev(), meta.ino()))
}

impl Location {
    pub(super) fn capture(path: &Path) -> Self {
        Self {
            host: host_path(path),
            directory: directory_id(path),
        }
    }

    pub(crate) fn verify(&self, path: &Path, root: &Path) -> Result<()> {
        ensure!(
            self.host == host_path(path) && self.directory == directory_id(root),
            "{}",
            tr!("That installation is no longer available.")
        );
        Ok(())
    }
}

pub fn is_install(path: &Path) -> bool {
    if path.join("game").is_dir() && host_path(path).ends_with(FLATPAK_DATA) {
        return true;
    }
    let executable = path.join("ShadowRecomp");
    let mut magic = [0; 4];
    !executable.is_symlink()
        && executable.is_file()
        && File::open(executable)
            .and_then(|mut file| file.read_exact(&mut magic))
            .is_ok()
        && magic == *b"\x7fELF"
}

/// Only look one level below common extraction locations. In folders
/// shared with unrelated files, restrict probes to Shadow releases.
fn unpacked_games(home: &Path, candidates: &mut BTreeSet<PathBuf>) {
    for folder in ["Games", "Applications", "Downloads", "Desktop"] {
        let Ok(entries) = std::fs::read_dir(home.join(folder)) else {
            continue;
        };
        for entry in entries.flatten() {
            if folder == "Games"
                || entry
                    .file_name()
                    .as_encoded_bytes()
                    .get(..6)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"shadow"))
            {
                candidates.insert(entry.path());
            }
        }
    }
}

fn shortcut_folder(exe: &Path) -> Option<&Path> {
    let parent = exe.parent()?;
    if exe.ends_with("ShadowRecomp") {
        return Some(parent);
    }
    if exe.ends_with("SAModManager.exe") && parent.ends_with(MANAGER_DIR) {
        return parent.parent()?.parent();
    }
    None
}

pub(crate) fn detect(home: Option<&Path>, granted: &[PathBuf]) -> Vec<Game> {
    let mut candidates = BTreeSet::new();
    let mut clients = granted.to_vec();
    if let Some(home) = home {
        unpacked_games(home, &mut candidates);
        clients.extend(library::steam_roots_in(home));
    }
    let mut scanned = HashSet::new();
    for client in clients {
        if scanned.insert(host_path(&client))
            && let Ok(exes) = shortcut::executables(&client)
        {
            candidates.extend(
                exes.iter()
                    .filter_map(|exe| shortcut_folder(exe).map(Path::to_path_buf)),
            );
        }
    }
    // Keep explicit grants first. A sandbox can allow access to a known
    // subfolder without granting permission to list its parent.
    let defaults = home.into_iter().flat_map(|home| {
        [
            "Games/ShadowRecomp",
            "Games/Shadow Recompiled",
            "Games/ShadowRecompiled",
            "ShadowRecomp",
            "Shadow Recompiled",
            "ShadowRecompiled",
            FLATPAK_DATA,
        ]
        .map(|dir| home.join(dir))
    });
    let mut seen = HashSet::new();
    granted
        .iter()
        .cloned()
        .chain(defaults)
        .chain(candidates)
        .filter(|path| is_install(path) && seen.insert(host_path(path)))
        .map(|path| Game::new(GameKind::Shadow, library::try_canonicalize(&path)))
        .collect()
}

pub(crate) fn manager_dir(game: &Path) -> PathBuf {
    game.join(MANAGER_DIR)
}

fn manager_exe(game: &Path) -> PathBuf {
    manager_dir(&host_path(game)).join("SAModManager.exe")
}

/// Steam holds shared locks on its logs while running. A portal may reject
/// flock or keep locks local to its FUSE mount. Neither a probe error nor a
/// local lock there proves that the host client has exited.
fn steam_exit_prompt(root: &Path) -> Result<Option<&'static str>> {
    let mut unknown = library::portal_host_path(root).is_some();
    for log in ["connection_log.txt", "compat_log.txt"] {
        let file = match File::open(root.join("logs").join(log)) {
            Ok(file) => file,
            Err(error) => {
                unknown |= error.kind() != std::io::ErrorKind::NotFound;
                continue;
            }
        };
        unknown |= lock_unverified(file.try_lock())?;
    }
    Ok(unknown.then_some(tr!(
        "Adventure Mods cannot check whether Steam is running. Exit Steam completely before you confirm."
    )))
}

fn lock_unverified(result: std::result::Result<(), TryLockError>) -> Result<bool> {
    match result {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => {
            let message = tr!(
                "Exit Steam so Adventure Mods can add the manager shortcut. On Steam Deck, use Desktop Mode."
            );
            anyhow::bail!(message);
        }
        Err(TryLockError::Error(_)) => Ok(true),
    }
}

pub(crate) const STEAM_FOLDER: &str = "shadow-steam-folder";

/// Keep the inspected client, user and prefix together across downloads.
/// Do not resolve the selection again from mutable app preferences.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Client {
    pub root: PathBuf,
    pub registered: bool,
    pub access_prompt: Option<String>,
    pub prefix: PathBuf,
    user: PathBuf,
    grants: Vec<PathBuf>,
}

pub(crate) fn is_client(root: &Path) -> bool {
    root.join("config/config.vdf").is_file() && root.join("userdata").is_dir()
}

pub(crate) fn flatpak_steam(root: &Path) -> bool {
    host_path(root).ends_with(".var/app/com.valvesoftware.Steam/.local/share/Steam")
}

const STEAM_ID: &str = "com.valvesoftware.Steam";
const GAME_ID: &str = "io.github.foxworkshop.shadowrecomp";

fn flatpak_info(args: &[&str], app: &str) -> Option<String> {
    let output = std::process::Command::new("flatpak")
        .arg("info")
        .args(args)
        .arg(app)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// A grant to Adventure Mods does not grant Steam access. Check the effective
/// permissions on the host. Inside a sandbox without flatpak(1), request
/// confirmation for this particular installation, never a global override.
fn steam_access(game: &Path) -> Result<Option<String>> {
    let game = host_path(game);
    let mut message = trf!(
        "In Flatseal, give Steam read and write access to {path}.",
        path = game.display()
    );
    let path = game.to_string_lossy();
    let access = flatpak_info(&["--file-access", &path], STEAM_ID);
    let mut known = match access.as_deref() {
        Some("hidden" | "read-only") => anyhow::bail!("{message}"),
        other => other == Some("read-write"),
    };
    if game.ends_with(FLATPAK_DATA) {
        // SA Mod Manager recognizes this game by checking the Flatpak
        // installation as well as the writable data folder.
        let location = flatpak_info(&["--show-location"], GAME_ID);
        let installation = location
            .as_deref()
            .and_then(|s| Path::new(s).ancestors().nth(3));
        let Some(dir) = installation.filter(|dir| dir.ends_with(GAME_ID)) else {
            message.push(' ');
            message.push_str(tr!(
                "Also allow Steam to read the Shadow Recompiled Flatpak installation folder."
            ));
            return Ok(Some(message));
        };
        let binary = dir.join("current/active/files/bin/ShadowRecomp");
        match flatpak_info(&["--file-access", &binary.to_string_lossy()], STEAM_ID).as_deref() {
            Some("hidden") => anyhow::bail!(
                "{}",
                trf!(
                    "In Flatseal, give Steam read access to {path}.",
                    path = dir.display()
                )
            ),
            Some("read-write" | "read-only") => {}
            _ => {
                message.push(' ');
                message.push_str(&trf!(
                    "In Flatseal, give Steam read access to {path}.",
                    path = dir.display()
                ));
                known = false;
            }
        }
    }
    Ok((!known).then_some(message))
}

fn steam_root(
    roots: impl IntoIterator<Item = PathBuf>,
    game: &Path,
    grants: &[PathBuf],
) -> Result<Client> {
    let manager = &manager_exe(game);
    let mut seen = HashSet::new();
    let mut selected = None;
    let mut error = anyhow!(tr!(
        "Sign in to Steam, install Proton 10.0 from Tools, then exit Steam."
    ));
    for root in roots {
        if !is_client(&root) || !seen.insert(host_path(&root)) {
            continue;
        }
        let root = library::try_canonicalize(&root);
        if !proton::has_proton_10(&root, grants) {
            error = anyhow!(tr!(
                "Install Proton 10.0 from Tools and exit Steam. If Proton is on another drive, use Choose Steam Folder to select that library."
            ));
            continue;
        }
        let exit_prompt = steam_exit_prompt(&root)?;
        let (user, registered) = match shortcut::validate(&root, manager) {
            Ok(registered) => registered,
            Err(err) => {
                error = err.context(tr!(
                    "Check the Steam account and manager shortcut, then try again."
                ));
                continue;
            }
        };
        let mut access_prompt = if flatpak_steam(&root) {
            match steam_access(game) {
                Ok(prompt) => prompt,
                Err(err) => {
                    error = err;
                    continue;
                }
            }
        } else {
            None
        };
        if let Some(prompt) = exit_prompt {
            access_prompt = Some(match access_prompt {
                Some(grant) => format!("{prompt} {grant}"),
                None => prompt.to_owned(),
            });
        }
        ensure!(
            selected.is_none(),
            "{}",
            tr!(
                "Multiple Steam installations found. Use Choose Steam Folder or --steam-library to select one."
            )
        );
        let id = shortcut::app_id(manager)?;
        let prefix = root.join("steamapps/compatdata").join(id.to_string());
        runtime_installer::validate_prefix(&root, &prefix)?;
        selected = Some(Client {
            access_prompt,
            root,
            user,
            registered,
            prefix,
            grants: grants.to_vec(),
        });
    }
    selected.ok_or(error)
}

/// A folder explicitly selected for Shadow takes precedence over auto-detection.
/// Portal grants for Steam may be the only usable path in a confined app.
pub(crate) fn check_setup(game: &Path, explicit: &[PathBuf]) -> Result<Client> {
    check_game(game)?;
    let settings = config::app_settings();
    let mut grants = config::load_extra_library_paths(settings.as_ref());
    let roots = if !explicit.is_empty() {
        grants.extend_from_slice(explicit);
        explicit.to_vec()
    } else if let Some(path) = settings.as_ref().and_then(|s| s.string(STEAM_FOLDER)) {
        vec![path.into()]
    } else {
        let mut roots = grants.clone();
        roots.extend(library::steam_roots());
        roots
    };
    steam_root(roots, game, &grants)
}

pub(crate) fn recheck(game: &Path, selected: Option<&Client>) -> Result<Client> {
    let Some(prior) = selected else {
        return check_setup(game, &[]);
    };
    check_game(game)?;
    let current = steam_root([prior.root.clone()], game, &prior.grants)?;
    ensure!(
        current.user == prior.user && current.prefix == prior.prefix,
        "{}",
        tr!("The Steam account or game folder changed. Start setup again.")
    );
    ensure!(
        current.access_prompt.is_none() || current.access_prompt == prior.access_prompt,
        "{}",
        current.access_prompt.as_deref().unwrap_or_default()
    );
    Ok(current)
}

fn check_game(game: &Path) -> Result<()> {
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
    crate::setup::shadow_profile::validate(game, &[])
}

pub fn folder_hint() -> &'static str {
    tr!("Choose the folder with ShadowRecomp. For Flatpak, choose the “data” folder.")
}

pub fn setup_message() -> &'static str {
    tr!(
        "Keep Steam closed during setup. Adventure Mods will add SA Mod Manager to Steam with Proton 10.0. The game stays native."
    )
}

pub fn finish_message() -> &'static str {
    tr!("Open SA Mod Manager in Steam to change mods, or start Shadow Recompiled directly.")
}

pub(crate) fn register(game: &Path, client: Client) -> Result<()> {
    // Recheck after downloads. Steam may have started while setup was running.
    let client = recheck(game, Some(&client))?;
    shortcut::register(&client.root, &manager_exe(game), &client.user)
}

pub(crate) fn launch_id(game: &Path) -> Result<u64> {
    // A non-Steam CGameID stores the shortcut ID in the upper word and type 2 below.
    let id = shortcut::app_id(&manager_exe(game))?;
    Ok((u64::from(id) << 32) | 0x0200_0000)
}

#[cfg(test)]
#[path = "shadow_tests.rs"]
mod tests;
