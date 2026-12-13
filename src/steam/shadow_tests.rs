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
    assert_eq!(
        results,
        vec![Game {
            kind: GameKind::Shadow,
            path: game.clone()
        }]
    );
    assert_eq!(detect(None, std::slice::from_ref(&game))[0].path, game);
    assert!(detect(None, &[]).is_empty());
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
    let check = || steam_root([root.to_path_buf()], Path::new("/manager.exe"));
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
