use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::external::{archive, download, proton};
use crate::steam::game::{Game, GameKind};

const GAMEBANANA_API_BASE: &str =
    "https://api.gamebanana.com/Core/Item/Data?fields=Files().aFiles()";

use super::steps::StepId;
use super::{config, sa2, sadx, shadow_catalog, shadow_profile, types};
use crate::steam::shadow;
use crate::trf;

#[path = "shadow_mods.rs"]
mod shadow_mods;
pub use types::{ModEntry, ModLink, ModPreset, ModSource};

/// GitHub release URL for SA Mod Manager (x64).
const SA_MOD_MANAGER_URL: &str =
    "https://github.com/X-Hax/SA-Mod-Manager/releases/latest/download/release_x64.zip";

const SADX_DCMODS_BASE_URL: &str =
    "https://dcmods.unreliable.network/owncloud/data/PiKeyAr/files/Setup/data/";

/// GitHub release URL for SADX Mod Loader.
const SADX_MOD_LOADER_URL: &str =
    "https://github.com/X-Hax/sadx-mod-loader/releases/latest/download/SADXModLoader.7z";

/// GitHub release URL for SA2 Mod Loader.
const SA2_MOD_LOADER_URL: &str =
    "https://github.com/X-Hax/sa2-mod-loader/releases/latest/download/SA2ModLoader.7z";

/// Resolve a `ModSource` to a download URL string.
pub fn resolve_download_url(source: &ModSource) -> Result<String> {
    match source {
        ModSource::GameBananaItem { item_type, item_id } => {
            resolve_gamebanana_item(item_type, *item_id, None).map(|(url, _)| url)
        }
        ModSource::GameBananaVariant {
            item_type,
            item_id,
            tag,
        } => resolve_gamebanana_item(item_type, *item_id, Some(tag)).map(|(url, _)| url),
        ModSource::DirectUrl { url } => Ok(rewrite_direct_url(url)),
    }
}

fn rewrite_direct_url(url: &str) -> String {
    if let Ok(base_override) = std::env::var("ADVENTURE_MODS_DCMODS_BASE_URL")
        && let Some(suffix) = url.strip_prefix(SADX_DCMODS_BASE_URL)
    {
        return format!("{base_override}{suffix}");
    }

    if let Ok(base_override) = std::env::var("ADVENTURE_MODS_DIRECT_URL_BASE_OVERRIDE")
        && let Some(filename) = url.rsplit('/').next()
        && !filename.is_empty()
    {
        return format!("{base_override}{filename}");
    }

    url.to_string()
}

pub(crate) fn env_or_default(var: &str, default: &'static str) -> String {
    std::env::var(var).unwrap_or_else(|_| default.to_string())
}

/// How many bytes installing `mod_entry` downloads, if the source says.
///
/// Must be called from a blocking thread (e.g. `std::thread::spawn`).
pub fn mod_download_size(mod_entry: &ModEntry) -> Result<Option<u64>> {
    match &mod_entry.source {
        ModSource::GameBananaItem { item_type, item_id } => {
            resolve_gamebanana_item(item_type, *item_id, None).map(|(_, size)| size)
        }
        ModSource::GameBananaVariant {
            item_type,
            item_id,
            tag,
        } => resolve_gamebanana_item(item_type, *item_id, Some(tag)).map(|(_, size)| size),
        ModSource::DirectUrl { url } => download::remote_size(&rewrite_direct_url(url)),
    }
}

/// Whether `mod_entry` is already installed in the game's mods folder.
pub fn is_mod_installed(game_path: &Path, mod_entry: &ModEntry) -> bool {
    if is_shadow_mod(mod_entry) {
        return validate_shadow_install(game_path, mod_entry).is_ok();
    }
    mod_entry
        .dir_name
        .is_some_and(|dir_name| mod_install_is_complete(&game_path.join("mods").join(dir_name)))
}

pub(crate) fn validate_shadow_install(game: &Path, entry: &ModEntry) -> Result<()> {
    let name = entry.dir_name.context("Missing Shadow mod folder")?;
    shadow_mods::validate_installed(&game.join("mods").join(name), entry)
        .with_context(|| trf!("Failed to install mods: {mods}", mods = entry.name))
}

/// The latest file of a GameBanana item: its download URL and size in bytes.
fn resolve_gamebanana_item(
    item_type: &str,
    item_id: u32,
    tag: Option<&str>,
) -> Result<(String, Option<u64>)> {
    let (url, dl_base) = gamebanana_item_urls(item_type, item_id);
    download::block_on(fetch_gamebanana_item(
        &url, &dl_base, item_type, item_id, tag,
    ))?
}

/// The Core API URL listing an item's files, and the base its downloads use.
fn gamebanana_item_urls(item_type: &str, item_id: u32) -> (String, String) {
    let api_base = std::env::var("ADVENTURE_MODS_GAMEBANANA_API_BASE")
        .unwrap_or_else(|_| GAMEBANANA_API_BASE.to_string());
    let dl_base = std::env::var("ADVENTURE_MODS_GAMEBANANA_DL_BASE")
        .unwrap_or_else(|_| "https://gamebanana.com/dl/".to_string());
    (
        format!("{api_base}&itemtype={item_type}&itemid={item_id}"),
        dl_base,
    )
}

async fn fetch_gamebanana_item(
    url: &str,
    dl_base: &str,
    item_type: &str,
    item_id: u32,
    tag: Option<&str>,
) -> Result<(String, Option<u64>)> {
    let body = download::client()
        .get(url)
        .send()
        .await
        .with_context(|| format!("GameBanana API request failed for {item_type}/{item_id}"))?
        .error_for_status()
        .with_context(|| format!("GameBanana API error for {item_type}/{item_id}"))?
        .text()
        .await
        .context("Failed to read GameBanana API response")?;

    let parsed: Vec<serde_json::Map<String, serde_json::Value>> = serde_json::from_str(&body)
        .with_context(|| {
            format!("Failed to parse GameBanana API response for {item_type}/{item_id}: {body}")
        })?;

    let files = parsed
        .into_iter()
        .next()
        .with_context(|| format!("Empty GameBanana API response for {item_type}/{item_id}"))?;

    let (latest_id, size) = files
        .values()
        .filter(|file| {
            tag.is_none_or(|tag| {
                file["_sFile"].as_str().is_some_and(|name| {
                    name.split(['_', '.', '-'])
                        .any(|part| part.eq_ignore_ascii_case(tag))
                })
            })
        })
        .filter_map(|v| {
            let id = v.get("_idRow").and_then(|id| id.as_u64())?;
            Some((id, v.get("_nFilesize").and_then(|size| size.as_u64())))
        })
        .max_by_key(|(id, _)| *id)
        .with_context(|| {
            format!("No files found in GameBanana API response for {item_type}/{item_id}")
        })?;

    Ok((format!("{dl_base}{latest_id}"), size))
}

fn sa_mod_manager_url() -> String {
    env_or_default("ADVENTURE_MODS_URL_SA_MOD_MANAGER", SA_MOD_MANAGER_URL)
}

fn mod_loader(game_kind: GameKind) -> Option<(&'static str, String)> {
    match game_kind {
        GameKind::SADX => Some((
            "SADXModLoader.dll",
            env_or_default("ADVENTURE_MODS_URL_SADX_MOD_LOADER", SADX_MOD_LOADER_URL),
        )),
        GameKind::SA2 => Some((
            "SA2ModLoader.dll",
            env_or_default("ADVENTURE_MODS_URL_SA2_MOD_LOADER", SA2_MOD_LOADER_URL),
        )),
        GameKind::Shadow => None, // Native mod loader.
    }
}

/// Return the recommended mods list for a given game.
pub fn recommended_mods_for_game(kind: GameKind) -> &'static [ModEntry] {
    match kind {
        GameKind::SADX => sadx::RECOMMENDED_MODS,
        GameKind::SA2 => sa2::RECOMMENDED_MODS,
        GameKind::Shadow => shadow_catalog::RECOMMENDED_MODS,
    }
}

/// Return the presets for a given game.
pub fn presets_for_game(kind: GameKind) -> &'static [ModPreset] {
    match kind {
        GameKind::SADX => sadx::PRESETS,
        GameKind::SA2 => &[], // No presets for SA2 yet
        GameKind::Shadow => shadow_catalog::PRESETS,
    }
}

/// Check whether a setup step has already been completed for the given game.
///
/// Returns `true` if the step's effects are already present on disk and it
/// can safely be skipped.
pub fn is_step_complete(step_id: StepId, game: &Game) -> bool {
    let p = &game.path;
    match step_id {
        StepId::SteamConfig => game.kind.app_id().is_some_and(|id| {
            matches!(proton::prefix_state(p, id), Ok(proton::PrefixState::Ready))
        }),

        StepId::Dotnet => false,

        // A restore waiting for Steam to repair the files needs a fresh
        // conversion, whatever older setups left behind.
        StepId::ConvertSteam => {
            !super::restore::needs_steam_repair(p)
                && (sadx_data_dir(p)
                    .and_then(|dir| find_file_icase(&dir, "CHRMODELS_orig.dll"))
                    .is_some()
                    || p.join("SADXModLoader.dll").exists()
                    || p.join("mods/.modloader/SADXModLoader.dll").exists()
                    || p.join("sonic.exe").exists())
        }

        // These run every time to bring the runtimes, manager and loader up
        // to date; they only download when something changed.
        StepId::InstallModManager => false,

        StepId::SelectMods | StepId::LanguageOptions | StepId::DownloadMods | StepId::Complete => {
            false
        }
    }
}

/// What the Steam configuration step shows, from a single inspection of Steam's
/// config and the Proton prefix (both can be slow to read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamConfigStatus {
    pub(crate) client: Option<shadow::Client>,
    pub message: String,
    pub ready: bool,
    /// Setup may continue, but nothing says which Proton version the game
    /// uses, so the screen asks to check rather than calling it ready.
    pub version_unknown: bool,
}

pub fn steam_config_status(game: &Game) -> SteamConfigStatus {
    steam_config_status_in(game, &[])
}

pub(crate) fn steam_config_status_in(game: &Game, libraries: &[PathBuf]) -> SteamConfigStatus {
    let Some(id) = game.kind.app_id() else {
        let check = shadow::check_setup(&game.path, libraries);
        return SteamConfigStatus {
            ready: check.is_ok(),
            version_unknown: false,
            message: match &check {
                Ok(client) => match &client.access_prompt {
                    None => shadow::setup_message().to_owned(),
                    Some(prompt) => format!("{}\n\n{prompt}", shadow::setup_message()),
                },
                Err(err) => format!("{err:#}"),
            },
            client: check.ok(),
        };
    };
    let state = proton::prefix_state(&game.path, id);
    let version_unknown = matches!(state, Ok(proton::PrefixState::UnknownProton { .. }));
    SteamConfigStatus {
        client: None,
        message: proton::steam_config_message_for_state(game.kind.name(), &state),
        ready: proton::ensure_state_ready(game.kind.name(), state).is_ok(),
        version_unknown,
    }
}

pub fn steam_config_message(game: &Game) -> String {
    steam_config_status(game).message
}

pub fn can_continue_from_steam_config(game: &Game) -> bool {
    steam_config_status(game).ready
}

fn is_mod_manager_fully_installed(game_path: &Path, game_kind: GameKind) -> bool {
    let exe_backed_up = game_path.join("Launcher.exe.bak").exists()
        || game_path.join("Sonic Adventure DX.exe.bak").exists();
    let loader_dir = game_path.join("mods/.modloader");
    match game_kind {
        GameKind::SADX => {
            exe_backed_up
                && loader_dir.join("SADXModLoader.dll").exists()
                && sadx_data_dir(game_path)
                    .and_then(|dir| find_file_icase(&dir, "CHRMODELS_orig.dll"))
                    .is_some()
        }
        GameKind::SA2 => {
            exe_backed_up
                && loader_dir.join("SA2ModLoader.dll").exists()
                && find_file_icase(
                    &game_path.join("resource/gd_PC/DLL/Win32"),
                    "Data_DLL_orig.dll",
                )
                .is_some()
        }
        GameKind::Shadow => has_manager_executable(&shadow::manager_dir(game_path)),
    }
}

/// Install a separate manager for the native game. Steam releases instead
/// launch the manager in place of the original launcher and need a loader DLL.
pub fn install_mod_manager(
    game_path: &Path,
    game_kind: GameKind,
    progress: Option<download::ProgressFn>,
) -> Result<()> {
    install_mod_manager_in(game_path, game_kind, progress, None)
}

pub(crate) fn install_mod_manager_in(
    game_path: &Path,
    game_kind: GameKind,
    progress: Option<download::ProgressFn>,
    selected: Option<&shadow::Client>,
) -> Result<()> {
    let manager_url = sa_mod_manager_url();
    let client = (game_kind == GameKind::Shadow)
        .then(|| shadow::recheck(game_path, selected))
        .transpose()?;
    let manager_dir = if client.is_some() {
        let dir = shadow::manager_dir(game_path);
        std::fs::create_dir_all(&dir)?;
        dir
    } else {
        game_path.to_path_buf()
    };
    let manager_record = manager_dir.join(MANAGER_SOURCE_FILE);
    // Never turn an arbitrary executable shipped in a game directory into a
    // new shortcut. Only reuse a previously registered, recorded release.
    let reusable = client.as_ref().is_none_or(|client| {
        client.registered
            && ModSourceRecord::read_file(&manager_record)
                .is_some_and(|source| source.url == manager_url)
    });
    if reusable
        && is_mod_manager_fully_installed(game_path, game_kind)
        && component_is_current(&manager_record, &manager_url)
    {
        tracing::info!("SA Mod Manager is up to date");
    } else {
        install_manager_release(&manager_dir, &manager_url, progress)?;
        if game_kind != GameKind::Shadow {
            install_as_steam_launcher(game_path, &manager_dir.join("SAModManager.exe"))?;
        }
        record_component_source(&manager_record, &manager_url);
    }

    if let Some(client) = client {
        config::write_manager_json(game_path, game_kind)?;
        return shadow::register(game_path, client);
    }

    // The loader has its own releases, so it is checked separately.
    install_mod_loader(game_path, game_kind, None)?;
    Ok(())
}

/// A rename must respect read-only files even in a writable directory.
/// Stage on the destination filesystem so a failed write cannot truncate it.
pub(super) fn replacement_file(path: &Path) -> Result<tempfile::NamedTempFile> {
    let dir = path.parent().context("Missing destination folder")?;
    let temp = tempfile::NamedTempFile::new_in(dir)?;
    if let Some(permissions) = writable_permissions(path)? {
        temp.as_file().set_permissions(permissions)?;
    }
    Ok(temp)
}

fn write_metadata(path: &Path, content: &str) -> Result<()> {
    use std::io::Write;
    let mut file = replacement_file(path)?;
    file.write_all(content.as_bytes())?;
    file.persist(path)?;
    Ok(())
}

/// Keep the previous installation at the staging path until the caller
/// commits. An unsupported filesystem fails without replacing either file.
pub(super) fn exchange(staged: &Path, live: &Path) -> Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, staged, CWD, live, RenameFlags::EXCHANGE)
        .with_context(|| format!("Could not replace {}", live.display()))
}

pub(super) fn writable_permissions(path: &Path) -> Result<Option<std::fs::Permissions>> {
    let metadata = match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    anyhow::ensure!(
        metadata.is_file(),
        "Expected a regular file at {}",
        path.display()
    );
    let permissions = metadata.permissions();
    anyhow::ensure!(
        !permissions.readonly(),
        "File is read-only: {}",
        path.display()
    );
    std::fs::OpenOptions::new().write(true).open(path)?;
    Ok(Some(permissions))
}

fn has_manager_executable(dir: &Path) -> bool {
    dir.join("SAModManager.exe")
        .symlink_metadata()
        .is_ok_and(|meta| meta.is_file() && meta.len() != 0)
}

/// Extract the portable x64 release without changing any game files.
fn install_manager_release(
    game_path: &Path,
    manager_url: &str,
    progress: Option<download::ProgressFn>,
) -> Result<()> {
    let temp_dir = staging_tempdir(game_path)?;
    let archive_path = temp_dir.path().join("SAModManager.zip");
    download::download_file(manager_url, &archive_path, progress)?;

    let extract_dir = temp_dir.path().join("extracted");
    archive::extract(&archive_path, &extract_dir)?;

    let manager_exe = extract_dir.join("SAModManager.exe");
    if !has_manager_executable(&extract_dir) {
        anyhow::bail!("SAModManager.exe not found in release archive");
    }

    let dest_exe = game_path.join("SAModManager.exe");
    let mut file = replacement_file(&dest_exe)?;
    std::io::copy(&mut std::fs::File::open(manager_exe)?, &mut file)?;
    file.persist(&dest_exe)
        .context("Failed to copy SAModManager.exe to game directory")?;

    tracing::info!("SA Mod Manager installed to {}", game_path.display());
    Ok(())
}

/// Replace the game's Steam launch executable with the mod manager at
/// `manager_exe` so Steam launches the mod manager, which then launches the
/// real game exe. The original is backed up the first time. SA2 uses
/// Launcher.exe; SADX uses "Sonic Adventure DX.exe".
fn install_as_steam_launcher(game_path: &Path, manager_exe: &Path) -> Result<()> {
    let launcher = game_path.join("Launcher.exe");
    let sadx_exe = game_path.join("Sonic Adventure DX.exe");
    let steam_exe = if launcher.is_file() {
        Some(launcher)
    } else if sadx_exe.is_file() {
        Some(sadx_exe)
    } else {
        None
    };

    if let Some(steam_exe) = steam_exe {
        let bak = steam_exe.with_extension("exe.bak");
        if !bak.exists() {
            std::fs::rename(&steam_exe, &bak)
                .context(format!("Failed to backup {}", steam_exe.display()))?;
        }
        std::fs::rename(manager_exe, &steam_exe).context(format!(
            "Failed to install mod manager as {}",
            steam_exe.display()
        ))?;
    }
    Ok(())
}

/// Download and install the mod loader into the game directory.
///
/// Must be called from a blocking thread (e.g. `std::thread::spawn`).
pub fn install_mod_loader(
    game_path: &Path,
    game_kind: GameKind,
    progress: Option<download::ProgressFn>,
) -> Result<()> {
    let Some((loader_dll, url)) = mod_loader(game_kind) else {
        return Ok(());
    };
    let loader_dir = game_path.join("mods").join(".modloader");
    let loader_record = loader_dir.join(MOD_SOURCE_FILE);
    if loader_dir.join(loader_dll).exists() && component_is_current(&loader_record, &url) {
        tracing::info!("Mod loader is up to date, refreshing DLL replacement");
        install_loader_dll(game_path, game_kind)?;
        return Ok(());
    }

    let temp_dir = staging_tempdir(game_path)?;
    let archive_path = temp_dir.path().join("ModLoader.7z");

    download::download_file(&url, &archive_path, progress)?;

    // The x64 manager discovers loaders only in this directory. Extracting
    // over an older loader updates its files and keeps the manager's settings.
    std::fs::create_dir_all(&loader_dir).context("Failed to create mods/.modloader directory")?;
    archive::extract(&archive_path, &loader_dir)?;
    record_component_source(&loader_record, &url);

    tracing::info!("Mod loader installed to {}", loader_dir.display());

    install_loader_dll(game_path, game_kind)?;

    Ok(())
}

/// Replace the game's data DLL with the mod loader DLL.
///
/// This is how the mod loader hooks into the game: the original DLL that the
/// game executable loads at startup is backed up (with an `_orig` suffix) and
/// the mod loader DLL is copied in its place.
///
/// - SADX: `system/CHRMODELS.dll` → `system/CHRMODELS_orig.dll`
/// - SA2:  `resource/gd_PC/DLL/Win32/Data_DLL.dll` → `…/Data_DLL_orig.dll`
fn install_loader_dll(game_path: &Path, game_kind: GameKind) -> Result<()> {
    let (loader_dll_name, data_dll_path, orig_dll_path) = match game_kind {
        GameKind::Shadow => return Ok(()),
        GameKind::SADX => {
            let sys = sadx_data_dir(game_path).unwrap_or_else(|| config::system_dir(game_path));
            // The DLL may have different casing on Linux (e.g. CHRMODELS.DLL vs
            // CHRMODELS.dll) depending on how Steam extracted or hpatchz produced it.
            let chrmodels =
                find_file_icase(&sys, "CHRMODELS.dll").unwrap_or_else(|| sys.join("CHRMODELS.dll"));
            let chrmodels_orig = find_file_icase(&sys, "CHRMODELS_orig.dll")
                .unwrap_or_else(|| sys.join("CHRMODELS_orig.dll"));
            ("SADXModLoader.dll", chrmodels, chrmodels_orig)
        }
        GameKind::SA2 => {
            let dll_dir = game_path.join("resource/gd_PC/DLL/Win32");
            let data_dll = find_file_icase(&dll_dir, "Data_DLL.dll")
                .unwrap_or_else(|| dll_dir.join("Data_DLL.dll"));
            let data_dll_orig = find_file_icase(&dll_dir, "Data_DLL_orig.dll")
                .unwrap_or_else(|| dll_dir.join("Data_DLL_orig.dll"));
            ("SA2ModLoader.dll", data_dll, data_dll_orig)
        }
    };

    let loader_dll = game_path.join("mods/.modloader").join(loader_dll_name);

    if !loader_dll.is_file() {
        anyhow::bail!("Mod loader DLL not found at {}", loader_dll.display());
    }

    if orig_dll_path.is_file() {
        tracing::info!("Original DLL already backed up, refreshing mod loader DLL");
        return copy_loader_dll(&loader_dll, &data_dll_path);
    }

    if !data_dll_path.is_file() {
        tracing::warn!(
            "Game data DLL not found at {}, skipping DLL replacement",
            data_dll_path.display()
        );
        return Ok(());
    }

    std::fs::rename(&data_dll_path, &orig_dll_path).context(format!(
        "Failed to back up {} to {}",
        data_dll_path.display(),
        orig_dll_path.display()
    ))?;

    copy_loader_dll(&loader_dll, &data_dll_path)?;

    tracing::info!(
        "DLL replacement complete: {} → {}",
        loader_dll_name,
        data_dll_path.display()
    );
    Ok(())
}

/// Put the mod loader DLL in place of the game's data DLL.
fn copy_loader_dll(loader_dll: &Path, data_dll_path: &Path) -> Result<()> {
    std::fs::copy(loader_dll, data_dll_path).with_context(|| {
        format!(
            "Failed to copy mod loader DLL to {}",
            data_dll_path.display()
        )
    })?;
    Ok(())
}

pub(super) fn sadx_data_dir(game_path: &Path) -> Option<std::path::PathBuf> {
    for dir in [game_path.join("system"), game_path.join("System")] {
        if dir.is_dir()
            && (find_file_icase(&dir, "CHRMODELS.dll").is_some()
                || find_file_icase(&dir, "CHRMODELS_orig.dll").is_some())
        {
            return Some(dir);
        }
    }

    [game_path.join("system"), game_path.join("System")]
        .into_iter()
        .find(|dir| dir.is_dir())
}

/// Download and install a single mod into the game's mods directory.
///
/// When `dir_name` is set on the mod entry, the archive is searched for its
/// `mod.ini` and the containing directory is placed into `mods/<dir_name>/`.
/// This handles archives that are flat, already have a subdirectory, or have
/// extra nesting (e.g. `mods/<name>/`).
///
/// When `dir_name` is `None` (e.g. GameBanana mods), the archive is extracted
/// directly into `mods/` and is expected to contain its own subdirectory.
///
/// Must be called from a blocking thread (e.g. `std::thread::spawn`).
pub fn install_mod(
    game_path: &Path,
    mod_entry: &ModEntry,
    progress: Option<download::ProgressFn>,
) -> Result<()> {
    let progress_opt = progress;
    let mut cb = |downloaded: u64, total_bytes: Option<u64>| {
        if let Some(ref progress) = progress_opt {
            progress(downloaded, total_bytes);
        }
        Ok(())
    };
    install_mod_with_progress(game_path, mod_entry, Some(&mut cb))
}

/// What installing a mod needs: nothing (the installed copy is current) or
/// the archive at `url`.
enum ModArchiveNeed {
    Keep(std::path::PathBuf),
    Fetch {
        url: String,
        check_remote_validator: bool,
    },
}

fn is_shadow_mod(entry: &ModEntry) -> bool {
    shadow_catalog::RECOMMENDED_MODS
        .iter()
        .any(|m| m.slug == entry.slug)
}

/// A folder name alone is not proof of ownership. In particular, a manual
/// copy may be a different mod or a different aspect-ratio variant.
pub(super) fn can_manage_shadow_mod(mods: &Path, name: &str) -> bool {
    let dest = mods.join(name);
    match dest.symlink_metadata() {
        Err(err) => err.kind() == std::io::ErrorKind::NotFound,
        Ok(meta) => {
            meta.is_dir()
                && ModSourceRecord::read(&dest)
                    .is_some_and(|source| source.folder.as_deref() == Some(name))
        }
    }
}

/// The user must inspect both copies before another installation attempt.
#[derive(Debug)]
pub(super) struct ModChanged(pub String);

impl std::fmt::Display for ModChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

pub(super) fn check_shadow_destination(mods: &Path, name: &str) -> Result<()> {
    if !can_manage_shadow_mod(mods, name) {
        let message = trf!(
            "Move the existing folder {path} or deselect this mod.",
            path = mods.join(name).display()
        );
        anyhow::bail!("{message}");
    }
    Ok(())
}

pub(crate) fn check_shadow_mods(game: &Path, selected: &[&ModEntry]) -> Result<()> {
    let mods = game.join("mods");
    anyhow::ensure!(
        !mods.is_symlink(),
        "Cannot install through a linked mods folder"
    );
    let mut folders = Vec::new();
    for entry in selected {
        let folder = entry.dir_name.context("Missing Shadow mod folder")?;
        check_shadow_destination(&mods, folder)?;
        folders.push(folder);
    }
    shadow_profile::validate(game, &folders)
}

/// Decide whether `mod_entry` must be downloaded, checking an installed copy
/// against its source so updates are fetched and current mods are kept.
fn mod_archive_need(game_path: &Path, mod_entry: &ModEntry) -> Result<ModArchiveNeed> {
    let mods_dir = game_path.join("mods");
    if is_shadow_mod(mod_entry) {
        check_shadow_mods(game_path, &[mod_entry])?;
    }
    let installed_dir = mod_entry
        .dir_name
        .map(|dir_name| mods_dir.join(dir_name))
        .filter(|dest| dest.is_dir());
    let installed_complete = is_mod_installed(game_path, mod_entry);

    let url = match resolve_download_url(&mod_entry.source) {
        Ok(url) => url,
        Err(err) => match installed_dir.filter(|_| installed_complete) {
            Some(dest) => {
                tracing::warn!(
                    "Could not check '{}' for updates, keeping the installed copy: {err:#}",
                    mod_entry.name
                );
                return Ok(ModArchiveNeed::Keep(dest));
            }
            None => return Err(err),
        },
    };
    let check_remote_validator = matches!(mod_entry.source, ModSource::DirectUrl { .. });

    if let Some(dest) = installed_dir {
        if installed_complete {
            match installed_mod_is_current(&dest, &url, check_remote_validator) {
                Ok(true) => return Ok(ModArchiveNeed::Keep(dest)),
                Ok(false) => {
                    tracing::info!("Updating mod '{}'", mod_entry.name);
                }
                Err(err) => {
                    tracing::warn!(
                        "Could not check '{}' for updates, keeping the installed copy: {err:#}",
                        mod_entry.name
                    );
                    return Ok(ModArchiveNeed::Keep(dest));
                }
            }
        } else {
            tracing::warn!(
                "Mod '{}' exists but is incomplete, reinstalling",
                mod_entry.name
            );
        }
    }

    Ok(ModArchiveNeed::Fetch {
        url,
        check_remote_validator,
    })
}

/// Download `url` into the download cache unless a fresh copy is there.
fn fetch_cached_archive(
    url: &str,
    mod_entry: &ModEntry,
    progress: Option<&mut dyn FnMut(u64, Option<u64>) -> Result<()>>,
) -> Result<std::path::PathBuf> {
    // Archives live in the download cache until the mod is installed, so a
    // retry after a failure resumes (or skips) the download instead of
    // starting over.
    let archive_path = cached_archive_path(url);
    discard_stale_archive(&archive_path);
    if archive_path.is_file() {
        tracing::info!("Reusing downloaded archive for '{}'", mod_entry.name);
        if let Some(progress) = progress {
            let len = std::fs::metadata(&archive_path)?.len();
            progress(len, Some(len))?;
        }
    } else {
        download::download_file_resumable(url, &archive_path, progress)?;
    }
    Ok(archive_path)
}

/// Archives the prefetch finished, by game folder, mod slug and source, with the URL
/// they came from and whether the install records a remote validator.
type PrefetchedArchives =
    std::collections::HashMap<(std::path::PathBuf, &'static str, ModSource), (String, bool)>;

fn prefetched_archives() -> &'static std::sync::Mutex<PrefetchedArchives> {
    static PREFETCHED: std::sync::OnceLock<std::sync::Mutex<PrefetchedArchives>> =
        std::sync::OnceLock::new();
    PREFETCHED.get_or_init(Default::default)
}

pub(super) fn forget_prefetched_archives(game_path: &Path) {
    prefetched_archives()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(path, _, _), _| path != game_path);
}

/// The prefetched archive for `mod_entry`, if it is still in the cache. The
/// install then uses it without asking the source again, so a lookup that
/// fails the second time cannot undo a finished download.
fn take_prefetched_archive(game_path: &Path, mod_entry: &ModEntry) -> Option<(String, bool)> {
    prefetched_archives()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(game_path.to_path_buf(), mod_entry.slug, mod_entry.source))
        .filter(|(url, _)| cached_archive_path(url).is_file())
}

/// Download a mod's archive ahead of installing it, so the install only has
/// to extract. Mods that are installed and current are skipped.
pub fn prefetch_mod_archive(
    game_path: &Path,
    mod_entry: &ModEntry,
    progress: Option<&mut dyn FnMut(u64, Option<u64>) -> Result<()>>,
) -> Result<()> {
    if let ModArchiveNeed::Fetch {
        url,
        check_remote_validator,
    } = mod_archive_need(game_path, mod_entry)?
    {
        fetch_cached_archive(&url, mod_entry, progress)?;
        prefetched_archives()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                (game_path.to_path_buf(), mod_entry.slug, mod_entry.source),
                (url, check_remote_validator),
            );
    }
    Ok(())
}

/// Like `install_mod` but accepts any `FnMut` without `Send` or `'static` bounds.
/// Use from pipeline callbacks that capture non-Send state.
pub fn install_mod_with_progress(
    game_path: &Path,
    mod_entry: &ModEntry,
    progress: Option<&mut dyn FnMut(u64, Option<u64>) -> Result<()>>,
) -> Result<()> {
    let mods_dir = game_path.join("mods");
    std::fs::create_dir_all(&mods_dir)?;

    let (url, check_remote_validator) = match take_prefetched_archive(game_path, mod_entry) {
        Some(prefetched) => prefetched,
        None => match mod_archive_need(game_path, mod_entry)? {
            ModArchiveNeed::Keep(dest) => return keep_installed_mod(&dest, mod_entry),
            ModArchiveNeed::Fetch {
                url,
                check_remote_validator,
            } => (url, check_remote_validator),
        },
    };
    let archive_path = fetch_cached_archive(&url, mod_entry, progress)?;

    // Stage next to the game so the extracted mod is renamed into place.
    let temp_dir = staging_tempdir(game_path)?;
    let staging_dir = temp_dir.path().join("staging");
    if let Err(err) = archive::extract(&archive_path, &staging_dir) {
        // A download that does not extract is not worth keeping for a retry.
        download::remove_download(&archive_path);
        return Err(err);
    }

    if let Some(dir_name) = mod_entry.dir_name {
        if is_shadow_mod(mod_entry) {
            shadow_mods::install(temp_dir, &archive_path, mod_entry, &mods_dir, dir_name, url)?;
        } else {
            let content_root = find_mod_root(&staging_dir).unwrap_or(staging_dir.clone());
            let dest = mods_dir.join(dir_name);
            replace_mod_dir(&content_root, &dest)?;
            write_default_settings(&dest, mod_entry.slug)?;
            normalize_mod_version(&dest)?;
            record_mod_source(&dest, &url, check_remote_validator);
        }
    } else {
        let installed_dir = install_passthrough_mod(&staging_dir, &mods_dir)?;
        normalize_mod_version(&installed_dir)?;
    }

    download::remove_download(&archive_path);
    tracing::info!("Installed mod: {}", mod_entry.name);
    Ok(())
}

fn keep_installed_mod(dest: &Path, mod_entry: &ModEntry) -> Result<()> {
    write_default_settings(dest, mod_entry.slug)?;
    normalize_mod_version(dest)?;
    tracing::info!(
        "Mod '{}' already installed and up to date, skipping download",
        mod_entry.name
    );
    Ok(())
}

/// Records where an installed mod came from, so a later run can tell whether
/// a newer file was published.
const MOD_SOURCE_FILE: &str = ".adventure-mods-source";
/// Settings the user changed in SA Mod Manager, kept across mod updates.
const MOD_USER_CONFIG_FILE: &str = "config.ini";
/// Completed downloads older than this are fetched again rather than reused.
const MAX_CACHED_ARCHIVE_AGE: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Default, PartialEq, Eq)]
struct ModSourceRecord {
    folder: Option<String>,
    url: String,
    validator: Option<String>,
}

impl ModSourceRecord {
    fn read(mod_dir: &Path) -> Option<Self> {
        Self::read_file(&mod_dir.join(MOD_SOURCE_FILE))
    }

    fn read_file(path: &Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let meta = path.symlink_metadata().ok()?;
        if !meta.is_file() || meta.nlink() != 1 {
            return None;
        }
        let content = std::fs::read_to_string(path).ok()?;
        let mut record = Self::default();
        for line in content.lines() {
            match line.split_once('=') {
                Some(("folder", value)) => record.folder = Some(value.to_owned()),
                Some(("url", value)) => record.url = value.to_owned(),
                Some(("validator", value)) if !value.is_empty() => {
                    record.validator = Some(value.to_owned())
                }
                _ => {}
            }
        }
        (!record.url.is_empty()).then_some(record)
    }

    fn write(&self, mod_dir: &Path) -> Result<()> {
        self.write_file(&mod_dir.join(MOD_SOURCE_FILE))
    }

    fn write_file(&self, path: &Path) -> Result<()> {
        let mut content = format!(
            "url={}\nvalidator={}\n",
            self.url,
            self.validator.as_deref().unwrap_or_default()
        );
        if let Some(folder) = &self.folder {
            content.push_str(&format!("folder={folder}\n"));
        }
        write_metadata(path, &content)
    }
}

/// Whether the installed copy in `mod_dir` still matches what `url` serves.
///
/// GameBanana URLs name the exact file, so a new upload changes the URL. Fixed
/// URLs (such as "latest release" links) are compared by the server's ETag or
/// Last-Modified header. Mods installed before this was tracked are adopted as
/// current.
fn installed_mod_is_current(mod_dir: &Path, url: &str, check_validator: bool) -> Result<bool> {
    let Some(record) = ModSourceRecord::read(mod_dir) else {
        record_mod_source(mod_dir, url, check_validator);
        return Ok(true);
    };
    if record.url != url {
        return Ok(false);
    }
    if !check_validator {
        return Ok(true);
    }
    let Some(installed) = record.validator else {
        return Ok(true);
    };
    Ok(match download::remote_validator(url)? {
        Some(remote) => remote == installed,
        None => true,
    })
}

fn record_mod_source(mod_dir: &Path, url: &str, check_validator: bool) {
    let validator = if check_validator {
        download::remote_validator(url).unwrap_or_else(|err| {
            tracing::debug!("Could not read the version of {url}: {err:#}");
            None
        })
    } else {
        None
    };
    let record = ModSourceRecord {
        folder: None,
        url: url.to_owned(),
        validator,
    };
    if let Err(err) = record.write(mod_dir) {
        tracing::warn!(
            "Failed to record the source of {}: {err}",
            mod_dir.display()
        );
    }
}

/// Where setup records which SA Mod Manager release it installed.
pub(crate) const MANAGER_SOURCE_FILE: &str = ".adventure-mods-manager-source";

/// Whether the component recorded in `record_path` still matches what `url`
/// serves, by the version tag (ETag or Last-Modified) recorded at install.
///
/// An unknown installed version (no record, a record for another URL, or no
/// tag because it could not be read at the time) is updated, which records
/// it. When the source cannot be reached, or does not publish a tag, the
/// installed copy is kept, so setup still works offline.
fn component_is_current(record_path: &Path, url: &str) -> bool {
    let installed = ModSourceRecord::read_file(record_path)
        .filter(|record| record.url == url)
        .and_then(|record| record.validator);
    match (installed, download::remote_validator(url)) {
        (_, Err(err)) => {
            tracing::warn!(
                "Could not check {url} for updates, keeping the installed copy: {err:#}"
            );
            true
        }
        (Some(installed), Ok(Some(remote))) => installed == remote,
        (None, Ok(Some(_))) => false,
        (_, Ok(None)) => true,
    }
}

fn record_component_source(record_path: &Path, url: &str) {
    let validator = download::remote_validator(url).unwrap_or_else(|err| {
        tracing::debug!("Could not read the version of {url}: {err:#}");
        None
    });
    let record = ModSourceRecord {
        folder: None,
        url: url.to_owned(),
        validator,
    };
    if let Err(err) = record.write_file(record_path) {
        tracing::warn!("Failed to record {}: {err}", record_path.display());
    }
}

/// Settings that differ from a mod's own defaults, as SA Mod Manager would
/// save them in the mod's config.ini, by mod slug.
const DEFAULT_SETTINGS: &[(&str, &str)] = &[
    // Our description promises counters past 999, which the mod leaves off.
    ("hud-plus", "ShowMoreRings=True\nShowMoreLives=True\n"),
    // Every option starts off, so the mod would change nothing. The sole
    // color keeps its default, the red of The Trial's cutscenes.
    (
        "cutscene-revamp-extensions",
        "[model]\nIncludeDir0=opti/ev_trial\nIncludeDir1=opti/ev_el\n\
         [audio]\nIncludeDir3=opti/ev_retime\nIncludeDir4=opti/ev_trialmusic\n",
    ),
];

/// Give the mod in `dest` our settings, unless it already has a config.ini:
/// one the user saved in SA Mod Manager, or one the mod ships.
fn write_default_settings(dest: &Path, slug: &str) -> Result<()> {
    let Some((_, settings)) = DEFAULT_SETTINGS.iter().find(|(name, _)| *name == slug) else {
        return Ok(());
    };
    if find_file_icase(dest, MOD_USER_CONFIG_FILE).is_some() {
        return Ok(());
    }
    let path = dest.join(MOD_USER_CONFIG_FILE);
    std::fs::write(&path, settings).with_context(|| format!("Failed to write {}", path.display()))
}

/// Put freshly extracted mod files in `dest`, replacing any previous version
/// (so files the new version dropped are gone) while keeping the user's
/// SA Mod Manager settings for the mod.
fn replace_mod_dir(content_root: &Path, dest: &Path) -> Result<()> {
    let user_config = find_file_icase(dest, MOD_USER_CONFIG_FILE)
        .and_then(|path| Some((path.file_name()?.to_owned(), std::fs::read(&path).ok()?)));

    if dest.exists() {
        std::fs::remove_dir_all(dest)
            .with_context(|| format!("Failed to remove old mod files at {}", dest.display()))?;
    }
    move_dir_contents(content_root, dest)?;

    if let Some((name, bytes)) = user_config {
        if let Some(shipped) = find_file_icase(dest, MOD_USER_CONFIG_FILE) {
            std::fs::remove_file(shipped)?;
        }
        std::fs::write(dest.join(name), bytes)?;
    }
    Ok(())
}

fn download_cache_dir() -> std::path::PathBuf {
    #[cfg(not(test))]
    let default = default_cache_dir();
    // Unit tests must never write to the user's real download cache.
    #[cfg(test)]
    let default = Some(std::env::temp_dir().join("adventure-mods-tests"));

    std::env::var_os("ADVENTURE_MODS_CACHE_DIR")
        .map(std::path::PathBuf::from)
        .or(default)
        .unwrap_or_else(std::env::temp_dir)
        .join("downloads")
}

fn default_cache_dir() -> Option<std::path::PathBuf> {
    dirs::cache_dir().map(|dir| dir.join("adventure-mods"))
}

fn cached_archive_path(url: &str) -> std::path::PathBuf {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut hasher);
    download_cache_dir().join(format!("{:016x}.archive", hasher.finish()))
}

fn discard_stale_archive(archive_path: &Path) {
    let is_stale = std::fs::metadata(archive_path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|age| age > MAX_CACHED_ARCHIVE_AGE);
    if is_stale {
        download::remove_download(archive_path);
    }
}

/// Find the directory containing `mod.ini` within a staging tree.
///
/// Searches the staging root and up to two levels deep.  Returns `None`
/// if no `mod.ini` is found (the caller should fall back to the root).
fn find_mod_root(staging: &Path) -> Option<std::path::PathBuf> {
    if staging.join("mod.ini").is_file() {
        return Some(staging.to_path_buf());
    }
    for dir in sorted_subdirs(staging) {
        if dir.join("mod.ini").is_file() {
            return Some(dir);
        }
        if let Some(inner) = sorted_subdirs(&dir)
            .into_iter()
            .find(|inner| inner.join("mod.ini").is_file())
        {
            return Some(inner);
        }
    }
    None
}

/// The directories directly inside `dir`, sorted by name. A directory that
/// cannot be read has none.
fn sorted_subdirs(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .collect();
    entries.sort_by_key(|entry| entry.file_name());
    entries
        .into_iter()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect()
}

fn install_passthrough_mod(staging: &Path, mods_dir: &Path) -> Result<std::path::PathBuf> {
    let mut entries = std::fs::read_dir(staging)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());

    if entries.len() != 1 || !entries[0].path().is_dir() {
        anyhow::bail!(
            "Expected archive to contain a single top-level mod directory, found {} entries",
            entries.len()
        );
    }

    let extracted_dir = entries.remove(0).path();
    let dest = mods_dir.join(
        extracted_dir
            .file_name()
            .context("Extracted mod directory is missing a file name")?,
    );

    if dest.is_dir() {
        if mod_install_is_complete(&dest) {
            tracing::info!(
                "Mod directory '{}' already exists, skipping install",
                dest.display()
            );
            return Ok(dest);
        }

        tracing::warn!(
            "Mod directory '{}' exists but is incomplete, reinstalling",
            dest.display()
        );
        std::fs::remove_dir_all(&dest)
            .with_context(|| format!("Failed to remove incomplete mod at {}", dest.display()))?;
    }

    move_dir_contents(&extracted_dir, &dest)?;
    Ok(dest)
}

fn mod_install_is_complete(mod_dir: &Path) -> bool {
    find_file_icase(mod_dir, "mod.ini").is_some()
}

fn normalize_mod_version(mod_dir: &Path) -> Result<()> {
    let Some(mod_ini_path) = find_file_icase(mod_dir, "mod.ini") else {
        return Ok(());
    };

    let mod_ini = std::fs::read_to_string(&mod_ini_path)
        .with_context(|| format!("Failed to read {}", mod_ini_path.display()))?;

    if !has_update_metadata(&mod_ini) {
        return Ok(());
    }

    let stamp = iso8601_utc(std::time::SystemTime::now());

    write_metadata(&mod_dir.join("mod.version"), &format!("{stamp}\n"))?;
    Ok(())
}

/// `time` as UTC in ISO 8601 with microseconds, like `2026-10-09T20:11:55.123456Z`.
fn iso8601_utc(time: std::time::SystemTime) -> String {
    let since_epoch = time
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let seconds = since_epoch.as_secs();
    let (year, month, day) = civil_from_days((seconds / 86_400) as i64);
    let second_of_day = seconds % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:06}Z",
        second_of_day / 3600,
        second_of_day / 60 % 60,
        second_of_day % 60,
        since_epoch.subsec_micros()
    )
}

/// The proleptic Gregorian date `days` after 1970-01-01 (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * shifted_month + 2) / 5 + 1) as u32;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn has_update_metadata(mod_ini: &str) -> bool {
    let mut has_gamebanana_type = false;
    let mut has_gamebanana_id = false;

    for line in mod_ini.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };

        let key = key.trim();
        let value = value.trim();

        if key.eq_ignore_ascii_case("GitHubRepo") && !value.is_empty() {
            return true;
        }
        if key.eq_ignore_ascii_case("UpdateUrl") && !value.is_empty() {
            return true;
        }
        if key.eq_ignore_ascii_case("GameBananaItemType") && !value.is_empty() {
            has_gamebanana_type = true;
        }
        if key.eq_ignore_ascii_case("GameBananaItemId") && !value.is_empty() {
            has_gamebanana_id = true;
        }
    }

    has_gamebanana_type && has_gamebanana_id
}

/// Create a scratch directory on the same filesystem as `near` (falling back to
/// the system temp directory) so staged files can be moved into place with a
/// rename instead of being copied. Inside Flatpak the system temp directory is
/// usually RAM-backed, so large downloads staged there also cost memory.
pub(super) fn staging_tempdir(near: &Path) -> Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix(".adventure-mods-")
        .tempdir_in(near)
        .or_else(|err| {
            tracing::debug!(
                "Could not stage in {}: {err}; using the system temp directory",
                near.display()
            );
            tempfile::tempdir()
        })
        .context("Failed to create temp directory")
}

/// Recursively move all entries from `src` into `dest`, creating `dest` if needed.
pub(super) fn move_dir_contents(src: &Path, dest: &Path) -> Result<()> {
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let target = dest.join(name);

        if path.is_dir() {
            if target.exists() && !target.is_dir() {
                std::fs::remove_file(&target)?;
            }
            // A new directory moves with one rename instead of one per file.
            if !target.exists() && std::fs::rename(&path, &target).is_ok() {
                continue;
            }
            move_dir_contents(&path, &target)?;
        } else {
            if target.exists() && target.is_dir() {
                std::fs::remove_dir_all(&target)?;
            }
            std::fs::rename(&path, &target).or_else(|_| {
                // Fallback to copy+remove if rename fails (e.g. across filesystems)
                std::fs::copy(&path, &target)?;
                std::fs::remove_file(&path)?;
                Ok::<(), std::io::Error>(())
            })?;
        }
    }
    Ok(())
}

/// Find a file in a directory by case-insensitive name match.
///
/// Returns `Some(path)` with the actual on-disk casing, or `None` if no match.
pub(super) fn find_file_icase(dir: &Path, name: &str) -> Option<std::path::PathBuf> {
    let name_lower = name.to_lowercase();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().to_lowercase() == name_lower {
                return Some(entry.path());
            }
        }
    }
    None
}

#[cfg(test)]
#[path = "common_tests.rs"]
mod tests;

/// Generate the 6 standard data-integrity tests for a `RECOMMENDED_MODS` constant.
///
/// Usage: `crate::recommended_mods_tests!(EXPECTED_COUNT);`
/// The invoking module must have `RECOMMENDED_MODS` and `ModSource` in scope.
#[cfg(test)]
#[macro_export]
macro_rules! recommended_mods_tests {
    ($count:expr) => {
        #[test]
        fn recommended_mods_count() {
            assert_eq!(RECOMMENDED_MODS.len(), $count);
        }

        #[test]
        fn mod_sources_valid() {
            for m in RECOMMENDED_MODS {
                match &m.source {
                    ModSource::GameBananaItem { item_type, item_id }
                    | ModSource::GameBananaVariant {
                        item_type, item_id, ..
                    } => {
                        assert!(
                            !item_type.is_empty(),
                            "Mod '{}' has empty item_type",
                            m.name
                        );
                        assert!(*item_id > 0, "Mod '{}' has zero item_id", m.name);
                    }
                    ModSource::DirectUrl { url } => {
                        assert!(
                            url.starts_with("https://"),
                            "Mod '{}' has invalid URL: {}",
                            m.name,
                            url
                        );
                    }
                }
            }
        }

        #[test]
        fn mod_sources_unique() {
            use std::collections::HashSet;
            let sources: HashSet<String> = RECOMMENDED_MODS
                .iter()
                .map(|m| match &m.source {
                    ModSource::GameBananaItem { item_type, item_id }
                    | ModSource::GameBananaVariant {
                        item_type, item_id, ..
                    } => {
                        format!("gamebanana:{item_type}/{item_id}")
                    }
                    ModSource::DirectUrl { url } => url.to_string(),
                })
                .collect();
            assert_eq!(
                sources.len(),
                RECOMMENDED_MODS.len(),
                "Duplicate sources in RECOMMENDED_MODS"
            );
        }

        #[test]
        fn mod_names_unique() {
            use std::collections::HashSet;
            let names: HashSet<&str> = RECOMMENDED_MODS.iter().map(|m| m.name).collect();
            assert_eq!(
                names.len(),
                RECOMMENDED_MODS.len(),
                "Duplicate mod names in RECOMMENDED_MODS"
            );
        }

        #[test]
        fn mod_entries_have_names_and_descriptions() {
            for m in RECOMMENDED_MODS {
                assert!(!m.slug.is_empty(), "Mod '{}' has empty slug", m.name);
                assert!(!m.name.is_empty(), "Mod has empty name");
                assert!(
                    !m.description.is_empty(),
                    "Mod '{}' has empty description",
                    m.name
                );
            }
        }

        #[test]
        fn mod_entries_define_install_directories() {
            for m in RECOMMENDED_MODS {
                assert!(
                    m.dir_name.is_some(),
                    "Mod '{}' is missing dir_name, which makes install targets ambiguous",
                    m.name
                );
            }
        }

        #[test]
        fn mod_slugs_unique() {
            use std::collections::HashSet;
            let slugs: HashSet<&str> = RECOMMENDED_MODS.iter().map(|m| m.slug).collect();
            assert_eq!(
                slugs.len(),
                RECOMMENDED_MODS.len(),
                "Duplicate mod slugs in RECOMMENDED_MODS"
            );
        }

        #[test]
        fn mod_names_safe_for_filesystem() {
            for m in RECOMMENDED_MODS {
                assert!(!m.name.contains('/'), "Mod name '{}' contains '/'", m.name);
                assert!(
                    !m.name.contains('\\'),
                    "Mod name '{}' contains '\\'",
                    m.name
                );
                assert!(
                    !m.name.contains('\0'),
                    "Mod name '{}' contains null byte",
                    m.name
                );
            }
        }
    };
}
