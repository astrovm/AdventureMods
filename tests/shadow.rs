//! Exercise the same entry point as the packaged CLI, isolated from the user's games.
mod support;

use std::path::Path;
use std::process::Command;

fn cli(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_adventure-mods"));
    cmd.env("HOME", home)
        .env_remove("SNAP_REAL_HOME")
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("ADVENTURE_MODS_CACHE_DIR", home.join("cache"))
        .arg("--no-color");
    cmd
}

#[test]
fn shadow_catalog_lists_nine_mods_and_two_presets() {
    let home = tempfile::tempdir().expect("temporary home");
    let result = cli(home.path())
        .args(["list-mods", "--game", "shadow"])
        .output()
        .expect("list mods");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let text = String::from_utf8_lossy(&result.stdout);
    assert!(text.contains("Shadow Recompiled"));
    assert!(text.contains("Shadow Reloaded"));
    assert!(text.contains("Original Enhanced"));
    assert_eq!(
        text.lines().filter(|line| line.contains(" [")).count(),
        9,
        "{text}"
    );
}

#[test]
fn detects_both_shadow_packages_without_sonic_games() {
    let home = tempfile::tempdir().expect("temporary home");
    let native = home.path().join("Games/ShadowRecomp");
    let flatpak = home
        .path()
        .join(".var/app/io.github.foxworkshop.shadowrecomp/data");
    std::fs::create_dir_all(&native).expect("native directory");
    std::fs::write(native.join("ShadowRecomp"), b"\x7fELF").expect("native game");
    std::fs::create_dir_all(flatpak.join("game")).expect("installed Flatpak data");
    let result = cli(home.path()).arg("detect").output().expect("detect");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let text = String::from_utf8_lossy(&result.stdout);
    assert!(
        text.contains("Shadow Recompiled: ~/Games/ShadowRecomp"),
        "{text}"
    );
    assert!(
        text.contains("Shadow Recompiled: ~/.var/app/io.github.foxworkshop.shadowrecomp/data"),
        "{text}"
    );
}

#[test]
fn detects_an_extracted_archive_and_non_steam_game_in_custom_folders() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let extracted = "Downloads/ShadowRecomp-Linux-x86_64-v1.0.1";
    let external = "Other drive/Recompiled";
    for dir in [extracted, external] {
        let dir = home.join(dir);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("ShadowRecomp"), b"\x7fELF")?;
    }
    let config = home.join(".local/share/Steam/userdata/25/config");
    std::fs::create_dir_all(&config)?;
    let shortcut = format!(
        "\0shortcuts\0\x000\0\x02appid\0abcd\x01AppName\0Shadow\0\x01Exe\0\"{}/{external}/ShadowRecomp\"\0\x08\x08\x08",
        home.display()
    );
    std::fs::write(config.join("shortcuts.vdf"), shortcut)?;
    let result = cli(home).arg("detect").output()?;
    let text = String::from_utf8(result.stdout)?;
    for dir in [external, extracted] {
        assert!(
            text.contains(&format!("Shadow Recompiled: ~/{dir}")),
            "{text}"
        );
    }
    assert!(result.status.success());
    Ok(())
}

#[test]
fn shadow_setup_uses_a_separate_manager_prefix_and_the_deck_archive() -> anyhow::Result<()> {
    use std::{collections::HashMap, fs};
    use support::http_server::{Response, TestServer};

    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let steam = home.join("Alternate Steam");
    fs::create_dir_all(steam.join("userdata/21"))?;
    fs::create_dir_all(steam.join("config"))?;
    fs::write(
        steam.join("config/config.vdf"),
        r#""InstallConfigStore" { "Software" { "Valve" { "Steam" { "Keep" "yes" } } } }"#,
    )?;
    let proton = steam.join("steamapps/common/Proton 10.0/files/bin");
    fs::create_dir_all(&proton)?;
    fs::write(proton.join("wine64"), "wine stub")?;
    let game = home.join("My Games/Shadow");
    fs::create_dir_all(&game)?;
    fs::write(game.join("ShadowRecomp"), b"\x7fELF")?;
    let alias = home.join("Alias");
    std::os::unix::fs::symlink(&game, &alias)?;
    let fixture = support::steam_fixture::create_sa2_fixture();
    let flashbacks = fixture
        .extract_root
        .join("deck/Remastered Flashbacks 16x10");
    fs::create_dir_all(&flashbacks)?;
    fs::write(
        flashbacks.join("mod.ini"),
        "Name=16x10 Remastered Flashbacks\nGameBananaItemId=747389\nVersion=1.0\n",
    )?;
    fs::write(flashbacks.join("image.txd"), "16x10")?;
    let ok = |body| Response::Ok {
        content_type: "application/octet-stream",
        body,
    };
    let server = TestServer::start(HashMap::from([
        ("/manager", ok("samodmanager")),
        ("/runtime", ok("dotnet")),
        (
            "/catalog",
            ok(
                r#"[{"10":{"_idRow":10,"_sFile":"remastered_flashbacks_16x10.zip"},"11":{"_idRow":11,"_sFile":"remastered_flashbacks_4x3_beef.zip"}}]"#,
            ),
        ),
        ("/dl/10", ok("deck")),
    ]));
    let run = |width: &str, height: &str, catalog: &str| {
        let mut command = cli(home);
        command
            .args([
                "setup",
                "--game",
                "shadow",
                "--mods",
                "remastered-flashbacks",
                "--width",
                width,
                "--height",
                height,
                "--game-path",
            ])
            .arg(&alias)
            .arg("--steam-library")
            .arg(&steam)
            .env("ADVENTURE_MODS_7ZZ", &fixture.fake_7zz)
            .env("ADVENTURE_MODS_URL_SA_MOD_MANAGER", server.url("/manager"))
            .env("ADVENTURE_MODS_GAMEBANANA_API_BASE", server.url(catalog))
            .env("ADVENTURE_MODS_GAMEBANANA_DL_BASE", server.url("/dl/"));
        for major in ["8", "10"] {
            command.env(
                format!("ADVENTURE_MODS_URL_DOTNET_RELEASES_{major}"),
                server.url("/offline"),
            );
            for package in ["RUNTIME", "DESKTOP"] {
                command.env(
                    format!("ADVENTURE_MODS_URL_DOTNET_{package}_{major}"),
                    server.url("/runtime"),
                );
            }
        }
        command.output().expect("run setup")
    };
    let deck = || {
        let result = run("1280", "800", "/catalog?fields=Files");
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    };
    deck();
    let shortcut = steam.join("userdata/21/config/shortcuts.vdf");
    let first = fs::read(&shortcut)?;
    assert!(String::from_utf8_lossy(&first).contains("SAModManager.exe"));
    let steam_config = fs::read_to_string(steam.join("config/config.vdf"))?;
    assert!(steam_config.contains("proton_10") && steam_config.contains("Keep"));
    let prefix = fs::read_dir(steam.join("steamapps/compatdata"))?
        .next()
        .expect("prefix")?
        .path();
    assert!(steam_config.contains(prefix.file_name().expect("ID").to_str().expect("digits")));
    assert!(adventure_mods::external::runtime_installer::is_dotnet_installed(&prefix.join("pfx")));
    let manager = game.join(".adventure-mods/manager");
    assert_eq!(
        fs::read_to_string(manager.join("SAModManager.exe"))?,
        "manager"
    );
    let json: serde_json::Value =
        serde_json::from_slice(&fs::read(manager.join("SAManager/Manager.json"))?)?;
    assert_eq!(json["GameEntries"][0]["Type"], 3);
    assert_eq!(json["GameEntries"][0]["Executable"], "ShadowRecomp.exe");
    assert!(
        json["GameEntries"][0]["Directory"]
            .as_str()
            .expect("Wine path")
            .contains(r"My Games\Shadow")
    );
    assert_eq!(
        fs::read_to_string(game.join("mods/Remastered Flashbacks/image.txd"))?,
        "16x10"
    );
    let profile = game.join("mods/.modloader/profiles/Default.json");
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&profile)?)?;
    assert_eq!(
        saved["EnabledMods"],
        serde_json::json!(["Remastered Flashbacks"])
    );
    deck();
    assert_eq!(first, fs::read(&shortcut)?);
    let data = game.join("mods/Remastered Flashbacks/image.txd");
    fs::remove_file(&data)?;
    let previous = fs::read(&profile)?;
    let offline = run("1280", "800", "/offline?fields=Files");
    assert!(
        !offline.status.success(),
        "missing game files require repair"
    );
    assert_eq!(previous, fs::read(&profile)?);
    assert!(!data.exists());
    deck();
    assert_eq!(fs::read(&data)?, b"16x10");
    // The server has no 16:9 archive. Never silently activate the Deck variant.
    let error = run("1920", "1080", "/catalog?fields=Files");
    assert!(
        !error.status.success(),
        "{}",
        String::from_utf8_lossy(&error.stdout)
    );
    assert_eq!(
        fs::read_to_string(game.join("mods/Remastered Flashbacks/image.txd"))?,
        "16x10"
    );
    assert_eq!(first, fs::read(&shortcut)?);
    let result = cli(home)
        .args(["restore", "--game", "shadow", "--game-path"])
        .arg(&alias)
        .output()?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let restored: serde_json::Value = serde_json::from_slice(&fs::read(&profile)?)?;
    assert_eq!(restored["EnabledMods"], serde_json::json!([]));

    // Start with a manager-only index. Remove the managed profile in the
    // manager, then block restoration of the index by making its folder read-only.
    use std::os::unix::fs::PermissionsExt;
    let profiles = game.join("mods/.modloader/profiles");
    let lower = profiles.join("profiles.json");
    let upper = profiles.join("Profiles.json");
    let backup = profiles.join(".adventure-mods-activation");
    fs::rename(&lower, &upper)?;
    deck();
    let next = br#"{"ProfilesList":[{"Filename":"New.json"}]}"#;
    let personal = br#"{"EnabledMods":["Personal"]}"#;
    fs::write(profiles.join("New.json"), personal)?;
    fs::write(&lower, next)?;
    fs::remove_file(&profile)?;
    let restore = || {
        cli(home)
            .args(["restore", "--game", "shadow", "--game-path"])
            .arg(&alias)
            .output()
    };
    fs::set_permissions(&profiles, fs::Permissions::from_mode(0o555))?;
    let failed = restore();
    fs::set_permissions(&profiles, fs::Permissions::from_mode(0o755))?;
    assert!(!failed?.status.success());
    assert!(backup.is_file());
    assert_eq!(fs::read(&lower)?, next);
    assert!(!upper.exists());
    let result = restore()?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(fs::read(&upper)?, next);
    assert!(!lower.exists());
    assert!(!backup.exists());
    assert_eq!(fs::read(profiles.join("New.json"))?, personal);
    assert_eq!(first, fs::read(&shortcut)?);
    assert_eq!(fs::read(game.join("ShadowRecomp"))?, b"\x7fELF");
    assert!(!game.join("Launcher.exe").exists());
    assert!(game.join("mods/Remastered Flashbacks/image.txd").is_file());
    Ok(())
}

fn dummy_steam(root: &Path) -> anyhow::Result<()> {
    use std::fs;
    fs::create_dir_all(root.join("userdata/21"))?;
    fs::create_dir_all(root.join("config"))?;
    fs::write(root.join("config/config.vdf"), r#""InstallConfigStore" {}"#)?;
    let bin = root.join("steamapps/common/Proton 10.0/files/bin");
    fs::create_dir_all(&bin)?;
    fs::write(bin.join("wine64"), "fixture")?;
    Ok(())
}

#[test]
fn shadow_refuses_ambiguous_accounts_before_creating_a_prefix() -> anyhow::Result<()> {
    use std::fs;
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let game = home.join("Games/ShadowRecomp");
    let steam = home.join(".local/share/Steam");
    dummy_steam(&steam)?;
    fs::create_dir_all(steam.join("userdata/22"))?;
    fs::create_dir_all(&game)?;
    fs::write(game.join("ShadowRecomp"), b"\x7fELF")?;
    let run = || {
        cli(home)
            .args([
                "setup", "--game", "shadow", "--mods", "none", "--width", "1280", "--height", "800",
            ])
            .env(
                "ADVENTURE_MODS_URL_DOTNET_RUNTIME_8",
                "http://127.0.0.1:1/missing",
            )
            .output()
    };
    let result = run()?;
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(
        !result.status.success() && error.contains("active Steam account"),
        "{error}"
    );
    assert!(!game.join(".adventure-mods").exists());
    assert!(!steam.join("steamapps/compatdata").exists());
    assert!(!steam.join("userdata/21/config").exists());
    Ok(())
}

#[test]
fn shadow_skips_stale_clients_and_asks_before_choosing_between_accounts() -> anyhow::Result<()> {
    use std::fs;
    let home = tempfile::tempdir()?;
    let game = home.path().join("Games/ShadowRecomp");
    fs::create_dir_all(&game)?;
    fs::write(game.join("ShadowRecomp"), b"\x7fELF")?;
    let first = home.path().join(".steam/steam");
    let second = home.path().join(".local/share/Steam");
    dummy_steam(&first)?;
    dummy_steam(&second)?;
    let run = || -> anyhow::Result<String> {
        let out = cli(home.path()).arg("detect").output()?;
        anyhow::ensure!(out.status.success(), "detection failed");
        Ok(String::from_utf8(out.stdout)?)
    };
    let both = run()?;
    assert!(both.contains("Choose Steam Folder"), "{both}");
    fs::remove_file(first.join("steamapps/common/Proton 10.0/files/bin/wine64"))?;
    let valid = run()?;
    assert!(valid.contains("Keep Steam closed"), "{valid}");
    fs::write(
        first.join("steamapps/common/Proton 10.0/files/bin/wine64"),
        "stub",
    )?;
    fs::create_dir_all(first.join("userdata/22"))?;
    let ambiguous = run()?;
    assert!(ambiguous.contains("Keep Steam closed"), "{ambiguous}");
    for client in [first, second] {
        assert!(!client.join("steamapps/compatdata").exists());
        assert!(!client.join("userdata/21/config").exists());
    }
    Ok(())
}

#[test]
fn shadow_unrecorded_executables_are_never_registered_on_a_failed_download() -> anyhow::Result<()> {
    use std::fs;
    let home = tempfile::tempdir()?;
    let steam = home.path().join(".local/share/Steam");
    let game = home.path().join("Games/ShadowRecomp");
    let manager = game.join(".adventure-mods/manager/SAModManager.exe");
    dummy_steam(&steam)?;
    fs::create_dir_all(manager.parent().expect("folder"))?;
    fs::write(game.join("ShadowRecomp"), b"\x7fELF")?;
    fs::write(&manager, b"other file")?;
    let fixture = support::steam_fixture::create_sa2_fixture();
    let server = support::http_server::TestServer::start(std::collections::HashMap::from([(
        "/runtime",
        support::http_server::Response::Ok {
            content_type: "application/octet-stream",
            body: "dotnet",
        },
    )]));
    let mut cmd = cli(home.path());
    cmd.args([
        "setup", "--game", "shadow", "--mods", "none", "--width", "1280", "--height", "800",
    ])
    .env("ADVENTURE_MODS_7ZZ", &fixture.fake_7zz)
    .env("ADVENTURE_MODS_URL_SA_MOD_MANAGER", server.url("/missing"));
    for major in ["8", "10"] {
        for key in ["RUNTIME", "DESKTOP"] {
            cmd.env(
                format!("ADVENTURE_MODS_URL_DOTNET_{key}_{major}"),
                server.url("/runtime"),
            );
        }
    }
    let out = cmd.output()?;
    assert!(
        !out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("missing"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read(&manager)?, b"other file");
    assert!(!steam.join("userdata/21/config/shortcuts.vdf").exists());
    Ok(())
}

#[test]
fn shadow_cli_needs_explicit_confirmation_for_unverified_flatpak_steam_access() -> anyhow::Result<()>
{
    use std::fs;
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let game = home.join("Games/ShadowRecomp");
    let steam = home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam");
    dummy_steam(&steam)?;
    fs::create_dir_all(&game)?;
    fs::write(game.join("ShadowRecomp"), b"\x7fELF")?;
    let mut cmd = cli(home);
    cmd.args([
        "setup", "--game", "shadow", "--width", "1280", "--height", "800", "--mods", "none",
    ])
    .env("PATH", home)
    .env(
        "ADVENTURE_MODS_URL_DOTNET_RELEASES_8",
        "http://127.0.0.1:1/no",
    )
    .env(
        "ADVENTURE_MODS_URL_DOTNET_RELEASES_10",
        "http://127.0.0.1:1/no",
    )
    .env(
        "ADVENTURE_MODS_URL_DOTNET_RUNTIME_8",
        "http://127.0.0.1:1/no",
    );
    let refused = cmd.output()?;
    let error = String::from_utf8(refused.stderr)?;
    assert!(
        !refused.status.success() && error.contains("--steam-access-confirmed"),
        "{error}"
    );
    assert!(String::from_utf8(refused.stdout)?.contains("Flatseal"));
    assert!(!steam.join("steamapps/compatdata").exists());
    let accepted = cmd.arg("--steam-access-confirmed").output()?;
    assert!(!accepted.status.success());
    assert!(
        steam.join("steamapps/compatdata").exists(),
        "{}",
        String::from_utf8(accepted.stderr)?
    );
    Ok(())
}
