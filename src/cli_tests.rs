use std::io::Write;
use std::path::PathBuf;
use std::process::Command as ProcessCommand;

use clap::Parser;

use super::{
    Cli, CliOutput, Command, DetectArgs, Prompt, SetupArgs, TerminalPrompt, confirm_steam_access,
    detect_games_with_saved_libraries, not_detected_error, parse_xrandr_resolution,
    persist_cli_language_selection, resolve_game_kind_rich, resolve_game_path_rich,
    resolve_mods_flag, resolve_setup_languages, resolve_setup_mods, resolve_setup_mods_rich,
    rich_prompts_fit, run_from_args_with_io, run_with_io, setup_is_fully_specified,
};
use crate::config::APP_ID;
use crate::settings::{Settings, Value};
use crate::setup::common;
use crate::setup::config::{
    LanguageSelection, SubtitleLanguage, VoiceLanguage, load_extra_library_paths,
};
use crate::steam::game::{Game, GameKind};
use crate::steam::library::{DetectionResult, InaccessibleGame};
use crate::test_log::capture_logs;

/// Run `test` with the app's settings in a fresh config directory. The code
/// under test loads its own copy, so read changes back with [`Settings::load`].
fn with_test_settings<T>(test: impl FnOnce(&mut Settings) -> T) -> T {
    let _guard = crate::test_env::lock();
    let previous_xdg_config = std::env::var("XDG_CONFIG_HOME").ok();
    let previous_xdg_data = std::env::var("XDG_DATA_HOME").ok();
    let config_home = tempfile::tempdir().unwrap();
    let data_home = tempfile::tempdir().unwrap();
    let settings_dir = config_home.path().join(APP_ID);
    // An existing file keeps the first load from importing this machine's GSettings.
    std::fs::create_dir_all(&settings_dir).unwrap();
    std::fs::write(settings_dir.join("settings.json"), "{}").unwrap();

    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", config_home.path());
        std::env::set_var("XDG_DATA_HOME", data_home.path());
    }

    let mut settings = Settings::load().unwrap();
    let result = test(&mut settings);

    match previous_xdg_config {
        Some(value) => unsafe { std::env::set_var("XDG_CONFIG_HOME", value) },
        None => unsafe { std::env::remove_var("XDG_CONFIG_HOME") },
    }
    match previous_xdg_data {
        Some(value) => unsafe { std::env::set_var("XDG_DATA_HOME", value) },
        None => unsafe { std::env::remove_var("XDG_DATA_HOME") },
    }

    result
}

fn set_string(settings: &mut Settings, key: &str, value: &str) {
    settings.set(key, Value::String(value.to_owned()));
}

struct MockPrompt {
    select_result: usize,
    multi_select_result: Vec<usize>,
    confirm_result: bool,
}

impl Prompt for MockPrompt {
    fn select(&self, _prompt: &str, _items: &[String], _default: usize) -> anyhow::Result<usize> {
        Ok(self.select_result)
    }

    fn multi_select(
        &self,
        _prompt: &str,
        _items: &[String],
        _defaults: &[bool],
    ) -> anyhow::Result<Vec<usize>> {
        Ok(self.multi_select_result.clone())
    }

    fn confirm(&self, _prompt: &str, _default: bool) -> anyhow::Result<bool> {
        Ok(self.confirm_result)
    }
}

fn empty_setup_args() -> SetupArgs {
    SetupArgs {
        game: None,
        mods: None,
        preset: None,
        all_mods: false,
        steam_access_confirmed: false,
        subtitle_language: None,
        voice_language: None,
        width: None,
        height: None,
        game_path: None,
        detect: Default::default(),
    }
}

#[test]
fn resolve_game_kind_rich_uses_game_flag() {
    let args = SetupArgs {
        game: Some("sa2".to_string()),
        mods: None,
        preset: None,
        all_mods: false,
        steam_access_confirmed: false,
        subtitle_language: None,
        voice_language: None,
        width: None,
        height: None,
        game_path: None,
        detect: Default::default(),
    };
    let prompt = MockPrompt {
        select_result: 0,
        multi_select_result: vec![],
        confirm_result: true,
    };

    let kind = resolve_game_kind_rich(&args, None, &prompt).unwrap();
    assert_eq!(kind, GameKind::SA2);
}

#[test]
fn resolve_game_kind_rich_prompts_when_only_a_game_path_is_given() {
    let mut args = empty_setup_args();
    args.game_path = Some(PathBuf::from("/games/sa2"));
    let prompt = MockPrompt {
        select_result: 1,
        multi_select_result: vec![],
        confirm_result: true,
    };

    assert_eq!(
        resolve_game_kind_rich(&args, None, &prompt).unwrap(),
        GameKind::SA2
    );
}

#[test]
fn resolve_game_kind_rich_uses_a_single_detected_game() {
    let args = empty_setup_args();
    let detected = DetectionResult {
        games: vec![Game {
            kind: GameKind::SADX,
            path: PathBuf::from("/games/sadx"),
        }],
        inaccessible: vec![],
        ..Default::default()
    };
    let prompt = MockPrompt {
        select_result: 0,
        multi_select_result: vec![],
        confirm_result: true,
    };

    assert_eq!(
        resolve_game_kind_rich(&args, Some(&detected), &prompt).unwrap(),
        GameKind::SADX
    );
}

#[test]
fn resolve_game_kind_rich_rejects_empty_detection() {
    let args = empty_setup_args();
    let detected = DetectionResult {
        games: vec![],
        inaccessible: vec![],
        ..Default::default()
    };
    let prompt = MockPrompt {
        select_result: 0,
        multi_select_result: vec![],
        confirm_result: true,
    };

    let error = resolve_game_kind_rich(&args, Some(&detected), &prompt).unwrap_err();
    assert!(error.to_string().contains("No supported games detected"));
}

#[test]
fn resolve_game_kind_rich_prompts_for_multiple_detected_games() {
    let args = empty_setup_args();
    let detected = DetectionResult {
        games: vec![
            Game {
                kind: GameKind::SADX,
                path: PathBuf::from("/games/sadx"),
            },
            Game {
                kind: GameKind::SA2,
                path: PathBuf::from("/games/sa2"),
            },
        ],
        inaccessible: vec![],
        ..Default::default()
    };
    let prompt = MockPrompt {
        select_result: 1,
        multi_select_result: vec![],
        confirm_result: true,
    };

    assert_eq!(
        resolve_game_kind_rich(&args, Some(&detected), &prompt).unwrap(),
        GameKind::SA2
    );
}

#[test]
fn missing_game_error_names_inaccessible_libraries() {
    let result = DetectionResult {
        games: vec![],
        inaccessible: vec![InaccessibleGame {
            kind: GameKind::SADX,
            library_path: PathBuf::from("/data/SteamLibrary"),
        }],
        ..Default::default()
    };

    let sadx = not_detected_error(GameKind::SADX, &result).to_string();
    assert!(sadx.contains("/data/SteamLibrary"), "{sadx}");
    assert!(sadx.contains("grant access"), "{sadx}");
    assert_eq!(
        not_detected_error(GameKind::SA2, &result).to_string(),
        "Sonic Adventure 2 was not detected. Pass --game-path."
    );
}

#[test]
fn missing_game_error_tells_a_snap_how_to_connect_to_steam() {
    let result = DetectionResult {
        blocked_steam_folders: vec![PathBuf::from("/home/user/.local/share/Steam")],
        ..Default::default()
    };

    assert_eq!(
        not_detected_error(GameKind::SA2, &result).to_string(),
        format!(
            "Sonic Adventure 2 was not detected because Adventure Mods can't open your Steam \
             folder. Grant access to it in the Adventure Mods window, or run this in a terminal, \
             then try again: {}",
            crate::steam::library::snap_connect_command()
        )
    );
}

#[test]
fn detect_tells_a_snap_how_to_connect_to_steam() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let vdf = home
        .path()
        .join(".local/share/Steam/steamapps/libraryfolders.vdf");
    std::fs::create_dir_all(vdf.parent().unwrap()).unwrap();
    std::fs::write(&vdf, "\"libraryfolders\" {}\n").unwrap();
    std::fs::set_permissions(&vdf, std::fs::Permissions::from_mode(0o000)).unwrap();

    let output = with_test_settings(|_| {
        let vars = ["SNAP", "SNAP_REAL_HOME", "HOME"];
        let previous: Vec<_> = vars.iter().map(std::env::var_os).collect();
        crate::test_env::set_var("SNAP", Some("/snap/adventure-mods/x1"));
        crate::test_env::set_var("SNAP_REAL_HOME", None::<&str>);
        crate::test_env::set_var("HOME", Some(home.path()));

        let mut output = Vec::new();
        let cli = Cli {
            no_color: true,
            command: Some(Command::Detect(DetectArgs::default())),
        };
        run_with_io(cli, false, &mut output).unwrap();

        for (name, value) in vars.into_iter().zip(previous) {
            crate::test_env::set_var(name, value);
        }
        String::from_utf8(output).unwrap()
    });
    std::fs::set_permissions(&vdf, std::fs::Permissions::from_mode(0o644)).unwrap();

    assert!(!output.contains("No supported games detected"), "{output}");
    assert!(
        output.contains(&format!(
            "Steam folders Adventure Mods can't open:\n- ~/.local/share/Steam\nGrant access to it \
             in the Adventure Mods window, or run this in a terminal, then try again:\n{}\n",
            crate::steam::library::snap_connect_command()
        )),
        "{output}"
    );
}

#[test]
fn saved_library_grants_are_read_from_settings() {
    assert!(load_extra_library_paths(None).is_empty());
    with_test_settings(|settings| {
        settings.set(
            "extra-library-paths",
            Value::Strings(vec!["/run/user/1000/doc/abc/SteamLibrary".to_owned()]),
        );
        assert_eq!(
            load_extra_library_paths(Some(&*settings)),
            vec![PathBuf::from("/run/user/1000/doc/abc/SteamLibrary")]
        );
    });
}

#[test]
fn saved_library_grants_join_the_default_steam_scan_only() {
    let library = tempfile::tempdir().unwrap();
    let game = library
        .path()
        .join("steamapps/common")
        .join(GameKind::SA2.install_dir());
    std::fs::create_dir_all(&game).unwrap();
    std::fs::File::create(game.join("sonic2app.exe")).unwrap();
    let saved = [library.path().to_path_buf()];

    // Scan a home without Steam so only the saved grant can find the game.
    let default_scan = {
        let _guard = crate::test_env::lock();
        let home = tempfile::tempdir().unwrap();
        let previous_home = std::env::var_os("HOME");
        unsafe { std::env::set_var("HOME", home.path()) };
        let result = detect_games_with_saved_libraries(
            &DetectArgs {
                libraryfolders_vdf: None,
                steam_libraries: vec![],
            },
            &saved,
        );
        match previous_home {
            Some(value) => unsafe { std::env::set_var("HOME", value) },
            None => unsafe { std::env::remove_var("HOME") },
        }
        result.unwrap()
    };
    let paths: Vec<_> = default_scan.games.iter().map(|g| g.path.clone()).collect();
    assert_eq!(paths, vec![game]);

    // An explicit libraryfolders.vdf is used exactly as given.
    let vdf_path = library.path().join("libraryfolders.vdf");
    std::fs::write(&vdf_path, "\"libraryfolders\" {}").unwrap();
    let explicit = detect_games_with_saved_libraries(
        &DetectArgs {
            libraryfolders_vdf: Some(vdf_path),
            steam_libraries: vec![],
        },
        &saved,
    )
    .unwrap();
    assert!(explicit.games.is_empty());
}

#[test]
fn resolve_game_path_rich_handles_explicit_single_and_multiple_paths() {
    let temp = tempfile::tempdir().unwrap();
    let explicit_path = temp.path().join("Sonic Adventure 2");
    std::fs::create_dir_all(&explicit_path).unwrap();
    std::fs::File::create(explicit_path.join("sonic2app.exe")).unwrap();

    let mut explicit_args = empty_setup_args();
    explicit_args.game_path = Some(explicit_path.clone());
    let prompt = MockPrompt {
        select_result: 1,
        multi_select_result: vec![],
        confirm_result: true,
    };
    assert_eq!(
        resolve_game_path_rich(&explicit_args, GameKind::SA2, None, &prompt).unwrap(),
        explicit_path
    );

    let detected = DetectionResult {
        games: vec![
            Game {
                kind: GameKind::SA2,
                path: PathBuf::from("/games/sa2-one"),
            },
            Game {
                kind: GameKind::SADX,
                path: PathBuf::from("/games/sadx"),
            },
            Game {
                kind: GameKind::SA2,
                path: PathBuf::from("/games/sa2-two"),
            },
        ],
        inaccessible: vec![],
        ..Default::default()
    };

    let mut detected_args = empty_setup_args();
    detected_args.game_path = None;
    let selected =
        resolve_game_path_rich(&detected_args, GameKind::SA2, Some(&detected), &prompt).unwrap();
    assert_eq!(selected, PathBuf::from("/games/sa2-two"));

    let empty = DetectionResult {
        games: vec![],
        inaccessible: vec![],
        ..Default::default()
    };
    let error =
        resolve_game_path_rich(&detected_args, GameKind::SA2, Some(&empty), &prompt).unwrap_err();
    assert!(error.to_string().contains("was not detected"));

    let detected_library = tempfile::tempdir().unwrap();
    let detected_game = detected_library
        .path()
        .join("steamapps/common")
        .join(GameKind::SA2.install_dir());
    std::fs::create_dir_all(&detected_game).unwrap();
    std::fs::File::create(detected_game.join("sonic2app.exe")).unwrap();
    let vdf_path = detected_library.path().join("libraryfolders.vdf");
    std::fs::write(
        &vdf_path,
        format!(
            "\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" \"apps\" {{ \"213610\" \"0\" }} }} }}",
            detected_library.path().display()
        ),
    )
    .unwrap();
    let mut detected_from_disk = empty_setup_args();
    detected_from_disk.detect.libraryfolders_vdf = Some(vdf_path);
    assert_eq!(
        resolve_game_path_rich(&detected_from_disk, GameKind::SA2, None, &prompt).unwrap(),
        detected_game
    );
}

#[test]
fn resolve_setup_mods_rich_handles_presets_all_mods_and_invalid_manual_indices() {
    let args = empty_setup_args();
    let preset_prompt = MockPrompt {
        select_result: 0,
        multi_select_result: vec![],
        confirm_result: true,
    };
    let preset_mods = resolve_setup_mods_rich(&args, GameKind::SADX, &preset_prompt).unwrap();
    assert!(!preset_mods.is_empty());

    let all_mods_prompt = MockPrompt {
        select_result: 0,
        multi_select_result: vec![],
        confirm_result: true,
    };
    let all_mods = resolve_setup_mods_rich(&args, GameKind::SA2, &all_mods_prompt).unwrap();
    assert_eq!(
        all_mods.len(),
        common::recommended_mods_for_game(GameKind::SA2).len()
    );

    let invalid_manual_prompt = MockPrompt {
        select_result: 1,
        multi_select_result: vec![common::recommended_mods_for_game(GameKind::SA2).len()],
        confirm_result: true,
    };
    let error = match resolve_setup_mods_rich(&args, GameKind::SA2, &invalid_manual_prompt) {
        Ok(_) => panic!("expected invalid manual selection to fail"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("Invalid mod selection"));
}

#[test]
fn resolve_setup_mods_rejects_conflicting_mod_flags() {
    let mut args = empty_setup_args();
    args.mods = Some("sa2-render-fix".to_string());
    args.preset = Some("DX Enhanced".to_string());
    let error = match resolve_setup_mods(&args, GameKind::SA2) {
        Ok(_) => panic!("expected conflicting mod flags to fail"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("both --preset and --mods"));

    args.preset = None;
    args.all_mods = true;
    let error = match resolve_setup_mods(&args, GameKind::SA2) {
        Ok(_) => panic!("expected all-mods and mods to conflict"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("--all-mods with --mods"));
}

#[test]
fn resolve_mods_flag_rejects_empty_values_and_game_parser_normalizes_input() {
    let error = match resolve_mods_flag(GameKind::SA2, " , ") {
        Ok(_) => panic!("expected empty mod values to fail"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("at least one mod slug"));

    assert_eq!(super::parse_game_kind(" SADX ").unwrap(), GameKind::SADX);
    let error = super::parse_game_kind("sonic").unwrap_err();
    assert!(error.to_string().contains("Unknown game"));
}

#[test]
fn resolve_setup_mods_rich_with_all_mods_flag() {
    let args = SetupArgs {
        game: Some("sa2".to_string()),
        mods: None,
        preset: None,
        all_mods: true,
        steam_access_confirmed: false,
        subtitle_language: None,
        voice_language: None,
        width: None,
        height: None,
        game_path: None,
        detect: Default::default(),
    };
    let prompt = MockPrompt {
        select_result: 0,
        multi_select_result: vec![],
        confirm_result: true,
    };

    let selected = resolve_setup_mods_rich(&args, GameKind::SA2, &prompt).unwrap();
    assert_eq!(
        selected.len(),
        common::recommended_mods_for_game(GameKind::SA2).len()
    );
}

#[test]
fn resolve_setup_mods_rich_hides_all_recommended_when_presets_exist() {
    let args = SetupArgs {
        game: Some("sadx".to_string()),
        mods: None,
        preset: None,
        all_mods: false,
        steam_access_confirmed: false,
        subtitle_language: None,
        voice_language: None,
        width: None,
        height: None,
        game_path: None,
        detect: Default::default(),
    };
    let prompt = MockPrompt {
        select_result: 2,
        multi_select_result: vec![0],
        confirm_result: true,
    };

    let selected = resolve_setup_mods_rich(&args, GameKind::SADX, &prompt).unwrap();

    assert_eq!(selected.len(), 1);
    assert_eq!(
        selected[0].name,
        common::recommended_mods_for_game(GameKind::SADX)[0].name
    );
}

#[test]
fn resolve_setup_mods_rich_rejects_empty_manual_selection() {
    let args = SetupArgs {
        game: Some("sa2".to_string()),
        mods: None,
        preset: None,
        all_mods: false,
        steam_access_confirmed: false,
        subtitle_language: None,
        voice_language: None,
        width: None,
        height: None,
        game_path: None,
        detect: Default::default(),
    };
    let prompt = MockPrompt {
        select_result: 1,
        multi_select_result: vec![],
        confirm_result: true,
    };

    let Err(error) = resolve_setup_mods_rich(&args, GameKind::SA2, &prompt) else {
        panic!("expected empty manual selection to fail");
    };

    assert!(error.to_string().contains("at least one mod"));
}

#[test]
fn cli_persists_selected_languages() {
    with_test_settings(|settings| {
        set_string(settings, "sa2-subtitle-language", "english");
        set_string(settings, "sa2-voice-language", "japanese");

        persist_cli_language_selection(
            GameKind::SA2,
            LanguageSelection {
                subtitle: SubtitleLanguage::Italian,
                voice: VoiceLanguage::English,
            },
        );

        let saved = Settings::load().unwrap();
        assert_eq!(saved.string("sa2-subtitle-language"), Some("italian"));
        assert_eq!(saved.string("sa2-voice-language"), Some("english"));
    });
}

#[test]
fn resolve_setup_languages_prompts_when_no_flags() {
    with_test_settings(|settings| {
        set_string(settings, "sadx-subtitle-language", "english");
        set_string(settings, "sadx-voice-language", "japanese");

        let args = SetupArgs {
            game: None,
            mods: None,
            preset: None,
            all_mods: false,
            steam_access_confirmed: false,
            subtitle_language: None,
            voice_language: None,
            width: None,
            height: None,
            game_path: None,
            detect: Default::default(),
        };
        // supported_for(SADX) = [Japanese, English, French, Spanish, German]
        // index 1 = English for subtitle, index 1 = English for voice
        let prompt = MockPrompt {
            select_result: 1,
            multi_select_result: vec![],
            confirm_result: true,
        };

        let result = resolve_setup_languages(&args, GameKind::SADX, Some(&prompt)).unwrap();

        assert_eq!(result.subtitle, SubtitleLanguage::English);
        assert_eq!(result.voice, VoiceLanguage::English);
    });
}

#[test]
fn resolve_setup_languages_skips_prompts_when_flags_set() {
    with_test_settings(|_settings| {
        let args = SetupArgs {
            game: None,
            mods: None,
            preset: None,
            all_mods: false,
            steam_access_confirmed: false,
            subtitle_language: Some("spanish".to_string()),
            voice_language: Some("english".to_string()),
            width: None,
            height: None,
            game_path: None,
            detect: Default::default(),
        };
        // select_result doesn't matter since flags bypass prompts
        let prompt = MockPrompt {
            select_result: 999,
            multi_select_result: vec![],
            confirm_result: true,
        };

        let result = resolve_setup_languages(&args, GameKind::SA2, Some(&prompt)).unwrap();

        assert_eq!(result.subtitle, SubtitleLanguage::Spanish);
        assert_eq!(result.voice, VoiceLanguage::English);
    });
}

#[test]
fn parses_detect_command() {
    let cli = Cli::parse_from(["adventure-mods", "detect"]);
    assert!(matches!(cli.command, Some(Command::Detect(_))));
}

#[test]
fn parses_list_mods_command() {
    let cli = Cli::parse_from(["adventure-mods", "list-mods", "--game", "sadx"]);

    match cli.command {
        Some(Command::ListMods { game }) => assert_eq!(game.as_str(), "sadx"),
        other => panic!("unexpected command: {other:?}"),
    }
}

#[test]
fn parses_setup_command_with_mods_flag() {
    let cli = Cli::parse_from([
        "adventure-mods",
        "setup",
        "--game",
        "sa2",
        "--mods",
        "sa2-render-fix,hd-gui-sa2-edition",
        "--width",
        "1280",
        "--height",
        "720",
    ]);

    match cli.command {
        Some(Command::Setup(args)) => {
            assert_eq!(args.game.as_deref(), Some("sa2"));
            assert_eq!(
                args.mods.as_deref(),
                Some("sa2-render-fix,hd-gui-sa2-edition")
            );
            assert!(!args.all_mods);
            assert_eq!(args.width, Some(1280));
            assert_eq!(args.height, Some(720));
        }
        other => panic!("unexpected command: {other:?}"),
    }
}

#[test]
fn resolve_mods_flag_accepts_slug_ids() {
    let selected = resolve_mods_flag(GameKind::SA2, "sa2-render-fix,hd-gui-sa2-edition").unwrap();

    let names: Vec<&str> = selected.iter().map(|entry| entry.name).collect();
    assert_eq!(names, vec!["SA2 Render Fix", "HD GUI: SA2 Edition"]);
}

#[test]
fn resolve_mods_flag_rejects_display_names() {
    let error = match resolve_mods_flag(GameKind::SADX, "Fixes, Adds, and Beta Restores") {
        Ok(_) => panic!("expected display name to be rejected"),
        Err(error) => error,
    };

    assert!(error.to_string().contains("Unknown mod slug"));
}

#[test]
fn setup_args_accept_language_flags() {
    let cli = Cli::parse_from([
        "adventure-mods",
        "setup",
        "--game",
        "sa2",
        "--game-path",
        "/tmp/game",
        "--all-mods",
        "--subtitle-language",
        "japanese",
        "--voice-language",
        "japanese",
    ]);

    match cli.command {
        Some(Command::Setup(args)) => {
            assert_eq!(args.subtitle_language.as_deref(), Some("japanese"));
            assert_eq!(args.voice_language.as_deref(), Some("japanese"));
        }
        other => panic!("unexpected command: {other:?}"),
    }
}

#[test]
fn rejects_removed_non_interactive_flag() {
    let error = Cli::try_parse_from(["adventure-mods", "setup", "--non-interactive"]).unwrap_err();

    assert!(error.to_string().contains("--non-interactive"));
}

#[test]
fn rejects_zero_width_flag() {
    let error = Cli::try_parse_from([
        "adventure-mods",
        "setup",
        "--game",
        "sa2",
        "--mods",
        "sa2-render-fix",
        "--width",
        "0",
    ])
    .unwrap_err();

    assert!(error.to_string().contains("--width"));
}

#[test]
fn rejects_zero_height_flag() {
    let error = Cli::try_parse_from([
        "adventure-mods",
        "setup",
        "--game",
        "sa2",
        "--mods",
        "sa2-render-fix",
        "--height",
        "0",
    ])
    .unwrap_err();

    assert!(error.to_string().contains("--height"));
}

#[test]
fn setup_is_fully_specified_with_explicit_flags() {
    let args = SetupArgs {
        game: Some("sa2".to_string()),
        mods: Some("sa2-render-fix".to_string()),
        preset: None,
        all_mods: false,
        steam_access_confirmed: false,
        subtitle_language: None,
        voice_language: None,
        width: None,
        height: None,
        game_path: Some(PathBuf::from("/tmp/sa2")),
        detect: Default::default(),
    };

    assert!(setup_is_fully_specified(&args));
}

#[test]
fn a_preset_or_all_mods_alone_is_a_mod_choice() {
    let chosen = |preset: Option<&str>, all_mods: bool| SetupArgs {
        game: Some("sa2".to_string()),
        game_path: Some(PathBuf::from("/tmp/sa2")),
        preset: preset.map(str::to_string),
        all_mods,
        ..empty_setup_args()
    };

    assert!(!setup_is_fully_specified(&chosen(None, false)));
    assert!(setup_is_fully_specified(&chosen(
        Some("recommended"),
        false
    )));
    assert!(setup_is_fully_specified(&chosen(None, true)));
}

#[test]
fn rich_prompts_need_a_terminal_on_both_ends_and_an_open_choice() {
    let open = empty_setup_args();
    let full = SetupArgs {
        game: Some("sa2".to_string()),
        game_path: Some(PathBuf::from("/tmp/sa2")),
        all_mods: true,
        ..empty_setup_args()
    };

    assert!(rich_prompts_fit(true, true, &open));
    assert!(!rich_prompts_fit(false, true, &open));
    assert!(!rich_prompts_fit(true, false, &open));
    assert!(!rich_prompts_fit(true, true, &full));
}

#[test]
fn setup_is_not_fully_specified_without_mod_choice() {
    let args = SetupArgs {
        game: Some("sa2".to_string()),
        mods: None,
        preset: None,
        all_mods: false,
        steam_access_confirmed: false,
        subtitle_language: None,
        voice_language: None,
        width: None,
        height: None,
        game_path: Some(PathBuf::from("/tmp/sa2")),
        detect: Default::default(),
    };

    assert!(!setup_is_fully_specified(&args));
}

#[test]
fn parses_no_color_flag() {
    let cli = Cli::parse_from(["adventure-mods", "--no-color", "detect"]);
    assert!(cli.no_color);
}

#[test]
fn run_from_args_initializes_runtime_for_cli_commands() {
    let mut initialized = false;
    let mut output = Vec::new();

    let handled = run_from_args_with_io(
        vec!["adventure-mods".to_string(), "detect".to_string()],
        || {
            initialized = true;
            Ok(())
        },
        &mut output,
        false,
    )
    .unwrap();

    assert!(handled);
    assert!(initialized);
}

#[test]
fn resolve_setup_mods_bails_without_mod_selection() {
    let args = SetupArgs {
        game: Some("sadx".to_string()),
        mods: None,
        preset: None,
        all_mods: false,
        steam_access_confirmed: false,
        subtitle_language: None,
        voice_language: None,
        width: None,
        height: None,
        game_path: None,
        detect: Default::default(),
    };

    let Err(error) = resolve_setup_mods(&args, GameKind::SADX) else {
        panic!("expected error when no mod selection specified");
    };

    assert!(error.to_string().contains("--all-mods"));
    assert!(error.to_string().contains("list-mods"));
}

#[test]
fn resolve_setup_mods_returns_all_recommended_mods() {
    let args = SetupArgs {
        game: Some("sa2".to_string()),
        mods: None,
        preset: None,
        all_mods: true,
        steam_access_confirmed: false,
        subtitle_language: None,
        voice_language: None,
        width: None,
        height: None,
        game_path: None,
        detect: Default::default(),
    };

    let selected = resolve_setup_mods(&args, GameKind::SA2).unwrap();

    assert_eq!(
        selected.len(),
        common::recommended_mods_for_game(GameKind::SA2).len()
    );
}

#[test]
fn resolve_setup_mods_rejects_all_mods_with_preset() {
    let args = SetupArgs {
        game: Some("sadx".to_string()),
        mods: None,
        preset: Some("DX Enhanced".to_string()),
        all_mods: true,
        steam_access_confirmed: false,
        subtitle_language: None,
        voice_language: None,
        width: None,
        height: None,
        game_path: None,
        detect: Default::default(),
    };

    let Err(error) = resolve_setup_mods(&args, GameKind::SADX) else {
        panic!("expected incompatible all-mods selection to fail");
    };

    assert!(error.to_string().contains("Cannot use --all-mods"));
}

#[test]
fn resolve_setup_mods_accepts_single_mods_flag() {
    let args = SetupArgs {
        game: Some("sa2".to_string()),
        mods: Some("sa2-render-fix,hd-gui-sa2-edition".to_string()),
        preset: None,
        all_mods: false,
        steam_access_confirmed: false,
        subtitle_language: None,
        voice_language: None,
        width: None,
        height: None,
        game_path: None,
        detect: Default::default(),
    };

    let selected = resolve_setup_mods(&args, GameKind::SA2).unwrap();
    let names: Vec<&str> = selected.iter().map(|entry| entry.name).collect();

    assert_eq!(names, vec!["SA2 Render Fix", "HD GUI: SA2 Edition"]);
}

#[test]
fn resolve_setup_mods_accepts_preset_flag() {
    let args = SetupArgs {
        game: Some("sadx".to_string()),
        mods: None,
        preset: Some("DX Enhanced".to_string()),
        all_mods: false,
        steam_access_confirmed: false,
        subtitle_language: None,
        voice_language: None,
        width: None,
        height: None,
        game_path: None,
        detect: Default::default(),
    };

    let selected = resolve_setup_mods(&args, GameKind::SADX).unwrap();

    assert!(!selected.is_empty());
    assert!(selected.iter().any(|m| m.name == "Dreamcast Conversion"));
}

#[test]
fn resolve_game_kind_requires_game_flag_when_game_path_given() {
    let args = SetupArgs {
        game: None,
        mods: Some("sa2-render-fix".to_string()),
        preset: None,
        all_mods: false,
        steam_access_confirmed: false,
        subtitle_language: None,
        voice_language: None,
        width: None,
        height: None,
        game_path: Some(PathBuf::from("/tmp/sa2")),
        detect: Default::default(),
    };

    let error = super::resolve_game_kind(&args).unwrap_err();
    assert!(error.to_string().contains("--game"));
}

#[test]
fn run_from_args_surfaces_unknown_subcommand_as_error() {
    let mut output = Vec::new();

    let result = run_from_args_with_io(
        vec!["adventure-mods".to_string(), "detcet".to_string()],
        || Ok(()),
        &mut output,
        false,
    );

    assert!(result.is_err());
    let error = result.unwrap_err();
    assert!(error.to_string().contains("detcet"));
}

#[test]
fn run_from_args_surfaces_unknown_top_level_flag_as_error() {
    let mut output = Vec::new();

    let result = run_from_args_with_io(
        vec!["adventure-mods".to_string(), "--bogus".to_string()],
        || Ok(()),
        &mut output,
        false,
    );

    assert!(result.is_err());
    let error = result.unwrap_err();
    assert!(error.to_string().contains("--bogus"));
}

#[test]
fn run_from_args_ignores_gui_flags_that_take_separate_values() {
    let mut output = Vec::new();
    let mut initialized = false;

    let handled = run_from_args_with_io(
        vec![
            "adventure-mods".to_string(),
            "--gtk-debug".to_string(),
            "interactive".to_string(),
        ],
        || {
            initialized = true;
            Ok(())
        },
        &mut output,
        false,
    )
    .unwrap();

    assert!(!handled);
    assert!(!initialized);
}

#[test]
fn run_from_args_help_does_not_initialize_runtime() {
    let mut output = Vec::new();
    let mut initialized = false;

    let handled = run_from_args_with_io(
        vec!["adventure-mods".to_string(), "--help".to_string()],
        || {
            initialized = true;
            Ok(())
        },
        &mut output,
        false,
    )
    .unwrap();

    assert!(handled);
    assert!(!initialized);
    assert!(String::from_utf8(output).unwrap().contains("Usage:"));
}

#[test]
fn run_from_args_version_does_not_initialize_runtime() {
    let mut output = Vec::new();
    let mut initialized = false;

    let handled = run_from_args_with_io(
        vec!["adventure-mods".to_string(), "--version".to_string()],
        || {
            initialized = true;
            Ok(())
        },
        &mut output,
        false,
    )
    .unwrap();

    assert!(handled);
    assert!(!initialized);
    assert!(
        String::from_utf8(output)
            .unwrap()
            .contains(env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn run_from_args_does_not_handle_no_color_without_subcommand() {
    let mut output = Vec::new();
    let mut initialized = false;

    let handled = run_from_args_with_io(
        vec!["adventure-mods".to_string(), "--no-color".to_string()],
        || {
            initialized = true;
            Ok(())
        },
        &mut output,
        false,
    )
    .unwrap();

    assert!(!handled);
    assert!(!initialized);
    assert!(output.is_empty());
}

#[test]
fn run_from_args_does_not_handle_gui_flags_with_no_color_only() {
    let mut output = Vec::new();
    let mut initialized = false;

    let handled = run_from_args_with_io(
        vec![
            "adventure-mods".to_string(),
            "--no-color".to_string(),
            "--display".to_string(),
            ":1".to_string(),
        ],
        || {
            initialized = true;
            Ok(())
        },
        &mut output,
        false,
    )
    .unwrap();

    assert!(!handled);
    assert!(!initialized);
    assert!(output.is_empty());
}

#[test]
fn looks_like_cli_matches_known_subcommands() {
    assert!(super::looks_like_cli(&[
        "adventure-mods".to_string(),
        "detect".to_string()
    ]));
    assert!(super::looks_like_cli(&[
        "adventure-mods".to_string(),
        "list-mods".to_string()
    ]));
    assert!(super::looks_like_cli(&[
        "adventure-mods".to_string(),
        "setup".to_string()
    ]));
    assert!(super::looks_like_cli(&[
        "adventure-mods".to_string(),
        "--help".to_string()
    ]));
    assert!(super::looks_like_cli(&[
        "adventure-mods".to_string(),
        "--version".to_string()
    ]));
}

#[test]
fn looks_like_cli_ignores_gui_flags() {
    assert!(!super::looks_like_cli(&[
        "adventure-mods".to_string(),
        "--gapplication-service".to_string()
    ]));
    assert!(!super::looks_like_cli(&[
        "adventure-mods".to_string(),
        "--display".to_string(),
        ":1".to_string()
    ]));
    assert!(!super::looks_like_cli(&[
        "adventure-mods".to_string(),
        "--gtk-debug".to_string(),
        "interactive".to_string()
    ]));
    assert!(!super::looks_like_cli(&[
        "adventure-mods".to_string(),
        "--gdk-debug=events".to_string()
    ]));
    assert!(!super::looks_like_cli(&["adventure-mods".to_string()]));
}

#[test]
fn looks_like_cli_detects_any_positional_arg() {
    assert!(super::looks_like_cli(&[
        "adventure-mods".to_string(),
        "typo".to_string()
    ]));
}

#[test]
fn looks_like_cli_accepts_global_flags_before_subcommand() {
    assert!(super::looks_like_cli(&[
        "adventure-mods".to_string(),
        "--no-color".to_string(),
        "detect".to_string(),
    ]));
}

#[test]
fn looks_like_cli_ignores_no_color_without_subcommand() {
    assert!(!super::looks_like_cli(&[
        "adventure-mods".to_string(),
        "--no-color".to_string(),
    ]));
    assert!(!super::looks_like_cli(&[
        "adventure-mods".to_string(),
        "--no-color".to_string(),
        "--display".to_string(),
        ":1".to_string(),
    ]));
    assert!(super::looks_like_cli(&[
        "adventure-mods".to_string(),
        "--display".to_string(),
    ]));
}

#[test]
fn terminal_prompt_respects_no_color_setting() {
    let _guard = crate::test_env::lock();
    console::set_colors_enabled_stderr(true);

    let prompt = TerminalPrompt { use_color: false };
    let during = prompt.with_stderr_colors(console::colors_enabled_stderr);

    assert!(!during);
    assert!(console::colors_enabled_stderr());
}

#[test]
fn validate_game_path_rejects_missing_directory() {
    let path = std::path::PathBuf::from("/nonexistent/path/Sonic Adventure DX");
    let result = super::validate_game_path(GameKind::SADX, &path);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("does not exist"));
}

#[test]
fn validate_game_path_rejects_wrong_game_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let sa2_path = tmp.path().join("Sonic Adventure 2");
    std::fs::create_dir_all(&sa2_path).unwrap();

    let result = super::validate_game_path(GameKind::SADX, &sa2_path);
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("does not appear to be")
    );
}

#[test]
fn validate_game_path_accepts_directory_with_game_executable() {
    let tmp = tempfile::tempdir().unwrap();
    let sadx_path = tmp.path().join("Sonic Adventure DX");
    std::fs::create_dir_all(&sadx_path).unwrap();
    std::fs::File::create(sadx_path.join("sonic.exe")).unwrap();

    let result = super::validate_game_path(GameKind::SADX, &sadx_path);
    assert!(result.is_ok());
}

#[test]
fn validate_game_path_rejects_directory_without_executable() {
    let tmp = tempfile::tempdir().unwrap();
    let sadx_path = tmp.path().join("Sonic Adventure DX");
    std::fs::create_dir_all(&sadx_path).unwrap();

    let result = super::validate_game_path(GameKind::SADX, &sadx_path);
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("does not appear to be")
    );
}

#[test]
fn cli_output_no_color_writes_plain() {
    let mut buf = Vec::new();
    let mut out = CliOutput::new(&mut buf as &mut dyn Write, false);

    out.heading("Test Heading").unwrap();
    out.success("Test Success").unwrap();
    out.bold_item("name", "desc").unwrap();

    let s = String::from_utf8(buf).unwrap();
    assert!(s.contains("Test Heading"));
    assert!(s.contains("Test Success"));
    assert!(s.contains("name: desc"));
    assert!(!s.contains("\x1b["));
}

#[test]
fn cli_output_with_color_emits_ansi_sequences() {
    let _guard = crate::test_env::lock();
    let previous = console::colors_enabled();
    console::set_colors_enabled(true);

    let mut buf = Vec::new();
    let mut out = CliOutput::new(&mut buf as &mut dyn Write, true);

    out.heading("Test Heading").unwrap();
    out.success("Test Success").unwrap();
    out.bold_item("name", "desc").unwrap();

    let s = String::from_utf8(buf).unwrap();
    console::set_colors_enabled(previous);
    assert!(s.contains("\x1b["));
}

#[test]
fn run_from_args_uses_color_for_terminal_output_by_default() {
    let _guard = crate::test_env::lock();
    let had_no_color = std::env::var("NO_COLOR").ok();
    unsafe {
        std::env::remove_var("NO_COLOR");
    }

    let previous = console::colors_enabled();
    console::set_colors_enabled(true);

    let mut output = Vec::new();

    let result = run_from_args_with_io(
        vec![
            "adventure-mods".to_string(),
            "list-mods".to_string(),
            "--game".to_string(),
            "sa2".to_string(),
        ],
        || Ok(()),
        &mut output,
        true,
    );

    console::set_colors_enabled(previous);
    unsafe {
        if let Some(val) = had_no_color {
            std::env::set_var("NO_COLOR", val);
        }
    }

    let handled = result.unwrap();
    assert!(handled);
    assert!(String::from_utf8(output).unwrap().contains("\x1b["));
}

/// The output of `list-mods --game sa2` with `NO_COLOR` set to `no_color_env`
/// (or unset) and colors forced on, as on a real terminal.
fn list_mods_output(
    extra_args: &[&str],
    is_terminal: bool,
    no_color_env: Option<&std::ffi::OsStr>,
) -> String {
    let _guard = crate::test_env::lock();
    let had_no_color = std::env::var_os("NO_COLOR");
    crate::test_env::set_var("NO_COLOR", no_color_env);
    let previous = console::colors_enabled();
    console::set_colors_enabled(true);

    let mut args = vec!["adventure-mods".to_string()];
    args.extend(extra_args.iter().map(|arg| arg.to_string()));
    args.extend(["list-mods", "--game", "sa2"].map(String::from));
    let mut output = Vec::new();
    let result = run_from_args_with_io(args, || Ok(()), &mut output, is_terminal);

    console::set_colors_enabled(previous);
    crate::test_env::set_var("NO_COLOR", had_no_color);
    assert!(result.unwrap());
    String::from_utf8(output).unwrap()
}

#[test]
fn run_from_args_disables_color_with_no_color_env() {
    let output = list_mods_output(&[], true, Some("1".as_ref()));
    assert!(output.contains("Mods:"));
    assert!(!output.contains("\x1b["));
}

#[test]
fn run_from_args_ignores_an_empty_no_color_env() {
    // no-color.org: only a non-empty value turns color off.
    let output = list_mods_output(&[], true, Some("".as_ref()));
    assert!(output.contains("\x1b["));
}

#[cfg(unix)]
#[test]
fn run_from_args_treats_a_non_utf8_no_color_env_as_set() {
    use std::os::unix::ffi::OsStrExt;
    let output = list_mods_output(&[], true, Some(std::ffi::OsStr::from_bytes(b"\xff\xfe")));
    assert!(!output.contains("\x1b["));
}

#[test]
fn run_from_args_disables_color_with_the_no_color_flag_on_a_terminal() {
    let output = list_mods_output(&["--no-color"], true, None);
    assert!(output.contains("Mods:"));
    assert!(!output.contains("\x1b["));
}

#[test]
fn run_from_args_uses_no_color_when_output_is_not_a_terminal() {
    let output = list_mods_output(&[], false, None);
    assert!(output.contains("Mods:"));
    assert!(!output.contains("\x1b["));
}

#[test]
fn cli_output_and_empty_command_paths_are_exercised() {
    let mut output = Vec::new();
    let mut out = CliOutput::new(&mut output as &mut dyn Write, true);
    let _ = out.path("/tmp/game");
    out.dim_writeln("dim").unwrap();
    out.writeln("plain").unwrap();

    run_with_io(
        Cli {
            no_color: true,
            command: None,
        },
        false,
        &mut output,
    )
    .unwrap();
}

#[test]
fn detect_command_reports_empty_detected_and_inaccessible_results() {
    let tmp = tempfile::tempdir().unwrap();
    let library = tmp.path().join("library");
    let game_dir = library.join("steamapps/common").join("Sonic Adventure 2");
    std::fs::create_dir_all(&game_dir).unwrap();
    std::fs::File::create(game_dir.join("sonic2app.exe")).unwrap();
    let missing_library = tmp.path().join("missing-library");
    let vdf_path = tmp.path().join("libraryfolders.vdf");
    std::fs::write(
        &vdf_path,
        format!(
            "\"libraryfolders\"\n{{\n  \"0\"\n  {{\n    \"path\"\t\"{}\"\n    \"apps\"\n    {{\n      \"213610\"\t\"0\"\n    }}\n  }}\n  \"1\"\n  {{\n    \"path\"\t\"{}\"\n    \"apps\"\n    {{\n      \"71250\"\t\"0\"\n    }}\n  }}\n}}\n",
            library.display(),
            missing_library.display()
        ),
    )
    .unwrap();

    let mut output = Vec::new();
    run_with_io(
        Cli {
            no_color: true,
            command: Some(Command::Detect(DetectArgs {
                libraryfolders_vdf: Some(vdf_path.clone()),
                steam_libraries: vec![],
            })),
        },
        false,
        &mut output,
    )
    .unwrap();
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("Detected games:"));
    assert!(output.contains("Inaccessible Steam libraries:"));

    let empty_vdf = tmp.path().join("empty.vdf");
    std::fs::write(&empty_vdf, "\"libraryfolders\" {}\n").unwrap();
    let mut empty_output = Vec::new();
    run_with_io(
        Cli {
            no_color: true,
            command: Some(Command::Detect(DetectArgs {
                libraryfolders_vdf: Some(empty_vdf),
                steam_libraries: vec![],
            })),
        },
        false,
        &mut empty_output,
    )
    .unwrap();
    assert!(
        String::from_utf8(empty_output)
            .unwrap()
            .contains("No supported games detected")
    );
}

#[test]
fn game_resolution_handles_detection_errors_and_cardinality() {
    let tmp = tempfile::tempdir().unwrap();
    let library = tmp.path().join("library");
    let sa2_dir = library.join("steamapps/common").join("Sonic Adventure 2");
    std::fs::create_dir_all(&sa2_dir).unwrap();
    std::fs::File::create(sa2_dir.join("sonic2app.exe")).unwrap();
    let vdf_path = tmp.path().join("libraryfolders.vdf");
    std::fs::write(
        &vdf_path,
        format!(
            "\"libraryfolders\"\n{{\n  \"0\"\n  {{\n    \"path\"\t\"{}\"\n    \"apps\"\n    {{\n      \"213610\"\t\"0\"\n    }}\n  }}\n}}\n",
            library.display()
        ),
    )
    .unwrap();
    let args = DetectArgs {
        libraryfolders_vdf: Some(vdf_path.clone()),
        steam_libraries: vec![],
    };
    let mut setup_args = empty_setup_args();
    setup_args.detect = args;

    assert_eq!(
        super::resolve_game_kind(&setup_args).unwrap(),
        GameKind::SA2
    );
    assert_eq!(
        super::resolve_game_path(&setup_args, GameKind::SA2).unwrap(),
        sa2_dir
    );

    let invalid = SetupArgs {
        detect: DetectArgs {
            libraryfolders_vdf: Some(tmp.path().join("does-not-exist.vdf")),
            steam_libraries: vec![],
        },
        ..empty_setup_args()
    };
    assert!(super::resolve_game_kind(&invalid).is_err());
    assert!(super::resolve_game_path(&invalid, GameKind::SA2).is_err());

    let empty = SetupArgs {
        detect: DetectArgs {
            libraryfolders_vdf: Some({
                let path = tmp.path().join("empty-resolution.vdf");
                std::fs::write(&path, "\"libraryfolders\" {}\n").unwrap();
                path
            }),
            steam_libraries: vec![],
        },
        ..empty_setup_args()
    };
    assert!(super::resolve_game_kind(&empty).is_err());
    assert_eq!(
        super::resolve_game_path(&empty, GameKind::SA2)
            .unwrap_err()
            .to_string(),
        "Sonic Adventure 2 was not detected. Pass --game-path."
    );

    let mut output = Vec::new();
    run_with_io(
        Cli {
            no_color: true,
            command: Some(Command::Detect(DetectArgs {
                libraryfolders_vdf: Some(vdf_path),
                steam_libraries: vec![],
            })),
        },
        false,
        &mut output,
    )
    .unwrap();
}

#[test]
fn game_resolution_reports_multiple_installations() {
    let tmp = tempfile::tempdir().unwrap();
    let first = tmp.path().join("first");
    let second = tmp.path().join("second");
    for path in [&first, &second] {
        std::fs::create_dir_all(path.join("steamapps/common").join("Sonic Adventure 2")).unwrap();
        std::fs::File::create(path.join("steamapps/common/Sonic Adventure 2/sonic2app.exe"))
            .unwrap();
    }
    let vdf_path = tmp.path().join("multiple.vdf");
    std::fs::write(
        &vdf_path,
        format!(
            "\"libraryfolders\"\n{{\n  \"0\"\n  {{\n    \"path\"\t\"{}\"\n    \"apps\"\n    {{\n      \"213610\"\t\"0\"\n    }}\n  }}\n  \"1\"\n  {{\n    \"path\"\t\"{}\"\n    \"apps\"\n    {{\n      \"213610\"\t\"0\"\n    }}\n  }}\n}}\n",
            first.display(),
            second.display()
        ),
    )
    .unwrap();
    let args = SetupArgs {
        detect: DetectArgs {
            libraryfolders_vdf: Some(vdf_path),
            steam_libraries: vec![],
        },
        ..empty_setup_args()
    };
    assert!(super::resolve_game_kind(&args).is_err());
    assert!(super::resolve_game_path(&args, GameKind::SA2).is_err());
}

#[test]
fn rich_resolution_without_precomputed_detection_returns_errors() {
    let _guard = crate::test_env::lock();
    let mut args = empty_setup_args();
    args.detect.libraryfolders_vdf = Some(PathBuf::from("/definitely/missing/libraryfolders.vdf"));
    let prompt = MockPrompt {
        select_result: 0,
        multi_select_result: vec![],
        confirm_result: true,
    };
    assert!(resolve_game_kind_rich(&args, None, &prompt).is_err());
    assert!(resolve_game_path_rich(&args, GameKind::SA2, None, &prompt).is_err());
}

#[test]
fn language_validation_rejects_unsupported_and_unknown_values() {
    let mut args = empty_setup_args();
    args.subtitle_language = Some("italian".to_string());
    assert!(resolve_setup_languages(&args, GameKind::SADX, None).is_err());

    let mut args = empty_setup_args();
    args.voice_language = Some("klingon".to_string());
    assert!(resolve_setup_languages(&args, GameKind::SA2, None).is_err());
}

#[test]
fn download_progress_and_summary_cover_cli_output_paths() {
    let mut output = Vec::new();
    {
        let mut out = CliOutput::new(&mut output as &mut dyn Write, true);
        super::run_download_step(&mut out, 1, 2, "Download", |progress| {
            if let Some(progress) = progress {
                progress(1_048_576, Some(2_097_152));
                progress(2_097_152, None);
            }
            Ok::<(), anyhow::Error>(())
        })
        .unwrap();

        let selected = vec![&common::recommended_mods_for_game(GameKind::SA2)[0]];
        let summary = super::SetupSummary {
            game_kind: GameKind::SA2,
            game_path: std::path::Path::new("/games/sa2"),
            selected_mods: &selected,
            width: 1280,
            height: 720,
            language_selection: LanguageSelection::defaults_for(GameKind::SA2),
        };
        let cancelled = MockPrompt {
            select_result: 0,
            multi_select_result: vec![],
            confirm_result: false,
        };
        assert!(super::confirm_setup_summary(&mut out, &summary, &cancelled).is_err());
        let accepted = MockPrompt {
            select_result: 0,
            multi_select_result: vec![],
            confirm_result: true,
        };
        super::confirm_setup_summary(&mut out, &summary, &accepted).unwrap();
    }
    assert!(String::from_utf8(output).unwrap().contains("Summary"));
}

#[test]
fn detect_resolution_asks_the_display_server_then_xrandr() {
    let mut xrandr = ProcessCommand::new("xrandr");
    xrandr.arg("--current");
    let expected =
        super::detect_resolution_with(crate::display::resolution_from_display_server, xrandr);

    assert_eq!(super::detect_resolution(), expected);
    assert!(expected.0 > 1 && expected.1 > 1);
}

#[test]
fn detect_resolution_prefers_the_display_server_over_xrandr() {
    // xrandr must not run once the display server reported the resolution.
    let xrandr = ProcessCommand::new("/definitely/missing/xrandr");
    assert_eq!(
        super::detect_resolution_with(|| Some((1280, 720)), xrandr),
        (1280, 720)
    );
}

/// A command printing `stdout` and exiting with `status`, standing in for xrandr.
fn fake_xrandr(stdout: &str, status: i32) -> ProcessCommand {
    let mut command = ProcessCommand::new("sh");
    command
        .arg("-c")
        .arg(format!("printf '{stdout}'; exit {status}"));
    command
}

#[test]
fn detect_resolution_reads_the_primary_monitor_from_xrandr() {
    let (resolution, logs) = capture_logs(|| {
        super::detect_resolution_with(
            || None,
            fake_xrandr(
                "Screen 0: minimum 8 x 8\\nHDMI-1 connected 1920x1080+0+0\\n\
                 DP-1 connected primary 2560x1440+1920+0\\n",
                0,
            ),
        )
    });

    assert_eq!(resolution, (2560, 1440));
    assert!(
        logs.contains("Detected resolution via xrandr: 2560x1440"),
        "logs were: {logs}"
    );
}

#[test]
fn detect_resolution_falls_back_when_xrandr_is_missing() {
    let (resolution, logs) = capture_logs(|| {
        super::detect_resolution_with(|| None, ProcessCommand::new("/definitely/missing/xrandr"))
    });

    assert_eq!(resolution, (1920, 1080));
    assert!(logs.contains("Could not run xrandr"), "logs were: {logs}");
}

#[test]
fn detect_resolution_falls_back_when_xrandr_fails() {
    let (resolution, logs) = capture_logs(|| {
        super::detect_resolution_with(|| None, fake_xrandr("HDMI-1 connected 800x600+0+0\\n", 1))
    });

    // Output from a failed run is not trusted.
    assert_eq!(resolution, (1920, 1080));
    assert!(
        logs.contains("xrandr exited with status exit status: 1"),
        "logs were: {logs}"
    );
}

#[test]
fn detect_resolution_falls_back_when_xrandr_lists_no_monitor() {
    let (resolution, logs) = capture_logs(|| {
        super::detect_resolution_with(
            || None,
            fake_xrandr("Screen 0: no connected monitors\\n", 0),
        )
    });

    assert_eq!(resolution, (1920, 1080));
    assert!(
        logs.contains("Could not detect monitor resolution via xrandr, using fallback 1920x1080"),
        "logs were: {logs}"
    );
}

#[test]
fn clap_parse_error_contains_no_ansi_codes() {
    let _guard = crate::test_env::lock();
    let previous = console::colors_enabled();
    console::set_colors_enabled(true);
    let mut output = Vec::new();
    let result = run_from_args_with_io(
        vec!["adventure-mods".to_string(), "--unknown-flag".to_string()],
        || Ok(()),
        &mut output,
        false,
    );
    console::set_colors_enabled(previous);
    let err_msg = result.unwrap_err().to_string();
    assert!(
        !err_msg.contains('\x1b'),
        "Error message contains ANSI codes: {err_msg:?}"
    );
}

#[test]
fn parse_xrandr_resolution_returns_primary_monitor() {
    let output = "\
Screen 0: minimum 16 x 16, current 4152 x 1920, maximum 32767 x 32767
DP-1 connected primary 3072x1728+1080+0 (normal left inverted right x axis y axis) 597mm x 336mm
   3072x1728    164.80*+
DP-2 connected 1920x1080+0+0 (normal left inverted right x axis y axis) 527mm x 296mm
   1920x1080    60.00*+
";
    assert_eq!(parse_xrandr_resolution(output), Some((3072, 1728)));
}

#[test]
fn parse_xrandr_resolution_falls_back_to_first_connected_when_no_primary() {
    let output = "\
Screen 0: minimum 16 x 16, current 1920 x 1080, maximum 32767 x 32767
DP-1 connected 1920x1080+0+0 (normal left inverted right x axis y axis) 527mm x 296mm
   1920x1080    60.00*+
DP-2 connected 2560x1440+1920+0 (normal left inverted right x axis y axis) 597mm x 336mm
   2560x1440    144.00*+
";
    assert_eq!(parse_xrandr_resolution(output), Some((1920, 1080)));
}

#[test]
fn parse_xrandr_resolution_returns_none_on_empty_output() {
    assert_eq!(parse_xrandr_resolution(""), None);
}

#[test]
fn parse_xrandr_resolution_returns_none_when_no_connected_monitors() {
    let output = "\
Screen 0: minimum 16 x 16, current 0 x 0, maximum 32767 x 32767
HDMI-1 disconnected (normal left inverted right x axis y axis)
VGA-1 disconnected (normal left inverted right x axis y axis)
";
    assert_eq!(parse_xrandr_resolution(output), None);
}

#[test]
fn parse_xrandr_resolution_returns_none_on_malformed_geometry() {
    let output = "\
Screen 0: minimum 16 x 16, current 0 x 0, maximum 32767 x 32767
DP-1 connected primary (normal left inverted right x axis y axis) 597mm x 336mm
";
    assert_eq!(parse_xrandr_resolution(output), None);
}

/// Accepts output until `needle` has been written, then fails every write,
/// like a closed pipe partway through a report.
struct FailOnText {
    needle: String,
    written: Vec<u8>,
}

fn fail_on(needle: &str) -> FailOnText {
    FailOnText {
        needle: needle.to_string(),
        written: Vec::new(),
    }
}

impl Write for FailOnText {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.written.extend_from_slice(buf);
        if String::from_utf8_lossy(&self.written).contains(&self.needle) {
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

/// Answers `select` with `select_result` when set and fails every other
/// prompt, as a terminal closed mid-prompt would.
struct ClosedTerminalPrompt {
    select_result: Option<usize>,
}

impl Prompt for ClosedTerminalPrompt {
    fn select(&self, _prompt: &str, _items: &[String], _default: usize) -> anyhow::Result<usize> {
        self.select_result
            .ok_or_else(|| anyhow::anyhow!("terminal closed during select"))
    }

    fn multi_select(
        &self,
        _prompt: &str,
        _items: &[String],
        _defaults: &[bool],
    ) -> anyhow::Result<Vec<usize>> {
        anyhow::bail!("terminal closed during multi-select")
    }

    fn confirm(&self, _prompt: &str, _default: bool) -> anyhow::Result<bool> {
        anyhow::bail!("terminal closed during confirm")
    }
}

/// A libraryfolders.vdf listing SA2 in an existing library and SADX in a
/// library that does not exist.
fn write_vdf_with_sa2_and_missing_sadx(root: &std::path::Path) -> PathBuf {
    let library = root.join("library");
    let game_dir = library.join("steamapps/common").join("Sonic Adventure 2");
    std::fs::create_dir_all(&game_dir).unwrap();
    std::fs::File::create(game_dir.join("sonic2app.exe")).unwrap();
    let vdf_path = root.join("libraryfolders.vdf");
    std::fs::write(
        &vdf_path,
        format!(
            "\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" \"apps\" {{ \"213610\" \"0\" }} }} \
             \"1\" {{ \"path\" \"{}\" \"apps\" {{ \"71250\" \"0\" }} }} }}",
            library.display(),
            root.join("missing-library").display()
        ),
    )
    .unwrap();
    vdf_path
}

fn detect_command(vdf_path: PathBuf) -> Cli {
    Cli {
        no_color: true,
        command: Some(Command::Detect(DetectArgs {
            libraryfolders_vdf: Some(vdf_path),
            steam_libraries: vec![],
        })),
    }
}

#[test]
fn crypto_provider_can_only_be_installed_once() {
    // Another test may already have installed it; afterwards it is installed.
    let _ = super::initialize_crypto_provider();

    let error = super::initialize_crypto_provider().unwrap_err();

    assert_eq!(
        error.to_string(),
        "failed to install TLS crypto provider: already installed"
    );
}

#[test]
fn detect_lists_inaccessible_libraries_without_detected_games() {
    let tmp = tempfile::tempdir().unwrap();
    let missing_library = tmp.path().join("missing-library");
    let vdf_path = tmp.path().join("libraryfolders.vdf");
    std::fs::write(
        &vdf_path,
        format!(
            "\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" \"apps\" {{ \"71250\" \"0\" }} }} }}",
            missing_library.display()
        ),
    )
    .unwrap();

    let mut output = Vec::new();
    run_with_io(detect_command(vdf_path), false, &mut output).unwrap();

    let output = String::from_utf8(output).unwrap();
    assert!(!output.contains("Detected games:"), "{output}");
    assert!(!output.contains("No supported games detected"), "{output}");
    assert!(
        output.contains(&format!(
            "Inaccessible Steam libraries:\n- Sonic Adventure DX: {}\n",
            crate::path_display::display_path(&missing_library)
        )),
        "{output}"
    );
}

#[test]
fn detect_stops_when_writing_a_game_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let vdf_path = write_vdf_with_sa2_and_missing_sadx(tmp.path());

    let mut games = fail_on("- Sonic Adventure 2:");
    assert_write_failure(run_with_io(
        detect_command(vdf_path.clone()),
        false,
        &mut games,
    ));
    assert!(!String::from_utf8_lossy(&games.written).contains("Inaccessible"));

    let mut libraries = fail_on("- Sonic Adventure DX:");
    assert_write_failure(run_with_io(detect_command(vdf_path), false, &mut libraries));
}

fn list_mods_command(game: &str) -> Cli {
    Cli {
        no_color: true,
        command: Some(Command::ListMods {
            game: game.to_string(),
        }),
    }
}

#[test]
fn list_mods_shows_presets_only_for_games_that_have_them() {
    let mut sadx = Vec::new();
    run_with_io(list_mods_command("sadx"), false, &mut sadx).unwrap();
    let sadx = String::from_utf8(sadx).unwrap();
    let preset = &common::presets_for_game(GameKind::SADX)[0];
    assert!(sadx.contains("Presets:\n"), "{sadx}");
    assert!(
        sadx.contains(&format!("- {}: {}\n", preset.name, preset.description)),
        "{sadx}"
    );

    let mut sa2 = Vec::new();
    run_with_io(list_mods_command("SA2"), false, &mut sa2).unwrap();
    let sa2 = String::from_utf8(sa2).unwrap();
    assert!(common::presets_for_game(GameKind::SA2).is_empty());
    assert!(!sa2.contains("Presets:"), "{sa2}");
    assert!(sa2.contains("Game: Sonic Adventure 2\nMods:\n"), "{sa2}");
}

#[test]
fn list_mods_stops_when_writing_a_mod_fails() {
    let first = &common::recommended_mods_for_game(GameKind::SA2)[0];
    let mut output = fail_on(&format!("[{}]", first.slug));

    assert_write_failure(run_with_io(list_mods_command("sa2"), false, &mut output));
}

#[test]
fn setup_summary_stops_when_writing_fails() {
    let selected = vec![&common::recommended_mods_for_game(GameKind::SADX)[0]];
    let summary = super::SetupSummary {
        game_kind: GameKind::SADX,
        game_path: std::path::Path::new("/games/sadx"),
        selected_mods: &selected,
        width: 1920,
        height: 1080,
        language_selection: LanguageSelection::defaults_for(GameKind::SADX),
    };
    let prompt = MockPrompt {
        select_result: 0,
        multi_select_result: vec![],
        confirm_result: true,
    };

    for line in ["Path: ", "Subtitle language: ", "Voice language: "] {
        let mut writer = fail_on(line);
        let mut out = CliOutput::new(&mut writer, false);
        assert_write_failure(super::confirm_setup_summary(&mut out, &summary, &prompt));
    }
}

#[test]
fn setup_summary_surfaces_confirmation_errors() {
    let selected = vec![&common::recommended_mods_for_game(GameKind::SA2)[0]];
    let summary = super::SetupSummary {
        game_kind: GameKind::SA2,
        game_path: std::path::Path::new("/games/sa2"),
        selected_mods: &selected,
        width: 1280,
        height: 720,
        language_selection: LanguageSelection::defaults_for(GameKind::SA2),
    };
    let mut output = Vec::new();
    let mut out = CliOutput::new(&mut output, false);

    let error = super::confirm_setup_summary(
        &mut out,
        &summary,
        &ClosedTerminalPrompt {
            select_result: None,
        },
    )
    .unwrap_err();

    assert_eq!(error.to_string(), "terminal closed during confirm");
}

#[test]
fn rich_game_path_surfaces_installation_prompt_errors() {
    let detected = DetectionResult {
        games: vec![
            Game {
                kind: GameKind::SA2,
                path: PathBuf::from("/games/sa2-one"),
            },
            Game {
                kind: GameKind::SA2,
                path: PathBuf::from("/games/sa2-two"),
            },
        ],
        inaccessible: vec![],
        ..Default::default()
    };
    let prompt = ClosedTerminalPrompt {
        select_result: None,
    };

    let error =
        resolve_game_path_rich(&empty_setup_args(), GameKind::SA2, Some(&detected), &prompt)
            .unwrap_err();

    assert_eq!(error.to_string(), "terminal closed during select");
}

#[test]
fn rich_mod_selection_surfaces_manual_selection_errors() {
    // SA2 has no presets: 0 installs all recommended mods, 1 picks manually.
    let prompt = ClosedTerminalPrompt {
        select_result: Some(1),
    };

    let Err(error) = resolve_setup_mods_rich(&empty_setup_args(), GameKind::SA2, &prompt) else {
        panic!("a closed terminal should end mod selection");
    };

    assert_eq!(error.to_string(), "terminal closed during multi-select");
}

#[test]
fn unknown_mod_slugs_point_to_the_matching_list_mods_command() {
    for (game_kind, arg) in [(GameKind::SADX, "sadx"), (GameKind::SA2, "sa2")] {
        let Err(error) = resolve_mods_flag(game_kind, "not-a-mod") else {
            panic!("unknown slugs should be rejected");
        };
        assert_eq!(
            error.to_string(),
            format!(
                "Unknown mod slug 'not-a-mod'. Use 'list-mods --game {arg}' to see valid slugs."
            )
        );
    }
}

#[test]
fn game_flag_selects_the_game_without_detection() {
    let mut args = empty_setup_args();
    args.game = Some(" SADX ".to_string());
    // Detection would fail on this file, so it must not run.
    args.detect.libraryfolders_vdf = Some(PathBuf::from("/definitely/missing/libraryfolders.vdf"));
    assert_eq!(super::resolve_game_kind(&args).unwrap(), GameKind::SADX);

    args.game = Some("sa3".to_string());
    assert_eq!(
        super::resolve_game_kind(&args).unwrap_err().to_string(),
        "Unknown game 'sa3'. Use 'sadx', 'sa2' or 'shadow'."
    );
}

#[test]
fn game_path_flag_is_validated_instead_of_detected() {
    let tmp = tempfile::tempdir().unwrap();
    let game = tmp.path().join("Sonic Adventure 2");
    std::fs::create_dir_all(&game).unwrap();
    std::fs::File::create(game.join("sonic2app.exe")).unwrap();
    let mut args = empty_setup_args();
    args.game_path = Some(game.clone());
    args.detect.libraryfolders_vdf = Some(PathBuf::from("/definitely/missing/libraryfolders.vdf"));

    assert_eq!(
        super::resolve_game_path(&args, GameKind::SA2).unwrap(),
        game
    );

    let error = super::resolve_game_path(&args, GameKind::SADX).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("does not appear to be a Sonic Adventure DX installation"),
        "{error}"
    );
}

/// Answers every list with the option the prompt marks as the default.
struct DefaultPrompt;

impl Prompt for DefaultPrompt {
    fn select(&self, _prompt: &str, _items: &[String], default: usize) -> anyhow::Result<usize> {
        Ok(default)
    }

    fn multi_select(
        &self,
        _prompt: &str,
        _items: &[String],
        _defaults: &[bool],
    ) -> anyhow::Result<Vec<usize>> {
        Ok(Vec::new())
    }

    fn confirm(&self, _prompt: &str, default: bool) -> anyhow::Result<bool> {
        Ok(default)
    }
}

#[test]
fn language_prompts_start_on_the_saved_choices() {
    with_test_settings(|settings| {
        set_string(settings, "sadx-subtitle-language", "german");
        set_string(settings, "sadx-voice-language", "english");

        let selection =
            resolve_setup_languages(&empty_setup_args(), GameKind::SADX, Some(&DefaultPrompt))
                .unwrap();

        assert_eq!(selection.subtitle, SubtitleLanguage::German);
        assert_eq!(selection.voice, VoiceLanguage::English);
    });
}

#[test]
fn voice_language_keeps_the_saved_choice_without_flag_or_prompt() {
    with_test_settings(|settings| {
        set_string(settings, "sa2-voice-language", "english");
        let mut args = empty_setup_args();
        args.subtitle_language = Some("german".to_string());

        let selection = resolve_setup_languages(&args, GameKind::SA2, None).unwrap();

        assert_eq!(selection.subtitle, SubtitleLanguage::German);
        assert_eq!(selection.voice, VoiceLanguage::English);
    });
}

fn plain_progress(interactive: bool) -> super::ProgressLines {
    super::ProgressLines::new(interactive, false, console::Style::new().dim())
}

#[test]
fn progress_lines_print_once_per_megabyte() {
    let mut lines = plain_progress(false);

    assert_eq!(
        lines.update("", 512, Some(3_145_728), super::download_progress_text),
        "  0.0 / 3.0 MB (0%)\n"
    );
    assert_eq!(
        lines.update(
            "",
            1_000_000,
            Some(3_145_728),
            super::download_progress_text
        ),
        ""
    );
    assert_eq!(
        lines.update(
            "",
            1_572_864,
            Some(3_145_728),
            super::download_progress_text
        ),
        "  1.5 / 3.0 MB (50%)\n"
    );
    // Other downloads are tracked separately.
    assert_eq!(
        lines.update("Other Mod", 1_572_864, None, super::mod_progress_text),
        "    Other Mod: 1.5 MB\n"
    );
    // Non-interactive output never rewrites a line, so nothing needs ending.
    assert_eq!(lines.end_line(), "");
}

#[test]
fn progress_lines_rewrite_one_line_on_a_terminal() {
    let mut lines = plain_progress(true);
    assert_eq!(lines.end_line(), "");

    assert_eq!(
        lines.update("Mod", 2_097_152, Some(4_194_304), super::mod_progress_text),
        "\r    Mod: 2.0 / 4.0 MB (50%)"
    );
    assert_eq!(lines.end_line(), "\n");
    assert_eq!(lines.end_line(), "");

    // A restarted download prints its first megabyte again.
    assert_eq!(
        lines.update("Mod", 2_097_152, None, super::mod_progress_text),
        ""
    );
    lines.reset("Mod");
    assert_eq!(
        lines.update("Mod", 2_097_152, None, super::mod_progress_text),
        "\r    Mod: 2.0 MB"
    );
}

#[test]
fn progress_lines_dim_the_text_when_color_is_enabled() {
    let dim = console::Style::new().dim().force_styling(true);
    let mut lines = super::ProgressLines::new(false, true, dim.clone());

    let text = lines.update("", 1_048_576, None, super::download_progress_text);

    assert_eq!(text, format!("{}\n", dim.apply_to("  1.0 MB downloaded")));
    assert!(text.contains('\x1b'), "{text:?}");
}

#[test]
fn download_sizes_use_a_decimal_point_in_every_language() {
    for language in &crate::i18n::LANGUAGES {
        let _guard = crate::i18n::use_language(language.code);
        let text = super::download_progress_text("", 1_572_864, Some(3_145_728));
        assert!(text.contains("1.5 / 3.0"), "{}: {text}", language.code);
    }
}

#[test]
fn shadow_cli_uses_presets_or_a_compatible_custom_selection() -> anyhow::Result<()> {
    use super::{
        SetupSummary, confirm_setup_summary, game_kind_arg, parse_game_kind, pipeline,
        setup_config, validate_game_path,
    };
    let kind = parse_game_kind(" SHADOW ")?;
    assert_eq!(kind, GameKind::Shadow);
    assert_eq!(game_kind_arg(kind), "shadow");
    let mut args = empty_setup_args();
    assert!(
        resolve_setup_mods(&args, kind)
            .err()
            .expect("no mods")
            .to_string()
            .contains("--mods none")
    );
    args.all_mods = true;
    assert!(
        resolve_setup_mods(&args, kind)
            .err()
            .expect("conflict")
            .to_string()
            .contains("conflict")
    );
    args.all_mods = false;
    args.mods = Some("None".into());
    assert!(resolve_setup_mods(&args, kind)?.is_empty());
    args.mods = None;
    let prompt = MockPrompt {
        select_result: 2,
        multi_select_result: vec![],
        confirm_result: true,
    };
    assert!(resolve_setup_mods_rich(&args, kind, &prompt)?.is_empty());
    let languages = resolve_setup_languages(&args, kind, Some(&prompt))?;
    assert_eq!(
        languages,
        setup_config::LanguageSelection::defaults_for(kind)
    );
    for (voice, subtitle) in [(true, false), (false, true)] {
        args.voice_language = voice.then(|| "english".to_owned());
        args.subtitle_language = subtitle.then(|| "english".to_owned());
        assert!(resolve_setup_languages(&args, kind, None).is_err());
    }
    assert!(
        not_detected_error(kind, &DetectionResult::default())
            .to_string()
            .contains("Flatpak data")
    );
    let tmp = tempfile::tempdir()?;
    assert!(validate_game_path(kind, tmp.path()).is_err());
    std::fs::write(tmp.path().join("ShadowRecomp"), b"\x7fELF")?;
    validate_game_path(kind, tmp.path())?;
    let selected = pipeline::resolve_selected_mods(kind, Some("Shadow Reloaded"), &[])?;
    let mut bytes = Vec::new();
    let mut out = CliOutput::new(&mut bytes, false);
    let summary = SetupSummary {
        game_kind: kind,
        game_path: tmp.path(),
        selected_mods: &selected,
        width: 1280,
        height: 800,
        language_selection: languages,
    };
    confirm_setup_summary(&mut out, &summary, &prompt)?;
    let text = String::from_utf8(bytes)?;
    assert!(text.contains("Mods selected: 4"));
    assert!(!text.contains("language"));
    Ok(())
}

#[test]
fn shadow_cli_rejects_conflicts_before_any_download() -> anyhow::Result<()> {
    use super::run_setup;
    let tmp = tempfile::tempdir()?;
    std::fs::write(tmp.path().join("ShadowRecomp"), b"\x7fELF")?;
    let mut args = empty_setup_args();
    args.game = Some("shadow".into());
    args.game_path = Some(tmp.path().to_owned());
    args.mods = Some("shadow-reloaded,shadow-retranslated".into());
    args.width = Some(1280);
    args.height = Some(800);
    let mut bytes = Vec::new();
    let err =
        run_setup(args, &mut CliOutput::new(&mut bytes, false)).expect_err("conflicting files");
    assert!(
        err.to_string()
            .contains("Shadow Reloaded and Shadow Retranslated")
    );
    assert!(!tmp.path().join(".adventure-mods").exists());
    Ok(())
}

#[test]
fn duplicate_shadow_targets_stop_before_steam_or_downloads() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    std::fs::write(tmp.path().join("ShadowRecomp"), b"\x7fELF")?;
    let mut args = empty_setup_args();
    args.game = Some("shadow".into());
    args.game_path = Some(tmp.path().to_owned());
    args.width = Some(1280);
    args.height = Some(800);
    args.mods = Some("ui-fixes,UI-FIXES".into());
    let mut bytes = Vec::new();
    let error =
        super::run_setup(args, &mut CliOutput::new(&mut bytes, false)).expect_err("duplicate");
    assert!(
        error.to_string().contains("Duplicate mod install target"),
        "{error}"
    );
    assert!(!tmp.path().join(".adventure-mods").exists());
    Ok(())
}

#[test]
fn shadow_cli_normalizes_aliases_in_both_setup_modes() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("Shadow");
    let alias = tmp.path().join("alias");
    std::fs::create_dir(&path)?;
    std::fs::write(path.join("ShadowRecomp"), b"\x7fELF")?;
    std::os::unix::fs::symlink(&path, &alias)?;
    let prompt = MockPrompt {
        select_result: 0,
        multi_select_result: vec![],
        confirm_result: true,
    };
    let mut args = empty_setup_args();
    args.game_path = Some(alias);
    let kind = GameKind::Shadow;
    assert_eq!(super::resolve_game_path(&args, kind)?, path);
    assert_eq!(
        super::resolve_game_path_rich(&args, kind, None, &prompt)?,
        path
    );
    Ok(())
}

/// Keep the CLI orchestration test fast. The manager and .NET are already in the
/// selected client. A failed update check must leave them usable offline.
#[test]
fn shadow_cli_uses_its_own_prefix_and_reports_each_step_offline() -> anyhow::Result<()> {
    use crate::external::test_http::{Reply, serve};
    use crate::steam::shadow;
    use crate::test_env::set_var;
    use std::fs;
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    with_test_settings(|settings| {
        let tmp = tempfile::tempdir()?;
        let game = tmp.path().join("Games/ShadowRecomp");
        let steam = tmp.path().join("Steam client");
        let bin = steam.join("steamapps/common/Proton 10.0/files/bin");
        fs::create_dir_all(&bin)?;
        fs::write(bin.join("wine64"), "stub")?;
        fs::create_dir_all(steam.join("config"))?;
        fs::write(
            steam.join("config/config.vdf"),
            r#""InstallConfigStore" {}"#,
        )?;
        fs::create_dir_all(steam.join("userdata/72"))?;
        let manager = game.join(".adventure-mods/manager");
        fs::create_dir_all(&manager)?;
        fs::write(game.join("ShadowRecomp"), b"\x7fELF")?;
        fs::write(manager.join("SAModManager.exe"), "installed manager")?;
        let (url, log) = serve(|_| Reply::ok("").status("404 Not Found"));
        fs::write(
            manager.join(".adventure-mods-manager-source"),
            format!("url={url}/manager\n"),
        )?;
        let roots = std::slice::from_ref(&steam);
        shadow::register(&game, shadow::check_setup(&game, roots)?)?;
        let id = shadow::launch_id(&game)? >> 32;
        let prefix = steam.join(format!("steamapps/compatdata/{id}/pfx"));
        for major in [8, 10] {
            for dir in [
                "host/fxr",
                "shared/Microsoft.NETCore.App",
                "shared/Microsoft.WindowsDesktop.App",
            ] {
                fs::create_dir_all(
                    prefix
                        .join("drive_c/Program Files/dotnet")
                        .join(dir)
                        .join(format!("{major}.0.1")),
                )?;
            }
        }
        let originals = [
            ("HOME", tmp.path().to_path_buf()),
            (
                "ADVENTURE_MODS_URL_SA_MOD_MANAGER",
                format!("{url}/manager").into(),
            ),
            (
                "ADVENTURE_MODS_URL_DOTNET_RELEASES_8",
                format!("{url}/8").into(),
            ),
            (
                "ADVENTURE_MODS_URL_DOTNET_RELEASES_10",
                format!("{url}/10").into(),
            ),
        ]
        .map(|(key, value)| {
            let old = std::env::var_os(key);
            set_var(key, Some(value));
            (key, old)
        });
        let setup = || -> anyhow::Result<()> {
            let root = steam.to_str().expect("path");
            let run = |args: &[&str]| -> anyhow::Result<String> {
                let mut output = Vec::new();
                let cli = Cli::try_parse_from(
                    std::iter::once("adventure-mods").chain(args.iter().copied()),
                )?;
                run_with_io(cli, false, &mut output)?;
                Ok(String::from_utf8(output)?)
            };
            let found = run(&["detect", "--steam-library", root])?;
            assert!(
                found.contains("Shadow Recompiled: ~/Games/ShadowRecomp"),
                "{found}"
            );
            assert!(found.contains("Keep Steam closed during setup"), "{found}");
            let text = run(&[
                "setup",
                "--game",
                "shadow",
                "--mods",
                "none",
                "--steam-library",
                root,
                "--width",
                "1280",
                "--height",
                "800",
            ])?;
            for message in [
                "Step 1/3: Install .NET Runtime",
                "Step 2/3: Install SA Mod Manager",
                "Step 3/3: Install Mods",
                "Open SA Mod Manager in Steam",
                "Setup complete!",
            ] {
                assert!(text.contains(message), "{text}");
            }
            assert!(
                fs::read_to_string(manager.join("SAManager/Manager.json"))?
                    .contains("Shadow Recompiled")
            );
            assert_eq!(
                fs::read(manager.join("SAModManager.exe"))?,
                b"installed manager"
            );
            assert!(crate::setup::shadow_profile::is_managed(&game));
            let restored = run(&["restore", "--game", "shadow"])?;
            assert!(restored.contains("Restore complete!"), "{restored}");
            assert!(!restored.contains("steam://validate"));
            assert!(!crate::setup::shadow_profile::is_managed(&game));
            assert_eq!(fs::read(game.join("ShadowRecomp"))?, b"\x7fELF");
            assert_eq!(*settings, Settings::load().expect("settings"));
            let requests = log.lock().expect("HTTP requests");
            for expected in ["GET /8", "GET /10", "HEAD /manager"] {
                assert!(requests.iter().any(|line| line == expected), "{requests:?}");
            }
            Ok(())
        };
        let result = setup();
        for (key, old) in originals {
            set_var(key, old);
        }
        result
    })
}

#[test]
fn shadow_cli_requires_permission_confirmation_when_flatpak_is_unavailable() -> anyhow::Result<()> {
    assert!(
        confirm_steam_access(false, None)
            .expect_err("no grant")
            .to_string()
            .contains("--steam-access-confirmed")
    );
    confirm_steam_access(true, None)?;
    let mut prompt = MockPrompt {
        select_result: 0,
        multi_select_result: Vec::new(),
        confirm_result: false,
    };
    assert!(confirm_steam_access(false, Some(&prompt)).is_err());
    prompt.confirm_result = true;
    confirm_steam_access(false, Some(&prompt))?;
    let command = Cli::try_parse_from([
        "adventure-mods",
        "setup",
        "--game",
        "shadow",
        "--steam-access-confirmed",
    ])?;
    assert!(matches!(
        command.command,
        Some(Command::Setup(SetupArgs {
            steam_access_confirmed: true,
            ..
        }))
    ));
    Ok(())
}

#[test]
fn shadow_in_a_sandbox_prompts_before_installing_to_flatpak_steam() -> anyhow::Result<()> {
    use crate::test_env::set_var;
    use std::fs;
    let tmp = tempfile::tempdir()?;
    let game = tmp.path().join("My Shadow");
    let steam = tmp
        .path()
        .join(".var/app/com.valvesoftware.Steam/.local/share/Steam");
    fs::create_dir_all(&game)?;
    fs::write(game.join("ShadowRecomp"), b"\x7fELF")?;
    let bin = steam.join("steamapps/common/Proton 10.0/files/bin");
    fs::create_dir_all(&bin)?;
    fs::write(bin.join("wine64"), "stub")?;
    fs::create_dir_all(steam.join("config"))?;
    fs::create_dir_all(steam.join("userdata/42"))?;
    fs::write(
        steam.join("config/config.vdf"),
        r#""InstallConfigStore" {}"#,
    )?;
    let mut args = empty_setup_args();
    args.game = Some("shadow".into());
    args.game_path = Some(game.clone());
    args.width = Some(1280);
    args.height = Some(800);
    args.mods = Some("none".into());
    args.detect.steam_libraries = vec![steam.clone()];
    let mut bytes = Vec::new();
    let _lock = crate::test_env::lock();
    let previous = std::env::var_os("PATH");
    set_var("PATH", Some(tmp.path()));
    let result = super::run_setup(args, &mut CliOutput::new(&mut bytes, false));
    set_var("PATH", previous);
    let error = result.expect_err("no confirmed access");
    assert!(
        error.to_string().contains("--steam-access-confirmed"),
        "{error:#}"
    );
    let text = String::from_utf8(bytes)?;
    assert!(
        text.contains("Flatseal") && text.contains(&game.display().to_string()),
        "{text}"
    );
    assert!(!game.join(".adventure-mods").exists());
    assert!(!steam.join("steamapps/compatdata").exists());
    Ok(())
}
