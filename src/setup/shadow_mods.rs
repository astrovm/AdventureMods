//! Stage Shadow updates in full before touching the installed folder.
//! The install manifest contains only paths shipped in the archive.
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use rustix::fs::{CWD, RenameFlags, renameat_with};

use super::{MOD_SOURCE_FILE, MOD_USER_CONFIG_FILE, ModEntry, ModSourceRecord, shadow_catalog};

const FILES: &str = ".adventure-mods-files";

fn inventory(root: &Path) -> Result<BTreeSet<PathBuf>> {
    let mut files = BTreeSet::new();
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                ensure!(
                    !entry.file_name().eq_ignore_ascii_case(MOD_USER_CONFIG_FILE),
                    "Expected a config.ini file"
                );
                dirs.push(path);
            } else {
                ensure!(
                    kind.is_file(),
                    "Expected a regular mod file at {}",
                    path.display()
                );
                files.insert(path.strip_prefix(root)?.to_owned());
            }
        }
    }
    Ok(files)
}

fn prepare(staging: &Path, entry: &ModEntry) -> Result<(PathBuf, BTreeSet<PathBuf>)> {
    let paths = inventory(staging)?;
    let mut descriptors = paths.iter().filter(|path| path.ends_with("mod.ini"));
    let ini = descriptors
        .next()
        .context("The Shadow archive has no mod.ini")?;
    ensure!(
        descriptors.next().is_none(),
        "The Shadow archive contains multiple mods"
    );
    let root = ini.parent().context("Missing mod folder")?;
    let descriptor = fs::read_to_string(staging.join(ini))?;
    ensure!(
        shadow_catalog::matches_archive(entry, &descriptor),
        "Unexpected mod.ini for {}",
        entry.name
    );
    let files: BTreeSet<_> = paths
        .iter()
        .filter_map(|path| path.strip_prefix(root).ok().map(Path::to_owned))
        .collect();
    for reserved in [MOD_SOURCE_FILE, FILES] {
        ensure!(
            !files.contains(Path::new(reserved)),
            "Reserved filename in mod: {reserved}"
        );
    }
    let root = staging.join(root);
    check_assets(&root, &files, &files)?;
    Ok((root, files))
}

fn manifest(root: &Path, existing: &BTreeSet<PathBuf>) -> Result<Option<BTreeSet<PathBuf>>> {
    if existing.contains(Path::new(FILES)) {
        return Ok(Some(serde_json::from_slice(&fs::read(root.join(FILES))?)?));
    }
    Ok(None)
}

// Check every shipped game asset, including on offline reuse. Only open paths
// found in the local inventory. The manifest itself is editable by the user.
fn check_assets(
    root: &Path,
    existing: &BTreeSet<PathBuf>,
    shipped: &BTreeSet<PathBuf>,
) -> Result<()> {
    let mut found = false;
    for file in shipped {
        // Saves sometimes use the same extensions as level data.
        if is_save(file) {
            continue;
        }
        let asset = file.extension().is_some_and(|extension| {
            [
                "one", "dat", "txd", "dff", "xncp", "pac", "fnt", "adx", "bin", "met", "bon",
                "flo", "fog", "srd", "inf",
            ]
            .iter()
            .any(|ext| extension.eq_ignore_ascii_case(ext))
        });
        let mapping = file
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("replace.ini"));
        if asset || mapping {
            ensure!(
                existing.contains(file) && root.join(file).metadata()?.len() != 0,
                "Missing or empty game asset: {}",
                file.display()
            );
            found |= asset;
        }
    }
    ensure!(found, "The Shadow mod contains no game assets");
    Ok(())
}

pub(super) fn validate_installed(dest: &Path, entry: &ModEntry) -> Result<()> {
    let handle = super::shadow_profile::open_dir(dest)?;
    let root = super::shadow_profile::directory(&handle);
    let existing = inventory(&root)?;
    let descriptor = fs::read_to_string(root.join("mod.ini"))?;
    ensure!(
        shadow_catalog::matches_archive(entry, &descriptor),
        "Unexpected mod.ini for {}",
        entry.name
    );
    let shipped = manifest(&root, &existing)?;
    check_assets(&root, &existing, shipped.as_ref().unwrap_or(&existing))
}

fn is_save(path: &Path) -> bool {
    path.iter()
        .next()
        .is_some_and(|name| name.eq_ignore_ascii_case("save") || name.eq_ignore_ascii_case("saves"))
}

/// Copy settings and saves even when the new package supplies defaults.
/// Retain additional user files, but allow authors to retire shipped files.
fn carry_over(old: &Path, staged: &Path, incoming: &BTreeSet<PathBuf>) -> Result<()> {
    let existing = inventory(old)?;
    let shipped = manifest(old, &existing)?;
    // Remove package defaults only once and before copying user files. On a
    // case-sensitive drive both Config.ini and config.ini may contain settings.
    let settings = |path: &Path| path.as_os_str().eq_ignore_ascii_case(MOD_USER_CONFIG_FILE);
    if existing.iter().any(|file| settings(file)) {
        for default in incoming.iter().filter(|file| settings(file)) {
            fs::remove_file(staged.join(default))?;
        }
    }
    for path in existing {
        if matches!(
            path.to_str(),
            Some(MOD_SOURCE_FILE | FILES | "mod.ini" | "mod.version")
        ) {
            continue;
        }
        if !settings(&path) && !is_save(&path) {
            // A path in the new release is not evidence of who created the
            // old file. Without an earlier inventory, keep it or stop.
            if shipped.as_ref().is_some_and(|files| files.contains(&path)) {
                continue;
            }
            ensure!(
                !incoming.contains(&path),
                "New mod files conflict with {}",
                path.display()
            );
        }
        let dest = staged.join(&path);
        fs::create_dir_all(dest.parent().context("Missing mod directory")?)?;
        fs::copy(old.join(&path), dest)
            .with_context(|| format!("Could not keep {}", path.display()))?;
    }
    Ok(())
}

pub(super) fn install(
    staging: &Path,
    archive: &Path,
    entry: &ModEntry,
    mods: &Path,
    name: &str,
    url: String,
) -> Result<()> {
    let (root, files) = prepare(staging, entry)
        .inspect_err(|_| crate::external::download::remove_download(archive))?;
    let handle = super::shadow_profile::open_dir(mods)?;
    let pinned = super::shadow_profile::directory(&handle);
    super::check_shadow_destination(&pinned, name)?;
    let dest = pinned.join(name);
    // The four install workers can publish different mods in parallel.
    let old = if dest.try_exists()? {
        let old = super::shadow_profile::open_dir(&dest)?;
        old.try_lock()?;
        carry_over(&super::shadow_profile::directory(&old), &root, &files)?;
        Some(old)
    } else {
        None
    };
    super::normalize_mod_version(&root)?;
    super::write_metadata(&root.join(FILES), &serde_json::to_string(&files)?)?;
    ModSourceRecord {
        url,
        validator: None,
        folder: Some(name.to_owned()),
    }
    .write(&root)?;

    publish(&root, &pinned, name, old)
}

fn publish(root: &Path, pinned: &Path, name: &str, old: Option<fs::File>) -> Result<()> {
    let dest = pinned.join(name);
    // A replacement leaves the entire old copy inside the private staging
    // directory. An interrupted install exposes one complete version.
    if let Some(old) = old {
        super::check_shadow_destination(pinned, name)?;
        ensure!(
            super::shadow_profile::same_file(&old.metadata()?, &dest.symlink_metadata()?),
            "The mod directory changed during setup"
        );
        super::exchange(root, &dest)?;
    } else {
        renameat_with(CWD, root, CWD, &dest, RenameFlags::NOREPLACE)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_swap_or_an_interrupted_update_leaves_the_live_copy_in_place() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mods = tmp.path();
        let dest = mods.join("reloaded");
        let staged = mods.join("new");
        fs::create_dir(&dest)?;
        fs::create_dir(&staged)?;
        let old = fs::File::open(&dest)?;
        fs::rename(&dest, mods.join("previous"))?;
        fs::create_dir(&dest)?;
        ModSourceRecord {
            folder: Some("reloaded".into()),
            url: "url".into(),
            validator: None,
        }
        .write(&dest)?;
        fs::write(dest.join("config.ini"), "keep")?;
        let changed = publish(&staged, mods, "reloaded", Some(old)).expect_err("replaced");
        assert!(changed.to_string().contains("changed"));
        assert!(publish(&staged, mods, "reloaded", None).is_err());
        fs::remove_dir(staged.clone())?;
        let missing = publish(&staged, mods, "reloaded", Some(fs::File::open(&dest)?))
            .expect_err("staging missing");
        assert!(missing.to_string().contains("Could not replace"));
        assert_eq!(fs::read(dest.join("config.ini"))?, b"keep");
        Ok(())
    }
}
