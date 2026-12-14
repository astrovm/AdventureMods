use super::*;
use std::fs;

#[test]
fn native_detection_needs_an_elf_and_deduplicates_aliases() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let game = tmp.path().join("Games/Shadow Recompiled");
    fs::create_dir_all(&game)?;
    let exe = game.join("ShadowRecomp");
    for invalid in [&b"MZ1234"[..], b"\x7fEL", b""] {
        fs::write(&exe, invalid)?;
        assert!(!is_install(&game));
    }
    fs::write(exe, b"\x7fELFtest")?;
    let link = tmp.path().join("external");
    std::os::unix::fs::symlink(&game, &link)?;
    let results = detect(Some(tmp.path()), &[link.clone(), game.clone()]);
    assert_eq!(results, vec![Game::new(GameKind::Shadow, game.clone())]);
    assert_eq!(detect(None, std::slice::from_ref(&game))[0].path, game);
    assert!(detect(None, &[]).is_empty());
    Ok(())
}

#[test]
fn finds_unpacked_games_and_steam_shortcuts_without_searching_unrelated_folders() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let install = |relative: &str| -> Result<PathBuf> {
        let path = home.join(relative);
        fs::create_dir_all(&path)?;
        fs::write(path.join("ShadowRecomp"), b"\x7fELF")?;
        Ok(path)
    };
    let custom = install("Games/Black Arms")?;
    let extracted = install("Downloads/ShadowRecomp-Linux-x86_64-v1.0.1")?;
    let local = install("Applications/shadow-recomp")?;
    let desktop = install("Desktop/Shadow Recompiled")?;
    let steam = home.join(".local/share/Steam");
    let shortcut = install("Other Drive/Custom Game")?;
    let manager = install("Other Drive/With Manager")?;
    install("Downloads/Some Unrelated Folder")?;
    install("Games/Backups/ShadowRecomp")?;
    install("Documents/ShadowRecomp")?;
    let fake = install("Other Drive/Wrong Target")?;
    fs::write(home.join("Downloads/ShadowRecomp.tar.gz"), "archive")?;
    let dir = steam.join("userdata/42/config");
    fs::create_dir_all(&dir)?;
    let file = dir.join("shortcuts.vdf");
    let mut bytes = b"\x00shortcuts\0".to_vec();
    for (i, exe) in [
        format!("\"{}/ShadowRecomp\"", shortcut.display()),
        format!(
            "{}/.adventure-mods/manager/SAModManager.exe",
            manager.display()
        ),
        format!("{}/ShadowRecomp", custom.display()),
        format!("{}/Other", fake.display()),
        format!("{}/SAModManager.exe", fake.display()),
        format!("{}/custom/bin/SAModManager.exe", fake.display()),
        format!("{}/.adventure-mods/manager/Other.exe", fake.display()),
        "relative/ShadowRecomp".to_owned(),
        "/stale/ShadowRecomp".to_owned(),
    ]
    .iter()
    .enumerate()
    {
        bytes.extend(format!("\0{i}\0\x01Exe\0{exe}\0\x08").as_bytes());
    }
    bytes.extend(b"\0bad\0\x01Invalid\0Broken\0\x08\x08\x08");
    fs::write(&file, &bytes)?;
    let paths = |folders: &[PathBuf]| {
        detect(Some(home), folders)
            .into_iter()
            .map(|g| g.path)
            .collect::<Vec<_>>()
    };
    let found = paths(&[]);
    let mut expected = vec![local, custom, desktop, extracted, shortcut, manager];
    expected.sort();
    assert_eq!(found, expected);
    assert_eq!(paths(std::slice::from_ref(&steam)), expected);
    assert_eq!(fs::read(&file)?, bytes, "detection must not modify Steam");
    let extra = home.join("Granted Client");
    fs::rename(steam, &extra)?;
    assert_eq!(paths(std::slice::from_ref(&extra)), expected);
    fs::write(extra.join("userdata/42/config/shortcuts.vdf"), b"bad data")?;
    assert_eq!(paths(&[extra]).len(), 4);
    Ok(())
}

#[test]
fn only_the_flatpak_data_directory_can_use_a_game_folder_as_marker() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let data = tmp.path().join(FLATPAK_DATA);
    fs::create_dir_all(&data)?;
    assert!(!is_install(&data));
    fs::create_dir(data.join("game"))?;
    assert!(is_install(&data));
    fs::create_dir(tmp.path().join("game"))?;
    assert!(!is_install(tmp.path()));
    Ok(())
}

#[test]
fn shortcut_needs_a_signed_in_client_with_proton_and_no_running_steam() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let check = || steam_root([root.to_path_buf()], Path::new("/manager.exe"), &[]);
    assert!(
        check()
            .expect_err("missing Steam")
            .to_string()
            .contains("Sign in")
    );
    fs::create_dir(root.join("config"))?;
    fs::write(root.join("config/config.vdf"), r#""InstallConfigStore" {}"#)?;
    assert!(check().is_err());
    fs::create_dir_all(root.join("userdata/42"))?;
    assert!(
        check()
            .expect_err("no Proton")
            .to_string()
            .contains("Install Proton")
    );
    let bin = root.join("steamapps/common/Proton 10.0/files/bin");
    fs::create_dir_all(&bin)?;
    fs::write(bin.join("wine64"), "")?;
    assert_eq!(check()?.root, root);
    fs::create_dir(root.join("logs"))?;
    for name in ["compat_log.txt", "connection_log.txt"] {
        let path = root.join("logs").join(name);
        fs::write(&path, "original")?;
        let log = File::open(&path)?;
        log.lock_shared()?;
        assert!(
            check()
                .expect_err("Steam is running")
                .to_string()
                .contains("Exit Steam")
        );
        drop(log);
        assert_eq!(check()?.root, root);
        assert_eq!(fs::read_to_string(path)?, "original");
    }
    Ok(())
}

#[test]
fn setup_rejects_wrong_folder_and_symlinked_manager() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path();
    assert_eq!(
        check_setup(path, &[]).expect_err("missing").to_string(),
        folder_hint()
    );
    fs::write(path.join("ShadowRecomp"), b"\x7fELF")?;
    std::os::unix::fs::symlink(path, path.join(".adventure-mods"))?;
    assert!(
        check_setup(path, &[])
            .expect_err("link")
            .to_string()
            .contains("symbolic link")
    );
    Ok(())
}

#[test]
fn launch_uses_the_same_absolute_manager_as_the_prefix() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path();
    let exe = path
        .canonicalize()?
        .join(".adventure-mods/manager/SAModManager.exe");
    let id = shortcut::app_id(&exe)?;
    assert_eq!(launch_id(path)?, u64::from(id) * 4294967296 + 33554432);
    Ok(())
}

#[test]
fn symlinks_cannot_redirect_the_manager_or_mod_installs() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let target = tmp.path().join("other");
    fs::write(&target, b"original")?;
    for name in [
        "mods",
        ".adventure-mods/manager/SAModManager.exe",
        ".adventure-mods/manager/SAManager/Manager.json",
        ".adventure-mods/manager/.adventure-mods-manager-source",
    ] {
        let game = tempfile::tempdir()?;
        fs::write(game.path().join("ShadowRecomp"), b"\x7fELF")?;
        let file = game.path().join(name);
        fs::create_dir_all(file.parent().expect("parent"))?;
        std::os::unix::fs::symlink(&target, &file)?;
        let error = check_setup(game.path(), &[]).expect_err("link").to_string();
        assert!(error.contains("symbolic link"), "{name}: {error}");
        assert_eq!(fs::read(&target)?, b"original");
    }
    Ok(())
}

#[test]
fn shadow_preflight_rejects_invalid_profiles_before_steam_setup() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let game = tmp.path().join("Shadow");
    let profiles = game.join("mods/.modloader/profiles");
    fs::create_dir_all(&profiles)?;
    fs::write(game.join("ShadowRecomp"), b"\x7fELF")?;
    fs::write(profiles.join("profiles.json"), b"{}")?;
    fs::write(profiles.join("Profiles.json"), b"[]")?;
    let error = check_setup(&game, &[tmp.path().to_owned()]).expect_err("conflicting index");
    assert!(
        format!("{error:#}").contains("Conflicting Profiles"),
        "{error:#}"
    );
    assert!(!manager_dir(&game).exists());
    assert!(!profiles.join(".adventure-mods-activation").exists());
    Ok(())
}

#[test]
fn shadow_clients_must_be_complete_distinct_and_ready_for_setup() -> Result<()> {
    let home = tempfile::tempdir()?;
    let game = home.path().join("Shadow");
    fs::create_dir(&game)?;
    fs::write(game.join("ShadowRecomp"), b"\x7fELF")?;
    let roots = [home.path().join("Native"), home.path().join("Flatpak")];
    for root in &roots {
        fs::create_dir_all(root.join("config"))?;
        fs::write(root.join("config/config.vdf"), r#""InstallConfigStore" {}"#)?;
        assert!(!is_client(root));
        fs::create_dir_all(root.join("userdata/1"))?;
        assert!(is_client(root));
        let missing = check_setup(&game, std::slice::from_ref(root)).expect_err("Proton missing");
        assert!(missing.to_string().contains("Install Proton 10.0"));
        let bin = root.join("steamapps/common/Proton 10.0/files/bin");
        fs::create_dir_all(&bin)?;
        fs::write(bin.join("wine64"), "test")?;
    }
    let ambiguous = check_setup(&game, &roots).expect_err("two valid clients");
    assert!(ambiguous.to_string().contains("Choose Steam Folder"));
    fs::create_dir_all(roots[0].join("logs"))?;
    let log = File::create(roots[0].join("logs/connection_log.txt"))?;
    log.lock_shared()?;
    let busy = check_setup(&game, &roots[..1]).expect_err("running Steam");
    assert!(busy.to_string().contains("Exit Steam"));
    drop(log);
    fs::create_dir_all(roots[0].join("userdata/7"))?;
    let problem = check_setup(&game, &roots[..1]).expect_err("ambiguous account");
    assert!(problem.to_string().contains("Check the Steam account"));
    assert!(format!("{problem:#}").contains("active Steam account"));
    assert_eq!(check_setup(&game, &roots)?.root, roots[1]);
    assert!(!game.join("mods").exists());
    assert!(!roots[1].join("userdata/1/config").exists());
    Ok(())
}

fn fixture() -> Result<(tempfile::TempDir, PathBuf, PathBuf)> {
    let tmp = tempfile::tempdir()?;
    let game = tmp.path().join("game");
    let steam = tmp.path().join("Steam");
    fs::create_dir(&game)?;
    fs::write(game.join("ShadowRecomp"), b"\x7fELF")?;
    fs::create_dir_all(steam.join("config"))?;
    fs::write(
        steam.join("config/config.vdf"),
        r#""InstallConfigStore" {}"#,
    )?;
    fs::create_dir_all(steam.join("userdata/42"))?;
    let bin = steam.join("steamapps/common/Proton 10.0/files/bin");
    fs::create_dir_all(&bin)?;
    fs::write(bin.join("wine64"), "stub")?;
    Ok((tmp, game, steam))
}

#[test]
fn executable_alias_does_not_move_the_native_game() -> Result<()> {
    let (tmp, game, _) = fixture()?;
    std::os::unix::fs::symlink(game.join("ShadowRecomp"), tmp.path().join("ShadowRecomp"))?;
    assert!(!is_install(tmp.path()));
    assert!(is_install(&game));
    Ok(())
}

#[test]
fn switching_accounts_during_setup_never_registers_in_the_new_account() -> Result<()> {
    let (_tmp, game, steam) = fixture()?;
    let client = check_setup(&game, std::slice::from_ref(&steam))?;
    fs::create_dir_all(steam.join("userdata/1"))?;
    fs::write(
        steam.join("config/loginusers.vdf"),
        r#""users" { "76561197960265729" { "MostRecent" "1" } }"#,
    )?;
    assert!(recheck(&game, Some(&client)).is_err());
    assert!(register(&game, client).is_err());
    assert!(!steam.join("userdata/1/config").exists());
    assert!(!steam.join("userdata/42/config").exists());
    assert_eq!(
        fs::read_to_string(steam.join("config/config.vdf"))?,
        r#""InstallConfigStore" {}"#
    );
    Ok(())
}

#[test]
fn preflight_rejects_read_only_steam_files_only_when_changes_are_needed() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let (_tmp, game, steam) = fixture()?;
    let config = steam.join("config/config.vdf");
    let shortcuts = steam.join("userdata/42/config/shortcuts.vdf");
    let preflight = || check_setup(&game, std::slice::from_ref(&steam));
    fs::create_dir_all(steam.join("userdata/42/config"))?;
    fs::write(&shortcuts, b"\0shortcuts\0\x08\x08")?;
    for path in [&config, &shortcuts] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o444))?;
        let error = preflight().expect_err("read-only");
        assert!(format!("{error:#}").contains("read-only"), "{error:#}");
        fs::set_permissions(path, fs::Permissions::from_mode(0o644))?;
    }
    register(&game, preflight()?)?;
    for path in [&config, &shortcuts] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o444))?;
    }
    assert!(preflight()?.registered);
    Ok(())
}

#[test]
fn linked_prefix_or_runtime_staging_never_writes_to_another_installation() -> Result<()> {
    let (tmp, game, steam) = fixture()?;
    let roots = std::slice::from_ref(&steam);
    let prefix = check_setup(&game, roots)?.prefix;
    let outside = tmp.path().join("personal");
    fs::create_dir_all(outside.join("dotnet-8"))?;
    fs::write(outside.join("dotnet-8/keep"), b"unchanged")?;
    for path in [
        steam.join("steamapps/compatdata"),
        prefix.clone(),
        prefix.join("adventure-mods-installers"),
        prefix.join("pfx"),
        prefix.join("pfx/drive_c"),
        prefix.join("pfx/drive_c/Program Files"),
        prefix.join("pfx/drive_c/Program Files/dotnet"),
        prefix.join("pfx/drive_c/Program Files/dotnet/host"),
        prefix.join("pfx/drive_c/Program Files/dotnet/host/fxr"),
        prefix.join("pfx/drive_c/Program Files/dotnet/shared"),
        prefix.join("pfx/drive_c/Program Files/dotnet/shared/Microsoft.WindowsDesktop.App"),
    ] {
        fs::create_dir_all(path.parent().expect("parent"))?;
        std::os::unix::fs::symlink(&outside, &path)?;
        assert!(check_setup(&game, roots).is_err(), "{}", path.display());
        fs::remove_file(&path)?;
    }
    assert_eq!(fs::read(outside.join("dotnet-8/keep"))?, b"unchanged");
    assert_eq!(fs::read_dir(outside)?.count(), 1);
    assert!(
        crate::external::runtime_installer::install_for_game(tmp.path(), GameKind::Shadow).is_err()
    );
    Ok(())
}

#[test]
fn steam_flatpak_requires_its_own_access_to_the_selected_game() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let (_tmp, game, steam) = fixture()?;
    let base = steam.parent().expect("parent");
    let root = base.join(".var/app/com.valvesoftware.Steam/.local/share/Steam");
    fs::create_dir_all(root.parent().expect("Steam parent"))?;
    fs::rename(&steam, &root)?;
    let program = base.join("flatpak");
    let results = {
        let _guard = crate::test_env::lock();
        let old = std::env::var_os("PATH");
        crate::test_env::set_var("PATH", Some(base));
        let check = || check_setup(&game, std::slice::from_ref(&root));
        let mut results = Vec::new();
        for reply in ["hidden", "read-only", "read-write"] {
            fs::write(
                &program,
                format!(
                    "#!/bin/sh\n[ \"$*\" = 'info --file-access {} com.valvesoftware.Steam' ] || exit 2\necho {reply}\n",
                    game.display()
                ),
            )?;
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755))?;
            results.push(check());
        }
        let verified = check()?;
        fs::remove_file(program)?;
        let new_prompt = recheck(&game, Some(&verified)).expect_err("new access confirmation");
        assert!(new_prompt.to_string().contains("Flatseal"));
        let confirmed = check()?;
        assert_eq!(recheck(&game, Some(&confirmed))?, confirmed);
        fs::create_dir_all(root.join("logs"))?;
        let log = root.join("logs/compat_log.txt");
        fs::write(&log, "log")?;
        fs::set_permissions(&log, fs::Permissions::from_mode(0o000))?;
        let both = check()?.access_prompt.expect("both messages");
        assert!(both.contains("Exit Steam") && both.contains("Flatseal"));
        assert!(register(&game, confirmed).is_err());
        fs::set_permissions(&log, fs::Permissions::from_mode(0o600))?;
        crate::test_env::set_var("PATH", old);
        results
    };
    let [hidden, read_only, granted]: [Result<Client>; 3] = results.try_into().expect("all cases");
    for denied in [hidden, read_only] {
        let error = denied
            .expect_err("Steam itself cannot open the manager")
            .to_string();
        assert!(
            error.contains("Flatseal") && error.contains(&game.display().to_string()),
            "{error}"
        );
    }
    assert_eq!(granted?.root, root);
    assert!(!root.join("userdata/42/config").exists());
    Ok(())
}

#[test]
fn flatpak_game_needs_read_access_to_its_binary_and_write_access_to_its_data() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir()?;
    let game = tmp.path().join(FLATPAK_DATA);
    fs::create_dir_all(game.join("game"))?;
    let _guard = crate::test_env::lock();
    let old = std::env::var_os("PATH");
    crate::test_env::set_var("PATH", Some(tmp.path()));
    let program = tmp.path().join("flatpak");
    let check = |reply: &str| -> Result<Option<String>> {
        fs::write(
            &program,
            format!(
                r#"#!/bin/sh
case "$2" in
    --show-location) echo /var/lib/flatpak/app/{GAME_ID}/x86_64/master/abc ;;
    --file-access)
        case "$3" in
            */{GAME_ID}/current/active/files/bin/ShadowRecomp) echo {reply} ;;
            */{FLATPAK_DATA}) echo read-write ;;
            *) exit 1 ;;
        esac ;;
    *) exit 1 ;;
esac
"#
            ),
        )?;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755))?;
        steam_access(&game)
    };
    let missing = steam_access(&game);
    let denied = check("hidden");
    let accepted = check("read-only");
    let present = check("read-write");
    let unknown = check("unknown");
    crate::test_env::set_var("PATH", old);
    assert!(
        missing?
            .expect("manual grant")
            .contains("installation folder")
    );
    assert!(
        denied
            .expect_err("hidden binary")
            .to_string()
            .contains(GAME_ID)
    );
    assert!(accepted?.is_none());
    assert!(present?.is_none());
    assert!(
        unknown?
            .expect("unknown access")
            .contains("/var/lib/flatpak/app/")
    );
    Ok(())
}

#[test]
fn blocked_prefix_components_and_wrong_game_reject_an_install_before_download() -> Result<()> {
    let (tmp, game, root) = fixture()?;
    let roots = std::slice::from_ref(&root);
    let initial = check_setup(&game, roots)?;
    let other = tmp.path().join("other");
    fs::create_dir(&other)?;
    fs::write(other.join("ShadowRecomp"), b"\x7fELF")?;
    let error = recheck(&other, Some(&initial)).expect_err("game changed");
    assert!(error.to_string().contains("game folder changed"));
    fs::create_dir_all(&initial.prefix)?;
    fs::write(initial.prefix.join("pfx"), b"personal")?;
    assert!(check_setup(&game, roots).is_err());
    assert_eq!(fs::read(initial.prefix.join("pfx"))?, b"personal");
    assert!(setup_message().contains("Proton 10.0"));
    assert!(finish_message().contains("SA Mod Manager"));
    Ok(())
}

#[test]
fn folder_hint_explains_both_installations_in_the_same_picker() {
    let hint = folder_hint();
    assert!(hint.contains("folder with ShadowRecomp"));
    assert!(hint.contains("For Flatpak, choose the “data” folder"));
}

#[test]
fn shadow_does_not_assume_steam_is_closed_if_it_cannot_check_the_logs() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, game, steam) = fixture()?;
    fs::create_dir_all(steam.join("logs"))?;
    let file = steam.join("logs/connection_log.txt");
    fs::write(&file, "original")?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000))?;
    let status = check_setup(&game, std::slice::from_ref(&steam))?;
    assert!(
        status
            .access_prompt
            .as_deref()
            .is_some_and(|s| s.contains("Steam"))
    );
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
    assert!(check_setup(&game, &[steam])?.access_prompt.is_none());
    Ok(())
}

#[test]
fn shadow_unsupported_steam_log_locks_require_confirmation() -> Result<()> {
    let unsupported = std::io::Error::from(std::io::ErrorKind::Unsupported);
    assert!(lock_unverified(Err(TryLockError::Error(unsupported)))?);
    assert!(!lock_unverified(Ok(()))?);
    assert!(lock_unverified(Err(TryLockError::WouldBlock)).is_err());
    Ok(())
}
