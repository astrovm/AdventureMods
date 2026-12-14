use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::steam::game::{Game, GameKind};
use crate::steam::vdf;
use anyhow::Context;

/// `path` with symlinks resolved, or unchanged when it cannot be resolved
/// (for example because it does not exist).
pub(crate) fn try_canonicalize(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

// Canonicalize as much of `path` as possible by walking up to the nearest
// existing ancestor, canonicalizing that, and re-attaching the remaining
// non-existent suffix. This handles symlinked parent directories for paths
// that do not exist themselves (e.g. inaccessible Steam library paths).
fn canonicalize_with_suffix(path: &Path) -> PathBuf {
    let mut ancestor = path;
    while !ancestor.exists() {
        match ancestor.parent() {
            Some(parent) => ancestor = parent,
            None => return path.to_path_buf(),
        }
    }
    // `ancestor` came from `path.parent()`, so it is always a prefix.
    let suffix = path.strip_prefix(ancestor).unwrap_or(path);
    try_canonicalize(ancestor).join(suffix)
}

fn is_steam_library_root(path: &Path) -> bool {
    path.join("steamapps").is_dir()
}

pub(crate) fn library_paths_equivalent(left: &Path, right: &Path) -> bool {
    canonicalize_with_suffix(left) == canonicalize_with_suffix(right)
}

/// Host path exported by the xdg-document-portal FUSE mount, if any.
///
/// Flatpak folder grants are visible at `/run/user/$UID/doc/<id>` rather than
/// at the original host path from `libraryfolders.vdf`.
pub(crate) fn document_portal_host_path(path: &Path) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        use std::ffi::{CString, OsString};
        use std::os::unix::ffi::{OsStrExt, OsStringExt};

        let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
        let c_name = CString::new("user.document-portal.host-path").ok()?;
        let mut buf = vec![0u8; 4096];
        let len = unsafe {
            linux_xattr::getxattr(
                c_path.as_ptr(),
                c_name.as_ptr(),
                buf.as_mut_ptr(),
                buf.len(),
            )
        };
        if len <= 0 {
            return None;
        }
        buf.truncate(len as usize);
        while let Some(&0) = buf.last() {
            buf.pop();
        }
        if buf.is_empty() {
            return None;
        }
        Some(PathBuf::from(OsString::from_vec(buf)))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        None
    }
}

/// Resolve a host path through the document-portal path containing `portal_path`.
///
/// Portal xattrs are available on the mounted path and its ancestors. Walking
/// those ancestors lets callers map sibling paths from metadata written by
/// Steam on the host filesystem into the sandbox-visible document path.
pub(crate) fn resolve_document_portal_path(
    portal_path: &Path,
    host_path: &Path,
) -> Option<PathBuf> {
    let host_path = canonicalize_with_suffix(host_path);
    let mut current = Some(portal_path);

    while let Some(portal_path) = current {
        if let Some(portal_host) = document_portal_host_path(portal_path) {
            let portal_host = canonicalize_with_suffix(&portal_host);
            if let Ok(relative) = host_path.strip_prefix(&portal_host) {
                let resolved = join_path_suffix(portal_path, relative);
                if resolved.exists() {
                    return Some(resolved);
                }
            }
        }

        current = portal_path.parent();
    }

    None
}

/// Where a path inside the document portal, like a library granted through
/// the file chooser, really is, to show the user.
pub(crate) fn portal_host_path(path: &Path) -> Option<PathBuf> {
    // Only the portal's folders carry the attribute, so other paths skip the
    // lookups.
    if !path
        .ancestors()
        .any(|dir| dir.file_name().is_some_and(|name| name == "doc"))
    {
        return None;
    }
    path.ancestors().find_map(|dir| {
        let host = document_portal_host_path(dir)?;
        Some(join_path_suffix(&host, path.strip_prefix(dir).ok()?))
    })
}

fn join_path_suffix(base: &Path, suffix: &Path) -> PathBuf {
    if suffix.as_os_str().is_empty() {
        base.to_path_buf()
    } else {
        base.join(suffix)
    }
}

#[cfg(target_os = "linux")]
mod linux_xattr {
    unsafe extern "C" {
        pub fn getxattr(
            path: *const core::ffi::c_char,
            name: *const core::ffi::c_char,
            value: *mut u8,
            size: usize,
        ) -> isize;
    }
}

fn extra_library_root_for_host(extra: &Path, host_library: &Path) -> Option<PathBuf> {
    if library_paths_equivalent(extra, host_library) {
        return Some(extra.to_path_buf());
    }

    let portal_host = document_portal_host_path(extra)?;
    let portal_n = canonicalize_with_suffix(&portal_host);
    let host_n = canonicalize_with_suffix(host_library);

    if portal_n == host_n {
        return Some(extra.to_path_buf());
    }

    let rel = host_n.strip_prefix(&portal_n).ok()?;
    let nested = extra.join(rel);
    is_steam_library_root(&nested).then_some(nested)
}

fn document_portal_root() -> Option<PathBuf> {
    let runtime_dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    // A snap's runtime folder sits inside the user's, which holds the portal.
    [Some(runtime_dir.as_path()), runtime_dir.parent()]
        .into_iter()
        .flatten()
        .map(|dir| dir.join("doc"))
        .find(|doc_root| doc_root.is_dir())
}

fn find_document_portal_library(expected: &Path) -> Option<PathBuf> {
    let doc_root = document_portal_root()?;
    let expected_n = canonicalize_with_suffix(expected);
    let expected_name = expected.file_name()?;

    for entry in std::fs::read_dir(doc_root).ok()? {
        let path = entry.ok()?.path();
        if !path.is_dir() || path.file_name().is_some_and(|name| name == "by-app") {
            continue;
        }

        if let Some(root) = extra_library_root_for_host(&path, expected)
            && is_steam_library_root(&root)
        {
            return Some(root);
        }

        let nested = path.join(expected_name);
        if is_steam_library_root(&nested)
            && document_portal_host_path(&nested)
                .is_some_and(|host| canonicalize_with_suffix(&host) == expected_n)
        {
            return Some(nested);
        }
    }

    None
}

/// Turn a folder returned by the Flatpak file portal into a usable Steam library root.
///
/// The portal typically yields `/run/user/$UID/doc/<id>` instead of the host
/// path from Steam (`/data/SteamLibrary`). A selected document is usable when
/// it contains `steamapps` and maps back to the expected host library.
pub(crate) fn resolve_granted_steam_library(selected: &Path, expected: &Path) -> Option<PathBuf> {
    if is_steam_library_root(selected) {
        return granted_library_matches_expected(selected, expected)
            .then(|| selected.to_path_buf());
    }

    if let Some(name) = expected.file_name() {
        let nested = selected.join(name);
        if is_steam_library_root(&nested) && granted_library_matches_expected(&nested, expected) {
            return Some(nested);
        }
    }

    if selected.file_name().is_some_and(|name| name == "steamapps")
        && let Some(parent) = selected.parent()
        && is_steam_library_root(parent)
    {
        return granted_library_matches_expected(parent, expected).then(|| parent.to_path_buf());
    }

    // Preserve the same supported selection shapes when only the portal grant
    // is readable: the library root, its parent, or its steamapps directory.
    // An unrelated choice must not silently reuse a previous grant.
    let selects_expected_library = library_paths_equivalent(selected, expected)
        || expected
            .parent()
            .is_some_and(|parent| library_paths_equivalent(selected, parent))
        || library_paths_equivalent(selected, &expected.join("steamapps"));
    if selects_expected_library {
        find_document_portal_library(expected)
    } else {
        None
    }
}

fn granted_library_matches_expected(selected: &Path, expected: &Path) -> bool {
    library_paths_equivalent(selected, expected)
        || document_portal_host_path(selected)
            .is_some_and(|host| library_paths_equivalent(&host, expected))
}

#[derive(Debug, Clone)]
pub struct InaccessibleGame {
    pub kind: GameKind,
    pub library_path: PathBuf,
}

/// Whether the app runs as a strict snap, which reaches Steam's folders only
/// through interfaces the user may not have connected yet.
pub(crate) fn in_snap() -> bool {
    std::env::var_os("SNAP").is_some()
}

/// The command that connects the snap to Steam's folders.
pub fn snap_connect_command() -> String {
    let name = std::env::var("SNAP_INSTANCE_NAME").unwrap_or_else(|_| "adventure-mods".into());
    format!("snap connect {name}:steam-config && snap connect {name}:steam-games")
}

/// Whether the snap's confinement keeps the app from writing into `dir`, which
/// it can still see. Always false outside a snap.
fn snap_blocks_writes(dir: &Path) -> bool {
    if !in_snap() {
        return false;
    }
    let probe = dir.join(format!(".adventure-mods-{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            false
        }
        Err(err) => err.kind() == std::io::ErrorKind::PermissionDenied,
    }
}

pub(super) fn steam_roots_in(home: &Path) -> Vec<PathBuf> {
    let candidates = [
        home.join(".steam/debian-installation"),
        home.join(".steam/steam"),
        home.join(".local/share/Steam"),
        home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
    ];

    candidates.into_iter().filter(|p| p.is_dir()).collect()
}

pub(crate) fn steam_roots() -> Vec<PathBuf> {
    crate::path_display::user_home()
        .map(|home| steam_roots_in(&home))
        .unwrap_or_default()
}

fn library_folders_paths() -> Vec<PathBuf> {
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut result = vec![];

    for root in steam_roots() {
        let path = root.join("steamapps/libraryfolders.vdf");
        if path.is_file() && seen.insert(try_canonicalize(&path)) {
            result.push(path);
        }
    }

    result
}

fn find_all_games_in_libraries(
    libraries: &vdf::VdfValue,
    kind: GameKind,
) -> (Vec<PathBuf>, Vec<InaccessibleGame>) {
    let Some(id) = kind.app_id() else {
        return (vec![], vec![]);
    };
    let app_id = id.to_string();
    let mut paths = vec![];
    let mut inaccessible = vec![];
    // Listed libraries that don't exist: on a drive that isn't mounted, or
    // deleted.
    let mut missing = vec![];
    let mut manifest_found = false;

    let folders = match libraries.get("libraryfolders").and_then(|v| v.as_map()) {
        Some(f) => f,
        None => return (vec![], vec![]),
    };

    for folder in folders.values() {
        let lib_path = match folder.get("path").and_then(|v| v.as_str()) {
            Some(p) if !p.trim().is_empty() => Path::new(p),
            _ => continue,
        };
        // Steam rewrites these lists only now and then, so a game it moved
        // can still be listed under its old library, or under none.
        let listed = folder
            .get("apps")
            .and_then(|v| v.as_map())
            .is_some_and(|apps| apps.contains_key(&app_id));
        let has_manifest = has_app_manifest(lib_path, kind);

        if !lib_path.exists() {
            if listed {
                missing.push(InaccessibleGame {
                    kind,
                    library_path: lib_path.to_path_buf(),
                });
            }
        } else if (listed || has_manifest)
            && let Some(game_path) = find_game_in_library_path(lib_path, kind)
        {
            manifest_found |= has_manifest;
            if snap_blocks_writes(&game_path) {
                inaccessible.push(InaccessibleGame {
                    kind,
                    library_path: lib_path.to_path_buf(),
                });
            } else {
                paths.push(game_path);
            }
        }
    }

    // One Steam install keeps a game in one library, so when its manifest
    // shows where it is, listings of it in libraries that are gone are stale.
    if !manifest_found {
        inaccessible.append(&mut missing);
    }

    (paths, inaccessible)
}

/// Whether Steam's own record of `kind` being installed sits in `lib_path`.
fn has_app_manifest(lib_path: &Path, kind: GameKind) -> bool {
    kind.app_id().is_some_and(|id| {
        lib_path
            .join(format!("steamapps/appmanifest_{id}.acf"))
            .is_file()
    })
}

/// Whether `lib_path` holds an installed copy of `kind`, without logging.
fn library_has_game(lib_path: &Path, kind: GameKind) -> bool {
    game_executable_path(lib_path, kind).exists()
}

fn game_executable_path(lib_path: &Path, kind: GameKind) -> PathBuf {
    let executable = match kind {
        GameKind::SADX => "Sonic Adventure DX.exe",
        GameKind::SA2 => "sonic2app.exe",
        GameKind::Shadow => "ShadowRecomp",
    };
    lib_path
        .join("steamapps/common")
        .join(kind.install_dir())
        .join(executable)
}

fn find_game_in_library_path(lib_path: &Path, kind: GameKind) -> Option<PathBuf> {
    let game_path = lib_path.join("steamapps/common").join(kind.install_dir());

    if !game_path.is_dir() {
        return None;
    }

    if game_executable_path(lib_path, kind).exists() {
        let real_path = try_canonicalize(&game_path);
        tracing::info!(
            "Found {} at {} (Real path: {})",
            kind.name(),
            game_path.display(),
            real_path.display()
        );
        Some(game_path)
    } else {
        tracing::warn!(
            "Found directory for {} but no executable found at {}. Likely a stale Steam library entry.",
            kind.name(),
            game_path.display()
        );
        None
    }
}

fn detect_games_from_parsed_vdfs(
    roots: &[vdf::VdfValue],
    extra_libraries: &[PathBuf],
) -> DetectionResult {
    let mut result = DetectionResult::default();

    for kind in [GameKind::SADX, GameKind::SA2] {
        let mut seen_canonical: HashSet<PathBuf> = HashSet::new();
        let mut kind_inaccessible: Vec<InaccessibleGame> = vec![];

        for root in roots {
            let (paths, inaccessible) = find_all_games_in_libraries(root, kind);

            for path in paths {
                if seen_canonical.insert(try_canonicalize(&path)) {
                    result.games.push(Game::new(kind, path));
                }
            }

            kind_inaccessible.extend(inaccessible);
        }

        for lib_path in extra_libraries {
            if let Some(path) = find_game_in_library_path(lib_path, kind)
                && seen_canonical.insert(try_canonicalize(&path))
            {
                result.games.push(Game::new(kind, path));
            }
        }

        let kind_found = result.games.iter().any(|g| g.kind == kind);
        if !kind_found && kind_inaccessible.is_empty() {
            tracing::info!("{} not found", kind.name());
        }

        // Deduplicate inaccessible entries. The library path itself usually
        // does not exist (that is why the game is inaccessible), so
        // canonicalize() would fail. Instead, canonicalize the nearest existing
        // ancestor and re-attach the remaining suffix so symlinked parent
        // directories are resolved correctly. Skip libraries already granted
        // through the document portal (same host path, different sandbox path).
        let mut seen_inacc: HashSet<PathBuf> = HashSet::new();
        for inc in kind_inaccessible {
            let covered_by_grant = extra_libraries.iter().any(|extra| {
                extra_library_root_for_host(extra, &inc.library_path)
                    .is_some_and(|root| library_has_game(&root, kind))
            });
            if covered_by_grant {
                continue;
            }

            let canonical = canonicalize_with_suffix(&inc.library_path);
            if seen_inacc.insert(canonical) {
                tracing::warn!(
                    "Steam library for {} at {} is inaccessible (partition may not be mounted, or the snap is not connected to it)",
                    kind.name(),
                    inc.library_path.display()
                );
                result.inaccessible.push(inc);
            }
        }
    }

    result
}

#[derive(Debug, Clone, Default)]
pub struct DetectionResult {
    pub games: Vec<Game>,
    pub inaccessible: Vec<InaccessibleGame>,
    /// Steam folders the snap can see but not read, because it is not
    /// connected to them.
    pub blocked_steam_folders: Vec<PathBuf>,
}

/// List the Steam folders a snap could not read, unless the user granted one
/// through the file chooser, and offer access to the games still visible in
/// them.
fn add_blocked_steam_folders(
    result: &mut DetectionResult,
    blocked: Vec<PathBuf>,
    extra_libraries: &[PathBuf],
) {
    for root in blocked {
        let granted = extra_libraries
            .iter()
            .any(|extra| extra_library_root_for_host(extra, &root).is_some());
        if granted {
            continue;
        }
        for kind in [GameKind::SADX, GameKind::SA2] {
            let listed = result.inaccessible.iter().any(|game| {
                game.kind == kind && library_paths_equivalent(&game.library_path, &root)
            });
            if library_has_game(&root, kind) && !listed {
                result.inaccessible.push(InaccessibleGame {
                    kind,
                    library_path: root.clone(),
                });
            }
        }
        result.blocked_steam_folders.push(root);
    }
}

pub fn detect_games_from_vdf_with_extra_libraries(
    vdf_path: &Path,
    extra_libraries: &[PathBuf],
) -> DetectionResult {
    let content = match std::fs::read_to_string(vdf_path) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("Failed to read {}: {}", vdf_path.display(), e);
            return DetectionResult::default();
        }
    };

    let root = match vdf::parse(&content) {
        Some(r) => r,
        None => {
            tracing::warn!("Failed to parse VDF");
            return DetectionResult::default();
        }
    };

    detect_games_from_parsed_vdfs(&[root], extra_libraries)
}

pub fn detect_games_from_vdf_strict(
    vdf_path: &Path,
    extra_libraries: &[PathBuf],
) -> anyhow::Result<DetectionResult> {
    let content = std::fs::read_to_string(vdf_path)
        .with_context(|| format!("Failed to read {}", vdf_path.display()))?;

    let root = vdf::parse(&content)
        .ok_or_else(|| anyhow::anyhow!("Failed to parse {}", vdf_path.display()))?;

    Ok(detect_games_from_parsed_vdfs(&[root], extra_libraries))
}

pub fn detect_games_with_extra_libraries(extra_libraries: &[PathBuf]) -> DetectionResult {
    let mut vdf_paths = library_folders_paths();
    // A Steam folder granted through the file chooser lists the other
    // libraries too.
    vdf_paths.extend(
        extra_libraries
            .iter()
            .map(|library| library.join("steamapps/libraryfolders.vdf"))
            .filter(|path| path.is_file()),
    );

    if vdf_paths.is_empty() {
        tracing::warn!("Could not find any libraryfolders.vdf");
    }

    let mut roots = vec![];
    let mut blocked = vec![];
    for vdf_path in &vdf_paths {
        match std::fs::read_to_string(vdf_path) {
            Ok(content) => match vdf::parse(&content) {
                Some(root) => roots.push(root),
                None => tracing::warn!("Failed to parse VDF at {}", vdf_path.display()),
            },
            Err(e) => {
                tracing::warn!("Failed to read {}: {}", vdf_path.display(), e);
                // The file is `<Steam folder>/steamapps/libraryfolders.vdf`.
                if in_snap()
                    && e.kind() == std::io::ErrorKind::PermissionDenied
                    && let Some(steam_folder) = vdf_path.ancestors().nth(2)
                {
                    // Name the real folder, not a link such as ~/.steam/steam.
                    blocked.push(try_canonicalize(steam_folder));
                }
            }
        }
    }

    let mut result = detect_games_from_parsed_vdfs(&roots, extra_libraries);
    add_blocked_steam_folders(&mut result, blocked, extra_libraries);
    result.games.extend(super::shadow::detect(
        crate::path_display::user_home().as_deref(),
        extra_libraries,
    ));
    result
}

#[cfg(test)]
#[path = "library_tests.rs"]
mod tests;
