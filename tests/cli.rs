mod support;

use std::collections::HashMap;
use std::io::Write;
use std::process::{Command, Output, Stdio};

use adventure_mods::cli::{Cli, run_with_io};
use adventure_mods::path_display::display_path;
use adventure_mods::setup::common::ModSource;
use adventure_mods::setup::{sa2, sadx};
use clap::Parser;

use support::http_server::{Response, TestServer};
use support::scripts;
use support::steam_fixture::{SteamFixture, create_sa2_fixture, create_sadx_fixture};
use support::{EnvGuard, env_lock, leak_str};

/// A command for a test that runs the CLI. `program` is the app, or `script`
/// when the app needs a terminal. If the app opens its window instead of
/// running the command, the window closes after one frame. Without this, the
/// test would wait forever wherever a display exists, as under Xvfb. The
/// settings folder is a scratch one, so such a window cannot save its size
/// over the real settings of whoever runs the tests.
fn cli_command(program: &str) -> Command {
    let mut command = Command::new(program);
    command
        .env("ADVENTURE_MODS_QUIT_AFTER_FIRST_FRAME", "1")
        .env(
            "XDG_CONFIG_HOME",
            concat!(env!("CARGO_TARGET_TMPDIR"), "/cli-config"),
        );
    command
}

fn add_fake_mod_archive(
    extract_root: &std::path::Path,
    key: &str,
    dir_name: Option<&str>,
    fallback_name: &str,
) {
    let root = extract_root.join(key);
    let top_level = root.join(dir_name.unwrap_or(fallback_name));
    std::fs::create_dir_all(&top_level).unwrap();
    std::fs::write(top_level.join("mod.ini"), format!("Name={fallback_name}")).unwrap();
    std::fs::write(top_level.join("asset.txt"), key).unwrap();
}

fn seed_sa2_all_mod_routes(
    routes: &mut HashMap<&'static str, Response>,
    extract_root: &std::path::Path,
) {
    for (index, mod_entry) in sa2::RECOMMENDED_MODS.iter().enumerate() {
        let key = format!("sa2-all-{index}");
        add_fake_mod_archive(extract_root, &key, mod_entry.dir_name, mod_entry.name);

        match mod_entry.source {
            ModSource::GameBananaItem { item_id, .. } => {
                let file_path = leak_str(format!("/files/{key}.7z"));
                let body = leak_str(key.clone());
                routes.insert(
                    file_path,
                    Response::Ok {
                        content_type: "application/octet-stream",
                        body,
                    },
                );
                // The fake API resolves item_id to a distinct file_id via TestServer::fake_file_id_for.
                let dl_path = leak_str(format!("/dl/{}", TestServer::fake_file_id_for(item_id)));
                routes.insert(dl_path, Response::Redirect(file_path));
            }
            ModSource::DirectUrl { url } => {
                let filename = url.rsplit('/').next().unwrap_or("mod.7z");
                let file_path = leak_str(format!("/dcmods/{filename}"));
                let body = leak_str(key.clone());
                routes.insert(
                    file_path,
                    Response::Ok {
                        content_type: "application/octet-stream",
                        body,
                    },
                );
            }
        }
    }
}

fn seed_sadx_preset_routes(
    routes: &mut HashMap<&'static str, Response>,
    extract_root: &std::path::Path,
    preset_name: &str,
) {
    let preset = sadx::PRESETS
        .iter()
        .find(|preset| preset.name == preset_name)
        .unwrap();

    for mod_name in preset.mod_names {
        let mod_entry = sadx::RECOMMENDED_MODS
            .iter()
            .find(|entry| entry.name == *mod_name)
            .unwrap();
        let key = format!("sadx-{}", mod_name.to_lowercase().replace([' ', ':'], "-"));
        add_fake_mod_archive(extract_root, &key, mod_entry.dir_name, mod_entry.name);

        match mod_entry.source {
            ModSource::GameBananaItem { item_id, .. } => {
                let file_path = leak_str(format!("/files/{key}.7z"));
                let body = leak_str(key.clone());
                routes.insert(
                    file_path,
                    Response::Ok {
                        content_type: "application/octet-stream",
                        body,
                    },
                );
                let dl_path = leak_str(format!("/dl/{}", TestServer::fake_file_id_for(item_id)));
                routes.insert(dl_path, Response::Redirect(file_path));
            }
            ModSource::DirectUrl { url } => {
                let filename = url.rsplit('/').next().unwrap();
                let dcmods_path = leak_str(format!("/dcmods/{filename}"));
                let body = leak_str(key.clone());
                routes.insert(
                    dcmods_path,
                    Response::Ok {
                        content_type: "application/octet-stream",
                        body,
                    },
                );
            }
        }
    }
}

#[test]
fn detect_rejects_malformed_explicit_vdf() {
    let tmp = tempfile::tempdir().unwrap();
    let vdf_path = tmp.path().join("libraryfolders.vdf");
    std::fs::write(&vdf_path, "not valid vdf").unwrap();

    let cli = Cli::parse_from([
        "adventure-mods",
        "detect",
        "--libraryfolders-vdf",
        vdf_path.to_str().unwrap(),
    ]);
    let mut output = Vec::new();

    let result = run_with_io(cli, false, &mut output);

    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("Failed to parse"));
}

#[test]
fn detect_reports_inaccessible_libraries_from_explicit_vdf() {
    let fixture = create_sadx_fixture();
    let tmp = tempfile::tempdir().unwrap();
    let missing_library = tmp.path().join("MissingSteamLibrary");
    let vdf_path = tmp.path().join("libraryfolders.vdf");

    std::fs::write(
        &vdf_path,
        format!(
            "\"libraryfolders\"\n{{\n    \"0\"\n    {{\n        \"path\"\t\"{}\"\n        \"apps\"\n        {{\n            \"71250\"\t\"0\"\n        }}\n    }}\n    \"1\"\n    {{\n        \"path\"\t\"{}\"\n        \"apps\"\n        {{\n            \"71250\"\t\"0\"\n        }}\n    }}\n}}\n",
            fixture
                .libraryfolders_vdf
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .display(),
            missing_library.display(),
        ),
    )
    .unwrap();

    let cli = Cli::parse_from([
        "adventure-mods",
        "detect",
        "--libraryfolders-vdf",
        vdf_path.to_str().unwrap(),
    ]);
    let mut output = Vec::new();

    run_with_io(cli, false, &mut output).unwrap();

    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("Detected games:"));
    assert!(output.contains("Inaccessible Steam libraries:"));
    assert!(output.contains(&display_path(&missing_library)));
}

/// Steam's library list can still name a library the game moved out of, and
/// skip the one it's in. The app manifest says where it really is.
#[test]
fn detect_finds_games_steam_moved_despite_a_stale_library_list() {
    let tmp = tempfile::tempdir().unwrap();
    let steam = tmp.path().join("Steam");
    let deleted_library = tmp.path().join("DeletedSteamLibrary");
    let mut game_paths = vec![];
    for (app_id, install_dir, executable) in [
        ("71250", "Sonic Adventure DX", "Sonic Adventure DX.exe"),
        ("213610", "Sonic Adventure 2", "sonic2app.exe"),
    ] {
        let game = steam.join("steamapps/common").join(install_dir);
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(game.join(executable), "").unwrap();
        std::fs::write(
            steam.join(format!("steamapps/appmanifest_{app_id}.acf")),
            format!("\"AppState\" {{ \"appid\" \"{app_id}\" }}"),
        )
        .unwrap();
        game_paths.push(game);
    }
    let vdf_path = steam.join("steamapps/libraryfolders.vdf");
    std::fs::write(
        &vdf_path,
        format!(
            "\"libraryfolders\"\n{{\n    \"0\" {{ \"path\" \"{}\" \"apps\" {{ }} }}\n    \"1\" {{ \"path\" \"{}\" \"apps\" {{ \"71250\" \"0\" }} }}\n}}\n",
            steam.display(),
            deleted_library.display(),
        ),
    )
    .unwrap();

    let cli = Cli::parse_from([
        "adventure-mods",
        "detect",
        "--libraryfolders-vdf",
        vdf_path.to_str().unwrap(),
    ]);
    let mut output = Vec::new();

    run_with_io(cli, false, &mut output).unwrap();

    let output = String::from_utf8(output).unwrap();
    for game in &game_paths {
        assert!(output.contains(&display_path(game)), "{output}");
    }
    assert!(!output.contains("Inaccessible"), "{output}");
}

#[test]
fn detect_reports_games_from_explicit_vdf() {
    let fixture = create_sadx_fixture();
    let cli = Cli::parse_from([
        "adventure-mods",
        "detect",
        "--libraryfolders-vdf",
        fixture.libraryfolders_vdf.to_str().unwrap(),
    ]);
    let mut output = Vec::new();

    run_with_io(cli, false, &mut output).unwrap();

    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("Sonic Adventure DX"));
    assert!(output.contains(&display_path(&fixture.game_path)));
    // What the Proton check found, so a bug report shows it.
    assert!(
        output.contains("Sonic Adventure DX is set to use TestProton"),
        "{output}"
    );
}

#[test]
fn list_mods_reports_presets_and_mods() {
    let cli = Cli::parse_from(["adventure-mods", "list-mods", "--game", "sadx"]);
    let mut output = Vec::new();

    run_with_io(cli, false, &mut output).unwrap();

    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("DX Enhanced"));
    assert!(output.contains("Dreamcast Restoration"));
    assert!(output.contains("Dreamcast Conversion"));
    assert!(output.contains("dreamcast-conversion"));
}

#[test]
fn setup_rejects_unknown_preset() {
    let fixture = create_sadx_fixture();
    let cli = Cli::parse_from([
        "adventure-mods",
        "setup",
        "--game",
        "sadx",
        "--game-path",
        fixture.game_path.to_str().unwrap(),
        "--preset",
        "Nope",
    ]);
    let mut output = Vec::new();

    let result = run_with_io(cli, false, &mut output);

    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("Unknown preset"));
}

#[test]
fn plain_setup_output_starts_with_the_version_and_has_no_banner_art() {
    let fixture = create_sadx_fixture();
    let cli = Cli::parse_from([
        "adventure-mods",
        "setup",
        "--game",
        "sadx",
        "--game-path",
        fixture.game_path.to_str().unwrap(),
        "--preset",
        "Nope",
    ]);
    let mut output = Vec::new();

    let result = run_with_io(cli, false, &mut output);

    assert!(result.is_err());
    // The art is for a color terminal: a pipe or a log file gets one line.
    assert_eq!(
        String::from_utf8(output).unwrap(),
        format!("Adventure Mods v{}\n\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn setup_names_an_unknown_game_before_it_scans_steam() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("libraryfolders.vdf");
    let cli = Cli::parse_from([
        "adventure-mods",
        "setup",
        "--game",
        "nope",
        "--libraryfolders-vdf",
        missing.to_str().unwrap(),
    ]);
    let mut output = Vec::new();

    let error = run_with_io(cli, false, &mut output).unwrap_err();

    // A scan would fail first, on the missing library file.
    assert!(
        error.to_string().contains("Unknown game 'nope'"),
        "{error:#}"
    );
}

#[test]
fn setup_rejects_human_readable_mod_names_with_whitespace() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let _env_lock = env_lock();
    let fixture = create_sa2_fixture();
    let server = TestServer::start(HashMap::from([
        (
            "/samodmanager.zip",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "samodmanager",
            },
        ),
        (
            "/sa2-loader.7z",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "sa2-loader",
            },
        ),
        (
            "/dotnet.zip",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "dotnet",
            },
        ),
        (
            "/dcmods/sa2-render-fix.7z",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "render-fix",
            },
        ),
        (
            "/files/hd-gui.7z",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "hd-gui",
            },
        ),
        ("/dl/331711", Response::Redirect("/files/hd-gui.7z")),
    ]));

    let _env = EnvGuard::set(&[
        (
            "ADVENTURE_MODS_URL_SA_MOD_MANAGER",
            server.url("/samodmanager.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_SA2_MOD_LOADER",
            server.url("/sa2-loader.7z"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_API_BASE",
            server.gamebanana_api_base(),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_DL_BASE",
            server.gamebanana_dl_base(),
        ),
        (
            "ADVENTURE_MODS_DIRECT_URL_BASE_OVERRIDE",
            server.url("/dcmods/"),
        ),
        ("ADVENTURE_MODS_7ZZ", fixture.fake_7zz.display().to_string()),
    ]);

    let cli = Cli::parse_from([
        "adventure-mods",
        "setup",
        "--game",
        "sa2",
        "--game-path",
        fixture.game_path.to_str().unwrap(),
        "--mods",
        " SA2 Render Fix , hd gui: sa2 edition ",
    ]);
    let mut output = Vec::new();

    let result = run_with_io(cli, false, &mut output);

    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("Unknown mod slug"));
}

#[test]
fn setup_installs_all_recommended_sa2_mods_from_cli_flag() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let _env_lock = env_lock();
    let fixture = create_sa2_fixture();

    let mut routes = HashMap::from([
        (
            "/samodmanager.zip",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "samodmanager",
            },
        ),
        (
            "/sa2-loader.7z",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "sa2-loader",
            },
        ),
        (
            "/dotnet.zip",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "dotnet",
            },
        ),
    ]);
    seed_sa2_all_mod_routes(&mut routes, &fixture.extract_root);
    let server = TestServer::start(routes);

    let _env = EnvGuard::set(&[
        (
            "ADVENTURE_MODS_URL_SA_MOD_MANAGER",
            server.url("/samodmanager.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_SA2_MOD_LOADER",
            server.url("/sa2-loader.7z"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_API_BASE",
            server.gamebanana_api_base(),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_DL_BASE",
            server.gamebanana_dl_base(),
        ),
        (
            "ADVENTURE_MODS_DIRECT_URL_BASE_OVERRIDE",
            server.url("/dcmods/"),
        ),
        ("ADVENTURE_MODS_7ZZ", fixture.fake_7zz.display().to_string()),
    ]);

    let cli = Cli::parse_from([
        "adventure-mods",
        "setup",
        "--game",
        "sa2",
        "--game-path",
        fixture.game_path.to_str().unwrap(),
        "--all-mods",
    ]);
    let mut output = Vec::new();

    run_with_io(cli, false, &mut output).unwrap();

    for mod_entry in sa2::RECOMMENDED_MODS {
        let dir = mod_entry.dir_name.unwrap_or(mod_entry.name);
        assert!(
            fixture
                .game_path
                .join("mods")
                .join(dir)
                .join("mod.ini")
                .is_file()
        );
    }
}

#[test]
fn setup_installs_sadx_preset_from_cli_flag() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let _env_lock = env_lock();
    let fixture = create_sadx_fixture();

    let mut routes = HashMap::from([
        (
            "/samodmanager.zip",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "samodmanager",
            },
        ),
        (
            "/sadx-loader.7z",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "sadx-loader",
            },
        ),
        (
            "/dotnet.zip",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "dotnet",
            },
        ),
        (
            "/steam_tools.7z",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "steam-tools",
            },
        ),
    ]);
    seed_sadx_preset_routes(&mut routes, &fixture.extract_root, "DX Enhanced");
    let server = TestServer::start(routes);

    let _env = EnvGuard::set(&[
        (
            "ADVENTURE_MODS_URL_SA_MOD_MANAGER",
            server.url("/samodmanager.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_SADX_MOD_LOADER",
            server.url("/sadx-loader.7z"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_SADX_STEAM_TOOLS",
            server.url("/steam_tools.7z"),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_API_BASE",
            server.gamebanana_api_base(),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_DL_BASE",
            server.gamebanana_dl_base(),
        ),
        ("ADVENTURE_MODS_DCMODS_BASE_URL", server.url("/dcmods/")),
        (
            "ADVENTURE_MODS_DIRECT_URL_BASE_OVERRIDE",
            server.url("/dcmods/"),
        ),
        ("ADVENTURE_MODS_7ZZ", fixture.fake_7zz.display().to_string()),
        (
            "ADVENTURE_MODS_HPATCHZ",
            fixture.fake_hpatchz.display().to_string(),
        ),
    ]);

    let cli = Cli::parse_from([
        "adventure-mods",
        "setup",
        "--game",
        "sadx",
        "--game-path",
        fixture.game_path.to_str().unwrap(),
        "--preset",
        "DX Enhanced",
    ]);
    let mut output = Vec::new();

    run_with_io(cli, false, &mut output).unwrap();

    let preset = sadx::PRESETS
        .iter()
        .find(|preset| preset.name == "DX Enhanced")
        .unwrap();
    for mod_name in preset.mod_names {
        let mod_entry = sadx::RECOMMENDED_MODS
            .iter()
            .find(|entry| entry.name == *mod_name)
            .unwrap();
        let dir = mod_entry.dir_name.unwrap_or(mod_entry.name);
        assert!(
            fixture
                .game_path
                .join("mods")
                .join(dir)
                .join("mod.ini")
                .is_file()
        );
    }
}

#[test]
fn setup_surfaces_mod_download_failures() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let _env_lock = env_lock();
    let fixture = create_sa2_fixture();
    let server = TestServer::start(HashMap::from([
        (
            "/samodmanager.zip",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "samodmanager",
            },
        ),
        (
            "/sa2-loader.7z",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "sa2-loader",
            },
        ),
        (
            "/dotnet.zip",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "dotnet",
            },
        ),
    ]));

    let _env = EnvGuard::set(&[
        (
            "ADVENTURE_MODS_URL_SA_MOD_MANAGER",
            server.url("/samodmanager.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_SA2_MOD_LOADER",
            server.url("/sa2-loader.7z"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_API_BASE",
            server.gamebanana_api_base(),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_DL_BASE",
            server.gamebanana_dl_base(),
        ),
        (
            "ADVENTURE_MODS_DIRECT_URL_BASE_OVERRIDE",
            server.url("/dcmods/"),
        ),
        ("ADVENTURE_MODS_7ZZ", fixture.fake_7zz.display().to_string()),
    ]);

    let cli = Cli::parse_from([
        "adventure-mods",
        "setup",
        "--game",
        "sa2",
        "--game-path",
        fixture.game_path.to_str().unwrap(),
        "--mods",
        "sa2-render-fix",
    ]);
    let mut output = Vec::new();

    let result = run_with_io(cli, false, &mut output);

    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("HTTP error 404"));
}

#[test]
fn setup_surfaces_archive_extraction_failures() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let _env_lock = env_lock();
    let fixture = create_sa2_fixture();
    scripts::install_fake_7zz_failing_all_but_dotnet(&fixture.fake_7zz, &fixture.extract_root);

    let server = TestServer::start(HashMap::from([
        (
            "/samodmanager.zip",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "samodmanager",
            },
        ),
        (
            "/sa2-loader.7z",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "sa2-loader",
            },
        ),
        (
            "/dotnet.zip",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "dotnet",
            },
        ),
        (
            "/dcmods/sa2-render-fix.7z",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "render-fix",
            },
        ),
    ]));

    let _env = EnvGuard::set(&[
        (
            "ADVENTURE_MODS_URL_SA_MOD_MANAGER",
            server.url("/samodmanager.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_SA2_MOD_LOADER",
            server.url("/sa2-loader.7z"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_API_BASE",
            server.gamebanana_api_base(),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_DL_BASE",
            server.gamebanana_dl_base(),
        ),
        (
            "ADVENTURE_MODS_DIRECT_URL_BASE_OVERRIDE",
            server.url("/dcmods/"),
        ),
        ("ADVENTURE_MODS_7ZZ", fixture.fake_7zz.display().to_string()),
    ]);

    let cli = Cli::parse_from([
        "adventure-mods",
        "setup",
        "--game",
        "sa2",
        "--game-path",
        fixture.game_path.to_str().unwrap(),
        "--mods",
        "sa2-render-fix",
    ]);
    let mut output = Vec::new();

    let result = run_with_io(cli, false, &mut output);

    assert!(result.is_err());
    let message = result.unwrap_err().to_string();
    assert!(message.contains("Failed to extract") || message.contains("extract"));
}

#[test]
fn cli_setup_errors_start_on_new_line_after_progress_output() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let _env_lock = env_lock();
    let fixture = create_sa2_fixture();
    scripts::install_fake_7zz_failing_all_but_dotnet(&fixture.fake_7zz, &fixture.extract_root);

    let server = TestServer::start(HashMap::from([
        (
            "/samodmanager.zip",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "samodmanager",
            },
        ),
        (
            "/sa2-loader.7z",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "sa2-loader",
            },
        ),
        (
            "/dotnet.zip",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "dotnet",
            },
        ),
        (
            "/dcmods/sa2-render-fix.7z",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "render-fix",
            },
        ),
    ]));

    let _env = EnvGuard::set(&[
        (
            "ADVENTURE_MODS_URL_SA_MOD_MANAGER",
            server.url("/samodmanager.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_SA2_MOD_LOADER",
            server.url("/sa2-loader.7z"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_API_BASE",
            server.gamebanana_api_base(),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_DL_BASE",
            server.gamebanana_dl_base(),
        ),
        (
            "ADVENTURE_MODS_DIRECT_URL_BASE_OVERRIDE",
            server.url("/dcmods/"),
        ),
        ("ADVENTURE_MODS_7ZZ", fixture.fake_7zz.display().to_string()),
    ]);

    let binary = env!("CARGO_BIN_EXE_adventure-mods");
    let output = cli_command(binary)
        .args([
            "setup",
            "--game",
            "sa2",
            "--game-path",
            fixture.game_path.to_str().unwrap(),
            "--mods",
            "sa2-render-fix",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();

    assert!(!output.status.success());

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("\nArchive extraction failed"),
        "stderr was: {stderr:?}"
    );
    assert!(!stderr.contains('\r'), "stderr was: {stderr:?}");
}

#[test]
fn interactive_setup_can_be_cancelled_via_tty() {
    let script = match Command::new("script").arg("--version").output() {
        Ok(_) => "script",
        Err(_) => return,
    };

    let fixture = create_sa2_fixture();
    let binary = env!("CARGO_BIN_EXE_adventure-mods");
    let command = format!(
        "\"{}\" setup --game sa2 --game-path \"{}\"",
        binary,
        fixture.game_path.display()
    );

    let mut child = cli_command(script)
        .args(["-qfec", &command, "/dev/null"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // setup mode, subtitle language, voice language, then cancel confirm
    child.stdin.take().unwrap().write_all(b"\n\n\nn\n").unwrap();
    let output = child.wait_with_output().unwrap();

    assert!(!output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stdout.contains("Choose setup mode") || stderr.contains("Choose setup mode"));
    assert!(stdout.contains("Setup cancelled") || stderr.contains("Setup cancelled"));
}

#[test]
fn interactive_sa2_setup_completes_via_tty() {
    let script = match Command::new("script").arg("--version").output() {
        Ok(_) => "script",
        Err(_) => return,
    };

    let _ = rustls::crypto::ring::default_provider().install_default();
    let _env_lock = env_lock();
    let fixture = create_sa2_fixture();

    let mut routes = HashMap::from([
        (
            "/samodmanager.zip",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "samodmanager",
            },
        ),
        (
            "/sa2-loader.7z",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "sa2-loader",
            },
        ),
        (
            "/dotnet.zip",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "dotnet",
            },
        ),
    ]);
    seed_sa2_all_mod_routes(&mut routes, &fixture.extract_root);
    let server = TestServer::start(routes);

    let _env = EnvGuard::set(&[
        (
            "ADVENTURE_MODS_URL_SA_MOD_MANAGER",
            server.url("/samodmanager.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_SA2_MOD_LOADER",
            server.url("/sa2-loader.7z"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_API_BASE",
            server.gamebanana_api_base(),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_DL_BASE",
            server.gamebanana_dl_base(),
        ),
        (
            "ADVENTURE_MODS_DIRECT_URL_BASE_OVERRIDE",
            server.url("/dcmods/"),
        ),
        ("ADVENTURE_MODS_7ZZ", fixture.fake_7zz.display().to_string()),
    ]);

    let binary = env!("CARGO_BIN_EXE_adventure-mods");
    let command = format!(
        "\"{}\" setup --game sa2 --game-path \"{}\"",
        binary,
        fixture.game_path.display()
    );

    let mut child = cli_command(script)
        .args(["-qfec", &command, "/dev/null"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // setup mode, subtitle language, voice language, then proceed confirm
    child.stdin.take().unwrap().write_all(b"\n\n\ny\n").unwrap();
    let output = child.wait_with_output().unwrap();

    assert!(output.status.success());
    assert!(
        fixture
            .game_path
            .join("mods/sa2-render-fix/mod.ini")
            .is_file()
    );
    assert!(
        fixture
            .game_path
            .join("mods/HD GUI for SA2/mod.ini")
            .is_file()
    );
}

#[test]
fn interactive_sadx_preset_setup_completes_via_tty() {
    let script = match Command::new("script").arg("--version").output() {
        Ok(_) => "script",
        Err(_) => return,
    };

    let _ = rustls::crypto::ring::default_provider().install_default();
    let _env_lock = env_lock();
    let fixture = create_sadx_fixture();

    let mut routes = HashMap::from([
        (
            "/samodmanager.zip",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "samodmanager",
            },
        ),
        (
            "/sadx-loader.7z",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "sadx-loader",
            },
        ),
        (
            "/dotnet.zip",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "dotnet",
            },
        ),
        (
            "/steam_tools.7z",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "steam-tools",
            },
        ),
    ]);
    seed_sadx_preset_routes(&mut routes, &fixture.extract_root, "DX Enhanced");
    let server = TestServer::start(routes);

    let _env = EnvGuard::set(&[
        (
            "ADVENTURE_MODS_URL_SA_MOD_MANAGER",
            server.url("/samodmanager.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_SADX_MOD_LOADER",
            server.url("/sadx-loader.7z"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_SADX_STEAM_TOOLS",
            server.url("/steam_tools.7z"),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_API_BASE",
            server.gamebanana_api_base(),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_DL_BASE",
            server.gamebanana_dl_base(),
        ),
        (
            "ADVENTURE_MODS_DIRECT_URL_BASE_OVERRIDE",
            server.url("/dcmods/"),
        ),
        ("ADVENTURE_MODS_7ZZ", fixture.fake_7zz.display().to_string()),
        (
            "ADVENTURE_MODS_HPATCHZ",
            fixture.fake_hpatchz.display().to_string(),
        ),
    ]);

    let binary = env!("CARGO_BIN_EXE_adventure-mods");
    let command = format!(
        "\"{}\" setup --game sadx --game-path \"{}\"",
        binary,
        fixture.game_path.display()
    );

    let mut child = cli_command(script)
        .args(["-qfec", &command, "/dev/null"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // setup mode (preset), subtitle language, voice language, then proceed confirm
    child.stdin.take().unwrap().write_all(b"\n\n\ny\n").unwrap();
    let output = child.wait_with_output().unwrap();

    assert!(output.status.success());
    assert!(
        fixture
            .game_path
            .join("mods/DreamcastConversion/mod.ini")
            .is_file()
    );
    assert!(fixture.game_path.join("mods/SADXFE/mod.ini").is_file());
}

#[test]
fn setup_installs_selected_mods_from_cli_flags() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let _env_lock = env_lock();
    let fixture = create_sa2_fixture();

    // SA2 Render Fix: DirectUrl -> /dcmods/sa2-render-fix.7z
    add_fake_mod_archive(
        &fixture.extract_root,
        "render-fix",
        Some("sa2-render-fix"),
        "SA2 Render Fix",
    );
    // HD GUI for SA2: GameBananaItem { item_id: 33171 } -> fake API resolves to /dl/331711
    add_fake_mod_archive(
        &fixture.extract_root,
        "hd-gui",
        Some("HD GUI for SA2"),
        "HD GUI: SA2 Edition",
    );

    let server = TestServer::start(HashMap::from([
        (
            "/samodmanager.zip",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "samodmanager",
            },
        ),
        (
            "/sa2-loader.7z",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "sa2-loader",
            },
        ),
        (
            "/dotnet.zip",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "dotnet",
            },
        ),
        (
            "/dcmods/sa2-render-fix.7z",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "render-fix",
            },
        ),
        (
            "/files/hd-gui.7z",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "hd-gui",
            },
        ),
        ("/dl/331711", Response::Redirect("/files/hd-gui.7z")),
    ]));

    let _env = EnvGuard::set(&[
        (
            "ADVENTURE_MODS_URL_SA_MOD_MANAGER",
            server.url("/samodmanager.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_SA2_MOD_LOADER",
            server.url("/sa2-loader.7z"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_API_BASE",
            server.gamebanana_api_base(),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_DL_BASE",
            server.gamebanana_dl_base(),
        ),
        (
            "ADVENTURE_MODS_DIRECT_URL_BASE_OVERRIDE",
            server.url("/dcmods/"),
        ),
        ("ADVENTURE_MODS_7ZZ", fixture.fake_7zz.display().to_string()),
    ]);

    let cli = Cli::parse_from([
        "adventure-mods",
        "setup",
        "--game",
        "sa2",
        "--game-path",
        fixture.game_path.to_str().unwrap(),
        "--mods",
        "sa2-render-fix,hd-gui-sa2-edition",
        "--width",
        "1920",
        "--height",
        "1080",
    ]);
    let mut output = Vec::new();

    run_with_io(cli, false, &mut output).unwrap();

    let output = String::from_utf8(output).unwrap();

    assert!(fixture.game_path.join("Launcher.exe.bak").is_file());
    assert!(
        fixture
            .game_path
            .join("mods/.modloader/SA2ModLoader.dll")
            .is_file()
    );
    assert!(
        fixture
            .game_path
            .join("mods/sa2-render-fix/mod.ini")
            .is_file()
    );
    assert!(
        fixture
            .game_path
            .join("mods/HD GUI for SA2/mod.ini")
            .is_file()
    );
    assert!(output.contains("Step 1/3: Install .NET Runtime\nDone\n"));
    assert!(output.contains("Step 2/3: Install Mod Manager & Loader\nDone\n"));
    assert!(output.contains("Step 3/3: Install Mods"));
    assert!(output.contains("Installing: SA2 Render Fix"));
    // Mods download concurrently, so either one may finish first.
    assert!(output.contains("] Installed: SA2 Render Fix"));
    assert!(output.contains("] Installed: HD GUI: SA2 Edition"));
    assert!(output.contains("[1/2] Installed: "));
    assert!(output.contains("[2/2] Installed: "));
    assert!(output.contains("Saving mod settings"));
}

#[test]
fn setup_bails_without_mod_selection_in_noninteractive_mode() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let fixture = create_sa2_fixture();
    let cli = Cli::parse_from([
        "adventure-mods",
        "setup",
        "--game",
        "sa2",
        "--game-path",
        fixture.game_path.to_str().unwrap(),
    ]);
    let mut output = Vec::new();

    let result = run_with_io(cli, false, &mut output);
    assert!(result.is_err());
    let error = result.unwrap_err();
    assert!(error.to_string().contains("--all-mods"));
    assert!(error.to_string().contains("--preset"));
    assert!(error.to_string().contains("--mods"));
}

#[test]
fn setup_bails_without_game_in_noninteractive_mode() {
    let fixture = create_sa2_fixture();
    let cli = Cli::parse_from([
        "adventure-mods",
        "setup",
        "--all-mods",
        "--game-path",
        fixture.game_path.to_str().unwrap(),
    ]);
    let mut output = Vec::new();

    let result = run_with_io(cli, false, &mut output);
    assert!(result.is_err());
    let error = result.unwrap_err();
    assert!(error.to_string().contains("--game"));
}

#[test]
fn restore_command_puts_back_the_original_launcher() {
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path();
    std::fs::write(game.join("sonic2app.exe"), "game").unwrap();
    std::fs::write(game.join("Launcher.exe"), "manager").unwrap();
    std::fs::write(game.join("Launcher.exe.bak"), "launcher").unwrap();

    let cli = Cli::parse_from([
        "adventure-mods",
        "restore",
        "--game",
        "sa2",
        "--game-path",
        game.to_str().unwrap(),
    ]);
    let mut output = Vec::new();
    run_with_io(cli, false, &mut output).unwrap();
    let output = String::from_utf8(output).unwrap();

    assert_eq!(
        std::fs::read_to_string(game.join("Launcher.exe")).unwrap(),
        "launcher"
    );
    assert!(output.contains("Restored Launcher.exe"));
    assert!(output.contains("Restore complete!"));

    let cli = Cli::parse_from([
        "adventure-mods",
        "restore",
        "--game",
        "sa2",
        "--game-path",
        game.to_str().unwrap(),
    ]);
    let mut output = Vec::new();
    run_with_io(cli, false, &mut output).unwrap();
    assert!(
        String::from_utf8(output)
            .unwrap()
            .contains("Nothing to restore")
    );
}

#[test]
fn restore_command_keeps_asking_for_a_pending_steam_repair() {
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path();
    std::fs::write(game.join("Sonic Adventure DX.exe"), "game").unwrap();
    // An earlier restore removed sonic.exe but Steam has not verified yet.
    std::fs::write(game.join(".adventure-mods-steam-repair"), "").unwrap();

    let cli = Cli::parse_from([
        "adventure-mods",
        "restore",
        "--game",
        "sadx",
        "--game-path",
        game.to_str().unwrap(),
    ]);
    let mut output = Vec::new();
    run_with_io(cli, false, &mut output).unwrap();
    let output = String::from_utf8(output).unwrap();

    assert!(!output.contains("Nothing to restore"), "{output}");
    assert!(output.contains("steam://validate/71250"), "{output}");
}

/// Accepts output until `needle` has been written, then fails every write,
/// like a closed pipe partway through a report.
struct FailOnText {
    needle: &'static str,
    written: Vec<u8>,
}

fn fail_on(needle: &'static str) -> FailOnText {
    FailOnText {
        needle,
        written: Vec::new(),
    }
}

impl Write for FailOnText {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.written.extend_from_slice(buf);
        if String::from_utf8_lossy(&self.written).contains(self.needle) {
            return Err(std::io::Error::other("synthetic write failure"));
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn assert_write_failure(result: anyhow::Result<()>) {
    let error = result.expect_err("the failed write should end the command");
    assert!(
        error.to_string().contains("synthetic write failure"),
        "error was: {error:#}"
    );
}

/// Point every SA2 setup download at `server`.
fn sa2_download_env(server: &TestServer, fixture: &SteamFixture) -> EnvGuard {
    EnvGuard::set(&[
        (
            "ADVENTURE_MODS_URL_SA_MOD_MANAGER",
            server.url("/samodmanager.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_SA2_MOD_LOADER",
            server.url("/sa2-loader.7z"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_API_BASE",
            server.gamebanana_api_base(),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_DL_BASE",
            server.gamebanana_dl_base(),
        ),
        (
            "ADVENTURE_MODS_DIRECT_URL_BASE_OVERRIDE",
            server.url("/dcmods/"),
        ),
        ("ADVENTURE_MODS_7ZZ", fixture.fake_7zz.display().to_string()),
    ])
}

fn sa2_setup_command(fixture: &SteamFixture, extra: &[&str]) -> Cli {
    let mut args = vec![
        "adventure-mods",
        "setup",
        "--game",
        "sa2",
        "--game-path",
        fixture.game_path.to_str().unwrap(),
        "--mods",
        "sa2-render-fix",
        "--width",
        "1280",
        "--height",
        "720",
    ];
    args.extend_from_slice(extra);
    Cli::parse_from(args)
}

const FILE_RESPONSE: Response = Response::Ok {
    content_type: "application/octet-stream",
    body: "file",
};

/// A .NET zip the fake 7zz unpacks into a working runtime.
const DOTNET_RESPONSE: Response = Response::Ok {
    content_type: "application/octet-stream",
    body: "dotnet",
};

#[test]
fn cli_without_a_command_does_nothing() {
    let mut output = Vec::new();

    run_with_io(
        Cli::parse_from(["adventure-mods", "--no-color"]),
        false,
        &mut output,
    )
    .unwrap();

    assert!(output.is_empty());
}

#[test]
fn restore_stops_when_writing_the_report_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path();
    std::fs::write(game.join("Sonic Adventure DX.exe"), "game").unwrap();
    std::fs::write(game.join(".adventure-mods-steam-repair"), "").unwrap();
    let restore = || {
        Cli::parse_from([
            "adventure-mods",
            "restore",
            "--game",
            "sadx",
            "--game-path",
            game.to_str().unwrap(),
        ])
    };

    let mut heading = fail_on("Restoring Sonic Adventure DX");
    assert_write_failure(run_with_io(restore(), false, &mut heading));

    let mut verify = fail_on("Verify its files in Steam");
    assert_write_failure(run_with_io(restore(), false, &mut verify));
    // The report stops before claiming success.
    assert!(!String::from_utf8_lossy(&verify.written).contains("Restore complete!"));
}

#[test]
fn setup_rejects_unknown_subtitle_language_before_installing() {
    let fixture = create_sa2_fixture();
    let mut output = Vec::new();

    let error = run_with_io(
        sa2_setup_command(&fixture, &["--subtitle-language", "klingon"]),
        false,
        &mut output,
    )
    .unwrap_err();

    assert!(error.to_string().contains("klingon"), "{error:#}");
    assert!(!String::from_utf8(output).unwrap().contains("Setting up"));
    assert!(!fixture.game_path.join("SAManager.exe").exists());
}

#[test]
fn setup_stops_when_writing_the_plan_fails() {
    let fixture = create_sa2_fixture();
    let mut output = fail_on("Setting up Sonic Adventure 2");

    assert_write_failure(run_with_io(
        sa2_setup_command(&fixture, &[]),
        false,
        &mut output,
    ));
    assert!(!String::from_utf8_lossy(&output.written).contains("Step 1/"));
}

#[test]
fn setup_surfaces_runtime_install_failures() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let _env_lock = env_lock();
    let fixture = create_sa2_fixture();
    // No .NET installer is served.
    let server = TestServer::start(HashMap::from([
        ("/samodmanager.zip", FILE_RESPONSE),
        ("/sa2-loader.7z", FILE_RESPONSE),
        ("/dcmods/sa2-render-fix.7z", FILE_RESPONSE),
    ]));
    let _env = sa2_download_env(&server, &fixture);
    let mut output = Vec::new();

    let error = run_with_io(sa2_setup_command(&fixture, &[]), false, &mut output).unwrap_err();

    assert!(error.to_string().contains("HTTP error 404"), "{error:#}");
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("Step 1/"), "{output}");
    assert!(!output.contains("Done"), "{output}");
}

#[test]
fn setup_surfaces_mod_manager_install_failures() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let _env_lock = env_lock();
    let fixture = create_sa2_fixture();
    // The mod manager is not served.
    let server = TestServer::start(HashMap::from([
        ("/sa2-loader.7z", FILE_RESPONSE),
        ("/dotnet.zip", DOTNET_RESPONSE),
        ("/dcmods/sa2-render-fix.7z", FILE_RESPONSE),
    ]));
    let _env = sa2_download_env(&server, &fixture);
    let mut output = Vec::new();

    let error = run_with_io(sa2_setup_command(&fixture, &[]), false, &mut output).unwrap_err();

    assert!(error.to_string().contains("HTTP error 404"), "{error:#}");
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("Step 2/"), "{output}");
    assert!(!output.contains("Step 3/"), "{output}");
}

#[test]
fn setup_surfaces_steam_conversion_failures() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let _env_lock = env_lock();
    let fixture = create_sadx_fixture();
    // The Steam conversion tools are not served.
    let server = TestServer::start(HashMap::from([
        ("/samodmanager.zip", FILE_RESPONSE),
        ("/sadx-loader.7z", FILE_RESPONSE),
        ("/dotnet.zip", DOTNET_RESPONSE),
    ]));
    let _env = EnvGuard::set(&[
        (
            "ADVENTURE_MODS_URL_SA_MOD_MANAGER",
            server.url("/samodmanager.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_SADX_MOD_LOADER",
            server.url("/sadx-loader.7z"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_DESKTOP_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_10",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_DOTNET_RUNTIME_8",
            server.url("/dotnet.zip"),
        ),
        (
            "ADVENTURE_MODS_URL_SADX_STEAM_TOOLS",
            server.url("/steam_tools.7z"),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_API_BASE",
            server.gamebanana_api_base(),
        ),
        (
            "ADVENTURE_MODS_GAMEBANANA_DL_BASE",
            server.gamebanana_dl_base(),
        ),
        (
            "ADVENTURE_MODS_DIRECT_URL_BASE_OVERRIDE",
            server.url("/dcmods/"),
        ),
        ("ADVENTURE_MODS_7ZZ", fixture.fake_7zz.display().to_string()),
        (
            "ADVENTURE_MODS_HPATCHZ",
            fixture.fake_hpatchz.display().to_string(),
        ),
    ]);
    let cli = Cli::parse_from([
        "adventure-mods",
        "setup",
        "--game",
        "sadx",
        "--game-path",
        fixture.game_path.to_str().unwrap(),
        "--mods",
        sadx::RECOMMENDED_MODS[0].slug,
        "--width",
        "1280",
        "--height",
        "720",
    ]);
    let mut output = Vec::new();

    let error = run_with_io(cli, false, &mut output).unwrap_err();

    assert!(error.to_string().contains("HTTP error 404"), "{error:#}");
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("Step 2/"), "{output}");
    assert!(!output.contains("Step 3/"), "{output}");
}

#[test]
fn gui_launch_without_a_display_exits_with_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_adventure-mods"))
        .current_dir(tmp.path())
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env("XDG_RUNTIME_DIR", tmp.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Could not open the window"),
        "stderr was: {stderr}"
    );
}

/// `adventure-mods <args>` in the locale `vars` set.
fn run_in_locale(args: &[&str], vars: &[(&str, &str)]) -> Output {
    let mut command = cli_command(env!("CARGO_BIN_EXE_adventure-mods"));
    command.args(args).stdin(Stdio::null());
    for name in ["LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"] {
        command.env_remove(name);
    }
    command.envs(vars.iter().copied()).output().unwrap()
}

#[test]
fn the_cli_speaks_the_language_of_the_locale() {
    let output = run_in_locale(
        &["list-mods", "--game", "sa2"],
        &[("LC_ALL", "es_AR.UTF-8")],
    );

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Juego: Sonic Adventure 2"), "{stdout}");
    assert!(
        stdout.contains("Arregla muchos errores gráficos y recupera el aspecto de Dreamcast."),
        "{stdout}"
    );
}

#[test]
fn language_preferences_and_the_c_locale_pick_the_language() {
    let japanese = run_in_locale(
        &["restore", "--game", "nope"],
        &[("LANG", "de_DE.UTF-8"), ("LANGUAGE", "pt:ja")],
    );
    let stderr = String::from_utf8_lossy(&japanese.stderr);
    assert!(stderr.contains("不明なゲーム「nope」です。"), "{stderr}");

    for vars in [&[][..], &[("LC_ALL", "C"), ("LANGUAGE", "es")][..]] {
        let english = run_in_locale(&["restore", "--game", "nope"], vars);
        let stderr = String::from_utf8_lossy(&english.stderr);
        assert!(stderr.contains("Unknown game 'nope'"), "{vars:?}: {stderr}");
    }
}

/// Run `adventure-mods <args>` on a terminal through `script`, typing `input`.
/// Returns everything the terminal showed, or `None` without `script`.
fn run_on_tty(args: &str, input: &[u8]) -> Option<(bool, String)> {
    Command::new("script").arg("--version").output().ok()?;
    let command = format!("\"{}\" {args}", env!("CARGO_BIN_EXE_adventure-mods"));
    let mut child = cli_command("script")
        .args(["-qfec", &command, "/dev/null"])
        // Colors and the banner are on, whatever the shell of the tests says.
        .env_remove("NO_COLOR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let output = child.wait_with_output().unwrap();
    Some((
        output.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    ))
}

#[test]
fn interactive_setup_reports_detection_errors_via_tty() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("libraryfolders.vdf");

    let Some((success, terminal)) = run_on_tty(
        &format!("setup --libraryfolders-vdf \"{}\"", missing.display()),
        b"",
    ) else {
        return;
    };

    assert!(!success);
    assert!(
        terminal.contains("Library folders file not found"),
        "terminal was: {terminal}"
    );
    assert!(
        !terminal.contains("Choose setup mode"),
        "terminal was: {terminal}"
    );
}

#[test]
fn interactive_setup_with_a_game_path_shows_the_banner_and_does_not_scan_steam() {
    let fixture = create_sa2_fixture();
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("libraryfolders.vdf");

    // Pick Sonic Adventure 2 for the path, keep the default setup mode and
    // languages, then decline the summary.
    let Some((success, terminal)) = run_on_tty(
        &format!(
            "setup --game-path \"{}\" --libraryfolders-vdf \"{}\"",
            fixture.game_path.display(),
            missing.display()
        ),
        b"j\n\n\n\nn\n",
    ) else {
        return;
    };

    assert!(!success);
    // A terminal of the default width has room for the art.
    assert!(terminal.contains("⣀⡴⠶⡦⠴⠶⠦⠤"), "terminal was: {terminal}");
    assert!(terminal.contains("Select game"), "terminal was: {terminal}");
    assert!(
        terminal.contains("Setup cancelled"),
        "terminal was: {terminal}"
    );
    // The game folder is given, so the Steam libraries are not read: the
    // missing library file does not matter.
    assert!(
        !terminal.contains("Library folders file not found"),
        "terminal was: {terminal}"
    );
}

#[test]
fn interactive_setup_can_choose_mods_manually_via_tty() {
    let fixture = create_sa2_fixture();

    // Move to "Choose mods manually", keep every mod checked, keep the default
    // languages, then decline the summary.
    let Some((success, terminal)) = run_on_tty(
        &format!(
            "setup --game sa2 --game-path \"{}\"",
            fixture.game_path.display()
        ),
        b"j\n\n\n\nn\n",
    ) else {
        return;
    };

    assert!(!success);
    assert!(terminal.contains("Select mods"), "terminal was: {terminal}");
    assert!(
        terminal.contains(&format!("Mods selected: {}", sa2::RECOMMENDED_MODS.len())),
        "terminal was: {terminal}"
    );
    assert!(
        terminal.contains("Setup cancelled"),
        "terminal was: {terminal}"
    );
}

/// Whether the real program prints colors on a real terminal (a pty from
/// `script`), with only `envs` set of the variables that decide it. Tests that
/// call the CLI in-process force colors on, so they can't see what the console
/// crate decides on its own.
#[cfg(target_os = "linux")]
fn colors_on_a_terminal(envs: &[(&str, &str)]) -> bool {
    let program = env!("CARGO_BIN_EXE_adventure-mods");
    let output = cli_command("script")
        .args([
            "-qfec",
            &format!("{program} list-mods --game sa2"),
            "/dev/null",
        ])
        .env_remove("NO_COLOR")
        .env_remove("CLICOLOR")
        .env_remove("CLICOLOR_FORCE")
        .env("TERM", "xterm-256color")
        .envs(envs.iter().copied())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Mods:"), "{stdout}");
    stdout.contains("\x1b[")
}

#[cfg(target_os = "linux")]
#[test]
fn a_terminal_gets_colors_unless_something_turns_them_off() {
    assert!(colors_on_a_terminal(&[]));
    // no-color.org: an empty NO_COLOR is the same as none.
    assert!(colors_on_a_terminal(&[("NO_COLOR", "")]));
    assert!(!colors_on_a_terminal(&[("NO_COLOR", "1")]));
}

#[cfg(target_os = "linux")]
#[test]
fn an_empty_no_color_keeps_the_other_ways_to_turn_colors_off() {
    assert!(!colors_on_a_terminal(&[("NO_COLOR", ""), ("TERM", "dumb")]));
    assert!(!colors_on_a_terminal(&[
        ("NO_COLOR", ""),
        ("CLICOLOR", "0")
    ]));
}
