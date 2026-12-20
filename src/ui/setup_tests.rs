use std::path::Path;
use std::sync::atomic::AtomicUsize;
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

use super::*;
use crate::setup::config::{SubtitleLanguage, VoiceLanguage};

// Fakes for the work behind each step. They read marker files in the game
// folder, so every test sets them up without shared state.

fn marker(path: &Path, name: &str) -> bool {
    path.join(name).exists()
}

fn fake_runtimes(path: &Path, _kind: GameKind, _: Option<&shadow::Client>) -> anyhow::Result<()> {
    if marker(path, "panic-dotnet") {
        panic!("runtime installer exploded");
    }
    while marker(path, "hold-dotnet") {
        std::thread::sleep(Duration::from_millis(5));
    }
    if marker(path, "fail-dotnet") {
        anyhow::bail!("dotnet failed");
    }
    Ok(())
}

fn fake_convert(path: &Path, progress: Option<ProgressFn>) -> anyhow::Result<()> {
    if let Some(progress) = progress {
        progress(1_048_576, Some(2_097_152));
    }
    std::fs::write(path.join("converted"), "")?;
    Ok(())
}

fn fake_manager(
    path: &Path,
    _kind: GameKind,
    progress: Option<ProgressFn>,
    _: Option<&shadow::Client>,
) -> anyhow::Result<()> {
    if let Some(progress) = progress
        && !marker(path, "quiet-manager")
    {
        progress(5, None);
    }
    while marker(path, "hold-manager") {
        std::thread::sleep(Duration::from_millis(5));
    }
    if marker(path, "fail-manager") {
        anyhow::bail!("manager failed");
    }
    Ok(())
}

fn fake_install_mods(
    path: &Path,
    _kind: GameKind,
    mods: &[&ModEntry],
    width: u32,
    height: u32,
    languages: LanguageSelection,
    progress: &mut dyn FnMut(InstallProgress<'_>) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    if marker(path, "fail-mods") {
        anyhow::bail!("mods failed");
    }
    for (index, mod_entry) in mods.iter().enumerate() {
        progress(InstallProgress::Started {
            mod_name: mod_entry.name,
        })?;
        loop {
            progress(InstallProgress::DownloadingMod {
                mod_name: mod_entry.name,
                downloaded: 1,
                total_bytes: Some(2),
            })?;
            if !marker(path, "hold-mods") {
                break;
            }
            // Slow enough that the screen shows the cancel in progress.
            std::thread::sleep(Duration::from_millis(200));
        }
        progress(InstallProgress::Finished {
            mod_name: mod_entry.name,
            completed: index + 1,
            total: mods.len(),
        })?;
    }
    progress(InstallProgress::GeneratingConfig)?;
    let names: Vec<_> = mods.iter().map(|mod_entry| mod_entry.name).collect();
    std::fs::write(
        path.join("installed.txt"),
        format!(
            "{}\n{width}x{height}\n{}/{}",
            names.join(","),
            languages.subtitle.as_str(),
            languages.voice.as_str()
        ),
    )?;
    Ok(())
}

fn fake_size(mod_entry: &ModEntry) -> Option<u64> {
    (mod_entry.name != "SA2 Render Fix").then_some(150_000_000)
}

fn exploding_size(_: &ModEntry) -> Option<u64> {
    panic!("size lookup exploded")
}

const MB: u64 = 1_048_576;

/// Reports the first mod half downloaded, then finishes every mod.
fn fake_prefetch(
    path: &Path,
    mods: &[&ModEntry],
    cancel: &AtomicBool,
    report: &(dyn Fn(&'static str, PrefetchEvent) + Sync),
) {
    for downloaded in [0, MB] {
        let total = Some(2 * MB);
        report(
            mods[0].name,
            PrefetchEvent::Downloading { downloaded, total },
        );
    }
    while marker(path, "hold-prefetch") && !cancel.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(5));
    }
    for mod_entry in mods {
        report(mod_entry.name, PrefetchEvent::Finished);
    }
    let _ = std::fs::write(path.join("prefetched"), mods.len().to_string());
}

fn fake_steam_status(game: &Game, _: &[PathBuf]) -> SteamConfigStatus {
    if marker(&game.path, "panic-steam") {
        panic!("steam config exploded");
    }
    let version_unknown = marker(&game.path, "proton-unknown");
    let ready = version_unknown || marker(&game.path, "proton-ready");
    SteamConfigStatus {
        client: None,
        message: if marker(&game.path, "quiet-steam") {
            String::new()
        } else {
            format!("Proton ready: {ready}")
        },
        ready,
        version_unknown,
    }
}

fn fake_step_complete(step: StepId, game: &Game) -> bool {
    if marker(&game.path, "panic-complete") {
        panic!("step check exploded");
    }
    match step {
        StepId::SteamConfig => marker(&game.path, "steam-done"),
        StepId::ConvertSteam => marker(&game.path, "converted"),
        _ => false,
    }
}

pub(crate) fn work() -> SetupWork {
    SetupWork {
        install_runtimes: fake_runtimes,
        convert_steam: fake_convert,
        install_mod_manager: fake_manager,
        install_mods: fake_install_mods,
        download_size_of: Some(fake_size),
        prefetch_archives: Some(fake_prefetch),
        steam_config_status: fake_steam_status,
        is_step_complete: fake_step_complete,
    }
}

struct State {
    flow: SetupFlow,
    images: Option<ImageCache>,
    events: Vec<SetupEvent>,
}

fn game_dir(markers: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for name in markers {
        std::fs::write(dir.path().join(name), "").unwrap();
    }
    dir
}

fn flow(kind: GameKind, path: &Path, work: SetupWork) -> SetupFlow {
    SetupFlow::new(
        Game::new(kind, path.to_path_buf()),
        work,
        LanguageSelection::defaults_for(kind),
        None,
    )
}

#[test]
fn advancing_past_the_finish_screen_keeps_the_finish_screen() {
    let dir = game_dir(&[]);
    let mut setup = flow(GameKind::SA2, dir.path(), work());
    setup.current = setup.steps.len() - 2;
    setup.advance_step();
    let current = setup.current;
    setup.advance_step();
    assert_eq!(setup.current, current);
    assert_eq!(setup.step().map(|step| step.id), Some(StepId::Complete));
    assert!(!setup.busy());
}

#[test]
fn cancelling_without_a_worker_does_not_start_work() {
    let dir = game_dir(&[]);
    let mut setup = flow(GameKind::SA2, dir.path(), work());
    setup.cancel_download();
    assert!(setup.cancelling);
    assert!(!setup.busy());
    assert!(!dir.path().join("installed.txt").exists());
}

pub(crate) fn completed_shadow_download(path: &Path) -> anyhow::Result<SetupFlow> {
    let mut setup = flow(GameKind::Shadow, path, work());
    setup.current = setup.steps.len() - 2;
    assert_eq!(setup.step().map(|step| step.id), Some(StepId::DownloadMods));
    let (sender, result) = mpsc::channel();
    let (_progress_sender, progress) = async_channel::bounded(1);
    setup.task = Some(RunningTask {
        cancel: Arc::new(AtomicBool::new(false)),
        result,
        progress,
        samples: Arc::new(ProgressSamples::default()),
    });
    sender.send(Ok(()))?;
    Ok(setup)
}

#[test]
fn worker_errors_are_reported_without_an_install_view() -> anyhow::Result<()> {
    let dir = game_dir(&[]);
    let mut setup = flow(GameKind::SA2, dir.path(), work());
    let (sender, result) = mpsc::channel();
    let (_progress_sender, progress) = async_channel::bounded(1);
    // Inject a missing view to verify that it cannot hide a worker failure.
    setup.task = Some(RunningTask {
        cancel: Arc::new(AtomicBool::new(false)),
        result,
        progress,
        samples: Arc::new(ProgressSamples::default()),
    });
    setup.poll();
    assert!(setup.busy());
    assert!(setup.install.is_none());
    sender.send(Err(anyhow::anyhow!("worker stopped")))?;
    setup.poll();
    assert!(!setup.busy());
    assert_eq!(setup.error.as_deref(), Some("worker stopped"));
    Ok(())
}

#[test]
fn unsupported_picker_answers_keep_the_saved_languages() {
    for (target, count) in [
        (
            Picker::Subtitles,
            SubtitleLanguage::supported_for(GameKind::SA2).len(),
        ),
        (Picker::Voices, VoiceLanguage::all().len()),
    ] {
        let dir = game_dir(&[]);
        let mut setup = flow(GameKind::SA2, dir.path(), work());
        let languages = setup.languages;
        let mut options: Vec<_> = (0..count).map(|index| format!("Option {index}")).collect();
        // Inject a malformed option list. A rejected answer must still close it.
        options.push("Unsupported language".to_owned());
        setup.picker = Some((
            target,
            ChoiceDialog::new("unsupported", "Languages", options, Some(count)),
        ));
        let mut harness = harness(setup);
        harness.key_press(egui::Key::Enter);
        harness.run_steps(4);
        assert_eq!(harness.state().flow.languages, languages);
        assert!(!harness.state().flow.has_dialog());
        assert!(!harness.state().flow.busy());
    }
}

#[test]
fn an_unrecognized_info_step_does_not_show_language_controls() {
    let dir = game_dir(&[]);
    let mut setup = flow(GameKind::SA2, dir.path(), work());
    setup.steps[0].id = StepId::LanguageOptions;
    let mut harness = harness(setup);
    harness.run_steps(2);
    harness.get_by_label("Voices");
    harness.get_by_label("Subtitles");
    // A malformed info step must not expose the language choices.
    harness.state_mut().flow.steps[0].id = StepId::Complete;
    harness.run_steps(2);
    assert!(harness.query_by_label("Voices").is_none());
    assert!(harness.query_by_label("Subtitles").is_none());
    assert_eq!(harness.state().flow.current, 0);
    assert!(!harness.state().flow.busy());
}

#[test]
fn the_finish_screen_keeps_its_instructions_when_the_cover_fails() {
    let dir = game_dir(&[]);
    let mut setup = flow(GameKind::SA2, dir.path(), work());
    setup.skip_to_the_last_step();
    let mut harness = Harness::new_ui_state(
        |ui, flow: &mut SetupFlow| {
            super::super::theme::apply_ui(ui);
            let mut images = ImageCache::with_decoder(ui.ctx(), |_| anyhow::bail!("invalid image"));
            flow.show_body(ui, &mut images);
            assert!(images.failed(cover_resource(GameKind::SA2)));
        },
        setup,
    );
    harness.run_steps(2);
    harness.get_by_label("Ready to Play");
    harness.get_by_label(
        "Start Sonic Adventure 2 from Steam. The mod manager opens first, so you can turn mods on or off before playing.",
    );
    assert!(!harness.state().busy());
}

fn harness(flow: SetupFlow) -> Harness<'static, State> {
    Harness::builder()
        .with_size(egui::vec2(1280.0, 800.0))
        .with_max_steps(64)
        .build_ui_state(
            |ui, state: &mut State| {
                super::super::theme::apply_ui(ui);
                state.flow.poll();
                let images = state
                    .images
                    .get_or_insert_with(|| ImageCache::new(ui.ctx()));
                egui::Panel::bottom("footer").show(ui, |ui| state.flow.show_footer(ui));
                egui::CentralPanel::default().show(ui, |ui| state.flow.show_body(ui, images));
                state.events.extend(state.flow.take_events());
            },
            State {
                flow,
                images: None,
                events: Vec::new(),
            },
        )
}

/// Step frames until `done` holds, failing after a while.
fn run_until(harness: &mut Harness<'_, State>, what: &str, done: impl Fn(&State) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(harness.state()) {
        assert!(Instant::now() < deadline, "timed out: {what}");
        harness.step();
        std::thread::sleep(Duration::from_millis(2));
    }
    harness.step();
}

/// Change the flow directly, then draw the result.
fn act(harness: &mut Harness<'_, State>, change: impl FnOnce(&mut SetupFlow)) {
    change(&mut harness.state_mut().flow);
    harness.step();
    harness.step();
}

fn step_id(state: &State) -> StepId {
    state.flow.step().unwrap().id
}

/// Press the widget labeled `label`. Dialogs need a few frames to appear.
fn press(harness: &mut Harness<'_, State>, label: &str) {
    harness.get_by_label(label).click();
    harness.run_steps(4);
}

#[test]
fn an_unknown_proton_version_lets_setup_continue_but_does_not_say_ready() {
    let dir = game_dir(&["proton-unknown"]);
    let mut harness = harness(flow(GameKind::SA2, dir.path(), work()));

    harness.get_by_label("Check Your Proton Version");
    assert!(harness.query_by_label("Proton Is Ready").is_none());
    assert_eq!(harness.state_mut().flow.next_label(), Some("Continue"));
}

#[test]
fn sa2_setup_walks_choices_then_installs_and_finishes() {
    let dir = game_dir(&["proton-ready"]);
    let mut harness = harness(flow(GameKind::SA2, dir.path(), work()));

    assert_eq!(
        harness.state().flow.title(),
        (
            "Set Up Proton".to_owned(),
            "Sonic Adventure 2 · Step 1 of 4".to_owned()
        )
    );
    harness.get_by_label("Proton Is Ready");
    harness.get_by_label("Proton ready: true");
    press(&mut harness, "Continue");

    assert_eq!(step_id(harness.state()), StepId::SelectMods);
    run_until(&mut harness, "download sizes", |state| {
        state.flow.estimates.is_some()
    });
    harness.get_by_label("At least 2.2 GB to download");
    // Untick the first mod.
    harness
        .get_by_role_and_label(egui::accesskit::Role::CheckBox, "SA2 Render Fix")
        .click();
    harness.step();
    harness.step();
    assert!(!harness.state().flow.selected_mods.contains(&0));
    assert!(matches!(
        harness.state().events[..],
        [SetupEvent::SaveMods(GameKind::SA2, ModChoice::Mods(_))]
    ));
    press(&mut harness, "Continue");

    assert_eq!(step_id(harness.state()), StepId::LanguageOptions);
    press(&mut harness, "Voices");
    press(&mut harness, "English");
    assert_eq!(harness.state().flow.languages.voice, VoiceLanguage::English);
    // The same picker opens again just as well.
    press(&mut harness, "Voices");
    press(&mut harness, "日本語");
    assert_eq!(
        harness.state().flow.languages.voice,
        VoiceLanguage::Japanese
    );
    press(&mut harness, "Voices");
    press(&mut harness, "English");
    assert_eq!(harness.state().flow.languages.voice, VoiceLanguage::English);
    press(&mut harness, "Subtitles");
    press(&mut harness, "Français");
    press(&mut harness, "Install");
    assert!(
        harness.state().events.contains(&SetupEvent::SaveLanguages(
            GameKind::SA2,
            LanguageSelection {
                subtitle: SubtitleLanguage::French,
                voice: VoiceLanguage::English,
            }
        )),
        "{:?}",
        harness.state().events
    );

    run_until(&mut harness, "setup finished", |state| {
        step_id(state) == StepId::Complete
    });
    // The finish screen tells the player what to do next.
    harness.get_by_label("Ready to Play");
    harness.get_by_label(
        "Start Sonic Adventure 2 from Steam. The mod manager opens first, so you can turn mods on or off before playing.",
    );
    let installed = std::fs::read_to_string(dir.path().join("installed.txt")).unwrap();
    assert!(!installed.starts_with("SA2 Render Fix"), "{installed}");
    assert!(
        installed.contains("1920x1080\nfrench/english"),
        "{installed}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("prefetched")).unwrap(),
        (common::recommended_mods_for_game(GameKind::SA2).len() - 1).to_string()
    );

    assert_eq!(harness.state().flow.title().0, "Sonic Adventure 2");
    assert_eq!(harness.state().flow.title().1, "");
    assert!(!harness.state().flow.can_go_back());
    assert_eq!(
        harness.state().flow.pad_action_label(),
        Some("Play in Steam")
    );
    assert_eq!(harness.state_mut().flow.pad_next_label(), Some("Done"));
    press(&mut harness, "Play in Steam");
    harness.state_mut().flow.handle_pad(PadButton::Action);
    press(&mut harness, "Done");
    assert_eq!(
        harness.state().events[2..],
        [
            SetupEvent::OpenUri("steam://rungameid/213610".to_owned()),
            SetupEvent::OpenUri("steam://rungameid/213610".to_owned()),
            SetupEvent::Exit,
        ]
    );
}

#[test]
fn the_proton_step_checks_again_until_steam_is_ready() {
    let dir = game_dir(&["quiet-steam"]);
    let mut harness = harness(flow(GameKind::SA2, dir.path(), work()));

    harness.get_by_label("Proton 10.0 Needed");
    // Without a message from Steam's config, the step explains what to do.
    harness.get_by_label(&steps::steps_for_game(GameKind::SA2)[0].description);
    press(&mut harness, "Check Again");
    assert_eq!(step_id(harness.state()), StepId::SteamConfig);

    std::fs::write(dir.path().join("proton-ready"), "").unwrap();
    press(&mut harness, "Check Again");
    assert_eq!(step_id(harness.state()), StepId::SelectMods);
}

#[test]
fn completed_steps_are_skipped_both_ways() {
    let dir = game_dir(&["steam-done", "converted"]);
    let mut harness = harness(flow(GameKind::SADX, dir.path(), work()));

    // Proton was ready, so its screen is not counted.
    assert_eq!(step_id(harness.state()), StepId::SelectMods);
    assert_eq!(
        harness.state().flow.title().1,
        "Sonic Adventure DX · Step 1 of 3"
    );

    // Nothing before the mods is left to ask, so going back leaves setup.
    harness.state_mut().flow.back();
    assert_eq!(
        harness.state_mut().flow.take_events(),
        vec![SetupEvent::Exit]
    );
}

#[test]
fn back_walks_to_the_previous_question() {
    let dir = game_dir(&["proton-ready"]);
    let mut harness = harness(flow(GameKind::SA2, dir.path(), work()));
    press(&mut harness, "Continue");
    press(&mut harness, "Continue");
    assert_eq!(step_id(harness.state()), StepId::LanguageOptions);

    harness.state_mut().flow.back();
    assert_eq!(step_id(harness.state()), StepId::SelectMods);
    harness.state_mut().flow.back();
    assert_eq!(step_id(harness.state()), StepId::SteamConfig);
    harness.state_mut().flow.back();
    assert_eq!(
        harness.state_mut().flow.take_events(),
        vec![SetupEvent::Exit]
    );
}

#[test]
fn going_back_from_mods_skips_completed_steps_in_between() {
    let dir = game_dir(&["proton-ready"]);
    let mut setup = flow(GameKind::SADX, dir.path(), work());
    setup.current = setup
        .steps
        .iter()
        .position(|step| step.id == StepId::LanguageOptions)
        .unwrap();
    std::fs::write(dir.path().join("steam-done"), "").unwrap();

    setup.on_back();
    assert_eq!(setup.step().unwrap().id, StepId::SelectMods);
    setup.on_back();
    assert_eq!(setup.take_events(), vec![SetupEvent::Exit]);
}

#[test]
fn going_back_skips_questions_that_are_already_answered() {
    let dir = game_dir(&["proton-ready"]);
    let work = SetupWork {
        is_step_complete: |step, _| step == StepId::SelectMods,
        ..work()
    };
    let mut setup = flow(GameKind::SA2, dir.path(), work);
    setup.current = setup
        .steps
        .iter()
        .position(|step| step.id == StepId::LanguageOptions)
        .unwrap();

    setup.on_back();

    assert_eq!(setup.step().unwrap().id, StepId::SteamConfig);
}

#[test]
fn the_action_button_does_nothing_without_a_secondary_action() {
    let dir = game_dir(&["proton-ready"]);
    let mut setup = flow(GameKind::SA2, dir.path(), work());

    setup.handle_pad(PadButton::Action);

    assert_eq!(setup.step().unwrap().id, StepId::SteamConfig);
    assert!(setup.take_events().is_empty());
}

#[test]
fn mods_toggle_both_ways_and_previews_page_forward() {
    let dir = game_dir(&["proton-ready"]);
    let mut harness = harness(flow(GameKind::SA2, dir.path(), work()));
    press(&mut harness, "Continue");
    assert_eq!(step_id(harness.state()), StepId::SelectMods);
    let mods = common::recommended_mods_for_game(GameKind::SA2);
    let selected = harness.state().flow.selected_mods.clone();

    let toggle = |harness: &mut Harness<'_, State>| {
        harness
            .get_by_role_and_label(egui::accesskit::Role::CheckBox, mods[0].name)
            .click();
        harness.run_steps(4);
    };
    toggle(&mut harness);
    assert_ne!(harness.state().flow.selected_mods, selected);
    toggle(&mut harness);
    let mut now = harness.state().flow.selected_mods.clone();
    now.sort_unstable();
    let mut before = selected;
    before.sort_unstable();
    assert_eq!(now, before);

    let paged = mods
        .iter()
        .position(|mod_entry| mod_entry.pictures.len() > 1)
        .expect("a mod with several pictures");
    act(&mut harness, |flow| flow.show_preview(Some(paged)));
    // Decode the picture now, so the preview draws it however slow the machine.
    let ctx = harness.ctx.clone();
    harness
        .state_mut()
        .images
        .as_mut()
        .expect("drawn once")
        .load_now(&ctx, mods[paged].pictures[0]);
    harness.step();
    press(&mut harness, "›");
    assert_eq!(harness.state().flow.preview.page, 1);

    // A single picture needs no page arrows.
    let single = mods
        .iter()
        .position(|mod_entry| mod_entry.pictures.len() == 1)
        .expect("a mod with one picture");
    act(&mut harness, |flow| flow.show_preview(Some(single)));
    assert!(harness.query_by_label("›").is_none());

    // A page without a picture shows just the name.
    act(&mut harness, |flow| flow.preview.page = usize::MAX);
    harness.get_by_role_and_label(egui::accesskit::Role::CheckBox, mods[paged].name);

    // With nothing to preview, the panel stays empty and paging is ignored.
    act(&mut harness, |flow| flow.preview.index = None);
    harness.state_mut().flow.turn_page(1);
    harness.get_by_label(mods[0].name);
}

#[test]
fn a_failed_task_can_be_retried_or_left() {
    let dir = game_dir(&["proton-ready", "fail-dotnet"]);
    let mut harness = harness(flow(GameKind::SA2, dir.path(), work()));
    press(&mut harness, "Continue");
    press(&mut harness, "Continue");
    press(&mut harness, "Install");

    run_until(&mut harness, "failure", |state| state.flow.error.is_some());
    harness.get_by_label("Setup Didn't Finish");
    harness.get_by_label("Failed");
    press(&mut harness, "Details");
    harness.get_by_label("dotnet failed");

    std::fs::remove_file(dir.path().join("fail-dotnet")).unwrap();
    press(&mut harness, "Try Again");
    run_until(&mut harness, "retry finished", |state| {
        step_id(state) == StepId::Complete
    });
}

#[test]
fn going_back_from_the_install_screen_returns_to_the_last_question() {
    let dir = game_dir(&["proton-ready", "fail-manager"]);
    let mut harness = harness(flow(GameKind::SA2, dir.path(), work()));
    act(&mut harness, |flow| {
        flow.on_next();
        flow.on_next();
        flow.on_next();
    });
    run_until(&mut harness, "failure", |state| state.flow.error.is_some());
    assert!(harness.state().flow.can_go_back());

    harness.state_mut().flow.back();
    assert_eq!(step_id(harness.state()), StepId::LanguageOptions);
    assert!(harness.state().flow.install.is_none());
}

#[test]
fn a_panicking_task_is_reported_as_an_error() {
    let dir = game_dir(&["proton-ready", "panic-dotnet"]);
    let mut harness = harness(flow(GameKind::SA2, dir.path(), work()));
    act(&mut harness, |flow| {
        flow.on_next();
        flow.on_next();
        flow.on_next();
    });

    run_until(&mut harness, "failure", |state| state.flow.error.is_some());
    assert!(
        harness
            .state()
            .flow
            .error
            .as_deref()
            .unwrap()
            .contains("runtime installer exploded")
    );
}

#[test]
fn cancelling_the_mod_download_waits_for_it_and_goes_back() {
    let dir = game_dir(&["proton-ready", "hold-mods"]);
    let mut harness = harness(flow(GameKind::SA2, dir.path(), work()));
    act(&mut harness, |flow| {
        flow.on_next();
        flow.on_next();
        flow.on_next();
    });
    run_until(&mut harness, "mods downloading", |state| {
        step_id(state) == StepId::DownloadMods
            && state
                .flow
                .install
                .as_ref()
                .is_some_and(|install| install.progress.display.is_some())
    });
    harness.get_by_label_contains("Downloading mods");
    // Busy steps ignore the main button and going back.
    harness.state_mut().flow.on_next();
    harness.state_mut().flow.on_back();
    harness.state_mut().flow.handle_pad(PadButton::Start);
    assert_eq!(step_id(harness.state()), StepId::DownloadMods);
    // A controller's X cancels, and Start does nothing here.
    assert_eq!(harness.state().flow.pad_action_label(), Some("Cancel"));
    assert_eq!(harness.state_mut().flow.pad_next_label(), None);

    harness.get_by_label("Cancel").click();
    harness.step();
    harness.step();
    harness.get_by_label("Cancelling…");
    // X has nothing left to do while it cancels.
    assert_eq!(harness.state().flow.pad_action_label(), None);
    run_until(&mut harness, "back to choices", |state| {
        step_id(state) == StepId::LanguageOptions
    });
    assert!(!dir.path().join("installed.txt").exists());
}

#[test]
fn install_texts_leave_room_for_the_status_icons() {
    let dir = game_dir(&["proton-ready", "hold-mods"]);
    let mut harness = harness(flow(GameKind::SA2, dir.path(), work()));
    act(&mut harness, |flow| {
        flow.on_next();
        flow.on_next();
        flow.on_next();
    });
    run_until(&mut harness, "mods downloading", |state| {
        step_id(state) == StepId::DownloadMods
    });
    let texts: Vec<String> = harness
        .state()
        .flow
        .install
        .as_ref()
        .unwrap()
        .tasks
        .iter()
        .flat_map(|task| [task.title.to_owned(), task.subtitle().to_owned()])
        .collect();
    // The card is in the middle of the 1280-point window. Each row has 8 + 16
    // points of margins and the status icon on the right.
    let icons_left = 640.0 + INSTALL_CARD_WIDTH / 2.0 - 8.0 - 16.0 - STATUS_ICON_SIZE;
    let mut checked = 0;
    for shape in &harness.output().shapes {
        if let egui::Shape::Text(text) = &shape.shape
            && texts.iter().any(|t| t == text.galley.text())
        {
            checked += 1;
            let bounds = text.visual_bounding_rect();
            assert!(
                bounds.right() <= icons_left,
                "{:?} {bounds:?}",
                text.galley.text()
            );
        }
    }
    assert!(checked >= texts.len(), "{checked} of {texts:?}");

    // The status icons fill the space the texts leave, at the right edge of
    // the row, one under the other.
    let row_right = icons_left + STATUS_ICON_SIZE;
    let in_its_space =
        |icon: egui::Rect| icon.left() >= icons_left - 0.5 && icon.right() <= row_right + 0.5;
    let spinners: Vec<egui::Rect> = harness
        .query_all_by_role(egui::accesskit::Role::ProgressIndicator)
        .map(|node| node.rect())
        .filter(|rect| (rect.width() - STATUS_ICON_SIZE).abs() < 0.5)
        .collect();
    assert_eq!(spinners.len(), 1, "the mods are still downloading");
    let spinner = spinners[0];
    assert!(
        in_its_space(spinner),
        "{spinner:?} in {icons_left}..{row_right}"
    );
    let done_marks: Vec<egui::Rect> = harness
        .output()
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "✔" => {
                Some(text.visual_bounding_rect())
            }
            _ => None,
        })
        .collect();
    assert_eq!(done_marks.len(), 2, "the runtimes and the mod manager");
    for mark in done_marks {
        assert!(in_its_space(mark), "{mark:?} in {icons_left}..{row_right}");
        assert!(
            (mark.center().x - spinner.center().x).abs() < 0.5,
            "{mark:?} is not under {spinner:?}"
        );
    }
    let _ = std::fs::remove_file(dir.path().join("hold-mods"));
}

#[test]
fn focus_starts_on_the_main_button_except_on_the_mod_list() {
    let dir = game_dir(&["proton-ready"]);
    let mut harness = harness(flow(GameKind::SA2, dir.path(), work()));
    harness.run_steps(2);
    assert!(harness.get_by_label("Continue").is_focused());

    // On the mod list the first mod has the focus instead.
    act(&mut harness, SetupFlow::on_next);
    assert_eq!(step_id(harness.state()), StepId::SelectMods);
    let first_mod = common::recommended_mods_for_game(GameKind::SA2)[0].name;
    let check_box = egui::accesskit::Role::CheckBox;
    assert!(
        harness
            .get_by_role_and_label(check_box, first_mod)
            .is_focused()
    );
    assert!(!harness.get_by_label("Continue").is_focused());

    // An error hides the list, so the button to try again has the focus.
    std::fs::write(dir.path().join("panic-complete"), "").unwrap();
    act(&mut harness, |flow| {
        flow.guarded("test", SetupFlow::on_next)
    });
    assert_eq!(step_id(harness.state()), StepId::SelectMods);
    harness.get_by_label("Something Went Wrong");
    assert!(harness.get_by_label("Try Again").is_focused());
}

static SIZE_LOOKUPS: AtomicUsize = AtomicUsize::new(0);

/// [`fake_size`], counting how many times it is asked.
fn counted_size(mod_entry: &ModEntry) -> Option<u64> {
    SIZE_LOOKUPS.fetch_add(1, Ordering::Relaxed);
    fake_size(mod_entry)
}

#[test]
fn download_sizes_are_looked_up_once_per_mod() {
    let dir = game_dir(&["proton-ready"]);
    let mut counting = work();
    counting.download_size_of = Some(counted_size);
    let mut setup = flow(GameKind::SA2, dir.path(), counting);
    // Poll for up to 20 s. Every line runs at least once, so line coverage
    // does not depend on how fast the lookups are.
    let poll_until = |setup: &mut SetupFlow, done: fn(&SetupFlow) -> bool| {
        (0..4000).any(|_| {
            std::thread::sleep(Duration::from_millis(5));
            setup.poll();
            done(setup)
        })
    };

    // The mod list opens twice before the sizes arrive, and once after.
    setup.on_next();
    setup.on_back();
    setup.on_next();
    assert_eq!(setup.step().map(|step| step.id), Some(StepId::SelectMods));
    assert!(
        poll_until(&mut setup, |setup| setup.estimates.is_some()),
        "the sizes never arrived"
    );
    setup.on_back();
    setup.on_next();
    assert!(
        poll_until(&mut setup, |setup| setup.estimates_rx.is_none()),
        "a lookup never ended"
    );

    let mods = common::recommended_mods_for_game(GameKind::SA2).len();
    assert_eq!(SIZE_LOOKUPS.load(Ordering::Relaxed), mods);
}

#[test]
fn cancelling_while_the_prefetch_finishes_installs_nothing() {
    let dir = game_dir(&["proton-ready", "hold-prefetch"]);
    let mut harness = harness(flow(GameKind::SA2, dir.path(), work()));
    act(&mut harness, |flow| {
        flow.on_next();
        flow.on_next();
        flow.on_next();
    });
    run_until(&mut harness, "waiting on the prefetch", |state| {
        step_id(state) == StepId::DownloadMods
    });
    harness.get_by_label_contains("1.0 / 2.0 MB");

    harness.state_mut().flow.handle_pad(PadButton::Action);
    run_until(&mut harness, "back to choices", |state| {
        step_id(state) == StepId::LanguageOptions
    });
    assert!(!dir.path().join("installed.txt").exists());

    // Installing again waits for the cancelled prefetch before the next one.
    std::fs::remove_file(dir.path().join("hold-prefetch")).unwrap();
    harness.state_mut().flow.on_next();
    run_until(&mut harness, "finished", |state| {
        step_id(state) == StepId::Complete
    });
}

fn mods_note(state: &State) -> Option<String> {
    let install = state.flow.install.as_ref()?;
    let mods_step = state
        .flow
        .steps
        .iter()
        .position(|step| step.id == StepId::DownloadMods)?;
    install
        .tasks
        .iter()
        .find(|task| task.step == mods_step)?
        .pending_note
        .clone()
}

#[test]
fn the_mods_row_shows_the_background_downloads_until_they_finish() {
    let dir = game_dir(&["proton-ready", "hold-manager", "hold-prefetch"]);
    let mut harness = harness(flow(GameKind::SA2, dir.path(), work()));
    act(&mut harness, |flow| {
        flow.on_next();
        flow.on_next();
        flow.on_next();
    });
    run_until(&mut harness, "download progress in the mods row", |state| {
        mods_note(state).is_some_and(|note| note.ends_with(" - 1.0 / 2.0 MB"))
    });
    harness.get_by_label_contains("1.0 / 2.0 MB");

    // Finished downloads leave the row's own description.
    std::fs::remove_file(dir.path().join("hold-prefetch")).unwrap();
    run_until(&mut harness, "downloads finished", |state| {
        mods_note(state).is_none()
    });
    assert_eq!(step_id(harness.state()), StepId::InstallModManager);

    std::fs::remove_file(dir.path().join("hold-manager")).unwrap();
    run_until(&mut harness, "finished", |state| {
        step_id(state) == StepId::Complete
    });
}

#[test]
fn the_mods_step_says_it_waits_for_downloads_before_any_report() {
    let dir = game_dir(&["proton-ready"]);
    let mut work = work();
    work.prefetch_archives = Some(silent_prefetch);
    let mut harness = harness(flow(GameKind::SA2, dir.path(), work));
    act(&mut harness, |flow| {
        flow.on_next();
        flow.on_next();
        flow.on_next();
    });
    run_until(&mut harness, "waiting on the prefetch", |state| {
        step_id(state) == StepId::DownloadMods
    });
    harness.get_by_label("Finishing downloads…");
    harness.state_mut().flow.handle_pad(PadButton::Action);
    run_until(&mut harness, "back to choices", |state| {
        step_id(state) == StepId::LanguageOptions
    });
}

#[test]
fn setup_installs_the_mods_without_background_downloads() {
    let dir = game_dir(&["proton-ready"]);
    let mut work = work();
    work.prefetch_archives = None;
    let mut harness = harness(flow(GameKind::SA2, dir.path(), work));
    act(&mut harness, |flow| {
        flow.on_next();
        flow.on_next();
        flow.on_next();
    });
    run_until(&mut harness, "finished", |state| {
        step_id(state) == StepId::Complete
    });
    assert!(dir.path().join("installed.txt").exists());
    assert!(!dir.path().join("prefetched").exists());
}

/// Reports nothing and runs until cancelled.
fn silent_prefetch(
    _: &Path,
    _: &[&ModEntry],
    cancel: &AtomicBool,
    _: &(dyn Fn(&'static str, PrefetchEvent) + Sync),
) {
    while !cancel.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn sadx_converts_and_shows_download_progress() {
    let dir = game_dir(&["proton-ready", "hold-manager"]);
    let mut harness = harness(flow(GameKind::SADX, dir.path(), work()));
    act(&mut harness, |flow| {
        flow.on_next();
        flow.on_next();
        flow.on_next();
    });
    run_until(&mut harness, "manager step", |state| {
        step_id(state) == StepId::InstallModManager
            && state
                .flow
                .install
                .as_ref()
                .is_some_and(|install| install.progress.display.is_some())
    });
    harness.get_by_label_contains("Downloading… - ");
    // Only the mod download can be cancelled.
    assert_eq!(harness.state().flow.pad_action_label(), None);
    assert!(dir.path().join("converted").exists());
    assert_eq!(harness.state().flow.title().0, "Installing");
    assert!(!harness.state().flow.can_go_back());

    std::fs::remove_file(dir.path().join("hold-manager")).unwrap();
    run_until(&mut harness, "finished", |state| {
        step_id(state) == StepId::Complete
    });
}

#[test]
fn installing_without_mods_skips_the_background_download() {
    let dir = game_dir(&["proton-ready", "hold-manager", "quiet-manager"]);
    let mut setup = flow(GameKind::SA2, dir.path(), work());
    setup.selected_mods.clear();
    let mut harness = harness(setup);
    act(&mut harness, SetupFlow::on_next);
    harness.get_by_label("No mods selected");
    act(&mut harness, |flow| {
        flow.on_next();
        flow.on_next();
    });
    assert!(harness.state().flow.prefetch.is_none());
    run_until(&mut harness, "manager step", |state| {
        step_id(state) == StepId::InstallModManager
    });
    harness.get_by_label("Starting…");
    std::fs::remove_file(dir.path().join("hold-manager")).unwrap();

    run_until(&mut harness, "finished", |state| {
        step_id(state) == StepId::Complete
    });
    assert!(!dir.path().join("prefetched").exists());
}

#[test]
fn sadx_presets_pick_their_mods() {
    let dir = game_dir(&["proton-ready"]);
    let mut harness = harness(flow(GameKind::SADX, dir.path(), work()));
    act(&mut harness, SetupFlow::on_next);
    let presets = common::presets_for_game(GameKind::SADX);
    harness.get_by_label(presets[0].description);

    press(&mut harness, "Preset");
    press(&mut harness, presets[1].name);
    harness.get_by_label(presets[1].description);
    let mods = common::recommended_mods_for_game(GameKind::SADX);
    let chosen: Vec<_> = harness
        .state()
        .flow
        .selected_mods
        .iter()
        .map(|&index| mods[index].name)
        .collect();
    assert_eq!(chosen.len(), presets[1].mod_names.len());

    // Unknown presets change nothing.
    harness.state_mut().flow.apply_preset(99);
    assert_eq!(harness.state().flow.matching_preset(), Some(1));
}

#[test]
fn presets_follow_mod_selection_and_custom_choices_stay_available() {
    let dir = game_dir(&["proton-ready"]);
    let mut harness = harness(flow(GameKind::SADX, dir.path(), work()));
    act(&mut harness, SetupFlow::on_next);
    let presets = common::presets_for_game(GameKind::SADX);
    let mods = common::recommended_mods_for_game(GameKind::SADX);
    harness.get_by_label(presets[0].description);

    let toggle = |harness: &mut Harness<'_, State>| {
        harness
            .get_by_role_and_label(egui::accesskit::Role::CheckBox, mods[0].name)
            .click();
        harness.run_steps(4);
    };
    toggle(&mut harness);
    assert_eq!(
        harness
            .get_by_label("Preset")
            .accesskit_node()
            .value()
            .as_deref(),
        Some("Custom")
    );
    assert!(harness.query_by_label(presets[0].description).is_none());
    press(&mut harness, "Preset");
    for preset in presets {
        harness.get_by_label(preset.name);
        assert!(
            harness
                .query_by_label(&format!("✔  {}", preset.name))
                .is_none()
        );
    }
    press(&mut harness, "Cancel");
    assert_eq!(
        harness
            .get_by_label("Preset")
            .accesskit_node()
            .value()
            .as_deref(),
        Some("Custom")
    );

    toggle(&mut harness);
    assert_eq!(
        harness
            .get_by_label("Preset")
            .accesskit_node()
            .value()
            .as_deref(),
        Some(presets[0].name)
    );
    harness.get_by_label(presets[0].description);
    assert_ne!(
        harness
            .get_by_label("Preset")
            .accesskit_node()
            .value()
            .as_deref(),
        Some("Custom")
    );
    press(&mut harness, "Preset");
    harness.get_by_label(&format!("✔  {}", presets[0].name));
    press(&mut harness, "Cancel");

    toggle(&mut harness);
    press(&mut harness, "Preset");
    press(&mut harness, presets[1].name);
    assert_eq!(
        harness
            .get_by_label("Preset")
            .accesskit_node()
            .value()
            .as_deref(),
        Some(presets[1].name)
    );
    harness.get_by_label(presets[1].description);
}

#[test]
fn manually_matching_another_preset_updates_its_label_and_picker() {
    let dir = game_dir(&["proton-ready"]);
    let mut harness = harness(flow(GameKind::SADX, dir.path(), work()));
    act(&mut harness, SetupFlow::on_next);
    let presets = common::presets_for_game(GameKind::SADX);
    let mods = common::recommended_mods_for_game(GameKind::SADX);
    act(&mut harness, |flow| {
        for (index, mod_entry) in mods.iter().enumerate().rev() {
            flow.set_mod_selected(index, presets[1].mod_names.contains(&mod_entry.name));
        }
    });
    assert_eq!(
        harness
            .get_by_label("Preset")
            .accesskit_node()
            .value()
            .as_deref(),
        Some(presets[1].name)
    );
    harness.get_by_label(presets[1].description);
    assert!(harness.query_by_label(presets[0].description).is_none());
    press(&mut harness, "Preset");
    harness.get_by_label(&format!("✔  {}", presets[1].name));
    harness.get_by_label(presets[0].name);
}

fn flow_with_mods(kind: GameKind, path: &Path, mods: ModChoice) -> SetupFlow {
    let game = Game::new(kind, path.to_path_buf());
    SetupFlow::new(
        game,
        work(),
        LanguageSelection::defaults_for(kind),
        Some(mods),
    )
}

fn mod_names(flow: &SetupFlow) -> Vec<&'static str> {
    let mods = common::recommended_mods_for_game(flow.game.kind);
    let mut names: Vec<_> = flow
        .selected_mods
        .iter()
        .map(|&index| mods[index].name)
        .collect();
    names.sort_unstable();
    names
}

#[test]
fn setup_starts_from_the_mods_picked_last_time() {
    let dir = game_dir(&[]);
    let presets = common::presets_for_game(GameKind::SADX);
    let sadx = common::recommended_mods_for_game(GameKind::SADX);
    let sa2 = common::recommended_mods_for_game(GameKind::SA2);

    let preset = flow_with_mods(
        GameKind::SADX,
        dir.path(),
        ModChoice::Preset(presets[1].name.to_owned()),
    );
    assert_eq!(preset.matching_preset(), Some(1));

    // Mods that left the catalog are dropped.
    let picked = flow_with_mods(
        GameKind::SA2,
        dir.path(),
        ModChoice::Mods(vec![sa2[1].name.to_owned(), "Gone Mod".to_owned()]),
    );
    assert_eq!(mod_names(&picked), vec![sa2[1].name]);
    let none = flow_with_mods(GameKind::SA2, dir.path(), ModChoice::Mods(Vec::new()));
    assert!(none.selected_mods.is_empty());

    // A preset that no longer exists falls back to the first one.
    let gone = flow_with_mods(
        GameKind::SADX,
        dir.path(),
        ModChoice::Preset("Gone Preset".to_owned()),
    );
    assert_eq!(gone.matching_preset(), Some(0));
    // Without presets, every mod.
    let all = flow_with_mods(GameKind::SA2, dir.path(), ModChoice::Preset("x".to_owned()));
    assert_eq!(all.selected_mods.len(), sa2.len());
    assert!(sadx.len() > presets[0].mod_names.len());
}

#[test]
fn picking_mods_asks_the_app_to_remember_them() {
    let dir = game_dir(&[]);
    let presets = common::presets_for_game(GameKind::SADX);
    let mut setup = flow(GameKind::SADX, dir.path(), work());
    setup.take_events();

    setup.apply_preset(1);
    assert_eq!(
        setup.take_events(),
        vec![SetupEvent::SaveMods(
            GameKind::SADX,
            ModChoice::Preset(presets[1].name.to_owned())
        )]
    );

    // Off any preset, the mods are kept by name, in catalog order.
    let extra = (0..common::recommended_mods_for_game(GameKind::SADX).len())
        .rev()
        .find(|index| !setup.selected_mods.contains(index))
        .unwrap();
    setup.set_mod_selected(extra, true);
    let names = mod_names(&setup);
    let Some(SetupEvent::SaveMods(GameKind::SADX, ModChoice::Mods(saved))) =
        setup.take_events().pop()
    else {
        panic!("the mods were not saved");
    };
    let mut sorted = saved.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, names);
    let reopened = flow_with_mods(GameKind::SADX, dir.path(), ModChoice::Mods(saved));
    assert_eq!(mod_names(&reopened), names);
}

#[test]
fn preset_matching_requires_exact_mod_sets_in_any_order() {
    let dir = game_dir(&[]);
    let mut setup = flow(GameKind::SADX, dir.path(), work());
    let mods = common::recommended_mods_for_game(GameKind::SADX);
    assert_eq!(setup.matching_preset(), Some(0));
    for index in 0..common::presets_for_game(GameKind::SADX).len() {
        setup.apply_preset(index);
        setup.selected_mods.reverse();
        assert_eq!(setup.matching_preset(), Some(index));
        let selected = setup.selected_mods.clone();
        let extra = (0..mods.len())
            .find(|index| !selected.contains(index))
            .unwrap();
        setup.set_mod_selected(extra, true);
        assert_eq!(setup.matching_preset(), None);
        setup.selected_mods = selected.clone();
        setup.selected_mods.pop();
        assert_eq!(setup.matching_preset(), None);
        setup.set_mod_selected(extra, true);
        assert_eq!(setup.matching_preset(), None);
    }
    setup.selected_mods.clear();
    assert_eq!(setup.matching_preset(), None);
    setup.selected_mods = (0..mods.len()).collect();
    assert_eq!(setup.matching_preset(), None);
    let mut sa2 = flow(GameKind::SA2, dir.path(), work());
    assert_eq!(sa2.matching_preset(), None);
    sa2.selected_mods.clear();
    assert_eq!(sa2.matching_preset(), None);
}

#[test]
fn the_preview_follows_the_focused_mod_and_turns_pages() {
    let dir = game_dir(&["proton-ready"]);
    let mut harness = harness(flow(GameKind::SADX, dir.path(), work()));
    act(&mut harness, SetupFlow::on_next);
    let mods = common::recommended_mods_for_game(GameKind::SADX);
    // The first chosen mod is previewed, with a Before/After badge.
    assert_eq!(harness.state().flow.preview.index, Some(0));
    harness.get_by_label(mods[0].full_description.unwrap_or(mods[0].description));
    run_until(&mut harness, "screenshot", |state| {
        state
            .images
            .as_ref()
            .is_some_and(|images| images.cached() > 0)
    });

    let pages = mods[0].pictures.len();
    assert!(pages > 1);
    harness.state_mut().flow.handle_pad(PadButton::NextPage);
    assert_eq!(harness.state().flow.preview.page, 1);
    harness.state_mut().flow.handle_pad(PadButton::PreviousPage);
    harness.state_mut().flow.handle_pad(PadButton::PreviousPage);
    assert_eq!(harness.state().flow.preview.page, pages - 1);
    press(&mut harness, "›");
    assert_eq!(harness.state().flow.preview.page, 0);
    press(&mut harness, "‹");
    assert_eq!(harness.state().flow.preview.page, pages - 1);
    harness.state_mut().flow.handle_pad(PadButton::Up);

    // Moving down the list previews the next mod.
    act(&mut harness, SetupFlow::focus_primary);
    harness.key_press(egui::Key::ArrowDown);
    harness.step();
    harness.step();
    assert_eq!(harness.state().flow.preview.index, Some(1));
    assert_eq!(harness.state().flow.preview.page, 0);

    let link = &mods[1].links[0];
    press(&mut harness, &format!("{}  ↗", link.label));
    assert_eq!(
        harness.state().events,
        vec![SetupEvent::OpenUri(link.url.to_owned())]
    );
}

#[test]
fn the_previous_page_button_turns_back() {
    let dir = game_dir(&["proton-ready"]);
    let mut setup = flow(GameKind::SADX, dir.path(), work());
    let mods = common::recommended_mods_for_game(GameKind::SADX);
    let index = mods
        .iter()
        .position(|mod_entry| mod_entry.pictures.len() > 2)
        .unwrap();
    let pages = mods[index].pictures.len();
    setup.preview = Preview {
        index: Some(index),
        page: 1,
    };

    setup.handle_pad(PadButton::PreviousPage);
    assert_eq!(setup.preview.page, 0);
    setup.handle_pad(PadButton::PreviousPage);
    assert_eq!(setup.preview.page, pages - 1);
}

#[test]
fn a_step_without_a_download_shows_no_progress_bar() {
    let dir = game_dir(&["proton-ready", "hold-dotnet"]);
    let mut harness = harness(flow(GameKind::SA2, dir.path(), work()));
    act(&mut harness, |flow| {
        flow.on_next();
        flow.on_next();
        flow.on_next();
    });
    run_until(&mut harness, ".NET step", |state| {
        step_id(state) == StepId::Dotnet && state.flow.busy()
    });
    harness.run_steps(2);
    // Only the spinner of the running task: no progress bar under the list.
    assert_eq!(
        harness
            .query_all_by_role(egui::accesskit::Role::ProgressIndicator)
            .count(),
        1
    );

    std::fs::remove_file(dir.path().join("hold-dotnet")).unwrap();
    run_until(&mut harness, "finished", |state| {
        step_id(state) == StepId::Complete
    });
}

#[test]
fn each_question_has_its_own_screen_and_the_work_shares_one() {
    let dir = game_dir(&["proton-ready"]);
    let mut setup = flow(GameKind::SA2, dir.path(), work());
    let position =
        |setup: &SetupFlow, id: StepId| setup.steps.iter().position(|step| step.id == id).unwrap();
    let key_at = |setup: &mut SetupFlow, id: StepId| {
        setup.current = position(setup, id);
        setup.screen_key()
    };

    let mods = key_at(&mut setup, StepId::SelectMods);
    let languages = key_at(&mut setup, StepId::LanguageOptions);
    let dotnet = key_at(&mut setup, StepId::Dotnet);
    let manager = key_at(&mut setup, StepId::InstallModManager);

    assert_ne!(mods, languages);
    assert_ne!(languages, dotnet);
    assert_eq!(dotnet, manager);
}

#[test]
fn layout_sizes_fit_the_window() {
    // Two columns from 900 points on, each with 24 points around it.
    assert_eq!(mod_columns(899.0), (false, 851.0));
    assert_eq!(mod_columns(1000.0), (true, 464.0));
    assert_eq!(mod_list_height(500.0), 460.0);
    assert_eq!(mod_list_height(100.0), 120.0);
    // 16:9 at the full width, unless the room below is short.
    assert_eq!(picture_size(320.0, 1000.0), Vec2::new(320.0, 180.0));
    let short = picture_size(1600.0, 200.0);
    assert!((short.y - 200.0 * PICTURE_SHARE).abs() < 1e-3);
    assert!((short.x - short.y * 16.0 / 9.0).abs() < 1e-3);
    assert_eq!(centering_space(500.0, 300.0), 100.0);
    assert_eq!(centering_space(300.0, 290.0), 24.0);
    // Centering measures again only when the height really changed.
    assert!(height_changed(300.0, 0.0));
    assert!(height_changed(300.0, 301.0));
    assert!(!height_changed(300.0, 300.0));
    assert!(!height_changed(300.0, 300.4));
    assert!(!height_changed(300.0, 300.5));
}

#[test]
fn the_preview_follows_the_mouse_while_a_mod_has_focus() {
    let dir = game_dir(&["proton-ready"]);
    let mut harness = harness(flow(GameKind::SADX, dir.path(), work()));
    act(&mut harness, SetupFlow::on_next);
    let mods = common::recommended_mods_for_game(GameKind::SADX);
    let row = |index: usize| (egui::accesskit::Role::CheckBox, mods[index].name);
    // The list opens with the first mod focused.
    let (role, name) = row(0);
    assert!(harness.get_by_role_and_label(role, name).is_focused());

    // Hovering other mods previews them, without clicking anywhere first.
    for index in [2, 1] {
        let (role, name) = row(index);
        harness.get_by_role_and_label(role, name).hover();
        harness.run_steps(2);
        assert_eq!(harness.state().flow.preview.index, Some(index));
    }
    // Resting on a mod keeps it, though another one still has focus.
    harness.run_steps(4);
    assert_eq!(harness.state().flow.preview.index, Some(1));

    // Leaving the list keeps the last one.
    harness.hover_at(egui::pos2(1270.0, 10.0));
    harness.run_steps(2);
    assert_eq!(harness.state().flow.preview.index, Some(1));

    // The keyboard takes over again from the focused mod.
    harness.key_press(egui::Key::ArrowDown);
    harness.run_steps(2);
    assert_eq!(harness.state().flow.preview.index, Some(1));
    harness.key_press(egui::Key::ArrowDown);
    harness.run_steps(2);
    assert_eq!(harness.state().flow.preview.index, Some(2));
}

#[test]
fn mods_without_screenshots_have_nothing_to_turn() {
    let dir = game_dir(&["proton-ready"]);
    let mut setup = flow(GameKind::SADX, dir.path(), work());
    setup.preview = Preview::default();
    setup.turn_page(1);
    let mods = common::recommended_mods_for_game(GameKind::SADX);
    let without = mods
        .iter()
        .position(|mod_entry| mod_entry.pictures.is_empty());
    if let Some(index) = without {
        setup.show_preview(Some(index));
        setup.turn_page(1);
        assert_eq!(setup.preview.page, 0);
    }
    assert!(setup.preview_entry().is_none() || without.is_some());
}

#[test]
fn narrow_windows_hide_the_preview_and_load_no_pictures() {
    let dir = game_dir(&["proton-ready"]);
    let mut harness = harness(flow(GameKind::SA2, dir.path(), work()));
    act(&mut harness, SetupFlow::on_next);
    let mods = common::recommended_mods_for_game(GameKind::SA2);
    let images = |harness: &Harness<'_, State>| {
        let images = harness.state().images.as_ref().expect("drawn once");
        (images.cached(), images.loading())
    };
    assert!(
        images(&harness).0 >= mods.len(),
        "every mod's first picture"
    );

    harness.set_size(egui::vec2(700.0, 800.0));
    harness.run_steps(3);
    assert!(
        harness
            .query_by_label(mods[0].full_description.unwrap())
            .is_none()
    );
    assert_eq!(images(&harness).1, 0, "nothing left to decode");
}

#[test]
fn the_preview_prefetches_the_pictures_it_may_show_next() {
    for kind in [GameKind::SADX, GameKind::SA2] {
        let mods = common::recommended_mods_for_game(kind);
        for index in 0..mods.len() {
            let order = prefetch_order(mods, Some(index), 0);
            assert!(order.len() <= super::super::images::SCREENSHOT_CACHE_LIMIT);
            let unique: std::collections::HashSet<_> = order.iter().collect();
            assert_eq!(unique.len(), order.len(), "no duplicates");
            for mod_entry in mods {
                if let Some(first) = mod_entry.pictures.first() {
                    assert!(order.contains(first), "{} first picture", mod_entry.name);
                }
            }
            for picture in mods[index].pictures {
                assert!(order.contains(picture), "every page of the mod in view");
            }
        }
    }

    let mods = common::recommended_mods_for_game(GameKind::SADX);
    let index = (1..mods.len() - 1)
        .find(|&index| {
            mods[index].pictures.len() > 3
                && !mods[index - 1].pictures.is_empty()
                && !mods[index + 1].pictures.is_empty()
        })
        .expect("a mod with many pictures between others");
    let pages = mods[index].pictures;
    let order = prefetch_order(mods, Some(index), 1);
    // The page in view, the next one, the one before.
    assert_eq!(order[..3], [pages[1], pages[2], pages[0]]);
    // Then the rows right below and above.
    assert_eq!(order[3], mods[index + 1].pictures[0]);
    assert_eq!(order[4], mods[index - 1].pictures[0]);
    assert_eq!(order.last(), pages.last());

    // With nothing in view, the top of the list comes first.
    let mods = common::recommended_mods_for_game(GameKind::SA2);
    let order = prefetch_order(mods, None, 0);
    assert_eq!(order[0], mods[0].pictures[0]);
    assert_eq!(order[1], mods[1].pictures[0]);
}

#[test]
fn failed_download_estimates_leave_the_size_unknown() {
    let dir = game_dir(&["proton-ready"]);
    let mut failing = work();
    failing.download_size_of = Some(exploding_size);
    let mut harness = harness(flow(GameKind::SA2, dir.path(), failing));
    let capture = crate::test_log::LogCapture::start();
    act(&mut harness, SetupFlow::on_next);

    run_until(&mut harness, "estimates", |state| {
        state.flow.estimates.is_some()
    });
    harness.get_by_label("Download size unknown");
    assert!(
        capture
            .contents()
            .contains("Failed to estimate mod downloads")
    );

    // Without a size lookup, sizes are unknown too.
    let mut offline = work();
    offline.download_size_of = None;
    let mut setup = flow(GameKind::SA2, dir.path(), offline);
    setup.on_next();
    let deadline = Instant::now() + Duration::from_secs(20);
    while setup.estimates.is_none() {
        assert!(Instant::now() < deadline);
        setup.poll();
    }
    assert!(
        setup
            .estimates
            .unwrap()
            .iter()
            .all(|estimate| estimate.size.is_none())
    );
}

#[test]
fn a_panicking_button_shows_a_recoverable_error() {
    let dir = game_dir(&["panic-steam"]);
    let mut setup = flow(GameKind::SA2, dir.path(), work());
    setup.guarded("test", SetupFlow::on_next);
    let mut harness = harness(setup);

    harness.get_by_label("Something Went Wrong");
    harness.get_by_label("Something went wrong. Please try again.");
    assert_eq!(harness.state_mut().flow.next_label(), Some("Try Again"));
    assert_eq!(harness.state().flow.secondary(), None);

    std::fs::remove_file(dir.path().join("panic-steam")).unwrap();
    press(&mut harness, "Try Again");
    harness.get_by_label("Proton 10.0 Needed");
}

#[test]
fn the_secondary_and_next_buttons_recover_from_panics() {
    fn boom(_: &mut SetupFlow) {
        panic!("boom");
    }
    let dir = game_dir(&["proton-ready"]);
    let mut setup = flow(GameKind::SA2, dir.path(), work());
    setup.guarded("test", boom);
    assert_eq!(
        setup.error.as_deref(),
        Some("Something went wrong. Please try again.")
    );

    // A failed press on the footer goes through the same guard.
    std::fs::write(dir.path().join("panic-steam"), "").unwrap();
    setup.error = None;
    setup.steam_status = Some(SteamConfigStatus {
        client: None,
        message: "Ready".into(),
        ready: true,
        version_unknown: false,
    });
    let mut harness = harness(setup);
    press(&mut harness, "Continue");
    harness.get_by_label("Something went wrong. Please try again.");
}

#[test]
fn a_panicking_back_button_shows_an_error() {
    let dir = game_dir(&["proton-ready"]);
    let mut setup = flow(GameKind::SA2, dir.path(), work());
    setup.on_next();
    setup.on_next();
    std::fs::write(dir.path().join("panic-complete"), "").unwrap();
    setup.back();
    assert_eq!(
        setup.error.as_deref(),
        Some("Something went wrong. Please try again.")
    );
    assert_eq!(setup.next_label(), Some("Try Again"));
}

#[test]
fn a_step_out_of_range_shows_nothing_and_does_nothing() {
    let dir = game_dir(&["proton-ready"]);
    let mut setup = flow(GameKind::SA2, dir.path(), work());
    setup.current = 99;
    setup.enter_step();
    setup.on_next();
    assert_eq!(setup.next_label(), None);
    assert_eq!(setup.secondary(), None);
    assert_eq!(setup.screen_position(), None);
    assert_eq!(setup.title().0, "Sonic Adventure 2");
    let mut harness = harness(setup);
    harness.run_steps(2);
    assert!(harness.state().events.is_empty());
}

#[test]
fn going_back_with_nothing_to_return_to_leaves_setup() {
    let dir = game_dir(&["proton-ready"]);
    let mut setup = flow(GameKind::SA2, dir.path(), work());
    // Pretend every step does work, so there is no question to go back to.
    for step in &mut setup.steps {
        if !matches!(step.id, StepId::Complete) {
            step.kind = StepKind::Auto;
        }
    }
    setup.current = 1;
    setup.go_back_to_choices();
    assert_eq!(setup.take_events(), vec![SetupEvent::Exit]);

    setup.steps.clear();
    assert_eq!(setup.skip_completed_steps(3), 3);
}

#[test]
fn the_install_view_ignores_unknown_steps() {
    let steps = steps::steps_for_game(GameKind::SA2);
    let game = Game::new(GameKind::SA2, "/not-used".into());
    let mut view = InstallView::new(&steps, GameRoot::open(&game).expect("Sonic game"));
    view.set_pending_note(0, Some("Ignored".to_owned()));
    view.show_error(0, "Ignored");
    assert!(view.tasks.iter().all(|task| task.pending_note.is_none()));
    assert!(
        view.tasks
            .iter()
            .all(|task| task.state == TaskState::Pending)
    );
}

#[test]
fn setup_reports_the_game_it_is_for() {
    let dir = game_dir(&[]);
    let mut setup = flow(GameKind::SA2, dir.path(), work());
    assert_eq!(setup.game().kind, GameKind::SA2);
    assert!(!setup.has_dialog());
    setup.open_picker(Picker::Preset);
    assert!(setup.has_dialog());
    setup.focus_primary();
    assert!(setup.focus_primary);
    let _ = SetupWork::real();
}

#[test]
fn the_real_mod_installer_writes_the_mod_manager_config() {
    // No mods means nothing to download, so this runs offline on a fake game folder.
    let dir = game_dir(&[]);
    let mut generating = 0;
    install_mods_with_pipeline(
        dir.path(),
        GameKind::SA2,
        &[],
        1280,
        800,
        LanguageSelection::defaults_for(GameKind::SA2),
        &mut |progress| {
            generating += usize::from(matches!(progress, InstallProgress::GeneratingConfig));
            Ok(())
        },
    )
    .unwrap();

    assert_eq!(generating, 1);
    assert!(dir.path().join("SAManager/Manager.json").is_file());
    let profile =
        std::fs::read_to_string(dir.path().join("mods/.modloader/profiles/Default.json")).unwrap();
    let profile: serde_json::Value = serde_json::from_str(&profile).unwrap();
    assert_eq!(profile["EnabledMods"], serde_json::json!([]));
}

#[test]
fn the_real_mod_installer_reports_pipeline_errors() {
    let dir = game_dir(&[]);
    let error = install_mods_with_pipeline(
        dir.path(),
        GameKind::SA2,
        &[],
        1280,
        800,
        LanguageSelection::defaults_for(GameKind::SA2),
        &mut |_| anyhow::bail!("stopped by the test"),
    )
    .unwrap_err();

    assert_eq!(error.to_string(), "stopped by the test");
    assert!(!dir.path().join("SAManager/Manager.json").exists());
}

#[test]
fn a_failed_preview_stops_spinning_and_keeps_the_badge_inside_the_picture() {
    let dir = game_dir(&["proton-ready"]);
    let mut harness = harness(flow(GameKind::SADX, dir.path(), work()));
    act(&mut harness, SetupFlow::on_next);
    let picture = harness.state().flow.preview_entry().unwrap().pictures[0];
    let mut images = ImageCache::with_decoder(&harness.ctx, |_| anyhow::bail!("bad image"));
    images.load_now(&harness.ctx, picture);
    harness.state_mut().images = Some(images);
    harness.run_steps(2);

    assert!(
        harness
            .query_by_role(egui::accesskit::Role::ProgressIndicator)
            .is_none()
    );
    let shapes = &harness.output().shapes;
    let badge = shapes
        .iter()
        .find_map(|clip| match &clip.shape {
            egui::Shape::Text(text) if text.galley.text() == "Before" => {
                Some(text.visual_bounding_rect())
            }
            _ => None,
        })
        .expect("before badge");
    assert!(shapes.iter().any(|clip| matches!(&clip.shape,
        egui::Shape::Rect(panel) if panel.fill == theme::CARD && panel.rect.contains_rect(badge)
    )));
}

#[test]
fn the_previous_button_wraps_to_the_last_dot_of_a_multi_page_preview() {
    let dir = game_dir(&["proton-ready"]);
    let mut harness = harness(flow(GameKind::SADX, dir.path(), work()));
    act(&mut harness, SetupFlow::on_next);
    let mods = common::recommended_mods_for_game(GameKind::SADX);
    let index = mods
        .iter()
        .position(|entry| entry.pictures.len() > 2)
        .unwrap();
    act(&mut harness, |flow| flow.show_preview(Some(index)));
    press(&mut harness, "‹");
    let last = mods[index].pictures.len() - 1;
    assert_eq!(harness.state().flow.preview.page, last);
    let dots: Vec<_> = harness
        .output()
        .shapes
        .iter()
        .filter_map(|clip| match &clip.shape {
            egui::Shape::Circle(dot) if dot.radius == 5.0 => Some(dot.fill),
            _ => None,
        })
        .collect();
    assert_eq!(dots.len(), last + 1);
    assert_eq!(dots[last], theme::TEXT);
    assert_eq!(dots[..last], vec![theme::CARD_RAISED; last]);
}

#[test]
fn page_buttons_keep_their_ids_while_the_picture_loads() {
    let dir = game_dir(&["proton-ready"]);
    let mut harness = harness(flow(GameKind::SADX, dir.path(), work()));
    act(&mut harness, SetupFlow::on_next);
    let ctx = harness.ctx.clone();
    fn slow(_: &str) -> anyhow::Result<egui::ColorImage> {
        std::thread::sleep(Duration::from_secs(2));
        anyhow::bail!("still loading")
    }
    harness.state_mut().images = Some(ImageCache::with_decoder(&ctx, slow));
    harness.run_steps(2);
    harness.get_by_role(egui::accesskit::Role::ProgressIndicator);
    let loading = harness.get_by_label("‹").accesskit_node().id();

    let mods = common::recommended_mods_for_game(GameKind::SADX);
    let mut images = ImageCache::new(&ctx);
    images.load_now(&ctx, mods[0].pictures[0]);
    harness.state_mut().images = Some(images);
    harness.run_steps(2);
    assert!(
        harness
            .query_by_role(egui::accesskit::Role::ProgressIndicator)
            .is_none()
    );
    assert_eq!(harness.get_by_label("‹").accesskit_node().id(), loading);
}

#[test]
fn shadow_setup_has_no_sonic_steps_and_opens_the_manager_by_shortcut() -> anyhow::Result<()> {
    let dir = game_dir(&["quiet-steam"]);
    let mut setup = flow(GameKind::Shadow, dir.path(), work());
    setup.resolution = Some((1280, 800));
    let mut harness = harness(setup);
    harness.get_by_label("SA Mod Manager");
    harness.get_by_label(crate::steam::shadow::setup_message());
    assert_eq!(
        harness.state_mut().flow.pad_next_label(),
        Some("Check Again")
    );
    std::fs::write(dir.path().join("proton-ready"), "")?;
    act(&mut harness, |flow| flow.handle_pad(PadButton::Start));
    assert_eq!(step_id(harness.state()), StepId::SelectMods);
    assert_eq!(harness.state().flow.matching_preset(), Some(0));
    assert_eq!(harness.state_mut().flow.pad_next_label(), Some("Install"));
    let mods = harness.state().flow.selected_downloads();
    assert_eq!(mods.len(), 4);
    assert!(matches!(
        mods[3].source,
        common::ModSource::GameBananaVariant { tag: "16x10", .. }
    ));
    harness.get_by_label("Choosing a mod turns off any conflicting mods.");
    act(&mut harness, |flow| flow.set_mod_selected(1, true));
    assert_eq!(harness.state().flow.selected_mods, [3, 4, 5, 1]);
    act(&mut harness, |flow| flow.set_mod_selected(0, true));
    assert_eq!(harness.state().flow.selected_mods, [3, 4, 5, 0]);
    press(&mut harness, "Preset");
    press(&mut harness, "Original Enhanced");
    assert_eq!(harness.state().flow.matching_preset(), Some(1));
    act(&mut harness, |flow| flow.handle_pad(PadButton::Start));
    run_until(&mut harness, "finish Shadow", |state| {
        step_id(state) == StepId::Complete
    });
    harness.get_by_label(crate::steam::shadow::finish_message());
    let cover = harness
        .output()
        .shapes
        .iter()
        .find_map(|clip| match &clip.shape {
            egui::Shape::Rect(rect) if rect.brush.is_some() && rect.rect.width() > 370.0 => {
                Some(rect.rect)
            }
            _ => None,
        })
        .expect("full-size cover on the finish screen");
    assert!((cover.width() - 380.0).abs() <= 1.0, "{cover:?}");
    assert!((cover.height() - 178.0).abs() <= 1.0, "{cover:?}");
    assert_eq!(
        harness.state().flow.pad_action_label(),
        Some("Open Manager")
    );
    let installed = std::fs::read_to_string(dir.path().join("installed.txt"))?;
    assert!(installed.starts_with("UI Fixes,Model Fixes,SFX Overhaul,High(er) Res Textures,Remastered Flashbacks,A Rank Stars Fix\n1280x800"));
    assert_eq!(std::fs::read_to_string(dir.path().join("prefetched"))?, "6");
    let id = crate::steam::shadow::launch_id(dir.path())?;
    press(&mut harness, "Open Manager");
    assert!(
        harness
            .state()
            .events
            .contains(&SetupEvent::OpenUri(format!("steam://rungameid/{id}")))
    );
    assert!(
        !harness
            .state()
            .events
            .iter()
            .any(|event| matches!(event, SetupEvent::SaveLanguages(..)))
    );
    Ok(())
}

#[test]
fn a_shadow_manager_path_that_steam_cannot_quote_never_opens_another_game() {
    let mut setup = flow(GameKind::Shadow, Path::new("/tmp/game$invalid"), work());
    setup.skip_to_the_last_step();
    setup.play_in_steam();
    assert!(setup.error.expect("path error").contains("quote"));
    assert!(setup.events.is_empty());
}

fn shows_status_icon(view: &Harness<'_, State>, icon: &str) -> bool {
    view.output()
        .shapes
        .iter()
        .any(|clip| matches!(&clip.shape, egui::Shape::Text(text) if text.galley.text() == icon))
}

#[test]
fn shadow_ready_screen_names_the_manager_and_continues_to_mods() {
    let dir = game_dir(&["proton-ready"]);
    let mut view = harness(flow(GameKind::Shadow, dir.path(), work()));
    view.get_by_label("SA Mod Manager");
    view.get_by_label("Proton ready: true");
    assert!(shows_status_icon(&view, "✔"));
    assert!(view.query_by_label("Check Again").is_none());
    press(&mut view, "Continue");
    assert_eq!(step_id(view.state()), StepId::SelectMods);
}

#[test]
fn controller_start_does_not_install_behind_an_open_preset_picker() {
    let dir = game_dir(&["proton-ready"]);
    let mut view = harness(flow(GameKind::Shadow, dir.path(), work()));
    press(&mut view, "Continue");
    press(&mut view, "Preset");
    assert!(view.state().flow.has_dialog());
    act(&mut view, |flow| flow.handle_pad(PadButton::Start));
    act(&mut view, SetupFlow::on_next);
    assert_eq!(step_id(view.state()), StepId::SelectMods);
    assert!(!view.state().flow.busy());
    press(&mut view, "Original Enhanced");
    assert_eq!(view.state().flow.matching_preset(), Some(1));
}

#[test]
fn shadow_install_rechecks_the_directory_after_selecting_mods() -> anyhow::Result<()> {
    use std::fs;
    let dir = tempfile::tempdir()?;
    let game = dir.path().join("selected");
    fs::create_dir(&game)?;
    fs::write(game.join("proton-ready"), [])?;
    let mut view = harness(flow(GameKind::Shadow, &game, work()));
    press(&mut view, "Continue");
    assert_eq!(step_id(view.state()), StepId::SelectMods);
    fs::rename(&game, dir.path().join("moved"))?;
    fs::create_dir(&game)?;
    fs::write(game.join("proton-ready"), [])?;
    press(&mut view, "Install");
    let flow = &view.state().flow;
    assert!(
        flow.error
            .as_deref()
            .is_some_and(|message| message.contains("no longer available"))
    );
    assert!(flow.install.is_none());
    assert!(!flow.busy());
    Ok(())
}

#[test]
fn shadow_work_step_shows_the_folder_error_before_the_install_view_exists() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("game");
    std::fs::create_dir(&path)?;
    let mut setup = flow(GameKind::Shadow, &path, work());
    std::fs::rename(&path, dir.path().join("moved"))?;
    setup.current = setup.steps.len() - 2;
    setup.enter_step();
    assert!(!setup.busy());
    assert!(setup.install.is_none());
    let mut view = harness(setup);
    view.run_steps(3);
    view.get_by_label("That installation is no longer available.");
    view.get_by_label("Try Again");
    act(&mut view, SetupFlow::on_back);
    assert_eq!(step_id(view.state()), StepId::SelectMods);
    Ok(())
}

#[test]
fn shadow_retry_cannot_write_to_a_replacement_game() -> anyhow::Result<()> {
    use crate::setup::shadow_profile;
    use std::fs;
    let dir = tempfile::tempdir()?;
    let selected = dir.path().join("first/game");
    let other = dir.path().join("second/game");
    for path in [&selected, &other] {
        fs::create_dir_all(path)?;
    }
    let mut service = work();
    service.install_mods = |path, _, _, _, _, _, _| {
        // The first network attempt fails. A parent changes during the wait.
        let original = path.canonicalize()?;
        let root = original.parent().and_then(Path::parent).expect("fixture");
        fs::rename(root.join("first"), root.join("moved"))?;
        std::os::unix::fs::symlink(root.join("second"), root.join("first"))?;
        fs::write(path.join("installed.txt"), b"retried")?;
        shadow_profile::apply(path, &[], &[])
    };
    let mut setup = flow(GameKind::Shadow, &selected, service);
    let (tx, _rx) = async_channel::unbounded();
    let root = GameRoot::open(&setup.game)?;
    let job = setup.install_mods_job(
        root,
        &Arc::new(AtomicBool::new(false)),
        tx,
        &Arc::new(ProgressSamples::default()),
    );
    let result = job();
    assert!(!other.join("installed.txt").exists());
    assert!(!other.join("mods").exists());
    let moved = dir.path().join("moved/game");
    assert_eq!(fs::read(moved.join("installed.txt"))?, b"retried");
    assert!(shadow_profile::is_managed(&moved));
    assert!(
        result
            .expect_err("moved while installing")
            .to_string()
            .contains("no longer available")
    );
    Ok(())
}

#[test]
fn shadow_rechecks_the_folder_between_steps_and_before_launch() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let folder = tmp.path().join("selected");
    std::fs::create_dir(&folder)?;
    let mut setup = flow(GameKind::Shadow, &folder, work());
    // The job runs synchronously, without a UI thread to drain progress
    // if a regression lets a download start.
    let (tx, progress) = async_channel::unbounded();
    let root = GameRoot::open(&setup.game)?;
    let job = setup.install_mods_job(
        root,
        &Arc::new(AtomicBool::new(false)),
        tx,
        &Arc::new(ProgressSamples::default()),
    );
    std::fs::rename(&folder, tmp.path().join("moved"))?;
    std::fs::create_dir(&folder)?;

    assert!(setup.game.verify_location().is_err());
    assert!(
        job()
            .expect_err("switched game")
            .to_string()
            .contains("no longer available")
    );
    assert!(progress.is_empty());
    setup.current = setup.steps.len() - 2;
    setup.enter_step();
    assert!(setup.error.take().is_some());
    assert!(!setup.busy());
    assert!(setup.install.is_none());
    // If a preceding worker still owns the original directory, a new step
    // must also stop before starting another worker at a redirected path.
    std::fs::remove_dir(&folder)?;
    std::fs::rename(tmp.path().join("moved"), &folder)?;
    setup.install = Some(InstallView::new(&setup.steps, GameRoot::open(&setup.game)?));
    std::fs::rename(&folder, tmp.path().join("moved"))?;
    setup.enter_step();
    assert!(setup.error.take().is_some());
    assert!(!setup.busy());
    setup.current += 1;
    setup.play_in_steam();
    assert!(setup.error.is_some());
    assert!(setup.events.is_empty());
    assert_eq!(setup.next_label(), Some("Try Again"));
    setup.on_next();
    assert_eq!(setup.next_label(), Some("Done"));
    setup.on_next();
    assert!(matches!(setup.events.as_slice(), [SetupEvent::Exit]));
    Ok(())
}

#[test]
fn shadow_manual_folder_conflict_stops_before_the_first_install_step() -> anyhow::Result<()> {
    let dir = game_dir(&["proton-ready"]);
    let mut view = harness(flow(GameKind::Shadow, dir.path(), work()));
    press(&mut view, "Continue");
    std::fs::create_dir_all(dir.path().join("mods/reloaded"))?;
    press(&mut view, "Install");
    let flow = &view.state().flow;
    assert!(
        flow.error
            .as_deref()
            .is_some_and(|msg| msg.contains("reloaded"))
    );
    assert!(!flow.busy());
    assert!(!dir.path().join("prefetched").exists());
    assert_eq!(step_id(view.state()), StepId::SelectMods);
    Ok(())
}

#[test]
fn shadow_sandbox_prompts_for_the_exact_steam_grant_before_setup() -> anyhow::Result<()> {
    use crate::test_env::set_var;
    use std::fs;
    let game = game_dir(&[]);
    fs::write(game.path().join("ShadowRecomp"), b"\x7fELF")?;
    let steam = game
        .path()
        .join(".var/app/com.valvesoftware.Steam/.local/share/Steam");
    let bin = steam.join("steamapps/common/Proton 10.0/files/bin");
    fs::create_dir_all(&bin)?;
    fs::write(bin.join("wine64"), "stub")?;
    fs::create_dir_all(steam.join("config"))?;
    fs::create_dir_all(steam.join("userdata/42"))?;
    fs::write(
        steam.join("config/config.vdf"),
        r#""InstallConfigStore" {}"#,
    )?;
    let mut tasks = work();
    tasks.steam_config_status = common::steam_config_status_in;
    let mut setup = flow(GameKind::Shadow, game.path(), tasks);
    fs::create_dir_all(steam.join("logs"))?;
    let log = fs::File::create(steam.join("logs/connection_log.txt"))?;
    log.lock_shared()?;
    setup.recheck_steam(steam);
    assert_eq!(setup.pad_next_label(), Some("Check Again"));
    let _lock = crate::test_env::lock();
    let previous = std::env::var_os("PATH");
    set_var("PATH", Some(game.path()));
    drop(log);
    setup.on_next();
    assert_eq!(setup.step().map(|s| s.id), Some(StepId::SteamConfig));
    // Two Start presses can be queued before another frame is rendered.
    let label = setup.pad_next_label();
    let message = setup.steam_status().message.clone();
    setup.on_next();
    assert_eq!(setup.step().map(|s| s.id), Some(StepId::SteamConfig));
    let mut view = harness(setup);
    let shows_warning = shows_status_icon(&view, "⚠");
    press(&mut view, "Confirm Access");
    set_var("PATH", previous);
    assert!(shows_warning);
    assert_eq!(label, Some("Confirm Access"));
    assert!(message.contains("Flatseal"));
    assert!(message.contains(&game.path().display().to_string()));
    assert_eq!(step_id(view.state()), StepId::SelectMods);
    Ok(())
}

#[test]
fn shadow_refreshes_the_download_estimate_without_pointer_or_controller_input() {
    let dir = game_dir(&["proton-ready"]);
    let mut view = harness(flow(GameKind::Shadow, dir.path(), work()));
    // A narrow window has no preview workers, so an image upload cannot
    // schedule a repaint and hide a broken download notification.
    view.set_size(egui::vec2(700.0, 800.0));
    view.run_steps(2);
    press(&mut view, "Continue");
    let (sender, receiver) = std::sync::mpsc::channel();
    let flow = &mut view.state_mut().flow;
    flow.estimates = None;
    flow.estimates_rx = Some(receiver);
    view.run_steps(12);
    view.get_by_label("Checking download size…");
    let delay = view.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    assert_eq!(delay, Duration::from_millis(100));
    assert!(!view.state().flow.busy());
    sender
        .send(Ok(vec![
            ModDownloadEstimate {
                size: Some(1_000_000),
                installed: false
            };
            9
        ]))
        .expect("active receiver");
    view.run_steps(12);
    view.get_by_label("4 MB to download");
    assert_eq!(
        view.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay,
        std::time::Duration::MAX
    );
}

#[test]
fn shadow_estimates_check_the_installed_aspect_ratio_before_skipping_a_download()
-> anyhow::Result<()> {
    let game = game_dir(&["proton-ready"]);
    let dir = game.path().join("mods/Remastered Flashbacks");
    std::fs::create_dir_all(dir.join("Level/assets"))?;
    std::fs::write(dir.join("Level/assets/old.TXD"), "deck")?;
    std::fs::write(
        dir.join("mod.ini"),
        "Name=16x10 Remastered Flashbacks\nGameBananaItemId=747389",
    )?;
    for (resolution, expected) in [((1920, 1080), false), ((1280, 800), true)] {
        let mut setup = flow(GameKind::Shadow, game.path(), work());
        setup.resolution = Some(resolution);
        setup.on_next();
        let variant = setup
            .estimates_rx
            .take()
            .expect("size request")
            .recv_timeout(Duration::from_secs(5))??[5];
        assert_eq!(variant.installed, expected);
        assert_eq!(variant.size.is_none(), expected);
    }
    Ok(())
}
