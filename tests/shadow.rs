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
fn shadow_setup_uses_a_separate_manager_prefix_and_the_deck_archive() -> anyhow::Result<()> {
    use std::{collections::HashMap, fs};
    use support::http_server::{Response, TestServer};

    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let steam = home.join(".local/share/Steam");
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
    let fixture = support::steam_fixture::create_sa2_fixture();
    let flashbacks = fixture
        .extract_root
        .join("deck/Remastered Flashbacks 16x10");
    fs::create_dir_all(&flashbacks)?;
    fs::write(flashbacks.join("mod.ini"), "Name=Flashbacks\nVersion=1.0\n")?;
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
    let run = || {
        let mut command = cli(home);
        command
            .args([
                "setup",
                "--game",
                "shadow",
                "--mods",
                "remastered-flashbacks",
                "--width",
                "1280",
                "--height",
                "800",
                "--game-path",
            ])
            .arg(&game)
            .env("ADVENTURE_MODS_7ZZ", &fixture.fake_7zz)
            .env("ADVENTURE_MODS_URL_SA_MOD_MANAGER", server.url("/manager"))
            .env(
                "ADVENTURE_MODS_GAMEBANANA_API_BASE",
                server.url("/catalog?fields=Files"),
            )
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
        let result = command.output().expect("run setup");
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    };
    run();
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
    run();
    assert_eq!(first, fs::read(&shortcut)?);
    let result = cli(home)
        .args(["restore", "--game", "shadow", "--game-path"])
        .arg(&game)
        .output()?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    if profile.exists() {
        let restored: serde_json::Value = serde_json::from_slice(&fs::read(&profile)?)?;
        assert_eq!(restored["EnabledMods"], serde_json::json!([]));
    }
    assert_eq!(fs::read(game.join("ShadowRecomp"))?, b"\x7fELF");
    assert!(!game.join("Launcher.exe").exists());
    assert!(game.join("mods/Remastered Flashbacks/image.txd").is_file());
    Ok(())
}
