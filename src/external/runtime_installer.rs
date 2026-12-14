use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use super::archive;
use super::download;
use super::proton;
use crate::steam::game::GameKind;
use crate::steam::shadow;
use crate::trf;

/// .NET Desktop Runtime majors installed into the prefix. SA Mod Manager
/// 1.3.7 targets .NET 8 (it will not roll forward to 10) and needs it to
/// start, while its update check shows a warning on every start until .NET
/// 10 is installed, which its next release will need anyway.
const DOTNET_DESKTOP_MAJORS: [u32; 2] = [8, 10];

/// Microsoft's zip packages for one .NET major, in install order: the base
/// runtime brings the host and Microsoft.NETCore.App, and the Windows Desktop
/// package adds WPF and Windows Forms on top of it. Each entry is the name
/// used by the download override and the package's file name.
const DOTNET_PACKAGES: [(&str, &str); 2] = [
    ("RUNTIME", "dotnet-runtime"),
    ("DESKTOP", "windowsdesktop-runtime"),
];

/// Required startup files in the x64 runtime and Windows Desktop packages.
/// Empty or partial framework directories do not constitute an installation.
const FRAMEWORKS: [(&str, &[&str]); 3] = [
    ("host/fxr", &["hostfxr.dll"]),
    (
        "shared/Microsoft.NETCore.App",
        &[
            "Microsoft.NETCore.App.deps.json",
            "Microsoft.NETCore.App.runtimeconfig.json",
            "hostpolicy.dll",
            "coreclr.dll",
            "System.Private.CoreLib.dll",
        ],
    ),
    (
        "shared/Microsoft.WindowsDesktop.App",
        &[
            "Microsoft.WindowsDesktop.App.deps.json",
            "Microsoft.WindowsDesktop.App.runtimeconfig.json",
            "PresentationCore.dll",
            "PresentationFramework.dll",
            "System.Windows.Forms.dll",
        ],
    ),
];

#[derive(serde::Deserialize)]
struct Dependencies {
    #[serde(rename = "runtimeTarget")]
    target: RuntimeTarget,
    targets: BTreeMap<String, BTreeMap<String, RuntimePackage>>,
}

#[derive(serde::Deserialize)]
struct RuntimeTarget {
    name: String,
}

#[derive(serde::Deserialize)]
struct RuntimePackage {
    runtime: BTreeMap<String, serde::de::IgnoredAny>,
    native: BTreeMap<String, serde::de::IgnoredAny>,
}

fn usable_file(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|meta| meta.is_file() && meta.len() != 0)
}

// The .NET host accepts UTF-8 preambles and both kinds of JSON comments.
// Ignore them for validation only. Do not rewrite the user's original text.
fn runtime_json<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Option<T> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    if let Ok(document) = serde_json::from_slice(bytes) {
        return Some(document);
    }

    let mut json = Vec::new();
    let mut input = bytes.iter().copied().peekable();
    let mut quoted = false;
    while let Some(byte) = input.next() {
        match byte {
            b'"' => {
                quoted = !quoted;
                json.push(byte);
            }
            b'\\' => {
                json.push(byte);
                json.push(input.next()?);
            }
            b'/' if !quoted => {
                match input.next()? {
                    b'/' => {
                        let _ = input.find(|ch| matches!(ch, b'\r' | b'\n'));
                    }
                    b'*' => loop {
                        if input.next()? == b'*' && input.next_if_eq(&b'/').is_some() {
                            break;
                        }
                    },
                    _ => return None,
                }
                json.push(b' ');
            }
            _ => json.push(byte),
        }
    }
    serde_json::from_slice(&json).ok()
}

// Both Microsoft packages list their runtime and native binaries in the
// active target. Resource translations use separate, optional subfolders.
fn dependencies_ready(path: &Path, bytes: &[u8], required: &[&str]) -> bool {
    let Some(deps) = runtime_json::<Dependencies>(bytes) else {
        return false;
    };
    let Some(packages) = deps.targets.get(&deps.target.name) else {
        return false;
    };
    let names: std::collections::BTreeSet<_> = packages
        .values()
        .flat_map(|pkg| pkg.runtime.keys().chain(pkg.native.keys()))
        .map(String::as_str)
        .collect();
    required
        .iter()
        .filter(|file| file.ends_with(".dll"))
        .all(|file| names.contains(*file))
        && names.iter().all(|name| {
            Path::new(name).file_name() == Some(std::ffi::OsStr::new(name))
                && usable_file(&path.join(name))
        })
}

fn document_ready(root: &Path, name: &str, bytes: &[u8], files: &[&str]) -> bool {
    if name.ends_with(".deps.json") {
        return dependencies_ready(root, bytes, files);
    }
    runtime_json::<serde_json::Value>(bytes).is_some_and(|doc| {
        let options = &doc["runtimeOptions"];
        options.is_object() && options.get("tfm").is_none_or(serde_json::Value::is_string)
    })
}

fn framework_ready(path: &Path, files: &[&str]) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_dir())
        && files.iter().all(|name| {
            let file = path.join(name);
            usable_file(&file)
                && (!name.ends_with(".json")
                    || std::fs::read(&file)
                        .is_ok_and(|bytes| document_ready(path, name, &bytes, files)))
        })
}

/// x64 zip of the .NET package `file_name` for `major`.
///
/// Use the stable aka.ms redirect so Microsoft can rotate the underlying build
/// without breaking downloads when old patch-specific URLs expire.
fn dotnet_zip_url(package: &str, file_name: &str, major: u32) -> String {
    std::env::var(format!("ADVENTURE_MODS_URL_DOTNET_{package}_{major}"))
        .unwrap_or_else(|_| format!("https://aka.ms/dotnet/{major}.0/{file_name}-win-x64.zip"))
}

fn installer_staging_dir(compat_data: &Path) -> Result<PathBuf> {
    let dir = compat_data.join("adventure-mods-installers");
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("Failed to create installer staging dir {}", dir.display()))?;
    Ok(dir)
}

/// Where .NET lives in a Proton/Wine prefix. .NET apps look here when no
/// other install is registered, so no installer or registry entry is needed.
fn dotnet_dir(prefix: &Path) -> PathBuf {
    prefix.join("drive_c/Program Files/dotnet")
}

/// Path to the Windows Desktop shared framework inside a Proton/Wine prefix.
pub fn windows_desktop_app_dir(prefix: &Path) -> PathBuf {
    dotnet_dir(prefix).join("shared/Microsoft.WindowsDesktop.App")
}

/// A .NET release version, such as 10.0.12. Preview suffixes are ignored.
type DotnetVersion = (u32, u32, u32);

fn parse_dotnet_version(text: &str) -> Option<DotnetVersion> {
    let release = text.split('-').next()?;
    let mut parts = release.split('.').map(|part| part.parse::<u32>().ok());
    Some((parts.next()??, parts.next()??, parts.next()??))
}

/// The native host chooses the newest fxr across all majors, including
/// previews. Framework resolution separately prefers release patches.
fn broken_host(dotnet: &Path) -> Option<semver::Version> {
    let (dir, files) = FRAMEWORKS[0];
    let (version, path) = std::fs::read_dir(dotnet.join(dir))
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let version = semver::Version::parse(entry.file_name().to_str()?).ok()?;
            let path = entry.path();
            path.is_dir().then_some((version, path))
        })
        .max()?;
    (!framework_ready(&path, files)).then_some(version)
}

fn host_error(dotnet: &Path, version: &semver::Version) -> anyhow::Error {
    let message = trf!(
        "Repair the incomplete .NET host in {path} and try again.",
        path =
            crate::path_display::display_path(&dotnet.join("host/fxr").join(version.to_string()))
    );
    anyhow::anyhow!(message)
}

/// Only a complete newest release patch counts. A more recent host in an
/// unrelated major cannot be repaired by installing the supported packages.
fn installed_dotnet_versions(prefix: &Path) -> Result<Vec<DotnetVersion>> {
    let dotnet = dotnet_dir(prefix);
    let broken = broken_host(&dotnet);
    if let Some(version) = &broken
        && DOTNET_DESKTOP_MAJORS
            .iter()
            .all(|&major| version.major > u64::from(major))
    {
        return Err(host_error(&dotnet, version));
    }
    let mut newest = std::collections::BTreeMap::new();
    for (dir, _) in FRAMEWORKS {
        let Ok(entries) = std::fs::read_dir(dotnet.join(dir)) else {
            return Ok(Vec::new());
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(version) = name
                .to_str()
                .filter(|name| !name.contains('-'))
                .and_then(parse_dotnet_version)
            else {
                continue;
            };
            let current = newest.entry(version.0).or_insert(version);
            *current = (*current).max(version);
        }
    }
    Ok(newest
        .into_values()
        .filter(|&(major, minor, patch)| {
            let name = format!("{major}.{minor}.{patch}");
            broken.as_ref().is_none_or(|v| v.major != u64::from(major))
                && FRAMEWORKS
                    .iter()
                    .all(|(dir, files)| framework_ready(&dotnet.join(dir).join(&name), files))
        })
        .collect())
}

/// .NET Desktop Runtime majors SA Mod Manager needs that the prefix lacks.
fn missing_dotnet_majors(prefix: &Path) -> Vec<u32> {
    let installed = installed_dotnet_versions(prefix).unwrap_or_default();
    DOTNET_DESKTOP_MAJORS
        .into_iter()
        .filter(|major| !installed.iter().any(|version| version.0 == *major))
        .collect()
}

/// Majors to install: those missing, plus those whose newest installed patch
/// is older than `latest` reports. When the latest version is unknown (for
/// example offline), an installed runtime is kept.
fn dotnet_majors_to_install(
    prefix: &Path,
    latest: impl Fn(u32) -> Option<DotnetVersion>,
) -> Result<Vec<u32>> {
    let installed = installed_dotnet_versions(prefix)?;
    Ok(DOTNET_DESKTOP_MAJORS
        .into_iter()
        .filter(|major| {
            let newest = installed
                .iter()
                .filter(|version| version.0 == *major)
                .max()
                .copied();
            match newest {
                None => true,
                Some(newest) => latest(*major).is_some_and(|latest| latest > newest),
            }
        })
        .collect())
}

/// Microsoft's release metadata for a .NET major, listing its latest patch.
fn dotnet_release_metadata_url(major: u32) -> String {
    std::env::var(format!("ADVENTURE_MODS_URL_DOTNET_RELEASES_{major}")).unwrap_or_else(|_| {
        format!(
            "https://builds.dotnet.microsoft.com/dotnet/release-metadata/{major}.0/releases.json"
        )
    })
}

/// The latest .NET Desktop Runtime version for `major`, from Microsoft.
fn latest_dotnet_version(major: u32) -> Result<DotnetVersion> {
    let url = dotnet_release_metadata_url(major);
    let body = download::block_on(async {
        download::client()
            .get(&url)
            .send()
            .await
            .with_context(|| format!("Failed to fetch {url}"))?
            .error_for_status()
            .with_context(|| format!("Failed to fetch {url}"))?
            .text()
            .await
            .with_context(|| format!("Failed to read {url}"))
    })??;
    let metadata: serde_json::Value =
        serde_json::from_str(&body).with_context(|| format!("Failed to parse {url}"))?;
    metadata["releases"][0]["windowsdesktop"]["version"]
        .as_str()
        .and_then(parse_dotnet_version)
        .with_context(|| format!("No Windows Desktop version in {url}"))
}

/// Check whether every .NET Desktop Runtime SA Mod Manager needs is installed.
pub fn is_dotnet_installed(prefix: &Path) -> bool {
    missing_dotnet_majors(prefix).is_empty()
}

/// Download the .NET Desktop Runtimes and unpack them into the game's
/// Proton prefix. Nothing runs inside the prefix, so this needs no Wine.
///
/// Must be called from a blocking thread (e.g. `gio::spawn_blocking`).
pub fn install_for_game(game_path: &Path, kind: GameKind) -> Result<()> {
    install_for_game_in(game_path, kind, None)
}

pub(crate) fn install_for_game_in(
    game_path: &Path,
    kind: GameKind,
    selected: Option<&shadow::Client>,
) -> Result<()> {
    match kind.app_id() {
        Some(id) => install_runtimes(game_path, id),
        None => {
            let client = shadow::recheck(game_path, selected)?;
            // Keep all intermediate files private to this run. An interrupted
            // download or an existing folder must never be recursively deleted.
            std::fs::create_dir_all(&client.prefix)?;
            let staging = tempfile::tempdir_in(&client.prefix)?;
            install_from_staging(&client.prefix.join("pfx"), staging.path())
        }
    }
}

pub fn install_runtimes(game_path: &Path, app_id: u32) -> Result<()> {
    proton::ensure_prefix_ready(game_path, app_id)?;
    install_in_compat_data(&proton::compat_data_dir(game_path, app_id)?)
}

/// Check every directory we write below Steam. Wine's normal links (for
/// example dosdevices/z:) are outside these paths and remain untouched.
pub(crate) fn validate_prefix(root: &Path, prefix: &Path) -> Result<()> {
    let dotnet = dotnet_dir(&prefix.join("pfx"));
    let staging = prefix.join("adventure-mods-installers");
    for target in FRAMEWORKS
        .map(|(part, _)| dotnet.join(part))
        .into_iter()
        .chain([staging])
    {
        for path in target.ancestors().take_while(|&path| path != root) {
            match path.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                result => anyhow::ensure!(
                    result?.is_dir(),
                    "Expected a directory at {}",
                    path.display()
                ),
            }
        }
    }
    Ok(())
}

/// Proton merges the default prefix on first launch, keeping preinstalled .NET files.
fn install_in_compat_data(compat_data: &Path) -> Result<()> {
    let installer_dir = installer_staging_dir(compat_data)?;
    install_from_staging(&compat_data.join("pfx"), &installer_dir)?;
    let _ = std::fs::remove_dir(&installer_dir);
    Ok(())
}

fn install_from_staging(prefix: &Path, installer_dir: &Path) -> Result<()> {
    let latest = |major| {
        latest_dotnet_version(major)
            .inspect_err(|err| {
                tracing::warn!("Could not check .NET {major} for updates: {err:#}");
            })
            .ok()
    };
    for major in dotnet_majors_to_install(prefix, latest)? {
        tracing::info!("Installing the latest .NET Desktop Runtime {major}...");
        install_dotnet_major(major, installer_dir, &dotnet_dir(prefix))?;
    }
    // The newer host installed by the second package can supersede an
    // incomplete preview. Judge the active host only after both installs.
    let dotnet = dotnet_dir(prefix);
    if let Some(version) = broken_host(&dotnet) {
        return Err(host_error(&dotnet, &version));
    }
    let missing = missing_dotnet_majors(prefix);
    anyhow::ensure!(
        missing.is_empty(),
        "The .NET Desktop Runtime installation is incomplete for {missing:?}"
    );
    Ok(())
}

/// Download and unpack every package of one .NET major into `dotnet`.
///
/// The packages are unpacked into a staging folder first and then moved into
/// place, so a failed download or extraction never leaves a half-unpacked
/// runtime that looks installed.
fn install_dotnet_major(major: u32, installer_dir: &Path, dotnet: &Path) -> Result<()> {
    let staging = installer_dir.join(format!("dotnet-{major}"));
    let _ = std::fs::remove_dir_all(&staging);
    for (package, file_name) in DOTNET_PACKAGES {
        let zip = installer_dir.join(format!("{file_name}-{major}-win-x64.zip"));
        download::download_file(&dotnet_zip_url(package, file_name, major), &zip, None)?;
        archive::extract(&zip, &staging)?;
        let _ = std::fs::remove_file(&zip);
    }
    move_dotnet_into_place(&staging, dotnet)
        .with_context(|| format!("Could not install .NET Desktop Runtime {major}"))?;
    let _ = std::fs::remove_dir_all(&staging);
    Ok(())
}

/// Move unpacked .NET folders from `staging` into `dotnet`.
///
/// Check both downloads before publishing a version. A complete install
/// may have extra files from Microsoft's installer. Never replace them.
fn move_dotnet_into_place(staging: &Path, dotnet: &Path) -> Result<()> {
    let mut versions = std::collections::BTreeSet::new();
    for (dir, _) in FRAMEWORKS {
        let mut found = false;
        for entry in std::fs::read_dir(staging.join(dir))
            .with_context(|| format!("The .NET download has no {dir} folder"))?
        {
            versions.insert(entry?.file_name());
            found = true;
        }
        anyhow::ensure!(found, "The .NET download has an empty {dir} folder");
    }
    for version in versions {
        for (dir, files) in FRAMEWORKS {
            let source = staging.join(dir).join(&version);
            anyhow::ensure!(
                framework_ready(&source, files),
                "Incomplete .NET package at {}",
                source.display()
            );
        }
        for (dir, files) in FRAMEWORKS {
            let source = staging.join(dir).join(&version);
            let target = dotnet.join(dir).join(&version);
            if framework_ready(&target, files) {
                continue;
            }
            std::fs::create_dir_all(dotnet.join(dir))?;
            install_missing(&source, &target)?;
            repair_documents(&source, &target, files)?;
            anyhow::ensure!(
                framework_ready(&target, files),
                "Incomplete .NET framework at {}",
                target.display()
            );
        }
    }
    for entry in std::fs::read_dir(staging)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            move_if_new(&entry.path(), &dotnet.join(entry.file_name()))?;
        }
    }
    Ok(())
}

/// Import missing files in an interrupted installation without following
/// links or destroying a possibly unrelated existing file.
fn install_missing(from: &Path, to: &Path) -> Result<()> {
    if !to.try_exists()? || !from.is_dir() {
        return move_if_new(from, to);
    }
    anyhow::ensure!(
        to.symlink_metadata()?.is_dir(),
        "Expected a .NET framework folder at {}",
        to.display()
    );
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        anyhow::ensure!(
            !entry.file_type()?.is_symlink(),
            "Unexpected link in .NET package"
        );
        install_missing(&entry.path(), &to.join(entry.file_name()))?;
    }
    Ok(())
}

// Check the installed manifests after the binaries have been restored.
// Replace a damaged document only when the official replacement validates
// against this exact directory. Leave valid configuration changes in place.
fn repair_documents(source: &Path, target: &Path, files: &[&str]) -> Result<()> {
    for name in files.iter().filter(|name| name.ends_with(".json")) {
        let staged = source.join(name);
        if !staged.try_exists()? {
            // install_missing already moved this file into place.
            continue;
        }
        let installed = target.join(name);
        let meta = installed.symlink_metadata()?;
        anyhow::ensure!(
            meta.is_file(),
            "Expected a regular file at {}",
            installed.display()
        );
        if document_ready(target, name, &std::fs::read(&installed)?, files) {
            continue;
        }
        anyhow::ensure!(
            !meta.permissions().readonly(),
            "File is read-only: {}",
            installed.display()
        );
        anyhow::ensure!(
            document_ready(target, name, &std::fs::read(&staged)?, files),
            "Incomplete .NET framework at {}",
            target.display()
        );
        std::fs::rename(staged, installed)?;
    }
    Ok(())
}

fn move_if_new(from: &Path, to: &Path) -> Result<()> {
    // An interrupted write can leave an empty DLL or dependency manifest.
    // Replace the directory entry, never truncate a linked file in place.
    let replace = match to.symlink_metadata() {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
        existing => {
            let meta = existing?;
            meta.is_file()
                && meta.len() == 0
                && (to.extension().is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("dll") || ext.eq_ignore_ascii_case("exe")
                }) || FRAMEWORKS
                    .iter()
                    .any(|(_, files)| files.iter().any(|file| to.ends_with(file))))
                && !meta.permissions().readonly()
        }
    };
    if replace {
        std::fs::rename(from, to)
            .with_context(|| format!("Failed to move .NET into {}", to.display()))?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) use tests::write_test_frameworks;

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn write_test_frameworks(dotnet: &Path, version: &str) -> std::io::Result<()> {
        for (dir, files) in FRAMEWORKS {
            let path = dotnet.join(dir).join(version);
            std::fs::create_dir_all(&path)?;
            for file in files {
                if file.ends_with(".deps.json") {
                    let runtime = files
                        .iter()
                        .filter(|name| name.ends_with(".dll"))
                        .map(|&name| (name, serde_json::json!({})))
                        .collect::<BTreeMap<_, _>>();
                    let deps = serde_json::json!({
                        "runtimeTarget":{"name":"win-x64"},
                        "targets":{"win-x64":{"Framework":{"runtime":runtime, "native":{"Other.dll":{}}}}}
                    });
                    std::fs::write(path.join(file), deps.to_string())?;
                    std::fs::write(path.join("Other.dll"), b"test DLL")?;
                } else if file.ends_with(".runtimeconfig.json") {
                    std::fs::write(path.join(file), br#"{"runtimeOptions":{"tfm":"net8.0"}}"#)?;
                } else {
                    std::fs::write(path.join(file), b"test DLL")?;
                }
            }
        }
        Ok(())
    }

    #[test]
    fn shadow_newer_partial_packages_and_empty_dlls_are_not_usable() -> Result<()> {
        use std::fs;
        let dir = tempfile::tempdir()?;
        let prefix = dir.path();
        let dotnet = dotnet_dir(prefix);
        add_runtime(prefix, "8.0.19");
        add_runtime(prefix, "10.0.3");
        fs::create_dir_all(dotnet.join("host/fxr/invalid"))?;
        assert!(is_dotnet_installed(prefix));
        fs::create_dir_all(windows_desktop_app_dir(prefix).join("10.0.4"))?;
        assert_eq!(missing_dotnet_majors(prefix), [10]);
        add_runtime(prefix, "10.0.4");
        assert!(is_dotnet_installed(prefix));
        for (folder, files) in FRAMEWORKS {
            for name in files {
                let path = dotnet.join(folder).join("10.0.4").join(name);
                let original = fs::read(&path)?;
                fs::write(&path, [])?;
                assert!(!is_dotnet_installed(prefix), "empty {name}");
                fs::remove_file(&path)?;
                std::os::unix::fs::symlink(dir.path(), &path)?;
                assert!(!is_dotnet_installed(prefix), "symlinked {name}");
                fs::remove_file(&path)?;
                fs::write(&path, original)?;
                assert!(is_dotnet_installed(prefix));
            }
        }
        fs::create_dir_all(dotnet.join("host/fxr/10.0.5"))?;
        assert!(!is_dotnet_installed(prefix));
        Ok(())
    }

    #[test]
    fn shadow_runtime_repairs_only_missing_files_and_rejects_links() -> Result<()> {
        use std::fs;
        let dir = tempfile::tempdir()?;
        let dotnet = dir.path().join("dotnet");
        let source = dir.path().join("source");
        let part = "shared/Microsoft.NETCore.App/8.0.5";
        let target = dotnet.join(part);
        fs::create_dir_all(target.join("nested"))?;
        fs::write(target.join("hostpolicy.dll"), "existing DLL")?;
        write_test_frameworks(&source, "8.0.5")?;
        fs::create_dir_all(source.join(part).join("nested"))?;
        fs::write(source.join(part).join("nested/missing"), "restored")?;
        let invalid = dir.path().join("invalid");
        fs::create_dir(&invalid)?;
        std::os::unix::fs::symlink(&target, invalid.join("linked"))?;
        let result = install_missing(&invalid, &target);
        assert!(
            result
                .expect_err("package link")
                .to_string()
                .contains("link")
        );
        assert!(!target.join("linked").exists());
        move_dotnet_into_place(&source, &dotnet)?;
        assert_eq!(fs::read(target.join("hostpolicy.dll"))?, b"existing DLL");
        assert_eq!(fs::read(target.join("nested/missing"))?, b"restored");
        assert!(target.join("coreclr.dll").is_file());
        Ok(())
    }

    fn add_runtime(prefix: &Path, version: &str) {
        write_test_frameworks(&dotnet_dir(prefix), version).expect("create test framework");
    }

    #[test]
    fn preview_frameworks_cannot_stand_in_for_the_release_or_mask_its_missing_files() -> Result<()>
    {
        let tmp = tempfile::tempdir()?;
        let prefix = tmp.path();
        add_runtime(prefix, "8.0.5");
        add_runtime(prefix, "10.0.0-preview.7");
        assert_eq!(missing_dotnet_majors(prefix), [10]);
        add_runtime(prefix, "10.0.0");
        assert!(is_dotnet_installed(prefix));
        std::fs::remove_file(dotnet_dir(prefix).join("host/fxr/10.0.0/hostfxr.dll"))?;
        assert_eq!(missing_dotnet_majors(prefix), [10]);
        Ok(())
    }

    #[test]
    fn shadow_runtime_requires_the_framework_dependency_manifests() -> Result<()> {
        use std::fs;
        let tmp = tempfile::tempdir()?;
        let prefix = tmp.path();
        add_runtime(prefix, "8.0.5");
        add_runtime(prefix, "10.0.3");
        let shared = dotnet_dir(prefix).join("shared");
        for framework in ["Microsoft.NETCore.App", "Microsoft.WindowsDesktop.App"] {
            let manifest = shared
                .join(framework)
                .join("8.0.5")
                .join(format!("{framework}.deps.json"));
            assert!(is_dotnet_installed(prefix));
            fs::remove_file(&manifest)?;
            assert_eq!(missing_dotnet_majors(prefix), [8]);
            let staged = tmp.path().join("staged");
            write_test_frameworks(&staged, "8.0.5")?;
            move_dotnet_into_place(&staged, &dotnet_dir(prefix))?;
            assert!(!fs::read(&manifest)?.is_empty());
            fs::write(&manifest, [])?;
            assert_eq!(missing_dotnet_majors(prefix), [8]);
            write_test_frameworks(&staged, "8.0.5")?;
            move_dotnet_into_place(&staged, &dotnet_dir(prefix))?;
            assert!(is_dotnet_installed(prefix));
        }
        Ok(())
    }

    #[test]
    fn shadow_runtime_checks_the_newest_host_across_major_versions() -> Result<()> {
        use std::fs;
        let tmp = tempfile::tempdir()?;
        let prefix = tmp.path();
        add_runtime(prefix, "8.0.5");
        add_runtime(prefix, "10.0.3");
        let hosts = dotnet_dir(prefix).join("host/fxr");
        fs::create_dir_all(hosts.join("11.0.0-preview.1"))?;
        assert!(!is_dotnet_installed(prefix));
        let error =
            install_from_staging(prefix, &tmp.path().join("staging")).expect_err("newer host");
        assert!(error.to_string().contains("11.0.0-preview.1"));
        fs::create_dir_all(hosts.join("11.0.0-preview.10"))?;
        fs::write(hosts.join("11.0.0-preview.10/hostfxr.dll"), "newest")?;
        fs::create_dir_all(hosts.join("11.0.0-preview.2"))?;
        fs::create_dir_all(hosts.join("8.0.6-preview.1"))?;
        fs::write(hosts.join("12.0.0-preview.1"), "not a directory")?;
        assert!(is_dotnet_installed(prefix));
        fs::create_dir_all(hosts.join("11.0.0"))?;
        assert!(!is_dotnet_installed(prefix));
        fs::write(hosts.join("11.0.0/hostfxr.dll"), "release")?;
        assert!(is_dotnet_installed(prefix));
        Ok(())
    }

    #[test]
    fn shadow_newer_previews_do_not_hide_complete_releases() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let prefix = tmp.path();
        add_runtime(prefix, "8.0.5");
        add_runtime(prefix, "10.0.3");
        add_runtime(prefix, "10.0.4-preview.1");
        assert!(is_dotnet_installed(prefix));
        assert!(dotnet_majors_to_install(prefix, |_| None)?.is_empty());
        let fxr = dotnet_dir(prefix).join("host/fxr/10.0.4-preview.1/hostfxr.dll");
        std::fs::remove_file(fxr)?;
        assert_eq!(missing_dotnet_majors(prefix), [10]);
        add_runtime(prefix, "10.0.4");
        assert!(is_dotnet_installed(prefix));
        Ok(())
    }

    #[test]
    fn shadow_runtime_checks_only_safe_files_of_the_active_target() -> Result<()> {
        use std::fs;
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("runtime");
        fs::create_dir(&dir)?;
        let required = &["core.dll", "core.deps.json"];
        let check = |doc: &serde_json::Value| {
            dependencies_ready(&dir, doc.to_string().as_bytes(), required)
        };
        let mut manifest = serde_json::json!({
            "runtimeTarget":{"name":"active"},
            "targets":{
                "other":{"Package":{"runtime":{"missing.dll":{}},"native":{}}},
                "active":{"Package":{"runtime":{"core.dll":{}},"native":{"other.dll":{}}}}
            }
        });
        assert!(!dependencies_ready(&dir, b"truncated", required));
        assert!(!check(&manifest));
        fs::write(dir.join("core.dll"), b"core")?;
        assert!(!check(&manifest));
        fs::write(dir.join("other.dll"), b"native")?;
        assert!(check(&manifest));
        manifest["runtimeTarget"]["name"] = serde_json::json!("absent");
        assert!(!check(&manifest));
        manifest["runtimeTarget"]["name"] = serde_json::json!("active");
        manifest["targets"]["active"]["Package"]["runtime"] = serde_json::json!({});
        assert!(!check(&manifest));
        fs::write(tmp.path().join("elsewhere.dll"), b"not part of the package")?;
        manifest["targets"]["active"]["Package"]["runtime"] =
            serde_json::json!({"core.dll":{},"../elsewhere.dll":{}});
        assert!(!check(&manifest));
        Ok(())
    }

    proptest::proptest! {
        #[test]
        fn shadow_runtime_comments_preserve_quoted_text(
            user in proptest::collection::vec(
                proptest::sample::select(vec!['"', '/', '\\', '*', ' ', '\n', '\r', 'あ', 'ñ']), 0..48
            )
        ) {
            let text = user.into_iter().collect::<String>();
            let encoded = serde_json::to_string(&text).expect("encode JSON string");
            let raw = format!("\u{feff}// heading\r/* ** / * text */{encoded}// end");
            proptest::prop_assert_eq!(runtime_json::<String>(raw.as_bytes()), Some(text));
        }

        #[test]
        fn shadow_runtime_does_not_resolve_nested_or_absolute_dependencies(
            segments in proptest::collection::vec(
                proptest::sample::select(vec!["", ".", "..", "nested"]), 1..9
            )
        ) {
            let tmp = tempfile::tempdir().expect("temporary .NET folder");
            let path = tmp.path().join("host");
            std::fs::create_dir_all(path.join("nested")).expect("test folder");
            for dir in [path.as_path(), &path.join("nested"), tmp.path()] {
                std::fs::write(dir.join("library.dll"), "present").expect("test DLL");
            }
            let entry=format!("{}/library.dll",segments.join("/"));
            let data=serde_json::json!({
                "runtimeTarget":{"name":"active"},
                "targets":{"active":{"Package":{"runtime":{"library.dll":{}},"native":{(entry):{}}}}}
            });
            proptest::prop_assert!(!dependencies_ready(&path, data.to_string().as_bytes(), &["library.dll"]));
        }
    }

    #[test]
    fn shadow_runtime_repairs_each_binary_named_in_the_package() -> Result<()> {
        use std::fs;
        let tmp = tempfile::tempdir()?;
        let prefix = tmp.path();
        let dotnet = dotnet_dir(prefix);
        let staged = prefix.join("staging");
        add_runtime(prefix, "10.0.5");
        for root in [&dotnet, &staged] {
            write_test_frameworks(root, "8.0.5")?;
            let path = root.join("shared/Microsoft.NETCore.App/8.0.5");
            let file = path.join("Microsoft.NETCore.App.deps.json");
            let mut data: serde_json::Value = serde_json::from_slice(&fs::read(&file)?)?;
            data["targets"]["win-x64"]["Framework"]["native"]["createdump.exe"] =
                serde_json::json!({});
            fs::write(file, data.to_string())?;
            fs::write(path.join("createdump.exe"), b"tool")?;
        }
        let base = dotnet.join("shared/Microsoft.NETCore.App/8.0.5");
        assert!(is_dotnet_installed(prefix));
        fs::write(base.join("Other.dll"), [])?;
        assert!(!is_dotnet_installed(prefix));
        fs::write(base.join("createdump.exe"), [])?;
        move_dotnet_into_place(&staged, &dotnet)?;
        assert!(is_dotnet_installed(prefix));
        assert_eq!(fs::read(base.join("createdump.exe"))?, b"tool");
        assert_eq!(fs::read(base.join("Other.dll"))?, b"test DLL");
        Ok(())
    }

    #[test]
    fn shadow_runtime_replaces_truncated_framework_documents() -> Result<()> {
        use std::fs;
        let tmp = tempfile::tempdir()?;
        let prefix = tmp.path();
        let dotnet = dotnet_dir(prefix);
        let staged = prefix.join("staged");
        add_runtime(prefix, "8.0.5");
        add_runtime(prefix, "10.0.5");
        for name in ["Microsoft.NETCore.App", "Microsoft.WindowsDesktop.App"] {
            for suffix in ["deps.json", "runtimeconfig.json"] {
                let manifest = dotnet
                    .join("shared")
                    .join(name)
                    .join("10.0.5")
                    .join(format!("{name}.{suffix}"));
                let original = fs::read(&manifest)?;
                fs::write(&manifest, b"{\"runtime")?;
                assert!(!is_dotnet_installed(prefix));
                write_test_frameworks(&staged, "10.0.5")?;
                move_dotnet_into_place(&staged, &dotnet)?;
                assert!(is_dotnet_installed(prefix));
                assert_eq!(fs::read(manifest)?, original);
            }
        }
        Ok(())
    }

    #[test]
    fn shadow_runtime_keeps_custom_documents_with_a_utf8_preamble() -> Result<()> {
        use std::fs;
        let tmp = tempfile::tempdir()?;
        let dotnet = dotnet_dir(tmp.path());
        let staged = tmp.path().join("staged");
        write_test_frameworks(&dotnet, "8.0.5")?;
        write_test_frameworks(&dotnet, "10.0.5")?;
        write_test_frameworks(&staged, "10.0.5")?;
        let target = windows_desktop_app_dir(tmp.path()).join("10.0.5");
        let cfg = target.join("Microsoft.WindowsDesktop.App.runtimeconfig.json");
        let deps = target.join("Microsoft.WindowsDesktop.App.deps.json");
        let settings = [
            b"\xef\xbb\xbf".as_slice(),
            br#"{"runtimeOptions":{"tfm":"net10.0","custom":true}}"#,
        ]
        .concat();
        let manifest = [b"\xef\xbb\xbf".as_slice(), &fs::read(&deps)?].concat();
        fs::write(&cfg, &settings)?;
        fs::write(&deps, &manifest)?;
        fs::remove_file(target.join("Other.dll"))?;
        move_dotnet_into_place(&staged, &dotnet)?;
        assert_eq!(fs::read(cfg)?, settings);
        assert_eq!(fs::read(deps)?, manifest);
        assert!(is_dotnet_installed(tmp.path()));
        Ok(())
    }

    #[test]
    fn shadow_runtime_keeps_custom_config_with_comments_and_no_tfm() -> Result<()> {
        use std::fs;
        let tmp = tempfile::tempdir()?;
        let dotnet = dotnet_dir(tmp.path());
        let staged = tmp.path().join("staged");
        for root in [&staged, &dotnet] {
            write_test_frameworks(root, "10.0.5")?;
        }
        let (dir, files) = FRAMEWORKS[2];
        let target = dotnet.join(dir).join("10.0.5");
        let cfg = target.join("Microsoft.WindowsDesktop.App.runtimeconfig.json");
        let custom = br#"{
          // local settings
          "runtimeOptions": { "configProperties": {
             "example": "https://game/\"/*custom*/\""
          } } /* kept by the host */
        }"#;
        fs::write(&cfg, custom)?;
        fs::remove_file(target.join("Other.dll"))?;
        move_dotnet_into_place(&staged, &dotnet)?;
        assert_eq!(fs::read(&cfg)?, custom);
        assert!(framework_ready(&target, files));
        for invalid in [
            r#"{"runtimeOptions":{} /*"#,
            r#"{"runtimeOptions":false}"#,
            r#"{"runtimeOptions":{"tfm":0}}"#,
            r#"{"runtimeOptions":{} /}"#,
            r#"{"runtimeOptions":{},"size":1/* gap */2}"#,
            r#"{"runtimeOptions":{"test":"\"#,
        ] {
            fs::write(&cfg, invalid)?;
            assert!(!framework_ready(&target, files), "{invalid}");
        }
        Ok(())
    }

    #[test]
    fn shadow_runtime_leaves_valid_and_protected_documents_alone() -> Result<()> {
        use std::fs;
        use std::os::unix::fs::{PermissionsExt, symlink};
        let tmp = tempfile::tempdir()?;
        let dotnet = dotnet_dir(tmp.path());
        let staged = tmp.path().join("staged");
        let (folder, files) = FRAMEWORKS[2];
        let path = Path::new(folder).join("10.0.5");
        let target = dotnet.join(&path);
        let source = staged.join(&path);
        write_test_frameworks(&staged, "10.0.5")?;
        write_test_frameworks(&dotnet, "10.0.5")?;
        let cfg = target.join("Microsoft.WindowsDesktop.App.runtimeconfig.json");
        let deps = target.join("Microsoft.WindowsDesktop.App.deps.json");
        let custom = br#"{"runtimeOptions":{"tfm":"net10.0","custom":true}}"#;
        fs::write(&cfg, custom)?;
        fs::write(&deps, b"truncated")?;
        fs::set_permissions(&deps, fs::Permissions::from_mode(0o444))?;
        let error = repair_documents(&source, &target, files).expect_err("read-only deps");
        assert!(error.to_string().contains("read-only"));
        assert_eq!(fs::read(&deps)?, b"truncated");
        fs::remove_file(&deps)?;
        symlink(&cfg, &deps)?;
        assert!(repair_documents(&source, &target, files).is_err());
        assert!(deps.is_symlink());
        fs::remove_file(&deps)?;
        fs::write(&deps, b"truncated")?;
        let binary = target.join("Other.dll");
        fs::remove_file(&binary)?;
        let error = repair_documents(&source, &target, files).expect_err("missing native DLL");
        assert!(error.to_string().contains("Incomplete"));
        assert_eq!(fs::read(&deps)?, b"truncated");
        fs::write(binary, b"restored")?;
        repair_documents(&source, &target, files)?;
        assert_eq!(fs::read(&cfg)?, custom);
        assert!(framework_ready(&target, files));
        Ok(())
    }

    #[test]
    fn shadow_runtime_reports_the_host_still_blocking_after_both_downloads() -> Result<()> {
        use std::fs;
        let tmp = tempfile::tempdir()?;
        let (game, compat) = fake_sa2_install(tmp.path());
        let prefix = compat.join("pfx");
        let broken = dotnet_dir(&prefix).join("host/fxr/10.0.17-preview.1");
        fs::create_dir_all(&broken)?;
        let _lock = crate::test_env::lock();
        serve_dotnet_zips(tmp.path(), |_, major| format!("{major}.0.16"));
        let result = install_runtimes(&game, 213610);
        clear_dotnet_overrides();
        let error = result.expect_err("incomplete preview").to_string();
        assert!(error.contains("host/fxr/10.0.17-preview.1"), "{error}");
        assert!(broken.is_dir());
        Ok(())
    }

    #[test]
    fn shadow_runtime_repairs_the_other_empty_desktop_dlls_in_a_damaged_patch() -> Result<()> {
        use std::fs;
        for also_missing in [true, false] {
            let tmp = tempfile::tempdir()?;
            let dotnet = dotnet_dir(tmp.path());
            let staged = tmp.path().join("staged");
            for root in [&dotnet, &staged] {
                write_test_frameworks(root, "8.0.5")?;
                fs::write(
                    root.join("shared/Microsoft.WindowsDesktop.App/8.0.5/PresentationCore.dll"),
                    b"valid",
                )?;
            }
            let desktop = dotnet.join("shared/Microsoft.WindowsDesktop.App/8.0.5");
            if also_missing {
                fs::remove_file(desktop.join("PresentationFramework.dll"))?;
            }
            fs::write(desktop.join("PresentationCore.dll"), [])?;
            move_dotnet_into_place(&staged, &dotnet)?;
            assert_eq!(fs::read(desktop.join("PresentationCore.dll"))?, b"valid");
            assert!(desktop.join("PresentationFramework.dll").is_file());
        }
        Ok(())
    }

    #[test]
    fn shadow_runtime_finishes_both_majors_before_judging_a_lower_preview() -> Result<()> {
        use std::fs;
        let tmp = tempfile::tempdir()?;
        let (game, compat) = fake_sa2_install(tmp.path());
        let prefix = compat.join("pfx");
        let host = dotnet_dir(&prefix).join("host/fxr");
        fs::create_dir_all(&host)?;
        assert_eq!(broken_host(&dotnet_dir(&prefix)), None);
        fs::create_dir_all(host.join("8.0.6-preview.1"))?;
        let _lock = crate::test_env::lock();
        serve_dotnet_zips(tmp.path(), |_, major| format!("{major}.0.5"));
        let result = install_runtimes(&game, 213610);
        clear_dotnet_overrides();
        result?;
        assert!(is_dotnet_installed(&prefix));
        assert!(host.join("10.0.5/hostfxr.dll").is_file());
        Ok(())
    }

    #[test]
    fn shadow_runtime_does_not_replace_a_file_after_a_metadata_error() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let from = tmp.path().join("download");
        std::fs::write(&from, "not a folder")?;
        let target = from.join("hostfxr.dll");
        let failure = target.symlink_metadata().expect_err("not a directory");
        let error = move_if_new(&from, &target).expect_err("non-directory");
        // A failed rename can return the same OS error. Report the original
        // metadata error instead of attempting to publish the download.
        assert_eq!(error.to_string(), failure.to_string());
        assert_eq!(
            error.downcast::<std::io::Error>()?.kind(),
            std::io::ErrorKind::NotADirectory
        );
        assert_eq!(std::fs::read(&from)?, b"not a folder");
        Ok(())
    }

    #[test]
    fn shadow_runtime_repairs_empty_dlls_without_replacing_user_files() -> Result<()> {
        use std::fs;
        let tmp = tempfile::tempdir()?;
        let staged = tmp.path().join("staging");
        let dotnet = tmp.path().join("dotnet");
        write_test_frameworks(&staged, "10.0.4")?;
        write_test_frameworks(&dotnet, "10.0.4")?;
        let fxr = "host/fxr/10.0.4/hostfxr.dll";
        let original = fs::read(staged.join(fxr))?;
        fs::write(dotnet.join(fxr), [])?;
        fs::hard_link(dotnet.join(fxr), tmp.path().join("unrelated"))?;
        fs::write(dotnet.join("host/fxr/10.0.4/empty"), [])?;
        fs::write(staged.join("host/fxr/10.0.4/empty"), "package data")?;
        move_dotnet_into_place(&staged, &dotnet)?;
        assert_eq!(fs::read(dotnet.join(fxr))?, original);
        assert!(fs::read(tmp.path().join("unrelated"))?.is_empty());
        assert!(fs::read(dotnet.join("host/fxr/10.0.4/empty"))?.is_empty());
        Ok(())
    }

    #[test]
    fn shadow_runtime_reports_an_unrepairable_read_only_host() -> Result<()> {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir()?;
        let installed = tmp.path().join("installed");
        let staged = tmp.path().join("staged");
        write_test_frameworks(&staged, "10.0.5")?;
        let host = installed.join("host/fxr/10.0.5");
        fs::create_dir_all(&host)?;
        let file = host.join("hostfxr.dll");
        fs::write(&file, [])?;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o444))?;
        let error = move_dotnet_into_place(&staged, &installed).expect_err("protected host");
        assert!(error.to_string().contains("host/fxr/10.0.5"));
        assert!(fs::read(file)?.is_empty());
        Ok(())
    }

    #[test]
    fn shadow_runtime_repair_leaves_read_only_files_and_links_untouched() -> Result<()> {
        use std::fs;
        use std::os::unix::fs::{PermissionsExt, symlink};
        let tmp = tempfile::tempdir()?;
        let source = tmp.path().join("official.dll");
        let dest = tmp.path().join("hostfxr.dll");
        fs::write(&source, b"official")?;
        fs::write(&dest, [])?;
        fs::set_permissions(&dest, fs::Permissions::from_mode(0o444))?;
        move_if_new(&source, &dest)?;
        assert!(fs::read(&dest)?.is_empty());
        fs::remove_file(&dest)?;
        symlink(tmp.path().join("missing"), &dest)?;
        move_if_new(&source, &dest)?;
        assert!(dest.is_symlink());
        assert_eq!(fs::read(&source)?, b"official");
        Ok(())
    }

    #[test]
    fn is_dotnet_installed_needs_both_8_and_10() {
        let tmp = tempfile::tempdir().unwrap();
        add_runtime(tmp.path(), "10.0.12");
        // Only 10 is what broke SA Mod Manager 1.3.7, which targets .NET 8.
        assert!(!is_dotnet_installed(tmp.path()));
        assert_eq!(missing_dotnet_majors(tmp.path()), vec![8]);

        add_runtime(tmp.path(), "8.0.20");
        assert!(is_dotnet_installed(tmp.path()));
        assert!(missing_dotnet_majors(tmp.path()).is_empty());
    }

    #[test]
    fn newer_majors_do_not_replace_8_or_10() {
        let tmp = tempfile::tempdir().unwrap();
        add_runtime(tmp.path(), "11.0.0");
        assert_eq!(missing_dotnet_majors(tmp.path()), vec![8, 10]);
    }

    #[test]
    fn is_dotnet_installed_false_when_missing() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(!is_dotnet_installed(tmp.path()));
    }

    #[test]
    fn is_dotnet_installed_false_for_only_8() {
        let tmp = tempfile::tempdir().unwrap();
        add_runtime(tmp.path(), "8.0.0");

        assert!(!is_dotnet_installed(tmp.path()));
    }

    #[test]
    fn is_dotnet_installed_ignores_files_and_invalid_version_names() {
        let tmp = tempfile::tempdir().unwrap();
        let desktop_app = windows_desktop_app_dir(tmp.path());
        std::fs::create_dir_all(&desktop_app).unwrap();
        std::fs::write(desktop_app.join("10.0.0-file"), b"not a directory").unwrap();
        std::fs::create_dir_all(desktop_app.join("runtime")).unwrap();

        assert!(!is_dotnet_installed(tmp.path()));
    }

    #[test]
    fn installer_staging_dir_uses_compatdata() {
        let tmp = tempfile::tempdir().unwrap();
        let compatdata = tmp.path().join("compatdata/213610");

        let dir = installer_staging_dir(&compatdata).unwrap();

        assert_eq!(dir, compatdata.join("adventure-mods-installers"));
        assert!(dir.is_dir());
    }

    #[test]
    fn installer_staging_dir_reports_blocked_compatdata() {
        let tmp = tempfile::tempdir().unwrap();
        let compatdata = tmp.path().join("compatdata");
        std::fs::write(&compatdata, b"not a directory").unwrap();

        let error = installer_staging_dir(&compatdata).unwrap_err();

        assert_eq!(
            error.to_string(),
            format!(
                "Failed to create installer staging dir {}",
                compatdata.join("adventure-mods-installers").display()
            )
        );
    }

    /// A Steam library holding SA2 with a ready Proton 10 prefix and an empty
    /// (not executable) Wine binary. Returns the game path and compatdata.
    fn fake_sa2_install(steam_root: &Path) -> (PathBuf, PathBuf) {
        let game_path = steam_root.join("steamapps/common/Sonic Adventure 2");
        let proton_dir = steam_root.join("steamapps/common/Proton 10.0");
        let compatdata = steam_root.join("steamapps/compatdata/213610");
        std::fs::create_dir_all(&game_path).unwrap();
        std::fs::create_dir_all(proton_dir.join("files/bin")).unwrap();
        std::fs::write(proton_dir.join("files/bin/wine64"), b"").unwrap();
        std::fs::create_dir_all(compatdata.join("pfx")).unwrap();
        std::fs::write(compatdata.join("version"), "10.1000-105\n").unwrap();
        std::fs::write(
            compatdata.join("config_info"),
            format!("{}\n", proton_dir.join("files").display()),
        )
        .unwrap();
        std::fs::create_dir_all(steam_root.join("config")).unwrap();
        std::fs::write(
            steam_root.join("config/config.vdf"),
            r#""InstallConfigStore"
{
    "Software"
    {
        "Valve"
        {
            "Steam"
            {
                "CompatToolMapping"
                {
                    "213610" { "name" "proton_10" }
                }
            }
        }
    }
}"#,
        )
        .unwrap();
        (game_path, compatdata)
    }

    #[test]
    fn dotnet_urls_follow_the_package_and_major_and_allow_overrides() {
        let _lock = crate::test_env::lock();
        assert_eq!(
            dotnet_zip_url("RUNTIME", "dotnet-runtime", 8),
            "https://aka.ms/dotnet/8.0/dotnet-runtime-win-x64.zip"
        );
        assert_eq!(
            dotnet_zip_url("DESKTOP", "windowsdesktop-runtime", 10),
            "https://aka.ms/dotnet/10.0/windowsdesktop-runtime-win-x64.zip"
        );
        unsafe { std::env::set_var("ADVENTURE_MODS_URL_DOTNET_DESKTOP_10", "http://local/10") };
        assert_eq!(
            dotnet_zip_url("DESKTOP", "windowsdesktop-runtime", 10),
            "http://local/10"
        );
        unsafe { std::env::remove_var("ADVENTURE_MODS_URL_DOTNET_DESKTOP_10") };
    }

    /// A stand-in for 7zz that unpacks the layout of Microsoft's .NET zips.
    /// Each fake zip holds the version it unpacks; `broken` fails to extract
    /// and `empty` unpacks nothing.
    fn fake_dotnet_7zz(dir: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let script = dir.join("fake-7zz");
        std::fs::write(
            &script,
            r#"#!/bin/sh
for arg in "$@"; do
    case "$arg" in
        -o*) dest="${arg#-o}" ;;
        x|-y) ;;
        *) archive="$arg" ;;
    esac
done
version=$(cat "$archive")
case "$version" in
    broken) echo "Cannot open the file as archive" >&2; exit 2 ;;
    empty) mkdir -p "$dest"; exit 0 ;;
esac
case "$archive" in
    */dotnet-runtime-*)
        mkdir -p "$dest/host/fxr/$version" "$dest/shared/Microsoft.NETCore.App/$version"
        echo "$version" > "$dest/host/fxr/$version/hostfxr.dll"
        for file in coreclr.dll hostpolicy.dll System.Private.CoreLib.dll \
                    Microsoft.NETCore.App.deps.json Microsoft.NETCore.App.runtimeconfig.json; do
            echo "$version" > "$dest/shared/Microsoft.NETCore.App/$version/$file"
        done
        echo '{"runtimeTarget":{"name":"win-x64"},"targets":{"win-x64":{"Core":{"runtime":{"System.Private.CoreLib.dll":{}},"native":{"coreclr.dll":{},"hostpolicy.dll":{}}}}}}' > "$dest/shared/Microsoft.NETCore.App/$version/Microsoft.NETCore.App.deps.json"
        echo '{"runtimeOptions":{"tfm":"net8.0"}}' > "$dest/shared/Microsoft.NETCore.App/$version/Microsoft.NETCore.App.runtimeconfig.json"
        echo "$version" > "$dest/dotnet.exe" ;;
    */windowsdesktop-runtime-*)
        mkdir -p "$dest/shared/Microsoft.WindowsDesktop.App/$version"
        for file in PresentationCore.dll PresentationFramework.dll System.Windows.Forms.dll \
                    Microsoft.WindowsDesktop.App.deps.json Microsoft.WindowsDesktop.App.runtimeconfig.json; do
            echo "$version" > "$dest/shared/Microsoft.WindowsDesktop.App/$version/$file"
        done
        echo '{"runtimeTarget":{"name":"win-x64"},"targets":{"win-x64":{"Desktop":{"runtime":{"PresentationCore.dll":{},"PresentationFramework.dll":{},"System.Windows.Forms.dll":{}},"native":{}}}}}' > "$dest/shared/Microsoft.WindowsDesktop.App/$version/Microsoft.WindowsDesktop.App.deps.json"
        echo '{"runtimeOptions":{"tfm":"net8.0"}}' > "$dest/shared/Microsoft.WindowsDesktop.App/$version/Microsoft.WindowsDesktop.App.runtimeconfig.json" ;;
esac
"#,
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    /// Serve fake .NET zips and point the download overrides and 7zz at
    /// them. `body` gives each zip's content from its package and major.
    /// Returns the request log.
    fn serve_dotnet_zips(
        dir: &Path,
        body: fn(&str, u32) -> String,
    ) -> std::sync::Arc<std::sync::Mutex<Vec<String>>> {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let (base, log) = crate::external::test_http::serve(move |request| {
            let (package, major) = request.path[1..].split_once('/').unwrap();
            crate::external::test_http::Reply::ok(body(package, major.parse().unwrap()))
        });
        unsafe { std::env::set_var("ADVENTURE_MODS_7ZZ", fake_dotnet_7zz(dir)) };
        for major in DOTNET_DESKTOP_MAJORS {
            for (package, _) in DOTNET_PACKAGES {
                unsafe {
                    std::env::set_var(
                        format!("ADVENTURE_MODS_URL_DOTNET_{package}_{major}"),
                        format!("{base}/{package}/{major}"),
                    );
                }
            }
        }
        log
    }

    fn clear_dotnet_overrides() {
        unsafe { std::env::remove_var("ADVENTURE_MODS_7ZZ") };
        for major in DOTNET_DESKTOP_MAJORS {
            for name in ["RUNTIME", "DESKTOP"] {
                unsafe {
                    std::env::remove_var(format!("ADVENTURE_MODS_URL_DOTNET_{name}_{major}"))
                };
            }
        }
    }

    #[test]
    fn install_runtimes_unpacks_both_packages_for_each_major() {
        let tmp = tempfile::tempdir().unwrap();
        let (game_path, compatdata) = fake_sa2_install(tmp.path());
        let dotnet = compatdata.join("pfx/drive_c/Program Files/dotnet");

        let _lock = crate::test_env::lock();
        let log = serve_dotnet_zips(tmp.path(), |_, major| format!("{major}.0.5"));
        let result = install_runtimes(&game_path, 213610);
        clear_dotnet_overrides();

        result.unwrap();
        assert!(is_dotnet_installed(&compatdata.join("pfx")));
        for version in ["8.0.5", "10.0.5"] {
            for (dir, _) in FRAMEWORKS {
                assert!(dotnet.join(dir).join(version).is_dir(), "{dir}/{version}");
            }
        }
        // The first major's dotnet.exe is kept.
        assert_eq!(
            std::fs::read_to_string(dotnet.join("dotnet.exe")).unwrap(),
            "8.0.5\n"
        );
        assert!(!compatdata.join("adventure-mods-installers").exists());
        assert_eq!(
            *log.lock().unwrap(),
            vec![
                "GET /RUNTIME/8",
                "GET /DESKTOP/8",
                "GET /RUNTIME/10",
                "GET /DESKTOP/10",
            ]
        );
    }

    #[test]
    fn install_runtimes_leaves_a_failed_major_uninstalled() {
        let tmp = tempfile::tempdir().unwrap();
        let (game_path, compatdata) = fake_sa2_install(tmp.path());
        let prefix = compatdata.join("pfx");

        let _lock = crate::test_env::lock();
        serve_dotnet_zips(tmp.path(), |package, major| match (package, major) {
            ("DESKTOP", 10) => "broken".to_owned(),
            _ => format!("{major}.0.5"),
        });
        let result = install_runtimes(&game_path, 213610);
        clear_dotnet_overrides();

        let error = format!("{:#}", result.unwrap_err());
        assert!(
            error.starts_with("Archive extraction failed for "),
            "{error}"
        );
        assert!(error.contains("Cannot open the file as archive"), "{error}");
        // .NET 8 went in; .NET 10 never reached the prefix.
        assert_eq!(missing_dotnet_majors(&prefix), vec![10]);
        assert!(!dotnet_dir(&prefix).join("host/fxr/10.0.5").exists());
        // Its staging folder stays behind; the next run starts it over.
        assert!(
            compatdata
                .join("adventure-mods-installers/dotnet-10/host/fxr/10.0.5")
                .is_dir()
        );
    }

    #[test]
    fn install_runtimes_reports_a_download_missing_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let (game_path, compatdata) = fake_sa2_install(tmp.path());

        let _lock = crate::test_env::lock();
        serve_dotnet_zips(tmp.path(), |package, major| match package {
            "RUNTIME" => "empty".to_owned(),
            _ => format!("{major}.0.5"),
        });
        let result = install_runtimes(&game_path, 213610);
        clear_dotnet_overrides();

        assert_eq!(
            format!("{:#}", result.unwrap_err())
                .split(": No such file")
                .next()
                .unwrap(),
            "Could not install .NET Desktop Runtime 8: The .NET download has no host/fxr folder"
        );
        assert!(!is_dotnet_installed(&compatdata.join("pfx")));
    }

    #[test]
    fn shadow_prefix_preflight_stops_on_access_errors() -> Result<()> {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let prefix = root.join("compatdata/123");
        let pfx = prefix.join("pfx");
        fs::create_dir_all(&pfx)?;
        fs::set_permissions(&pfx, fs::Permissions::from_mode(0o000))?;
        let result = validate_prefix(root, &prefix);
        fs::set_permissions(&pfx, fs::Permissions::from_mode(0o700))?;
        let error = result.expect_err("inaccessible framework path");
        assert_eq!(
            error.downcast::<std::io::Error>()?.kind(),
            std::io::ErrorKind::PermissionDenied
        );
        validate_prefix(root, &prefix)
    }

    #[test]
    fn shadow_partial_runtime_or_an_incorrect_download_is_not_installed() -> Result<()> {
        use std::fs;
        let tmp = tempfile::tempdir()?;
        let (game_path, compatdata) = fake_sa2_install(tmp.path());
        let prefix = compatdata.join("pfx");
        fs::create_dir_all(windows_desktop_app_dir(&prefix).join("8.0.5"))?;
        assert_eq!(missing_dotnet_majors(&prefix), vec![8, 10]);
        let _lock = crate::test_env::lock();
        serve_dotnet_zips(tmp.path(), |_, _| "9.0.0".to_owned());
        let result = install_runtimes(&game_path, 213610);
        clear_dotnet_overrides();
        assert!(
            result
                .expect_err("wrong major")
                .to_string()
                .contains("incomplete")
        );
        Ok(())
    }

    #[test]
    fn shadow_empty_runtime_folders_cannot_pass_the_installation_check() -> Result<()> {
        use std::fs;
        let tmp = tempfile::tempdir()?;
        let prefix = tmp.path();
        for version in ["8.0.5", "10.0.5"] {
            for (dir, _) in FRAMEWORKS {
                fs::create_dir_all(dotnet_dir(prefix).join(dir).join(version))?;
            }
        }
        assert_eq!(missing_dotnet_majors(prefix), vec![8, 10]);
        let _lock = crate::test_env::lock();
        serve_dotnet_zips(tmp.path(), |_, major| format!("{major}.0.5"));
        let installer = tmp.path().join("staging");
        fs::create_dir(&installer)?;
        let result = install_from_staging(prefix, &installer);
        clear_dotnet_overrides();
        result?;
        assert!(is_dotnet_installed(prefix));
        for version in ["8.0.5", "10.0.5"] {
            assert!(
                dotnet_dir(prefix)
                    .join("host/fxr")
                    .join(version)
                    .join("hostfxr.dll")
                    .is_file()
            );
        }
        Ok(())
    }

    #[test]
    fn shadow_runtime_never_treats_a_file_or_link_as_a_framework() -> Result<()> {
        use std::fs;
        for invalid in [
            "installed file",
            "installed link",
            "dangling link",
            "archive file",
            "empty folder",
        ] {
            let tmp = tempfile::tempdir()?;
            let staging = tmp.path().join("staging");
            let dotnet = tmp.path().join("dotnet");
            write_test_frameworks(&staging, "8.0.5")?;
            let framework = "shared/Microsoft.WindowsDesktop.App/8.0.5";
            let dest = dotnet.join(framework);
            fs::create_dir_all(dotnet.join("shared/Microsoft.WindowsDesktop.App"))?;
            match invalid {
                "installed file" => fs::write(&dest, "keep me")?,
                "dangling link" => std::os::unix::fs::symlink(tmp.path().join("missing"), &dest)?,
                "installed link" => std::os::unix::fs::symlink(tmp.path(), &dest)?,
                _ => {
                    fs::remove_dir_all(staging.join(framework))?;
                    if invalid == "archive file" {
                        fs::write(staging.join(framework), "broken")?;
                    }
                }
            }
            assert!(
                move_dotnet_into_place(&staging, &dotnet).is_err(),
                "{invalid}"
            );
            if invalid == "installed file" {
                assert_eq!(fs::read(&dest)?, b"keep me");
            }
        }
        Ok(())
    }

    #[test]
    fn shadow_complete_frameworks_do_not_get_replaced_during_a_repair() -> Result<()> {
        use std::fs;
        let tmp = tempfile::tempdir()?;
        let staged = tmp.path().join("staged");
        let existing = tmp.path().join("installed");
        write_test_frameworks(&staged, "8.0.5")?;
        write_test_frameworks(&existing, "8.0.5")?;
        let host = "host/fxr/8.0.5/hostfxr.dll";
        fs::write(existing.join(host), "installer")?;
        let missing = "shared/Microsoft.WindowsDesktop.App/8.0.5/PresentationFramework.dll";
        fs::remove_file(existing.join(missing))?;
        move_dotnet_into_place(&staged, &existing)?;
        assert_eq!(fs::read(existing.join(host))?, b"installer");
        assert!(staged.join(host).is_file());
        assert_eq!(fs::read(existing.join(missing))?, b"test DLL");
        Ok(())
    }

    #[test]
    fn move_dotnet_into_place_keeps_what_is_already_installed() {
        let tmp = tempfile::tempdir().unwrap();
        let staging = tmp.path().join("staging");
        let dotnet = tmp.path().join("dotnet");
        write_test_frameworks(&staging, "8.0.5").expect("valid .NET package");
        std::fs::write(staging.join("dotnet.exe"), "new").unwrap();
        std::fs::write(staging.join("LICENSE.txt"), "license").unwrap();
        let installed = dotnet.join("shared/Microsoft.NETCore.App/8.0.5");
        std::fs::create_dir_all(&installed).unwrap();
        std::fs::write(installed.join("from-installer"), "").unwrap();
        std::fs::write(dotnet.join("dotnet.exe"), "old").unwrap();

        move_dotnet_into_place(&staging, &dotnet).unwrap();

        assert!(installed.join("from-installer").is_file());
        assert!(dotnet.join("host/fxr/8.0.5").is_dir());
        assert!(
            dotnet
                .join("shared/Microsoft.WindowsDesktop.App/8.0.5")
                .is_dir()
        );
        assert_eq!(
            std::fs::read_to_string(dotnet.join("dotnet.exe")).unwrap(),
            "old"
        );
        assert_eq!(
            std::fs::read_to_string(dotnet.join("LICENSE.txt")).unwrap(),
            "license"
        );
    }

    #[test]
    fn move_dotnet_into_place_reports_a_folder_it_cannot_write() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let staging = tmp.path().join("staging");
        let dotnet = tmp.path().join("dotnet");
        write_test_frameworks(&staging, "8.0.5").expect("valid .NET package");
        let fxr = dotnet.join("host/fxr");
        std::fs::create_dir_all(&fxr).unwrap();
        std::fs::set_permissions(&fxr, std::fs::Permissions::from_mode(0o555)).unwrap();

        let result = move_dotnet_into_place(&staging, &dotnet);
        std::fs::set_permissions(&fxr, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(
            result.unwrap_err().to_string(),
            format!("Failed to move .NET into {}", fxr.join("8.0.5").display())
        );
    }

    #[test]
    fn install_runtimes_keeps_installed_dotnet_when_updates_cannot_be_checked() {
        let tmp = tempfile::tempdir().unwrap();
        let (game_path, compatdata) = fake_sa2_install(tmp.path());
        for version in ["10.0.0", "8.0.0"] {
            add_runtime(&compatdata.join("pfx"), version);
        }
        // Nothing listens here, so the release metadata cannot be fetched.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/releases.json", listener.local_addr().unwrap());
        drop(listener);

        let _lock = crate::test_env::lock();
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        for major in DOTNET_DESKTOP_MAJORS {
            unsafe {
                std::env::set_var(format!("ADVENTURE_MODS_URL_DOTNET_RELEASES_{major}"), &url)
            };
        }
        let (result, logs) = crate::test_log::capture_logs(|| install_runtimes(&game_path, 213610));
        for major in DOTNET_DESKTOP_MAJORS {
            unsafe { std::env::remove_var(format!("ADVENTURE_MODS_URL_DOTNET_RELEASES_{major}")) };
        }

        result.unwrap();
        for major in DOTNET_DESKTOP_MAJORS {
            assert!(logs.contains(&format!(
                "Could not check .NET {major} for updates: Failed to fetch {url}"
            )));
        }
        assert!(!logs.contains("Installing"));
        assert!(!compatdata.join("adventure-mods-installers").exists());
    }

    #[test]
    fn install_runtimes_skips_when_dotnet_is_already_present() {
        let tmp = tempfile::tempdir().unwrap();
        let (game_path, compatdata) = fake_sa2_install(tmp.path());
        for version in ["10.0.0", "8.0.0"] {
            add_runtime(&compatdata.join("pfx"), version);
        }

        let _lock = crate::test_env::lock();
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        // Microsoft reports 8.0.0 and 10.0.0 as latest, which is what is here.
        let (base, log) = crate::external::test_http::serve(|request| {
            let version = if request.path.contains("/8") {
                "8.0.0"
            } else {
                "10.0.0"
            };
            crate::external::test_http::Reply::ok(format!(
                r#"{{"releases":[{{"windowsdesktop":{{"version":"{version}"}}}}]}}"#
            ))
        });
        for major in [8, 10] {
            unsafe {
                std::env::set_var(
                    format!("ADVENTURE_MODS_URL_DOTNET_RELEASES_{major}"),
                    format!("{base}/{major}"),
                );
            }
        }

        install_runtimes(&game_path, 213610).unwrap();
        assert!(!compatdata.join("adventure-mods-installers").exists());
        assert_eq!(log.lock().unwrap().len(), 2);

        for major in [8, 10] {
            unsafe { std::env::remove_var(format!("ADVENTURE_MODS_URL_DOTNET_RELEASES_{major}")) };
        }
    }

    #[test]
    fn newer_patches_are_installed_and_unknown_latest_keeps_what_is_there() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        add_runtime(tmp.path(), "8.0.31");
        add_runtime(tmp.path(), "10.0.10");
        add_runtime(tmp.path(), "10.0.9");

        let latest = |major| match major {
            8 => Some((8, 0, 31)),
            _ => Some((10, 0, 12)),
        };
        // 10.0.12 is newer than the newest installed 10.x; 8 is current.
        assert_eq!(dotnet_majors_to_install(tmp.path(), latest)?, vec![10]);
        // Offline: keep what is installed.
        assert!(dotnet_majors_to_install(tmp.path(), |_| None)?.is_empty());
        // A missing major is installed without asking.
        let empty = tempfile::tempdir()?;
        add_runtime(empty.path(), "10.0.12");
        assert_eq!(dotnet_majors_to_install(empty.path(), |_| None)?, vec![8]);
        Ok(())
    }

    #[test]
    fn dotnet_versions_parse_releases_and_previews() {
        assert_eq!(parse_dotnet_version("10.0.12"), Some((10, 0, 12)));
        assert_eq!(
            parse_dotnet_version("11.0.0-rc.1.25451.107"),
            Some((11, 0, 0))
        );
        assert_eq!(parse_dotnet_version("10.0"), None);
        assert_eq!(parse_dotnet_version("runtime"), None);
    }

    #[test]
    fn latest_dotnet_version_reads_microsoft_release_metadata() {
        let _lock = crate::test_env::lock();
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let (base, _) = crate::external::test_http::serve(|request| {
            use crate::external::test_http::Reply;
            match request.path.as_str() {
                "/good" => Reply::ok(
                    r#"{"latest-release":"10.0.12","releases":[{"windowsdesktop":{"version":"10.0.12"}}]}"#,
                ),
                "/empty" => Reply::ok(r#"{"releases":[]}"#),
                "/html" => Reply::ok("<html>maintenance</html>"),
                "/truncated" => Reply::ok(r#"{"releases":"#).claim_length(100),
                _ => Reply::ok("").status("404 Not Found"),
            }
        });
        let latest_from = |path: &str| {
            unsafe {
                std::env::set_var(
                    "ADVENTURE_MODS_URL_DOTNET_RELEASES_10",
                    format!("{base}{path}"),
                )
            };
            latest_dotnet_version(10).map_err(|err| err.to_string())
        };
        assert_eq!(latest_from("/good"), Ok((10, 0, 12)));
        assert_eq!(
            latest_from("/empty"),
            Err(format!("No Windows Desktop version in {base}/empty"))
        );
        assert_eq!(
            latest_from("/html"),
            Err(format!("Failed to parse {base}/html"))
        );
        assert_eq!(
            latest_from("/truncated"),
            Err(format!("Failed to read {base}/truncated"))
        );
        assert_eq!(
            latest_from("/missing"),
            Err(format!("Failed to fetch {base}/missing"))
        );
        unsafe { std::env::remove_var("ADVENTURE_MODS_URL_DOTNET_RELEASES_10") };
        assert_eq!(
            dotnet_release_metadata_url(8),
            "https://builds.dotnet.microsoft.com/dotnet/release-metadata/8.0/releases.json"
        );
    }
}
