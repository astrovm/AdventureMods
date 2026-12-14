//! Stage Shadow updates in full before touching the installed folder.
//! The install manifest contains only paths shipped in the archive.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use rustix::fs::{CWD, RenameFlags, renameat_with};

use super::{MOD_SOURCE_FILE, MOD_USER_CONFIG_FILE, ModEntry, ModSourceRecord, shadow_catalog};
use crate::trf;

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

fn settings(path: &Path) -> bool {
    path.as_os_str().eq_ignore_ascii_case(MOD_USER_CONFIG_FILE)
}

/// Only an earlier inventory proves that a file was shipped. Always treat
/// saves and settings as personal, even if the archive supplied defaults.
fn personal_files(root: &Path) -> Result<BTreeSet<PathBuf>> {
    let mut existing = inventory(root)?;
    let shipped = manifest(root, &existing)?.unwrap_or_default();
    for name in [MOD_SOURCE_FILE, FILES, "mod.ini", "mod.version"] {
        existing.remove(Path::new(name));
    }
    existing.retain(|path| settings(path) || is_save(path) || !shipped.contains(path));
    Ok(existing)
}

// Only a copy may differ from the original inode. For these, also check
// that the source still names the file we read, even when the bytes match.
type Carried = BTreeMap<PathBuf, Option<fs::Metadata>>;

/// Preserve open save files across the directory exchange where the
/// filesystem supports hard links. Portal grants and FAT may require copies.
fn carry_over(old: &Path, staged: &Path, incoming: &BTreeSet<PathBuf>) -> Result<Carried> {
    let personal = personal_files(old)?;
    let mut carried = Carried::new();
    // Remove package defaults only once. Both Config.ini and config.ini may
    // contain user settings on a case-sensitive drive.
    if personal.iter().any(|file| settings(file)) {
        for default in incoming.iter().filter(|file| settings(file)) {
            fs::remove_file(staged.join(default))?;
        }
    }
    for path in personal {
        let source = old.join(&path);
        let dest = staged.join(&path);
        fs::create_dir_all(dest.parent().context("Missing mod directory")?)?;
        // Ask the destination filesystem. On a case-folding drive a different
        // spelling can refer to the same package file.
        if dest.try_exists()? {
            if !is_save(&path) {
                let message = trf!(
                    "The update conflicts with {path}. Move your file or deselect this mod.",
                    path = path.display()
                );
                anyhow::bail!(message);
            }
            fs::remove_file(&dest)?;
        }
        let mut file = fs::File::open(&source)?;
        let copied = if fs::hard_link(&source, &dest).is_ok() {
            None
        } else {
            let mut copy = fs::File::create_new(&dest)?;
            std::io::copy(&mut file, &mut copy)?;
            let meta = file.metadata()?;
            copy.set_permissions(meta.permissions())?;
            Some(meta)
        };
        carried.insert(path, copied);
    }
    Ok(carried)
}

fn matching_files(old: &Path, new: &Path, copied: Option<&fs::Metadata>) -> Result<bool> {
    use std::io::Read;
    let mut source = fs::File::open(old)?;
    let mut dest = fs::File::open(new)?;
    let a = source.metadata()?;
    let b = dest.metadata()?;
    let Some(original) = copied else {
        return Ok(super::shadow_profile::same_file(&a, &b));
    };
    // Compare copies in bounded chunks, including on drives with coarse
    // timestamps where two saves can have the same length and modification time.
    let mut left = [0; 16384];
    let mut right = [0; 16384];
    if !super::shadow_profile::same_file(original, &a) || a.len() != b.len() {
        return Ok(false);
    }
    loop {
        let size = source.read(&mut left)?;
        if size == 0 {
            return Ok(true);
        }
        dest.read_exact(&mut right[..size])?;
        if left[..size] != right[..size] {
            return Ok(false);
        }
    }
}

fn verify_personal_files(old: &Path, new: &Path, personal: &Carried) -> Result<()> {
    ensure!(
        personal_files(old)?.iter().eq(personal.keys()),
        "The list of personal files changed"
    );
    for (path, copied) in personal {
        ensure!(
            matching_files(&old.join(path), &new.join(path), copied.as_ref())?,
            "File changed: {}",
            path.display()
        );
    }
    Ok(())
}

pub(super) fn install(
    staging: tempfile::TempDir,
    archive: &Path,
    entry: &ModEntry,
    mods: &Path,
    name: &str,
    url: String,
) -> Result<()> {
    let (root, files) = prepare(&staging.path().join("staging"), entry)
        .inspect_err(|_| crate::external::download::remove_download(archive))?;
    let handle = super::shadow_profile::open_dir(mods)?;
    let pinned = super::shadow_profile::directory(&handle);
    super::check_shadow_destination(&pinned, name)?;
    let dest = pinned.join(name);
    super::normalize_mod_version(&root)?;
    super::write_metadata(&root.join(FILES), &serde_json::to_string(&files)?)?;
    ModSourceRecord {
        url,
        validator: None,
        folder: Some(name.to_owned()),
    }
    .write(&root)?;

    // The four install workers can publish different mods in parallel.
    let old = if dest.try_exists()? {
        let old = super::shadow_profile::open_dir(&dest)?;
        old.try_lock()?;
        let personal = carry_over(&super::shadow_profile::directory(&old), &root, &files)?;
        Some((old, personal))
    } else {
        None
    };
    publish(&root, &pinned, name, old, staging)
}

fn publish(
    root: &Path,
    pinned: &Path,
    name: &str,
    old: Option<(fs::File, Carried)>,
    staging: tempfile::TempDir,
) -> Result<()> {
    let dest = pinned.join(name);
    // A replacement leaves the entire old copy inside the private staging
    // directory. An interrupted install exposes one complete version.
    if let Some((old, personal)) = old {
        super::check_shadow_destination(pinned, name)?;
        ensure!(
            super::shadow_profile::same_file(&old.metadata()?, &dest.symlink_metadata()?),
            "The mod directory changed during setup"
        );
        super::exchange(root, &dest)?;
        // Check the old directory *after* the swap so even a save created
        // between the final check and the swap is accounted for. Keep both
        // trees if anything changed, including writes to the new directory.
        if let Err(error) = verify_personal_files(root, &dest, &personal) {
            let backup = crate::steam::shadow::host_path(&staging.keep());
            let message = trf!(
                "The mod changed during setup. Close the game and check the extra copy in {path} before trying again.",
                path = crate::path_display::display_path(&backup)
            );
            super::exchange(root, &dest).context(super::ModChanged(message.clone()))?;
            return Err(error).context(super::ModChanged(message));
        }
    } else {
        renameat_with(CWD, root, CWD, &dest, RenameFlags::NOREPLACE)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shadow_saves_written_during_an_update_are_not_lost() -> Result<()> {
        for change in ["create", "modify", "replace", "remove"] {
            let tmp = tempfile::tempdir()?;
            let mods = tmp.path();
            let dest = mods.join("reloaded");
            let staging = tempfile::tempdir_in(mods)?;
            let staged = staging.path().join("new");
            let progress = dest.join("save/progress.bin");
            fs::create_dir_all(dest.join("save"))?;
            fs::create_dir(&staged)?;
            ModSourceRecord {
                folder: Some("reloaded".into()),
                url: "url".into(),
                validator: None,
            }
            .write(&dest)?;
            if change != "create" {
                fs::write(&progress, b"old")?;
            }
            let old = fs::File::open(&dest)?;
            let personal = carry_over(&dest, &staged, &BTreeSet::new())?;
            if change == "replace" || change == "remove" {
                fs::remove_file(&progress)?;
            }
            if change != "remove" {
                fs::write(&progress, b"new")?;
            }
            let result = publish(&staged, mods, "reloaded", Some((old, personal)), staging);
            if change == "remove" {
                assert!(!progress.exists(), "a deleted save came back");
            } else {
                assert_eq!(fs::read(&progress)?, b"new", "{change}");
            }
            if change == "modify" {
                result?;
            } else {
                let error = result.expect_err("the files changed");
                assert!(error.is::<super::super::ModChanged>());
                assert!(error.to_string().contains("Close the game"));
                assert!(staged.is_dir(), "keep both trees when a save changes");
                assert!(ModSourceRecord::read(&dest).is_some(), "{change}");
            }
        }
        Ok(())
    }

    #[test]
    fn shadow_saves_copied_without_hard_links_are_checked_byte_for_byte() -> Result<()> {
        let source = tempfile::tempdir()?;
        // A separate mount forces the same fallback as a portal without link support.
        let staging = tempfile::tempdir_in("/dev/shm")?;
        let save = source.path().join("progress");
        let copy = staging.path().join("progress");
        let mut data = vec![1; 32_769];
        fs::write(&save, &data)?;
        let files = carry_over(source.path(), staging.path(), &BTreeSet::new())?;
        assert_eq!(fs::read(&copy)?, data);
        verify_personal_files(source.path(), staging.path(), &files)?;
        data[32_768] = 2;
        fs::write(&save, &data)?;
        assert!(verify_personal_files(source.path(), staging.path(), &files).is_err());
        fs::write(&save, b"")?;
        assert!(verify_personal_files(source.path(), staging.path(), &files).is_err());
        // Replace the copied source with an identical save still open for writes.
        fs::copy(&copy, source.path().join("other"))?;
        fs::rename(source.path().join("other"), &save)?;
        assert!(verify_personal_files(source.path(), staging.path(), &files).is_err());
        Ok(())
    }

    #[test]
    fn shadow_open_save_still_reaches_the_game_after_the_previous_folder_is_removed() -> Result<()>
    {
        use std::io::Write;
        let mods = tempfile::tempdir()?;
        let dest = mods.path().join("reloaded");
        let staging = tempfile::tempdir_in(mods.path())?;
        let staged = staging.path().join("new");
        fs::create_dir_all(dest.join("save"))?;
        fs::create_dir(&staged)?;
        ModSourceRecord {
            folder: Some("reloaded".into()),
            url: "url".into(),
            validator: None,
        }
        .write(&dest)?;
        let progress = dest.join("save/progress.bin");
        let mut game = fs::File::create(&progress)?;
        game.write_all(b"saved")?;
        let old = fs::File::open(&dest)?;
        let personal = carry_over(&dest, &staged, &BTreeSet::new())?;
        publish(
            &staged,
            mods.path(),
            "reloaded",
            Some((old, personal)),
            staging,
        )?;
        assert!(!staged.exists());
        game.write_all(b" again")?;
        assert_eq!(fs::read(progress)?, b"saved again");
        Ok(())
    }

    #[test]
    fn shadow_an_identical_replacement_save_keeps_its_open_writer() -> Result<()> {
        use std::io::Write;
        let mods = tempfile::tempdir()?;
        let dest = mods.path().join("reloaded");
        let staging = tempfile::tempdir_in(mods.path())?;
        let staged = staging.path().join("new");
        fs::create_dir_all(dest.join("save"))?;
        fs::create_dir(&staged)?;
        ModSourceRecord {
            folder: Some("reloaded".into()),
            url: "url".into(),
            validator: None,
        }
        .write(&dest)?;
        let progress = dest.join("save/progress.bin");
        fs::write(&progress, b"old")?;
        let old = fs::File::open(&dest)?;
        let personal = carry_over(&dest, &staged, &BTreeSet::new())?;
        let new_save = mods.path().join("other");
        let mut game = fs::File::create(&new_save)?;
        game.write_all(b"old")?;
        fs::rename(new_save, &progress)?;
        let result = publish(
            &staged,
            mods.path(),
            "reloaded",
            Some((old, personal)),
            staging,
        );
        game.write_all(b" and new")?;
        assert_eq!(fs::read(progress)?, b"old and new");
        assert!(result.is_err());
        Ok(())
    }

    #[test]
    fn shadow_personal_files_cannot_overwrite_case_aliases_in_the_package() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dest = tmp.path().join("old");
        let staged = tmp.path().join("new");
        fs::create_dir(&dest)?;
        fs::create_dir(&staged)?;
        fs::write(dest.join("Local.txt"), "mine")?;
        fs::write(staged.join("local.txt"), "theirs")?;
        // Model the second lookup resolving to the same file on a case-folding drive.
        fs::hard_link(staged.join("local.txt"), staged.join("Local.txt"))?;
        let incoming = BTreeSet::from([PathBuf::from("local.txt")]);
        assert!(carry_over(&dest, &staged, &incoming).is_err());
        assert_eq!(fs::read(dest.join("Local.txt"))?, b"mine");
        assert_eq!(fs::read(staged.join("local.txt"))?, b"theirs");
        Ok(())
    }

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
        let changed = publish(
            &staged,
            mods,
            "reloaded",
            Some((old, Carried::new())),
            tempfile::tempdir_in(mods)?,
        )
        .expect_err("replaced");
        assert!(changed.to_string().contains("changed"));
        assert!(publish(&staged, mods, "reloaded", None, tempfile::tempdir_in(mods)?).is_err());
        fs::remove_dir(staged.clone())?;
        let missing = publish(
            &staged,
            mods,
            "reloaded",
            Some((fs::File::open(&dest)?, Carried::new())),
            tempfile::tempdir_in(mods)?,
        )
        .expect_err("staging missing");
        assert!(missing.to_string().contains("Could not replace"));
        assert_eq!(fs::read(dest.join("config.ini"))?, b"keep");
        Ok(())
    }
}
