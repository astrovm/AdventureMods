use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use super::*;
use crate::external::test_http::{Reply, serve};
use crate::setup::common::ModSource;
use crate::steam::game::GameKind;

#[test]
fn resolves_named_mods_in_requested_order() {
    let selected = resolve_selected_mods(
        GameKind::SA2,
        None,
        &["HD GUI: SA2 Edition", "SA2 Render Fix"],
    )
    .unwrap();

    let names: Vec<&str> = selected.iter().map(|entry| entry.name).collect();
    assert_eq!(names, vec!["HD GUI: SA2 Edition", "SA2 Render Fix"]);
}

#[test]
fn resolves_preset_when_no_explicit_mods_are_given() {
    let selected =
        resolve_selected_mods(GameKind::SADX, Some("Dreamcast Restoration"), &[]).unwrap();

    assert!(
        selected
            .iter()
            .any(|entry| entry.name == "Dreamcast Characters Pack")
    );
    assert!(
        !selected
            .iter()
            .any(|entry| entry.name == "DX Characters Refined")
    );
}

#[test]
fn rejects_unknown_mod_names() {
    let error = resolve_selected_mods(GameKind::SA2, None, &["Not Real"])
        .err()
        .expect("unknown mod should fail");

    assert_eq!(
        error.to_string(),
        "Unknown mod 'Not Real' for Sonic Adventure 2"
    );
}

#[test]
fn rejects_unknown_presets() {
    // SA2 has no presets at all.
    let error = resolve_selected_mods(GameKind::SA2, Some("Dreamcast Restoration"), &[])
        .err()
        .expect("unknown preset should fail");

    assert_eq!(
        error.to_string(),
        "Unknown preset 'Dreamcast Restoration' for Sonic Adventure 2"
    );
}

#[test]
fn nothing_is_selected_without_mods_or_a_preset() {
    assert!(
        resolve_selected_mods(GameKind::SADX, None, &[])
            .unwrap()
            .is_empty()
    );
}

static CATALOG: [ModEntry; 1] = [ModEntry {
    name: "Listed Mod",
    slug: "listed-mod",
    source: ModSource::DirectUrl {
        url: "https://example.com/listed.7z",
    },
    description: "in the catalog",
    full_description: None,
    pictures: &[],
    dir_name: Some("ListedMod"),
    links: &[],
}];

#[test]
fn presets_resolve_against_the_catalog_and_report_missing_mods() {
    let presets = [
        ModPreset {
            name: "Complete",
            description: "only listed mods",
            mod_names: &["listed mod"],
        },
        ModPreset {
            name: "Stale",
            description: "names a mod the catalog dropped",
            mod_names: &["Listed Mod", "Dropped Mod"],
        },
    ];

    let complete =
        resolve_selected_mods_in(GameKind::SADX, &CATALOG, &presets, Some("complete"), &[])
            .unwrap();
    assert_eq!(complete.len(), 1);
    assert_eq!(complete[0].slug, "listed-mod");

    let error = resolve_selected_mods_in(GameKind::SADX, &CATALOG, &presets, Some("Stale"), &[])
        .err()
        .expect("a preset naming a missing mod should fail");
    assert_eq!(
        error.to_string(),
        "Preset 'Stale' references unknown mod 'Dropped Mod' for Sonic Adventure DX"
    );
}

#[test]
fn resolve_selected_mods_preserves_duplicate_entries() {
    let selected =
        resolve_selected_mods(GameKind::SA2, None, &["SA2 Render Fix", "SA2 Render Fix"]).unwrap();

    let names: Vec<&str> = selected.iter().map(|entry| entry.name).collect();
    assert_eq!(names, vec!["SA2 Render Fix", "SA2 Render Fix"]);
}

#[test]
fn reject_duplicate_install_targets_errors_on_duplicates() {
    let entry = ModEntry {
        name: "SA2 Render Fix",
        slug: "sa2-render-fix",
        dir_name: Some("sa2-render-fix"),
        source: ModSource::DirectUrl {
            url: "https://example.com/mod.zip",
        },
        description: "test",
        full_description: None,
        pictures: &[],
        links: &[],
    };
    let selected = vec![&entry, &entry];
    let result = reject_duplicate_install_targets(&selected);
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("Duplicate mod install target")
    );
}

/// Run the SA2 install with `progress`.
fn install(
    game_path: &Path,
    selected: &[&ModEntry],
    progress: impl FnMut(InstallProgress<'_>) -> Result<()>,
) -> Result<()> {
    install_selected_mods_and_generate_config_with_progress(
        game_path,
        GameKind::SA2,
        selected,
        1280,
        720,
        config::LanguageSelection::defaults_for(GameKind::SA2),
        progress,
    )
}

/// The file SA2 config generation writes first.
fn manager_json(game_path: &Path) -> PathBuf {
    game_path.join("SAManager/Manager.json")
}

/// A short name for each progress event.
fn event_name(progress: &InstallProgress<'_>) -> &'static str {
    match progress {
        InstallProgress::Started { .. } => "started",
        InstallProgress::DownloadingMod { .. } => "download",
        InstallProgress::Finished { .. } => "finished",
        InstallProgress::GeneratingConfig => "config",
    }
}

#[test]
fn empty_selection_generates_config_and_reports_progress() {
    let dir = tempfile::tempdir().unwrap();
    let mut events = Vec::new();

    install(dir.path(), &[], |progress| {
        events.push(event_name(&progress));
        Ok(())
    })
    .unwrap();

    assert_eq!(events, vec!["config"]);
    assert!(manager_json(dir.path()).is_file());
}

#[test]
fn empty_selection_stops_when_the_config_progress_callback_fails() {
    let dir = tempfile::tempdir().unwrap();

    let error = install(dir.path(), &[], |_| Err(anyhow!("stop before config"))).unwrap_err();

    assert_eq!(error.to_string(), "stop before config");
    assert!(!manager_json(dir.path()).exists());
}

fn complete_mod_entry() -> ModEntry {
    ModEntry {
        name: "Ready Mod",
        slug: "ready-mod",
        dir_name: Some("ReadyMod"),
        source: ModSource::DirectUrl {
            url: "http://127.0.0.1:9/unused.zip",
        },
        description: "preinstalled synthetic mod",
        full_description: None,
        pictures: &[],
        links: &[],
    }
}

/// A game folder with [`complete_mod_entry`] already installed.
fn game_with_ready_mod() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let mod_dir = dir.path().join("mods/ReadyMod");
    std::fs::create_dir_all(&mod_dir).unwrap();
    std::fs::write(mod_dir.join("mod.ini"), b"Name=Ready Mod\n").unwrap();
    dir
}

#[test]
fn preinstalled_mod_reports_started_finished_and_config_events() {
    let dir = game_with_ready_mod();
    let entry = complete_mod_entry();
    let mut events = Vec::new();

    install(dir.path(), &[&entry], |progress| {
        if let InstallProgress::Finished {
            completed, total, ..
        } = progress
        {
            assert_eq!((completed, total), (1, 1));
        }
        events.push(event_name(&progress));
        Ok(())
    })
    .unwrap();

    assert_eq!(events, vec!["started", "finished", "config"]);
}

#[test]
fn progress_callback_errors_cancel_started_and_finished_events() {
    let dir = game_with_ready_mod();
    let entry = complete_mod_entry();

    let started_error = install(dir.path(), &[&entry], |progress| {
        if event_name(&progress) == "started" {
            anyhow::bail!("stop at start");
        }
        Ok(())
    })
    .unwrap_err();
    assert_eq!(started_error.to_string(), "stop at start");

    let finished_error = install(dir.path(), &[&entry], |progress| {
        if event_name(&progress) == "finished" {
            anyhow::bail!("stop at finish");
        }
        Ok(())
    })
    .unwrap_err();
    assert_eq!(finished_error.to_string(), "stop at finish");
    assert!(!manager_json(dir.path()).exists());
}

#[test]
fn config_generation_errors_are_reported_after_the_mods_install() {
    let dir = game_with_ready_mod();
    // The manager settings folder cannot be created over a file.
    std::fs::write(dir.path().join("SAManager"), "not a folder").unwrap();
    let entry = complete_mod_entry();
    let mut events = Vec::new();

    let result = install(dir.path(), &[&entry], |progress| {
        events.push(event_name(&progress));
        Ok(())
    });

    assert!(result.is_err());
    assert_eq!(events, vec!["started", "finished", "config"]);
}

const DIRECT_BASE: &str = "ADVENTURE_MODS_DIRECT_URL_BASE_OVERRIDE";

/// Downloads served by a local server and extracted by a fake 7zz, with the
/// download cache in a scratch folder. Holds the environment lock.
struct DownloadEnv {
    previous_base: Option<std::ffi::OsString>,
    dir: tempfile::TempDir,
    _lock: MutexGuard<'static, ()>,
}

impl DownloadEnv {
    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt;

        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let lock = crate::test_env::lock();
        let dir = tempfile::tempdir().unwrap();
        // Puts the archive's text into a mod.ini inside a mod folder.
        let fake_7zz = dir.path().join("fake-7zz");
        std::fs::write(
            &fake_7zz,
            r##"#!/bin/sh
for arg in "$@"; do
    case "$arg" in
        -o*) dest="${arg#-o}" ;;
        x|-y) ;;
        *) archive="$arg" ;;
    esac
done
mkdir -p "$dest/Mod"
cp "$archive" "$dest/Mod/mod.ini"
"##,
        )
        .unwrap();
        std::fs::set_permissions(&fake_7zz, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::create_dir_all(dir.path().join("game")).unwrap();
        unsafe {
            std::env::set_var("ADVENTURE_MODS_7ZZ", &fake_7zz);
            std::env::set_var("ADVENTURE_MODS_CACHE_DIR", dir.path().join("cache"));
        }
        Self {
            dir,
            _lock: lock,
            previous_base: std::env::var_os(DIRECT_BASE),
        }
    }

    fn game(&self) -> PathBuf {
        self.dir.path().join("game")
    }

    /// Complete archives in the download cache.
    fn cached_archives(&self) -> usize {
        std::fs::read_dir(self.dir.path().join("cache/downloads"))
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "archive"))
                    .count()
            })
            .unwrap_or(0)
    }
}

impl Drop for DownloadEnv {
    fn drop(&mut self) {
        crate::test_env::set_var(DIRECT_BASE, self.previous_base.take());
        unsafe {
            std::env::remove_var("ADVENTURE_MODS_7ZZ");
            std::env::remove_var("ADVENTURE_MODS_CACHE_DIR");
        }
    }
}

fn served_mod(
    name: &'static str,
    dir_name: &'static str,
    base: &str,
    url: &'static str,
) -> ModEntry {
    // DownloadEnv holds the process environment lock and restores this override.
    crate::test_env::set_var(DIRECT_BASE, Some(format!("{base}/")));
    ModEntry {
        name,
        slug: dir_name,
        dir_name: Some(dir_name),
        source: ModSource::DirectUrl { url },
        description: "served by the test server",
        full_description: None,
        pictures: &[],
        links: &[],
    }
}

fn gets(log: &Mutex<Vec<String>>) -> usize {
    log.lock()
        .unwrap()
        .iter()
        .filter(|request| request.starts_with("GET"))
        .count()
}

#[test]
fn downloaded_mods_report_their_download_progress() {
    let env = DownloadEnv::new();
    let body = "Name=Downloaded Mod";
    let (base, _) = serve(move |_| Reply::ok(body));
    let entry = served_mod("Downloaded Mod", "DownloadedMod", &base, "mod.7z");
    let mut downloads = Vec::new();
    let mut events = Vec::new();

    install(&env.game(), &[&entry], |progress| {
        if let InstallProgress::DownloadingMod {
            mod_name,
            downloaded,
            total_bytes,
        } = progress
        {
            downloads.push((mod_name.to_owned(), downloaded, total_bytes));
        }
        events.push(event_name(&progress));
        Ok(())
    })
    .unwrap();

    let total = body.len() as u64;
    assert_eq!(
        downloads.last(),
        Some(&("Downloaded Mod".to_owned(), total, Some(total)))
    );
    assert_eq!(events.first(), Some(&"started"));
    assert_eq!(events[events.len() - 2..], ["finished", "config"]);
    assert_eq!(
        std::fs::read_to_string(env.game().join("mods/DownloadedMod/mod.ini")).unwrap(),
        body
    );
}

#[test]
fn download_progress_callback_errors_stop_the_install() {
    let env = DownloadEnv::new();
    let (base, _) = serve(|_| Reply::ok("Name=Stopped Mod"));
    let entry = served_mod("Stopped Mod", "StoppedMod", &base, "mod.7z");

    let result = install(&env.game(), &[&entry], |progress| {
        if event_name(&progress) == "download" {
            anyhow::bail!("stop at download");
        }
        Ok(())
    });

    // Whether the download noticed in time or finished first, setup stops
    // before writing the config.
    assert!(result.is_err());
    assert!(!manager_json(&env.game()).exists());
}

#[test]
fn failing_mods_are_retried_then_reported_by_name() {
    let env = DownloadEnv::new();
    let (base, log) = serve(|_| Reply::ok("gone").status("500 Internal Server Error"));
    let entry = served_mod("Broken Mod", "BrokenMod", &base, "broken.7z");
    let mut events = Vec::new();

    let error = install(&env.game(), &[&entry], |progress| {
        events.push(event_name(&progress));
        Ok(())
    })
    .unwrap_err();

    assert!(
        error
            .to_string()
            .starts_with("Failed to install mods: Broken Mod: "),
        "{error}"
    );
    assert_eq!(gets(&log), MAX_MOD_INSTALL_ATTEMPTS);
    assert_eq!(events, vec!["started"]);
    assert!(!manager_json(&env.game()).exists());
}

#[test]
fn a_mod_that_fails_once_installs_on_the_second_try() {
    let env = DownloadEnv::new();
    let requests = std::sync::atomic::AtomicUsize::new(0);
    let (base, log) = serve(move |_| match requests.fetch_add(1, Ordering::SeqCst) {
        0 => Reply::ok("busy").status("503 Service Unavailable"),
        _ => Reply::ok("Name=Retry Mod"),
    });
    let entry = served_mod("Retry Mod", "RetryMod", &base, "retry.7z");

    install(&env.game(), &[&entry], |_| Ok(())).unwrap();

    // It stops after the try that works.
    assert_eq!(gets(&log), 2);
    assert_eq!(
        std::fs::read_to_string(env.game().join("mods/RetryMod/mod.ini")).unwrap(),
        "Name=Retry Mod"
    );
}

#[test]
fn cancelling_during_a_download_stops_without_retrying() {
    let env = DownloadEnv::new();
    // The server answers slowly, so the cancellation lands mid-download.
    let (base, log) = serve(|_| {
        std::thread::sleep(std::time::Duration::from_millis(300));
        Reply::ok("Name=Slow Mod")
    });
    let entry = served_mod("Slow Mod", "SlowMod", &base, "slow.7z");

    let error = install(&env.game(), &[&entry], |progress| {
        if event_name(&progress) == "started" {
            anyhow::bail!("user cancelled");
        }
        Ok(())
    })
    .unwrap_err();

    assert!(
        error
            .to_string()
            .starts_with("Failed to install mods: Slow Mod"),
        "{error}"
    );
    assert_eq!(gets(&log), 1);
    assert!(!env.game().join("mods/SlowMod").exists());
    assert!(!manager_json(&env.game()).exists());
}

#[test]
fn prefetch_stops_downloading_once_cancelled() {
    let env = DownloadEnv::new();
    let cancelled = Arc::new(AtomicBool::new(false));
    // The user cancels while the archive is being served.
    let (base, log) = serve({
        let cancelled = cancelled.clone();
        move |_| {
            cancelled.store(true, Ordering::SeqCst);
            Reply::ok("Name=Prefetch Mod")
        }
    });
    let entry = served_mod("Prefetch Mod", "PrefetchMod", &base, "prefetch.7z");

    prefetch_mod_archives(&env.game(), &[&entry], &cancelled, &|_, _| {});

    assert_eq!(gets(&log), 1);
    assert_eq!(env.cached_archives(), 0);
}

/// Prefetch `entry` and return the events it reported.
fn prefetch_events(env: &DownloadEnv, entry: &ModEntry) -> Vec<PrefetchEvent> {
    let events = Mutex::new(Vec::new());
    prefetch_mod_archives(
        &env.game(),
        &[entry],
        &AtomicBool::new(false),
        &|name, event| {
            assert_eq!(name, entry.name);
            events.lock().unwrap().push(event);
        },
    );
    events.into_inner().unwrap()
}

#[test]
fn prefetch_tries_a_failed_download_again_and_says_so() {
    let env = DownloadEnv::new();
    let requests = std::sync::atomic::AtomicUsize::new(0);
    let (base, log) = serve(move |_| match requests.fetch_add(1, Ordering::SeqCst) {
        0 => Reply::ok("busy").status("503 Service Unavailable"),
        _ => Reply::ok("Name=Retry Mod"),
    });
    let entry = served_mod("Retry Mod", "RetryMod", &base, "retry.7z");

    let events = prefetch_events(&env, &entry);

    assert_eq!(gets(&log), 2);
    assert_eq!(env.cached_archives(), 1);
    assert_eq!(
        events.first(),
        Some(&PrefetchEvent::Retrying { attempt: 2 })
    );
    assert!(events.contains(&PrefetchEvent::Downloading {
        downloaded: 14,
        total: Some(14)
    }));
    assert_eq!(events.last(), Some(&PrefetchEvent::Finished));
}

#[test]
fn prefetch_gives_up_after_the_last_attempt() {
    let env = DownloadEnv::new();
    let (base, log) = serve(|_| Reply::ok("busy").status("503 Service Unavailable"));
    let entry = served_mod("Down Mod", "DownMod", &base, "down.7z");

    let events = prefetch_events(&env, &entry);

    assert_eq!(gets(&log), MAX_MOD_INSTALL_ATTEMPTS);
    assert_eq!(env.cached_archives(), 0);
    assert_eq!(
        events,
        vec![
            PrefetchEvent::Retrying { attempt: 2 },
            PrefetchEvent::Retrying { attempt: 3 },
            PrefetchEvent::Failed,
        ]
    );
}

/// Mods load in the order setup lists them, and some mods need to load last.
fn load_order(kind: GameKind, preset: Option<&str>) -> Vec<&'static str> {
    match preset {
        Some(name) => resolve_selected_mods(kind, Some(name), &[]).unwrap(),
        None => common::recommended_mods_for_game(kind).iter().collect(),
    }
    .iter()
    .map(|entry| entry.name)
    .collect()
}

#[test]
fn presets_load_mods_in_catalog_order() {
    for kind in [GameKind::SADX, GameKind::SA2] {
        let catalog = load_order(kind, None);
        for preset in common::presets_for_game(kind) {
            let mut sorted = load_order(kind, Some(preset.name));
            sorted.sort_by_key(|name| catalog.iter().position(|entry| entry == name));
            assert_eq!(
                load_order(kind, Some(preset.name)),
                sorted,
                "{}",
                preset.name
            );
        }
    }
}

#[test]
fn mods_that_must_load_last_do() {
    // Multiplayer's page: "placed below most of the mods".
    assert_eq!(
        load_order(GameKind::SADX, None).last(),
        Some(&"Multiplayer")
    );
    for preset in common::presets_for_game(GameKind::SADX) {
        assert_eq!(
            load_order(GameKind::SADX, Some(preset.name)).last(),
            Some(&"Multiplayer"),
            "{}",
            preset.name
        );
    }
    // New Tricks goes at the bottom, with the retranslations right above it
    // so no other mod overwrites their text.
    assert!(load_order(GameKind::SA2, None).ends_with(&[
        "Retranslated Story -COMPLETE-",
        "Retranslated Hints",
        "Sonic: New Tricks",
    ]));
}

#[test]
fn mods_that_must_load_first_do() {
    // Render Fix's page: "Render Fix should always come first before any
    // other mod", and it warns at startup when it isn't. Enhanced Chao
    // World's older page asks for the top too, so it comes right after.
    assert!(
        load_order(GameKind::SA2, None).starts_with(&["SA2 Render Fix", "Enhanced Chao World",])
    );
}

#[test]
fn mods_load_after_the_mods_they_build_on() {
    let loads_before = |kind, first, second| {
        let order = load_order(kind, None);
        let position = |name| order.iter().position(|entry| *entry == name).unwrap();
        position(first) < position(second)
    };
    // Cutscene Revamp Extensions' page: "needs to be loaded below Render Fix".
    assert!(loads_before(
        GameKind::SA2,
        "SA2 Render Fix",
        "Cutscene Revamp Extensions"
    ));
}

#[test]
fn sadx_skips_16_9_flashbacks() {
    // Dreamcast Conversion, in every preset, makes the game load the flashback
    // images from ICM00C3_DC.PVM and others. 16:9 Flashbacks only replaces
    // ICM00C3 and the rest, so the flashbacks stayed stretched in game.
    let order = load_order(GameKind::SADX, None);
    assert!(order.contains(&"Dreamcast Conversion"));
    assert!(!order.contains(&"16:9 Flashbacks"));
}

#[test]
fn sadx_skips_adx_audio() {
    // ADX Audio swaps .wma music and voices for ADX ones, but the Steam copy
    // already ships ADX (see steam_sadx_already_ships_adx_audio). It was a
    // 533 MB download that changed nothing.
    assert!(!load_order(GameKind::SADX, None).contains(&"ADX Audio"));
}

#[test]
fn shadow_pipeline_rejects_conflicting_files_before_starting_workers() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mods = common::recommended_mods_for_game(GameKind::Shadow);
    let offline = |entry: &ModEntry| ModEntry {
        source: ModSource::DirectUrl {
            url: "http://127.0.0.1:1/unexpected",
        },
        ..*entry
    };
    let reloaded = offline(&mods[0]);
    let ui = offline(&mods[1]);
    let mut started = false;
    let error = install_mods_and_generate_config(
        tmp.path(),
        GameKind::Shadow,
        &[&reloaded, &ui],
        1280,
        800,
        config::LanguageSelection::defaults_for(GameKind::Shadow),
        &mut |_| {
            started = true;
            anyhow::bail!("Unexpected installation")
        },
    )
    .expect_err("conflicting choices");
    assert!(error.to_string().contains("Shadow Reloaded and UI Fixes"));
    assert!(!started);
    assert!(!tmp.path().join("mods").exists());
    Ok(())
}

#[test]
fn shadow_a_recovery_warning_is_never_hidden_by_a_successful_retry() {
    let mut attempts = 0;
    let result = install_with_retries(&AtomicBool::new(false), || {
        attempts += 1;
        if attempts == 1 {
            Err(anyhow!("changed").context(common::ModChanged("check the extra copy".into())))
        } else {
            Ok(())
        }
    });
    assert_eq!(attempts, 1);
    assert_eq!(
        result.expect_err("stop to protect saves").to_string(),
        "check the extra copy"
    );
}
