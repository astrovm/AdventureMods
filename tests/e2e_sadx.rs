mod support;

use std::collections::HashMap;

use adventure_mods::external::runtime_installer;
use adventure_mods::setup::common::{self, ModEntry, ModSource};
use adventure_mods::setup::config::LanguageSelection;
use adventure_mods::setup::pipeline;
use adventure_mods::setup::sadx;
use adventure_mods::steam::game::GameKind;
use adventure_mods::steam::library::detect_games_from_vdf_with_extra_libraries;

use support::http_server::{Response, TestServer};
use support::steam_fixture::create_sadx_fixture;
use support::{EnvGuard, TEST_FLAT, env_lock};

const DREAMCAST_TEST: ModEntry = ModEntry {
    name: "Dreamcast Test",
    slug: "dreamcast-test",
    source: ModSource::GameBananaItem {
        item_type: "Mod",
        item_id: 1,
    },
    description: "test mod",
    full_description: None,
    pictures: &[],
    dir_name: None,
    links: &[],
};

#[test]
fn sadx_setup_completes_against_fake_steam_install() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let _env_lock = env_lock();
    let fixture = create_sadx_fixture();
    let server = TestServer::start(HashMap::from([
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
        (
            "/files/dreamcast-test.7z",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "dreamcast-test",
            },
        ),
        (
            "/files/test-flat.7z",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "test-flat",
            },
        ),
        ("/dl/11", Response::Redirect("/files/dreamcast-test.7z")),
        ("/dl/21", Response::Redirect("/files/test-flat.7z")),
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
        ("ADVENTURE_MODS_7ZZ", fixture.fake_7zz.display().to_string()),
        (
            "ADVENTURE_MODS_HPATCHZ",
            fixture.fake_hpatchz.display().to_string(),
        ),
    ]);

    let detection = detect_games_from_vdf_with_extra_libraries(&fixture.libraryfolders_vdf, &[]);
    assert_eq!(detection.games.len(), 1);
    assert_eq!(detection.games[0].kind, GameKind::SADX);

    runtime_installer::install_for_game(&fixture.game_path, GameKind::SADX)
        .expect("install runtimes");
    // A restore that waited for Steam to repair the files is done once the
    // conversion applies cleanly.
    std::fs::write(fixture.game_path.join(".adventure-mods-steam-repair"), "").unwrap();
    // Leftovers that usually mean "already converted" must not skip it.
    std::fs::write(fixture.game_path.join("sonic.exe"), "stale").unwrap();
    assert!(adventure_mods::setup::restore::needs_steam_repair(
        &fixture.game_path
    ));
    sadx::convert_steam_to_2004(&fixture.game_path, None).unwrap();
    assert!(!adventure_mods::setup::restore::needs_steam_repair(
        &fixture.game_path
    ));
    common::install_mod_manager(&fixture.game_path, GameKind::SADX, None).unwrap();
    pipeline::install_selected_mods_and_generate_config_with_progress(
        &fixture.game_path,
        GameKind::SADX,
        &[&DREAMCAST_TEST, &TEST_FLAT],
        1920,
        1080,
        LanguageSelection::defaults_for(GameKind::SADX),
        |_| Ok(()),
    )
    .unwrap();

    assert!(
        fixture
            .prefix_path
            .join("drive_c/Program Files/dotnet/shared/Microsoft.WindowsDesktop.App")
            .is_dir()
    );
    assert!(fixture.game_path.join("sonic.exe").is_file());
    assert!(
        fixture
            .game_path
            .join("Sonic Adventure DX.exe.bak")
            .is_file()
    );
    assert!(
        fixture
            .game_path
            .join("mods/.modloader/SADXModLoader.dll")
            .is_file()
    );
    assert!(
        fixture
            .game_path
            .join("system/CHRMODELS_orig.dll")
            .is_file()
    );
    assert!(fixture.game_path.join("SAManager/Manager.json").is_file());
    assert!(
        fixture
            .game_path
            .join("mods/.modloader/profiles/Default.json")
            .is_file()
    );
    assert!(fixture.game_path.join("system/sonicDX.ini").is_file());
    assert!(
        fixture
            .game_path
            .join("mods/Dreamcast Test/mod.ini")
            .is_file()
    );
    assert!(fixture.game_path.join("mods/Test Flat/mod.ini").is_file());
    assert!(fixture.game_path.join("SoundData/voice_jp/wma").is_dir());
    assert!(
        fixture
            .prefix_path
            .join("drive_c/Program Files/dotnet/shared/Microsoft.WindowsDesktop.App/10.0.0")
            .is_dir()
    );
}

#[test]
fn sadx_setup_can_rerun_on_existing_installation() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let _env_lock = env_lock();
    let fixture = create_sadx_fixture();
    let server = TestServer::start(HashMap::from([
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
        (
            "/files/dreamcast-test.7z",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "dreamcast-test",
            },
        ),
        (
            "/files/test-flat.7z",
            Response::Ok {
                content_type: "application/octet-stream",
                body: "test-flat",
            },
        ),
        ("/dl/11", Response::Redirect("/files/dreamcast-test.7z")),
        ("/dl/21", Response::Redirect("/files/test-flat.7z")),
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
        ("ADVENTURE_MODS_7ZZ", fixture.fake_7zz.display().to_string()),
        (
            "ADVENTURE_MODS_HPATCHZ",
            fixture.fake_hpatchz.display().to_string(),
        ),
    ]);

    runtime_installer::install_for_game(&fixture.game_path, GameKind::SADX)
        .expect("install runtimes");
    sadx::convert_steam_to_2004(&fixture.game_path, None).unwrap();
    common::install_mod_manager(&fixture.game_path, GameKind::SADX, None).unwrap();
    pipeline::install_selected_mods_and_generate_config_with_progress(
        &fixture.game_path,
        GameKind::SADX,
        &[&DREAMCAST_TEST, &TEST_FLAT],
        1920,
        1080,
        LanguageSelection::defaults_for(GameKind::SADX),
        |_| Ok(()),
    )
    .unwrap();

    runtime_installer::install_for_game(&fixture.game_path, GameKind::SADX)
        .expect("install runtimes");
    sadx::convert_steam_to_2004(&fixture.game_path, None).unwrap();
    common::install_mod_manager(&fixture.game_path, GameKind::SADX, None).unwrap();
    pipeline::install_selected_mods_and_generate_config_with_progress(
        &fixture.game_path,
        GameKind::SADX,
        &[&DREAMCAST_TEST, &TEST_FLAT],
        1920,
        1080,
        LanguageSelection::defaults_for(GameKind::SADX),
        |_| Ok(()),
    )
    .unwrap();

    assert!(fixture.game_path.join("sonic.exe").is_file());
    assert!(
        fixture
            .game_path
            .join("Sonic Adventure DX.exe.bak")
            .is_file()
    );
    assert!(
        fixture
            .game_path
            .join("system/CHRMODELS_orig.dll")
            .is_file()
    );
    assert!(
        fixture
            .game_path
            .join("mods/Dreamcast Test/mod.ini")
            .is_file()
    );
    assert!(fixture.game_path.join("mods/Test Flat/mod.ini").is_file());
}
