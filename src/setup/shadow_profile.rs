//! Shadow Recompiled reads the active SA Mod Manager profile directly on Linux.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{config, shadow_catalog};
use crate::steam::library;
use crate::{tr, trf};

const MANAGER: &str = "Profiles.json";
const NATIVE: &str = "profiles.json";
const DEFAULT_INDEX: &[u8] =
    br#"{"ProfileIndex":0,"ProfilesList":[{"Name":"Default","Filename":"Default.json"}]}"#;
// The manager enumerates all *.json files as profiles during setup.
const BACKUP: &str = ".adventure-mods-activation";

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Index {
    #[serde(default)]
    profile_index: usize,
    profiles_list: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "Filename")]
    filename: String,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
struct Mods {
    #[serde(default, deserialize_with = "enabled_mods")]
    enabled_mods: Vec<String>,
    #[serde(default)]
    mods_list: Vec<String>,
}

// Unchecking Keep Mods when creating a profile in 1.3.9 writes null.
fn enabled_mods<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(Option::deserialize(d)?.unwrap_or_default())
}

#[derive(Deserialize, Serialize)]
struct Profile {
    #[serde(flatten)]
    mods: Mods,
    #[serde(flatten)]
    settings: BTreeMap<String, Value>,
}

fn new_profile(game: &Path) -> Profile {
    let host = library::portal_host_path(game);
    let wine = config::linux_to_wine_path(host.as_deref().unwrap_or(game));
    Profile {
        mods: Mods::default(),
        settings: BTreeMap::from([
            ("SettingsVersion".into(), json!(1)),
            ("GamePath".into(), json!(wine.trim_end_matches('\\'))),
            ("EnabledCodes".into(), json!([])),
            (
                "TestSpawn".into(),
                json!({
                    "UseLevel": false, "UseEvent": false, "LevelIndex": -1, "EventIndex": -1
                }),
            ),
        ]),
    }
}

// The manager uses File.Move for a rename and writes saves in place. A
// filename is reusable, so identify the file itself across both operations.
// Birth time also distinguishes files when a filesystem reuses an inode.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
struct ProfileId {
    inode: u64,
    created: Option<std::time::SystemTime>,
}

impl ProfileId {
    fn from_file(meta: &fs::Metadata) -> Self {
        Self {
            inode: meta.ino(),
            created: meta.created().ok(),
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Original {
    file: ProfileId,
    // An interruption can leave either side of the atomic exchange live.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_file: Option<ProfileId>,
    // A copy to another drive changes every inode. Compare the whole profile,
    // including non-catalog settings. Names and presets alone are reusable.
    applied: Option<Value>,
    mods: Mods,
    catalog: BTreeSet<String>,
}

impl Original {
    // Freeze the positions of already managed names, even if a personal mod
    // was disabled between setups. Fill the remaining slots from the current
    // lists before recording newly managed names. An empty slot reserves a
    // position only in the backup and can never match a catalog entry.
    fn remember(&mut self, current: &Mods) {
        for (saved, now) in [
            (&mut self.mods.enabled_mods, &current.enabled_mods),
            (&mut self.mods.mods_list, &current.mods_list),
        ] {
            let mut untracked = now.iter().filter(|name| !self.catalog.contains(*name));
            for slot in saved
                .iter_mut()
                .filter(|name| !self.catalog.contains(*name))
            {
                *slot = untracked.next().cloned().unwrap_or_default();
            }
            saved.extend(untracked.cloned());
        }
    }

    // Keep changes made in the manager since setup, including the order of user mods.
    fn edit(&self, current: &mut Mods, selected: Option<&[&str]>) {
        for (list, original) in [
            (&mut current.enabled_mods, &self.mods.enabled_mods),
            (&mut current.mods_list, &self.mods.mods_list),
        ] {
            list.retain(|name| !self.catalog.contains(name));
            if let Some(selected) = selected {
                list.extend(selected.iter().map(|name| name.to_string()));
            } else {
                for (i, name) in original.iter().enumerate() {
                    if self.catalog.contains(name) {
                        list.insert(i.min(list.len()), name.clone());
                    }
                }
            }
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Backup {
    directory: Option<ProfileId>,
    profiles: BTreeMap<String, Original>,
    index: IndexCase,
}

fn copied_profile(dir: &Path, saved: &Original, index: &Index) -> Result<String> {
    let mut matched = None;
    for entry in &index.profiles_list {
        let path = profile_path(dir, &entry.filename)?;
        let Some(bytes) = read_file(&path)? else {
            continue;
        };
        if saved.applied.as_ref() == Some(&serde_json::from_slice::<Value>(&bytes)?) {
            let message = tr!(
                "Multiple profiles match after the move. Restore the selection in the original game folder first."
            );
            ensure!(matched.is_none(), "{message}");
            matched = Some(entry.filename.clone());
        }
    }
    matched.context(tr!(
        "Cannot identify the moved profile. Restore it in the original game folder before moving it again."
    ))
}

fn parse_backup(dir: &Path, bytes: &[u8]) -> Result<Backup> {
    let mut backup: Backup =
        serde_json::from_slice(bytes).context("Invalid Shadow activation backup")?;
    ensure!(
        !backup.profiles.is_empty(),
        "Empty Shadow activation backup"
    );
    let mut files = BTreeMap::new();
    for result in fs::read_dir(dir)? {
        let entry = result?;
        let name = entry.file_name();
        let Some(name) = name.to_str().filter(|name| name.ends_with(".json")) else {
            continue;
        };
        let meta = entry.metadata()?;
        if meta.is_file() && !name.eq_ignore_ascii_case(MANAGER) {
            let id = ProfileId::from_file(&meta);
            files.insert(id, name.to_owned());
        }
    }
    let here = ProfileId::from_file(&dir.metadata()?);
    let moved = backup
        .directory
        .replace(here)
        .is_some_and(|old| old != here);
    let (_, data) = read_index(dir)?;
    let index: Index = serde_json::from_slice(data.as_deref().unwrap_or(DEFAULT_INDEX))?;
    let mut resolved = BTreeMap::new();
    for (filename, mut saved) in backup.profiles {
        let path = profile_path(dir, &filename)?;
        for name in &saved.catalog {
            validate_catalog_entry(name)?;
        }
        let current = if moved {
            copied_profile(dir, &saved, &index)?
        } else if let Some(name) = files
            .get(&saved.file)
            .or_else(|| saved.previous_file.and_then(|id| files.get(&id)))
        {
            name.clone()
        } else {
            ensure!(
                read_file(&path)?.is_none(),
                "Managed Shadow profile was replaced"
            );
            // A deletion in the manager also removes the index entry. A
            // first installation interrupted before file creation has no index.
            ensure!(
                data.is_none()
                    || !index
                        .profiles_list
                        .iter()
                        .any(|entry| entry.filename == filename),
                "Managed Shadow profile is missing"
            );
            continue;
        };
        let path = profile_path(dir, &current)?;
        let metadata = path.symlink_metadata()?;
        ensure!(metadata.nlink() == 1, "Linked Shadow profile");
        saved.file = ProfileId::from_file(&metadata);
        saved.previous_file = None;
        ensure!(
            resolved.insert(current, saved).is_none(),
            "Ambiguous Shadow profile"
        );
    }
    backup.profiles = resolved;
    Ok(backup)
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
enum IndexCase {
    Native,
    Manager,
    Both,
}

// Proton finds a lowercase index. Shadow Recompiled 1.0.1 requires it.
// Preserve the original spelling so restore also restores the native fallback.
fn read_index(dir: &Path) -> Result<(IndexCase, Option<Vec<u8>>)> {
    let manager = dir.join(MANAGER);
    let native = dir.join(NATIVE);
    let upper = read_file(&manager)?;
    let lower = read_file(&native)?;
    let case = match (&upper, &lower) {
        (Some(a), Some(b)) => {
            ensure!(a == b, "Conflicting Profiles.json and profiles.json");
            if same_file(&manager.metadata()?, &native.metadata()?) {
                IndexCase::Native
            } else {
                IndexCase::Both
            }
        }
        (Some(_), None) => IndexCase::Manager,
        (None, _) => IndexCase::Native,
    };
    Ok((case, lower.or(upper)))
}

fn validate_catalog_entry(name: &str) -> Result<()> {
    ensure!(
        super::shadow_catalog::RECOMMENDED_MODS
            .iter()
            .any(|m| m.dir_name == Some(name)),
        "Unknown mod in Shadow catalog: {name}"
    );
    Ok(())
}

fn validate_name(name: &str) -> Result<()> {
    ensure!(
        !matches!(name, "" | "." | "..")
            && !name.contains(['/', '\\', ':', '\0'])
            && !name.eq_ignore_ascii_case(".modloader"),
        "Invalid mod or profile name: {name:?}"
    );
    Ok(())
}

fn profile_path(dir: &Path, filename: &str) -> Result<PathBuf> {
    validate_name(
        filename
            .strip_suffix(".json")
            .context("Expected a JSON profile")?,
    )?;
    ensure!(
        !filename.eq_ignore_ascii_case(MANAGER),
        "Profile points to its own index"
    );
    Ok(dir.join(filename))
}

// Anchor each step to an open directory. A replaced parent or a symlink under
// the game must never redirect profile writes to a different folder.
pub(super) fn directory(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

pub(super) fn same_file(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    (left.dev(), left.ino()) == (right.dev(), right.ino())
}

pub(super) fn open_dir(path: &Path) -> Result<File> {
    let expected = path.symlink_metadata()?;
    ensure!(
        expected.is_dir(),
        "Expected a directory at {}",
        path.display()
    );
    let dir = File::open(path)?;
    ensure!(same_file(&dir.metadata()?, &expected), "Directory changed");
    Ok(dir)
}

fn profiles(game: &Path, create: bool) -> Result<Option<File>> {
    let mut dir = open_dir(game)?;
    for name in ["mods", ".modloader", "profiles"] {
        let path = directory(&dir).join(name);
        if !path.try_exists()? {
            if !create {
                return Ok(None);
            }
            fs::create_dir(&path)?;
        }
        dir = open_dir(&path)?;
    }
    Ok(Some(dir))
}

fn read_file(path: &Path) -> Result<Option<Vec<u8>>> {
    let metadata = match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    ensure!(
        metadata.is_file(),
        "Expected a regular file at {}",
        path.display()
    );
    Ok(Some(fs::read(path)?))
}

struct Edit {
    path: PathBuf,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
}

/// Prepare all identities before publishing the recovery record. The same
/// rule applies when restoring several profiles in one operation.
fn prepare_change(
    saved: &mut Original,
    path: PathBuf,
    before: Option<Vec<u8>>,
    profile: &Profile,
    tmp: tempfile::NamedTempFile,
) -> Result<Option<(Edit, tempfile::NamedTempFile)>> {
    let after = Some(serde_json::to_vec_pretty(profile)?);
    saved.applied = Some(serde_json::to_value(profile)?);
    let current = match &before {
        Some(_) => Some(ProfileId::from_file(&path.symlink_metadata()?)),
        None => None,
    };
    if before == after {
        saved.file = current.context("Missing Shadow profile")?;
        return Ok(None);
    }
    saved.file = ProfileId::from_file(&tmp.as_file().metadata()?);
    saved.previous_file = current;
    Ok(Some((
        Edit {
            path,
            before,
            after,
        },
        tmp,
    )))
}

impl Edit {
    // The manager does not participate in our directory lock. Check its
    // last save both when publishing an edit and when undoing one.
    fn publish(
        &self,
        prepared: Option<tempfile::NamedTempFile>,
    ) -> Result<Option<tempfile::NamedTempFile>> {
        ensure!(
            read_file(&self.path)? == self.before,
            "Shadow profile changed during setup"
        );
        if let Some(bytes) = &self.after {
            let mut tmp = match prepared {
                Some(file) => file,
                None => super::common::replacement_file(&self.path)?,
            };
            tmp.write_all(bytes)?;
            if self.before.is_some() {
                // Keep the actual file for rollback. Rewriting its bytes
                // would invalidate the identity saved in the previous backup.
                return Ok(Some(self.replace(tmp)?));
            }
            tmp.persist_noclobber(&self.path)?;
        } else {
            super::common::writable_permissions(&self.path)?;
            fs::remove_file(&self.path)?;
        }
        Ok(None)
    }

    fn replace(&self, mut tmp: tempfile::NamedTempFile) -> Result<tempfile::NamedTempFile> {
        super::common::exchange(tmp.path(), &self.path)?;
        // Check the displaced file itself. A manager save can land between
        // the last check and the exchange, including during rollback.
        if matches!(read_file(tmp.path()), Ok(data) if data == self.before) {
            return Ok(tmp);
        }
        // Keep both files if the exchange back fails or the manager also
        // wrote to the new file while it was visible.
        tmp.disable_cleanup(true);
        super::common::exchange(tmp.path(), &self.path)?;
        tmp.disable_cleanup(read_file(tmp.path())? != self.after);
        anyhow::bail!("Shadow profile changed during setup")
    }

    fn undo(mut self, previous: Option<tempfile::NamedTempFile>) -> Result<()> {
        std::mem::swap(&mut self.before, &mut self.after);
        if let Some(old) = previous {
            self.replace(old)?;
        } else {
            self.publish(None)?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Edits(Vec<(Edit, Option<tempfile::NamedTempFile>)>);

impl Edits {
    fn write(
        &mut self,
        path: PathBuf,
        before: Option<Vec<u8>>,
        data: &impl Serialize,
    ) -> Result<()> {
        self.set(path, before, Some(serde_json::to_vec_pretty(data)?))
    }

    fn set(
        &mut self,
        path: PathBuf,
        before: Option<Vec<u8>>,
        after: Option<Vec<u8>>,
    ) -> Result<()> {
        if before != after {
            let change = Edit {
                path,
                before,
                after,
            };
            self.commit(change, None)?;
        }
        Ok(())
    }

    fn commit(&mut self, change: Edit, prepared: Option<tempfile::NamedTempFile>) -> Result<()> {
        let previous = change.publish(prepared)?;
        self.0.push((change, previous));
        Ok(())
    }

    fn run(edit: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        let mut edits = Self::default();
        edit(&mut edits).map_err(|error| edits.rollback(error))
    }

    fn rollback(self, mut cause: anyhow::Error) -> anyhow::Error {
        let mut keep_recovery = false;
        for (change, previous) in self.0.into_iter().rev() {
            // The new recovery record knows both profile identities. The
            // earlier one is unsafe if any new profile is still live.
            if keep_recovery && change.path.ends_with(BACKUP) {
                continue;
            }
            if let Err(error) = change.undo(previous) {
                keep_recovery = true;
                cause = cause.context(format!("Could not roll back profile changes: {error}"));
            }
        }
        cause
    }

    // SA Mod Manager can switch the selected profile during restore too.
    fn restore_index(&mut self, dir: &Path, original: IndexCase, bytes: Vec<u8>) -> Result<()> {
        let (case, current) = read_index(dir)?;
        ensure!(
            case == IndexCase::Native && current.as_ref() == Some(&bytes),
            "Shadow profile index changed"
        );
        let manager = dir.join(MANAGER);
        if original == IndexCase::Manager {
            use rustix::fs::{CWD, RenameFlags, renameat_with};
            renameat_with(CWD, dir.join(NATIVE), CWD, manager, RenameFlags::NOREPLACE)?;
        } else {
            self.set(manager, None, Some(bytes))?;
        }
        Ok(())
    }

    // Publish the index last. A profile switch during setup invalidates the edit.
    fn activate_index(&mut self, dir: &Path, expected: (IndexCase, Option<Vec<u8>>)) -> Result<()> {
        ensure!(read_index(dir)? == expected, "Shadow profile index changed");
        let native = dir.join(NATIVE);
        match expected {
            (_, None) => self.set(native, None, Some(DEFAULT_INDEX.to_vec())),
            (IndexCase::Manager, _) => Ok(fs::rename(dir.join(MANAGER), native)?),
            (IndexCase::Both, data) => self.set(dir.join(MANAGER), data, None),
            (IndexCase::Native, _) => Ok(()),
        }
    }
}

/// Update the selected profile. The first setup for each profile records its original activation.
pub fn apply(game: &Path, selected: &[&str], catalog: &[&str]) -> Result<()> {
    for name in catalog {
        validate_catalog_entry(name)?;
    }
    let mut unique = BTreeSet::new();
    for name in selected {
        ensure!(
            catalog.contains(name) && unique.insert(name),
            "Invalid mod selection: {name}"
        );
        super::common::check_shadow_destination(&game.join("mods"), name)?;
    }
    let handle = profiles(game, true)?.context("Missing profile directory")?;
    update(game, &handle, selected, Some(catalog))
}

/// Read the active profile and recovery record before downloading anything
/// or changing Steam. Check them again under the same lock at install time.
pub(crate) fn validate(game: &Path, selected: &[&str]) -> Result<()> {
    if let Some(handle) = profiles(game, false)? {
        update(game, &handle, selected, None)?;
    }
    Ok(())
}

/// Never silently turn off a manual mod or combine it with files that
/// replace the same game assets. Ignore unrelated, missing or linked mods.
fn check_manual_mods(game: &Path, enabled: &[String], selected: &[&str]) -> Result<()> {
    let mods = game.join("mods");
    for name in enabled {
        if validate_name(name).is_err() || super::common::can_manage_shadow_mod(&mods, name) {
            continue;
        }
        let Ok(handle) = open_dir(&mods.join(name)) else {
            continue;
        };
        let Ok(Some(bytes)) = read_file(&directory(&handle).join("mod.ini")) else {
            continue;
        };
        let Some(manual) = shadow_catalog::identify(&String::from_utf8_lossy(&bytes)) else {
            continue;
        };
        if let Some(other) = shadow_catalog::RECOMMENDED_MODS.iter().find(|entry| {
            entry
                .dir_name
                .is_some_and(|folder| selected.contains(&folder))
                && (manual.slug == entry.slug || shadow_catalog::conflicts(manual, entry))
        }) {
            let message = trf!(
                "Disable {manual} in SA Mod Manager before enabling {selected}.",
                manual = name,
                selected = other.name
            );
            anyhow::bail!("{message}");
        }
    }
    Ok(())
}

fn update(game: &Path, handle: &File, selected: &[&str], catalog: Option<&[&str]>) -> Result<()> {
    // Prefetch workers read the same active profile in parallel.
    if catalog.is_some() {
        handle.try_lock()?;
    } else {
        handle.try_lock_shared()?;
    }
    let dir = directory(handle);
    let (case, data) = read_index(&dir)?;
    if case != IndexCase::Native {
        super::common::writable_permissions(&dir.join(MANAGER))?;
    }
    let index: Index = serde_json::from_slice(data.as_deref().unwrap_or(DEFAULT_INDEX))
        .context("Invalid Shadow profile index")?;
    let entry = index
        .profiles_list
        .get(index.profile_index)
        .context("Invalid active profile index")?;
    let path = profile_path(&dir, &entry.filename)?;
    let previous = read_file(&path)?;
    let mut profile = match &previous {
        Some(bytes) => serde_json::from_slice(bytes).context("Invalid Shadow profile")?,
        None => {
            ensure!(data.is_none(), "Active Shadow profile is missing");
            new_profile(game)
        }
    };

    let backup_path = dir.join(BACKUP);
    let recorded = read_file(&backup_path)?;
    let mut backup = match &recorded {
        Some(bytes) => parse_backup(&dir, bytes)?,
        None => Backup {
            directory: Some(ProfileId::from_file(&handle.metadata()?)),
            profiles: BTreeMap::new(),
            index: case,
        },
    };
    check_manual_mods(game, &profile.mods.enabled_mods, selected)?;
    let Some(catalog) = catalog else {
        super::common::writable_permissions(&path)?;
        super::common::writable_permissions(&backup_path)?;
        return Ok(());
    };
    // Reserve the replacement first so the recovery record already knows
    // its identity before any change to the profile becomes visible.
    let tmp = super::common::replacement_file(&path)?;
    let identity = ProfileId::from_file(&tmp.as_file().metadata()?);
    let original = backup
        .profiles
        .entry(entry.filename.clone())
        .or_insert_with(|| Original {
            file: identity,
            previous_file: None,
            applied: None,
            mods: Mods::default(),
            catalog: BTreeSet::new(),
        });
    let mods = game.join("mods");
    original
        .catalog
        .retain(|name| super::common::can_manage_shadow_mod(&mods, name));
    // For newly managed folders, record activation as of this setup. An
    // unrelated personal mod could have used the same name on an earlier run.
    original.remember(&profile.mods);
    original.catalog.extend(
        catalog
            .iter()
            .filter(|name| super::common::can_manage_shadow_mod(&mods, name))
            .map(|name| name.to_string()),
    );
    original.edit(&mut profile.mods, Some(selected));
    let change = prepare_change(original, path, previous, &profile, tmp)?;
    Edits::run(|edits| {
        edits.write(backup_path, recorded, &backup)?;
        if let Some((change, tmp)) = change {
            edits.commit(change, Some(tmp))?;
        }
        edits.activate_index(&dir, (case, data))
    })
}

/// Restore only managed mod activation, even if the user has switched profiles.
pub fn restore(game: &Path) -> Result<bool> {
    let Some(handle) = profiles(game, false)? else {
        return Ok(false);
    };
    handle.try_lock()?;
    let dir = directory(&handle);
    let backup_path = dir.join(BACKUP);
    let Some(bytes) = read_file(&backup_path)? else {
        return Ok(false);
    };
    let mut backup = parse_backup(&dir, &bytes)?;
    let index = if backup.index == IndexCase::Native {
        None
    } else {
        let (case, data) = read_index(&dir)?;
        if case == backup.index {
            // Setup was interrupted before it normalized the index.
            None
        } else {
            ensure!(case == IndexCase::Native, "Shadow profile index changed");
            Some(data.context("Managed Shadow profile index is missing")?)
        }
    };
    super::common::writable_permissions(&backup_path)?;
    let mut changes = Vec::new();
    for (name, saved) in &mut backup.profiles {
        saved
            .catalog
            .retain(|name| super::common::can_manage_shadow_mod(&game.join("mods"), name));
        let path = profile_path(&dir, name)?;
        let data = read_file(&path)?.context("Managed Shadow profile is missing")?;
        let mut profile: Profile = serde_json::from_slice(&data)?;
        saved.edit(&mut profile.mods, None);
        let restored = profile
            .mods
            .enabled_mods
            .iter()
            .filter(|name| saved.catalog.contains(*name))
            .map(String::as_str)
            .collect::<Vec<_>>();
        check_manual_mods(game, &profile.mods.enabled_mods, &restored)?;
        let tmp = super::common::replacement_file(&path)?;
        if let Some(change) = prepare_change(saved, path, Some(data), &profile, tmp)? {
            changes.push(change);
        }
    }
    let pending = if changes.is_empty() {
        bytes.clone()
    } else {
        serde_json::to_vec_pretty(&backup)?
    };
    Edits::run(|edits| {
        edits.set(backup_path.clone(), Some(bytes), Some(pending.clone()))?;
        for (change, tmp) in changes {
            edits.commit(change, Some(tmp))?;
        }
        if let Some(bytes) = index {
            edits.restore_index(&dir, backup.index, bytes)?;
        }
        Ok(())
    })?;
    // Delete the recovery record only after all profiles and the original
    // index are live. An interrupted cleanup can safely repeat the restore.
    Edit {
        path: backup_path,
        before: Some(pending),
        after: None,
    }
    .publish(None)?;
    Ok(true)
}

/// Whether setup recorded an activation that can be restored.
pub fn is_managed(game: &Path) -> bool {
    let Ok(Some(dir)) = profiles(game, false) else {
        return false;
    };
    directory(&dir)
        .join(BACKUP)
        .symlink_metadata()
        .is_ok_and(|m| m.is_file())
}

#[cfg(test)]
#[path = "shadow_profile_tests.rs"]
mod tests;
