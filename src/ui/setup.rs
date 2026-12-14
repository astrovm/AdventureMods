//! The setup flow for one game: every choice first, then all the work on one
//! install screen, then a finish screen.

use crate::setup::GameRoot;
use crate::steam::shadow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, OnceLock, mpsc};
use std::time::Instant;

use egui::{RichText, Ui, Vec2};

use super::dialogs::{Answer, ChoiceDialog};
use super::gamepad::PadButton;
use super::images::{ImageCache, cover_resource};
use super::motion;
use super::progress::{
    ModDownloadEstimate, PrefetchProgress, ProgressDisplay, ProgressMsg, ProgressSamples,
    ProgressState, apply_install_progress, download_size_text, drain_progress_updates,
    estimate_mod_downloads, initial_preview_index, publish_step_bytes, remote_mod_download_size,
    resolution_or_fallback, subtitle_language_index, subtitle_language_labels,
    voice_language_index, voice_language_labels,
};
use super::theme;
use super::widgets::{self, ButtonKind, Tone};
use crate::blocking;
use crate::external::download::ProgressFn;
use crate::setup::common::{self, ModEntry, SteamConfigStatus};
use crate::setup::config::{LanguageSelection, ModChoice, SubtitleLanguage, VoiceLanguage};
use crate::setup::pipeline::{self, InstallProgress, PrefetchEvent};
use crate::setup::shadow_catalog;
use crate::setup::steps::{self, SetupStep, StepId, StepKind};
use crate::steam::game::{Game, GameKind};
use crate::{i18n, tr, trf};

/// Looks up how many bytes installing a mod downloads.
pub type DownloadSizeFn = fn(&ModEntry) -> Option<u64>;
/// Downloads the selected mods' archives ahead of the install step, reporting
/// what each download is doing.
pub type PrefetchFn =
    fn(&Path, &[&ModEntry], &AtomicBool, &(dyn Fn(&'static str, PrefetchEvent) + Sync));
/// Installs the chosen mods and writes the configs.
pub type InstallModsFn = fn(
    &Path,
    GameKind,
    &[&ModEntry],
    u32,
    u32,
    LanguageSelection,
    &mut dyn FnMut(InstallProgress<'_>) -> anyhow::Result<()>,
) -> anyhow::Result<()>;

type InstallManagerFn =
    fn(&Path, GameKind, Option<ProgressFn>, Option<&shadow::Client>) -> anyhow::Result<()>;

/// The work behind each step. Tests swap in fakes so nothing touches the
/// network or a real Proton prefix.
#[derive(Clone, Copy)]
pub struct SetupWork {
    pub(crate) install_runtimes: fn(&Path, GameKind, Option<&shadow::Client>) -> anyhow::Result<()>,
    pub convert_steam: fn(&Path, Option<ProgressFn>) -> anyhow::Result<()>,
    pub(crate) install_mod_manager: InstallManagerFn,
    pub install_mods: InstallModsFn,
    pub download_size_of: Option<DownloadSizeFn>,
    pub prefetch_archives: Option<PrefetchFn>,
    pub steam_config_status: fn(&Game, &[PathBuf]) -> SteamConfigStatus,
    pub is_step_complete: fn(StepId, &Game) -> bool,
}

impl SetupWork {
    pub fn real() -> Self {
        Self {
            install_runtimes: crate::external::runtime_installer::install_for_game_in,
            convert_steam: crate::setup::sadx::convert_steam_to_2004,
            install_mod_manager: common::install_mod_manager_in,
            install_mods: install_mods_with_pipeline,
            download_size_of: Some(remote_mod_download_size),
            prefetch_archives: Some(pipeline::prefetch_mod_archives),
            steam_config_status: common::steam_config_status_in,
            is_step_complete: common::is_step_complete,
        }
    }
}

fn install_mods_with_pipeline(
    game_path: &Path,
    game_kind: GameKind,
    mods: &[&ModEntry],
    width: u32,
    height: u32,
    languages: LanguageSelection,
    progress: &mut dyn FnMut(InstallProgress<'_>) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    pipeline::install_selected_mods_and_generate_config_with_progress(
        game_path, game_kind, mods, width, height, languages, progress,
    )
}

/// What the setup flow asks of the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupEvent {
    /// Leave setup for the game list.
    Exit,
    OpenUri(String),
    OpenManager(PathBuf, u64, Arc<OnceLock<String>>),
    ChooseSteamFolder,
    SaveLanguages(GameKind, LanguageSelection),
    SaveMods(GameKind, ModChoice),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TaskState {
    Pending,
    Running,
    Done,
    Failed,
}

/// One checklist row for a work step.
struct InstallTask {
    step: usize,
    title: &'static str,
    description: String,
    /// Shown instead of the description while the task waits its turn.
    pending_note: Option<String>,
    state: TaskState,
}

impl InstallTask {
    fn subtitle(&self) -> &str {
        match self.state {
            TaskState::Done => tr!("Done"),
            TaskState::Failed => tr!("Failed"),
            TaskState::Pending => self.pending_note.as_deref().unwrap_or(&self.description),
            TaskState::Running => &self.description,
        }
    }
}

/// The install screen: a checklist of every work step, the current step's
/// progress, and the error if one failed.
struct InstallView {
    root: GameRoot,
    tasks: Vec<InstallTask>,
    show_progress: bool,
    progress: ProgressState,
    error: Option<String>,
}

impl InstallView {
    fn new(all_steps: &[SetupStep], root: GameRoot) -> Self {
        let tasks = all_steps
            .iter()
            .enumerate()
            .filter(|(_, step)| step.kind.is_work())
            .map(|(step, info)| InstallTask {
                step,
                title: info.title,
                description: info.description.clone(),
                pending_note: None,
                state: TaskState::Pending,
            })
            .collect();
        Self {
            root,
            tasks,
            show_progress: false,
            progress: ProgressState::default(),
            error: None,
        }
    }

    /// Mark tasks before `current` done, `current` running and the rest pending.
    fn show_step(&mut self, all_steps: &[SetupStep], current: usize) {
        for task in &mut self.tasks {
            task.state = match task.step.cmp(&current) {
                std::cmp::Ordering::Less => TaskState::Done,
                std::cmp::Ordering::Equal => TaskState::Running,
                std::cmp::Ordering::Greater => TaskState::Pending,
            };
        }
        self.error = None;
        self.show_progress = all_steps
            .get(current)
            .is_some_and(|step| matches!(step.kind, StepKind::Download));
        self.progress = ProgressState::default();
    }

    fn show_error(&mut self, current: usize, message: &str) {
        if let Some(task) = self.tasks.iter_mut().find(|task| task.step == current) {
            task.state = TaskState::Failed;
        }
        self.show_progress = false;
        self.error = Some(message.to_owned());
    }

    /// Say what a waiting task is already doing in the background.
    fn set_pending_note(&mut self, step: usize, note: Option<String>) {
        if let Some(task) = self.tasks.iter_mut().find(|task| task.step == step) {
            task.pending_note = note;
        }
    }
}

/// Background download of the selected mods' archives. `done` closes when
/// the downloads stop, finished or cancelled.
struct Prefetch {
    cancel: Arc<AtomicBool>,
    done: async_channel::Receiver<()>,
    progress: Arc<PrefetchProgress>,
}

/// Work running for a step on another thread.
struct RunningTask {
    cancel: Arc<AtomicBool>,
    result: Receiver<anyhow::Result<()>>,
    progress: async_channel::Receiver<ProgressMsg>,
    samples: Arc<ProgressSamples>,
}

/// The footer's second button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Secondary {
    PlayInSteam,
    OpenManager,
    ChooseSteamFolder,
    Cancel,
    Cancelling,
}

impl Secondary {
    fn label(self) -> &'static str {
        match self {
            Self::PlayInSteam => tr!("Play in Steam"),
            Self::OpenManager => tr!("Open Manager"),
            Self::ChooseSteamFolder => tr!("Choose Steam Folder"),
            Self::Cancel => tr!("Cancel"),
            Self::Cancelling => tr!("Cancelling…"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Picker {
    Preset,
    Subtitles,
    Voices,
}

/// Which mod the preview shows, and which of its screenshots.
#[derive(Default)]
struct Preview {
    index: Option<usize>,
    page: usize,
}

/// The mod rows under focus and under the pointer last frame.
#[derive(Default, PartialEq)]
struct Pointed {
    focused: Option<usize>,
    hovered: Option<usize>,
}

pub struct SetupFlow {
    game: Game,
    work: SetupWork,
    steps: Vec<SetupStep>,
    current: usize,
    /// The Proton check is only part of the flow when it was needed.
    steam_check_needed: bool,
    selected_mods: Vec<usize>,
    languages: LanguageSelection,
    // Steam/Proton status for the current visit to the Steam step. Refreshed
    // whenever the user navigates or asks to check again.
    steam_status: Option<SteamConfigStatus>,
    // A cached status can change between two input events in a single frame.
    displayed_client: Option<shadow::Client>,
    steam_folders: Vec<PathBuf>,
    client: Option<shadow::Client>,
    estimates: Option<Vec<ModDownloadEstimate>>,
    estimates_rx: Option<Receiver<anyhow::Result<Vec<ModDownloadEstimate>>>>,
    preview: Preview,
    pointed: Pointed,
    install: Option<InstallView>,
    task: Option<RunningTask>,
    prefetch: Option<Prefetch>,
    /// Non-blocking folder and launcher errors belong to the current step.
    pub(super) step_notice: Arc<OnceLock<String>>,
    error: Option<String>,
    cancelling: bool,
    picker: Option<(Picker, ChoiceDialog)>,
    /// The game's monitor resolution, for the mod configs.
    pub resolution: Option<(u32, u32)>,
    focus_primary: bool,
    events: Vec<SetupEvent>,
}

impl SetupFlow {
    /// Setup for `game`, starting from the mods picked last time, or the
    /// first preset (every mod without presets) when there is no such choice.
    pub fn new(
        game: Game,
        work: SetupWork,
        languages: LanguageSelection,
        mods: Option<ModChoice>,
    ) -> Self {
        let presets = common::presets_for_game(game.kind);
        let saved_preset = |name: &str| presets.iter().find(|preset| preset.name == name);
        let wanted: Option<Vec<&str>> = match &mods {
            Some(ModChoice::Preset(name)) => {
                saved_preset(name).map(|preset| preset.mod_names.to_vec())
            }
            Some(ModChoice::Mods(names)) => Some(names.iter().map(String::as_str).collect()),
            None => None,
        }
        .or_else(|| presets.first().map(|preset| preset.mod_names.to_vec()));
        let selected_mods = common::recommended_mods_for_game(game.kind)
            .iter()
            .enumerate()
            .filter(|(_, mod_entry)| {
                wanted
                    .as_ref()
                    .is_none_or(|names| names.contains(&mod_entry.name))
            })
            .map(|(index, _)| index)
            .collect();
        let mut flow = Self {
            steps: steps::steps_for_game(game.kind),
            game,
            work,
            current: 0,
            steam_check_needed: false,
            selected_mods,
            languages,
            steam_status: None,
            displayed_client: None,
            steam_folders: Vec::new(),
            client: None,
            estimates: None,
            estimates_rx: None,
            preview: Preview::default(),
            pointed: Pointed::default(),
            install: None,
            task: None,
            prefetch: None,
            step_notice: Arc::default(),
            error: None,
            cancelling: false,
            picker: None,
            resolution: None,
            focus_primary: true,
            events: Vec::new(),
        };
        flow.current = flow.skip_completed_steps(0);
        flow.steam_check_needed = flow.current == 0;
        flow.enter_step();
        flow
    }

    pub fn game(&self) -> &Game {
        &self.game
    }

    pub fn take_events(&mut self) -> Vec<SetupEvent> {
        std::mem::take(&mut self.events)
    }

    pub fn focus_primary(&mut self) {
        self.focus_primary = true;
    }

    /// Whether a picker dialog is open, so B closes it instead of going back.
    pub fn has_dialog(&self) -> bool {
        // A second input can arrive in the same frame, before the app
        // has drained the request and opened the native folder chooser.
        self.picker.is_some() || self.events.contains(&SetupEvent::ChooseSteamFolder)
    }

    fn step(&self) -> Option<&SetupStep> {
        self.steps.get(self.current)
    }

    fn is_last_step(&self) -> bool {
        self.current + 1 >= self.steps.len()
    }

    #[cfg(test)]
    pub(crate) fn skip_to_the_last_step(&mut self) {
        self.current = self.steps.len() - 1;
    }

    fn on_work_step(&self) -> bool {
        self.step().is_some_and(|step| step.kind.is_work())
    }

    pub fn busy(&self) -> bool {
        self.task.is_some()
    }

    /// Show the current step and start its work, if it has any.
    fn enter_step(&mut self) {
        self.step_notice = Arc::default();
        self.error = None;
        self.cancelling = false;
        self.focus_primary = true;
        // Steps only change while nothing runs.
        debug_assert!(self.task.is_none());

        let Some(step) = self.step().cloned() else {
            return;
        };
        if !step.kind.is_work() {
            // Leaving the install screen: the next one builds it again.
            self.install = None;
            if step.id == StepId::SelectMods {
                self.request_download_estimates();
                if self.preview.index.is_none() {
                    let mods = common::recommended_mods_for_game(self.game.kind);
                    self.show_preview(initial_preview_index(mods.len(), &self.selected_mods));
                }
            }
            return;
        }

        if self.install.is_none() {
            let root = match GameRoot::open(&self.game) {
                Ok(root) => root,
                Err(err) => return self.show_error(&err.to_string()),
            };
            self.install = Some(InstallView::new(&self.steps, root.clone()));
            self.start_prefetch(root);
        } else if let Err(err) = self.game.verify_location() {
            return self.show_error(&err.to_string());
        }
        let current = self.current;
        let install = self
            .install
            .as_mut()
            .expect("install view was just created");
        install.show_step(&self.steps, current);
        let root = install.root.clone();
        self.start_task(step.id, root);
    }

    fn selected_downloads(&self) -> Vec<&'static ModEntry> {
        let mods = common::recommended_mods_for_game(self.game.kind);
        let (width, height) = resolution_or_fallback(self.resolution);
        self.selected_mods
            .iter()
            .filter_map(|index| mods.get(*index))
            .map(|entry| shadow_catalog::for_display(entry, width, height))
            .collect()
    }

    /// Start downloading the selected mods now, so they arrive while the
    /// runtime, conversion and mod manager install.
    fn start_prefetch(&mut self, root: GameRoot) {
        let selected = self.selected_downloads();
        if selected.is_empty() {
            return;
        }

        let previous = self.prefetch.take();
        let prefetch_archives = self.work.prefetch_archives;
        let cancel = Arc::new(AtomicBool::new(false));
        let (done_tx, done) = async_channel::bounded::<()>(1);
        let progress = Arc::new(PrefetchProgress::new(selected.len()));
        let worker_cancel = cancel.clone();
        let worker_progress = progress.clone();
        std::thread::spawn(move || {
            // Never two writers for one archive: let a cancelled run stop first.
            if let Some(previous) = previous {
                let _ = previous.done.recv_blocking();
            }
            if let Some(prefetch_archives) = prefetch_archives {
                let report = |name: &'static str, event: PrefetchEvent| {
                    worker_progress.record(name, event, Instant::now());
                };
                prefetch_archives(root.path(), &selected, &worker_cancel, &report);
            }
            drop(done_tx);
        });
        self.prefetch = Some(Prefetch {
            cancel,
            done,
            progress,
        });
        self.show_prefetch_progress(Instant::now());
    }

    /// Show what the background downloads are doing: in the mods row while
    /// earlier steps run, and on the bar while the mods step waits for them.
    fn show_prefetch_progress(&mut self, now: Instant) {
        let mods_step = self
            .steps
            .iter()
            .position(|step| step.id == StepId::DownloadMods);
        let (Some(prefetch), Some(install), Some(mods_step)) =
            (&self.prefetch, &mut self.install, mods_step)
        else {
            return;
        };
        let running = !prefetch.done.is_closed();
        let display = prefetch.progress.display(now).filter(|_| running);
        let note = display.as_ref().map_or_else(
            || tr!("Downloading in the background").to_owned(),
            |display| display.text.clone(),
        );
        install.set_pending_note(mods_step, running.then_some(note));
        if self.current == mods_step
            && self.task.is_some()
            && let Some(display) = display
        {
            install.progress.display = Some(display);
        }
    }

    fn cancel_prefetch(&self) {
        if let Some(prefetch) = &self.prefetch {
            prefetch.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn start_task(&mut self, step_id: StepId, root: GameRoot) {
        let cancel = Arc::new(AtomicBool::new(false));
        let (result_tx, result) = mpsc::channel();
        let (progress_tx, progress) = async_channel::bounded::<ProgressMsg>(32);
        let samples = Arc::new(ProgressSamples::default());
        let kind = self.game.kind;
        let work = self.work;

        let client = self.client.clone();
        let job: Box<dyn FnOnce() -> anyhow::Result<()> + Send> = match step_id {
            StepId::Dotnet => {
                Box::new(move || (work.install_runtimes)(root.path(), kind, client.as_ref()))
            }
            StepId::ConvertSteam => {
                let progress = step_progress(progress_tx, samples.clone());
                Box::new(move || (work.convert_steam)(root.path(), Some(progress)))
            }
            StepId::InstallModManager => {
                let progress = step_progress(progress_tx, samples.clone());
                Box::new(move || {
                    (work.install_mod_manager)(root.path(), kind, Some(progress), client.as_ref())
                })
            }
            // Only work steps run, and this is the last one.
            other => {
                debug_assert_eq!(other, StepId::DownloadMods);
                self.install_mods_job(root, &cancel, progress_tx, &samples)
            }
        };

        std::thread::spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
            let _ = result_tx.send(blocking::flatten_spawn_result(outcome));
        });
        self.task = Some(RunningTask {
            cancel,
            result,
            progress,
            samples,
        });
    }

    /// Wait for the background downloads, then install the chosen mods.
    fn install_mods_job(
        &mut self,
        root: GameRoot,
        cancel: &Arc<AtomicBool>,
        progress_tx: async_channel::Sender<ProgressMsg>,
        samples: &Arc<ProgressSamples>,
    ) -> Box<dyn FnOnce() -> anyhow::Result<()> + Send> {
        // Never write an archive the prefetch is still writing.
        let prefetch_done = self.prefetch.as_ref().map(|prefetch| prefetch.done.clone());
        if prefetch_done.is_some()
            && let Some(install) = &mut self.install
        {
            install.progress.display = Some(ProgressDisplay {
                fraction: None,
                pulse: true,
                text: tr!("Finishing downloads…").to_owned(),
            });
        }
        let selected = self.selected_downloads();
        let (width, height) = resolution_or_fallback(self.resolution);
        let languages = self.languages;
        let game = self.game.clone();
        let work = self.work;
        let cancel = cancel.clone();
        let samples = samples.clone();
        Box::new(move || {
            if let Some(done) = prefetch_done {
                let _ = done.recv_blocking();
            }
            // Cancel may have ended the wait; install nothing then.
            if cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            game.verify_location()?;
            let total = selected.len();
            (work.install_mods)(
                root.path(),
                game.kind,
                &selected,
                width,
                height,
                languages,
                &mut |progress| {
                    apply_install_progress(progress, &cancel, &progress_tx, &samples, total)
                },
            )?;
            game.verify_location()
        })
    }

    /// Pick up background results. Call once per frame.
    pub fn poll(&mut self) {
        if let Some(Ok(result)) = self.estimates_rx.as_ref().map(Receiver::try_recv) {
            self.estimates = Some(result.unwrap_or_else(|err| {
                tracing::warn!("Failed to estimate mod downloads: {err}");
                let mods = common::recommended_mods_for_game(self.game.kind);
                vec![ModDownloadEstimate::default(); mods.len()]
            }));
            self.estimates_rx = None;
        }

        self.show_prefetch_progress(Instant::now());
        let Some(task) = &self.task else {
            return;
        };
        if let Some(install) = &mut self.install {
            drain_progress_updates(&task.progress, &mut install.progress);
            task.samples.apply_to(&mut install.progress);
        }
        // The worker always reports, even when the work panicked.
        let Ok(result) = task.result.try_recv() else {
            return;
        };
        let cancelled = task.cancel.load(Ordering::Relaxed);
        self.task = None;

        // A cancelled task never moves setup on, even if it finished.
        if cancelled {
            self.go_back_to_choices();
            return;
        }
        match result {
            Ok(()) => self.advance_step(),
            Err(err) => self.show_error(&format!("{err:#}")),
        }
    }

    fn request_download_estimates(&mut self) {
        if self.estimates.is_some() || self.estimates_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let path = self.game.path.clone();
        let mods = common::recommended_mods_for_game(self.game.kind);
        let size_of = self.work.download_size_of;
        let (width, height) = resolution_or_fallback(self.resolution);
        std::thread::spawn(move || {
            let estimates = std::panic::catch_unwind(|| {
                estimate_mod_downloads(&path, mods, (width, height), |mod_entry| {
                    size_of.and_then(|size_of| size_of(mod_entry))
                })
            });
            let _ = tx.send(blocking::spawn_result(estimates));
        });
        self.estimates_rx = Some(rx);
    }

    fn advance_step(&mut self) {
        let next = self.current + 1;
        if next < self.steps.len() {
            self.current = self.skip_completed_steps(next);
            self.enter_step();
        }
    }

    fn skip_completed_steps(&self, start: usize) -> usize {
        let Some(last) = self.steps.len().checked_sub(1) else {
            return start;
        };
        // Never skip the last step, the finish screen.
        (start..last)
            .find(|&index| {
                let id = self.steps[index].id;
                let complete = (self.work.is_step_complete)(id, &self.game);
                if complete {
                    tracing::info!("Auto-skipping completed step: {id}");
                }
                !complete
            })
            .unwrap_or(last.max(start))
    }

    pub(super) fn steam_root(&self) -> Option<&Path> {
        self.steam_folders.first().map(PathBuf::as_path)
    }

    pub(super) fn recheck_steam(&mut self, folder: PathBuf) {
        self.step_notice = Arc::default();
        self.steam_folders = vec![folder];
        self.client = None;
        self.steam_status = None;
        self.displayed_client = None;
        self.focus_primary = true;
    }

    pub(super) fn grant_proton_library(&mut self, root: PathBuf, library: PathBuf) {
        self.recheck_steam(root);
        self.steam_folders.push(library);
    }

    fn steam_status(&mut self) -> &SteamConfigStatus {
        let work = self.work;
        let game = &self.game;
        self.steam_status
            .get_or_insert_with(|| (work.steam_config_status)(game, &self.steam_folders))
    }

    pub fn on_next(&mut self) {
        if self.busy() || self.has_dialog() {
            return;
        }
        if !self.is_last_step()
            && let Err(err) = self.game.verify_location()
        {
            return self.show_error(&err.to_string());
        }
        // Only Confirm Access can accept the exact grant the user saw.
        let displayed = self.displayed_client.take();
        self.steam_status = None;

        if self.error.is_some() {
            // Retry the current step.
            self.enter_step();
            return;
        }
        let Some(step_id) = self.step().map(|step| step.id) else {
            return;
        };
        if self.is_last_step() {
            self.exit();
            return;
        }
        if step_id == StepId::SteamConfig {
            let status = self.steam_status();
            let needs_confirmation = status.client.as_ref().is_some_and(|client| {
                client.access_prompt.is_some() && Some(client) != displayed.as_ref()
            });
            if !status.ready || needs_confirmation {
                self.focus_primary = true;
                return;
            }
            self.client = status.client.clone();
        }
        if step_id == StepId::SelectMods
            && self.game.kind == GameKind::Shadow
            && let Err(err) = common::check_shadow_mods(&self.game.path, &self.selected_downloads())
        {
            return self.show_error(&format!("{err:#}"));
        }
        if step_id == StepId::LanguageOptions {
            self.events
                .push(SetupEvent::SaveLanguages(self.game.kind, self.languages));
        }
        self.advance_step();
    }

    pub fn on_back(&mut self) {
        self.steam_status = None;
        self.displayed_client = None;
        if self.busy() || self.is_last_step() {
            return;
        }
        if self.on_work_step() {
            self.go_back_to_choices();
            return;
        }
        if self.current == 0 {
            self.exit();
            return;
        }

        // Skip steps backwards that are automatic or already complete.
        let skippable = |step: &SetupStep| {
            matches!(step.kind, StepKind::Auto) || (self.work.is_step_complete)(step.id, &self.game)
        };
        let previous = (0..self.current)
            .rev()
            .find(|&index| !skippable(&self.steps[index]));
        match previous {
            Some(previous) => {
                self.current = previous;
                self.enter_step();
            }
            // Everything before here could be skipped: leave setup.
            None => self.exit(),
        }
    }

    /// Leave the install screen for the last screen that asked something.
    fn go_back_to_choices(&mut self) {
        // The choices may change, so stop downloading the current ones.
        self.cancel_prefetch();
        match self.steps[..self.current]
            .iter()
            .rposition(|step| !step.kind.is_work())
        {
            Some(index) => {
                self.current = index;
                self.enter_step();
            }
            None => self.exit(),
        }
    }

    fn cancel_download(&mut self) {
        if let Some(task) = &self.task {
            task.cancel.store(true, Ordering::Relaxed);
        }
        self.cancel_prefetch();
        self.cancelling = true;
    }

    fn exit(&mut self) {
        self.cancel_prefetch();
        self.events.push(SetupEvent::Exit);
    }

    fn show_error(&mut self, message: &str) {
        self.error = Some(message.to_owned());
        self.focus_primary = true;
        let current = self.current;
        if let Some(install) = &mut self.install {
            install.show_error(current, message);
        }
    }

    fn play_in_steam(&mut self) {
        // Each attempt owns its feedback, even when validation stops the launch.
        self.step_notice = Arc::default();
        if let Err(err) = self.game.verify_location() {
            return self.show_error(&err.to_string());
        }
        let game_id = match self.game.kind.app_id() {
            Some(id) => u64::from(id),
            None => match crate::steam::shadow::launch_id(&self.game.path) {
                Ok(id) => id,
                Err(err) => return self.show_error(&err.to_string()),
            },
        };
        let event = match &self.client {
            Some(client) => {
                SetupEvent::OpenManager(client.root.clone(), game_id, self.step_notice.clone())
            }
            None => SetupEvent::OpenUri(format!("steam://rungameid/{game_id}")),
        };
        self.events.push(event);
    }

    fn secondary(&self) -> Option<Secondary> {
        if self.error.is_some() {
            return None;
        }
        let step = self.step()?;
        if self.is_last_step() {
            Some(if self.game.kind == GameKind::Shadow {
                Secondary::OpenManager
            } else {
                Secondary::PlayInSteam
            })
        } else if step.id == StepId::SteamConfig && self.game.kind == GameKind::Shadow {
            Some(Secondary::ChooseSteamFolder)
        } else if step.id == StepId::DownloadMods && self.busy() {
            Some(if self.cancelling {
                Secondary::Cancelling
            } else {
                Secondary::Cancel
            })
        } else {
            None
        }
    }

    /// What X does on a controller right now, if anything.
    pub fn pad_action_label(&self) -> Option<&'static str> {
        self.secondary()
            .filter(|secondary| *secondary != Secondary::Cancelling)
            .map(Secondary::label)
    }

    /// What Start does on a controller right now, if anything.
    pub fn pad_next_label(&mut self) -> Option<&'static str> {
        self.next_label()
    }

    fn on_secondary(&mut self) {
        match self.secondary() {
            Some(Secondary::PlayInSteam | Secondary::OpenManager) => self.play_in_steam(),
            Some(Secondary::ChooseSteamFolder) => self.events.push(SetupEvent::ChooseSteamFolder),
            Some(Secondary::Cancel) => self.cancel_download(),
            Some(Secondary::Cancelling) | None => {}
        }
    }

    /// The main button's label, or `None` while work runs.
    fn next_label(&mut self) -> Option<&'static str> {
        if self.error.is_some() {
            return Some(tr!("Try Again"));
        }
        let step = self.step()?.clone();
        Some(match step.kind {
            StepKind::Auto | StepKind::Download => return None,
            _ if self.is_last_step() => tr!("Done"),
            StepKind::Info if step.id == StepId::SteamConfig => {
                let status = self.steam_status();
                if status
                    .client
                    .as_ref()
                    .is_some_and(|c| c.access_prompt.is_some())
                {
                    tr!("Confirm Access")
                } else if status.ready {
                    tr!("Continue")
                } else {
                    tr!("Check Again")
                }
            }
            StepKind::ModSelection if self.game.kind == GameKind::Shadow => tr!("Install"),
            StepKind::Info => tr!("Install"),
            StepKind::ModSelection => tr!("Continue"),
        })
    }

    /// Position of the current screen among the screens the user moves
    /// through, counting all work steps as one install screen.
    fn screen_position(&self) -> Option<(usize, usize)> {
        let mut screens = 0;
        let mut position = None;
        let mut previous_was_work = false;
        for (index, step) in self.steps.iter().enumerate() {
            let counted = match step.id {
                StepId::SteamConfig => self.steam_check_needed,
                StepId::Complete => false,
                _ => !(step.kind.is_work() && previous_was_work),
            };
            previous_was_work = step.kind.is_work();
            if counted {
                screens += 1;
            }
            if index == self.current && step.id != StepId::Complete {
                position = Some(screens);
            }
        }
        position.map(|position| (position, screens))
    }

    /// Header title and subtitle for the current step.
    /// Which screen shows: one per question, one for all the work.
    pub fn screen_key(&self) -> u64 {
        if self.on_work_step() {
            motion::key((self.game.kind, "install"))
        } else {
            motion::key((self.game.kind, self.current))
        }
    }

    pub fn title(&self) -> (String, String) {
        let game_name = self.game.kind.name();
        let title = match self.step() {
            Some(step) if step.id == StepId::Complete => game_name,
            Some(step) if step.kind.is_work() => tr!("Installing"),
            Some(step) => step.title,
            None => game_name,
        };
        let subtitle = match self.screen_position() {
            Some((position, total)) => trf!(
                "{game} · Step {position} of {total}",
                game = game_name,
                position = position,
                total = total
            ),
            None => String::new(),
        };
        (title.to_owned(), subtitle)
    }

    /// Whether the header's back button can be used.
    pub fn can_go_back(&self) -> bool {
        !self.is_last_step() && !self.busy()
    }

    pub fn handle_pad(&mut self, button: PadButton) {
        if self.has_dialog() {
            return;
        }
        match button {
            PadButton::Start => {
                if self.next_label().is_some() {
                    self.on_next();
                }
            }
            PadButton::Action => self.on_secondary(),
            PadButton::PreviousPage => self.turn_page(-1),
            PadButton::NextPage => self.turn_page(1),
            _ => {}
        }
    }

    fn show_preview(&mut self, index: Option<usize>) {
        if self.preview.index != index {
            self.preview = Preview { index, page: 0 };
        }
    }

    fn turn_page(&mut self, delta: isize) {
        let Some(mod_entry) = self.preview_entry() else {
            return;
        };
        let pages = mod_entry.pictures.len();
        if pages > 0 {
            self.preview.page =
                (self.preview.page as isize + delta).rem_euclid(pages as isize) as usize;
        }
    }

    fn preview_entry(&self) -> Option<&'static ModEntry> {
        common::recommended_mods_for_game(self.game.kind).get(self.preview.index?)
    }

    fn apply_preset(&mut self, index: usize) {
        let Some(preset) = common::presets_for_game(self.game.kind).get(index) else {
            return;
        };
        self.selected_mods = common::recommended_mods_for_game(self.game.kind)
            .iter()
            .enumerate()
            .filter(|(_, mod_entry)| preset.mod_names.contains(&mod_entry.name))
            .map(|(index, _)| index)
            .collect();
        self.save_mods();
    }

    /// Ask the app to remember the picked mods, by preset when they match one.
    fn save_mods(&mut self) {
        let choice = match self.matching_preset() {
            Some(index) => ModChoice::Preset(
                common::presets_for_game(self.game.kind)[index]
                    .name
                    .to_owned(),
            ),
            None => {
                let mods = common::recommended_mods_for_game(self.game.kind);
                let mut picked = self.selected_mods.clone();
                picked.sort_unstable();
                ModChoice::Mods(
                    picked
                        .iter()
                        .map(|&index| mods[index].name.to_owned())
                        .collect(),
                )
            }
        };
        self.events
            .push(SetupEvent::SaveMods(self.game.kind, choice));
    }

    fn matching_preset(&self) -> Option<usize> {
        let mods = common::recommended_mods_for_game(self.game.kind);
        common::presets_for_game(self.game.kind)
            .iter()
            .position(|preset| {
                self.selected_mods.len() == preset.mod_names.len()
                    && self
                        .selected_mods
                        .iter()
                        .all(|&index| preset.mod_names.contains(&mods[index].name))
            })
    }

    fn set_mod_selected(&mut self, index: usize, selected: bool) {
        self.selected_mods.retain(|&other| other != index);
        if selected {
            if self.game.kind == GameKind::Shadow {
                let mods = shadow_catalog::RECOMMENDED_MODS;
                self.selected_mods
                    .retain(|&other| !shadow_catalog::conflicts(&mods[index], &mods[other]));
            }
            self.selected_mods.push(index);
        }
        self.save_mods();
    }
}

// --- Rendering ---

impl SetupFlow {
    fn focus_starts_in_body(&self) -> bool {
        self.error.is_none()
            && self
                .step()
                .is_some_and(|step| matches!(step.kind, StepKind::ModSelection))
    }

    /// Go back a screen, as the header's back button or B does.
    pub fn back(&mut self) {
        self.guarded("setup back button", Self::on_back);
    }

    /// Run a button's `action`, turning a panic into an error the user can
    /// retry. The log names the button.
    fn guarded(&mut self, label: &'static str, action: fn(&mut Self)) {
        if super::catch_ui_panic(label, || action(self)).is_err() {
            self.show_error(tr!("Something went wrong. Please try again."));
        }
    }

    /// The footer: the secondary and main buttons.
    pub fn show_footer(&mut self, ui: &mut Ui) {
        let secondary = self.secondary();
        let next = self.next_label();
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(label) = next {
                let response = widgets::button_sized(ui, label, ButtonKind::Suggested, 200.0);
                // On the mod list, focus starts on the first mod instead.
                if !self.focus_starts_in_body() && std::mem::take(&mut self.focus_primary) {
                    response.request_focus();
                }
                if response.clicked() {
                    self.guarded("setup next button", Self::on_next);
                }
            }
            if let Some(secondary) = secondary {
                let enabled = secondary != Secondary::Cancelling;
                let response = ui.add_enabled_ui(enabled, |ui| {
                    widgets::button_sized(ui, secondary.label(), ButtonKind::Normal, 180.0)
                });
                if response.inner.clicked() {
                    self.guarded("setup secondary button", Self::on_secondary);
                }
            }
        });
    }

    pub fn show_body(&mut self, ui: &mut Ui, images: &mut ImageCache) {
        self.show_picker(ui.ctx());

        if self.error.is_some() && self.install.is_none() {
            let message = self.error.clone().unwrap_or_default();
            centered(ui, |ui| {
                widgets::status_page(ui, "✖", Tone::Error, tr!("Something Went Wrong"), &message);
            });
            return;
        }
        let Some(step) = self.step().cloned() else {
            return;
        };
        match step.kind {
            StepKind::Auto | StepKind::Download => self.show_install(ui),
            StepKind::ModSelection => self.show_mod_selection(ui, images),
            StepKind::Info if step.id == StepId::SteamConfig => {
                let description = &step.description;
                let status = self.steam_status().clone();
                self.displayed_client = status.client.clone();
                let message = if status.message.is_empty() {
                    description.to_owned()
                } else {
                    status.message
                };
                centered(ui, |ui| {
                    if self.game.kind == GameKind::Shadow {
                        let (icon, tone) = if status.ready
                            && status.client.is_none_or(|c| c.access_prompt.is_none())
                        {
                            ("✔", Tone::Success)
                        } else {
                            ("⚠", Tone::Warning)
                        };
                        widgets::status_page(ui, icon, tone, tr!("SA Mod Manager"), &message);
                    } else if status.version_unknown {
                        widgets::status_page(
                            ui,
                            "⚠",
                            Tone::Warning,
                            tr!("Check Your Proton Version"),
                            &message,
                        );
                    } else if status.ready {
                        widgets::status_page(
                            ui,
                            "✔",
                            Tone::Success,
                            tr!("Proton Is Ready"),
                            &message,
                        );
                    } else {
                        widgets::status_page(
                            ui,
                            "⚠",
                            Tone::Warning,
                            tr!("Proton 10.0 Needed"),
                            &message,
                        );
                    }
                });
            }
            StepKind::Info if self.is_last_step() => self.show_complete(ui, images, &step),
            StepKind::Info => {
                if step.id == StepId::LanguageOptions {
                    self.show_languages(ui, &step.description);
                }
            }
        }
    }

    fn show_picker(&mut self, ctx: &egui::Context) {
        let Some((target, dialog)) = &mut self.picker else {
            return;
        };
        let target = *target;
        let Some(answer) = dialog.show(ctx) else {
            return;
        };
        self.picker = None;
        let Answer::Button(index) = answer else {
            return;
        };
        match target {
            Picker::Preset => self.apply_preset(index),
            Picker::Subtitles => {
                if let Some(language) = SubtitleLanguage::supported_for(self.game.kind).get(index) {
                    self.languages.subtitle = *language;
                }
            }
            Picker::Voices => {
                if let Some(language) = VoiceLanguage::all().get(index) {
                    self.languages.voice = *language;
                }
            }
        }
    }

    fn open_picker(&mut self, target: Picker) {
        let (title, options, selected): (&str, Vec<&str>, Option<usize>) = match target {
            Picker::Preset => {
                let presets = common::presets_for_game(self.game.kind);
                (
                    tr!("Preset"),
                    presets.iter().map(|preset| preset.name).collect(),
                    self.matching_preset(),
                )
            }
            Picker::Subtitles => (
                tr!("Subtitles"),
                subtitle_language_labels(self.game.kind),
                Some(subtitle_language_index(self.game.kind, self.languages.subtitle) as usize),
            ),
            Picker::Voices => (
                tr!("Voices"),
                voice_language_labels(),
                Some(voice_language_index(self.languages.voice) as usize),
            ),
        };
        let options = options.into_iter().map(String::from).collect();
        self.picker = Some((
            target,
            ChoiceDialog::new(
                &format!("setup-picker-{target:?}"),
                title,
                options,
                selected,
            ),
        ));
    }

    fn show_languages(&mut self, ui: &mut Ui, description: &str) {
        let subtitle = self.languages.subtitle.label();
        let voice = self.languages.voice.label();
        let mut open = None;
        centered(ui, |ui| {
            ui.set_max_width(560.0);
            ui.add(egui::Label::new(description).wrap());
            ui.add_space(8.0);
            if widgets::choice_row(ui, tr!("Subtitles"), subtitle).clicked() {
                open = Some(Picker::Subtitles);
            }
            if widgets::choice_row(ui, tr!("Voices"), voice).clicked() {
                open = Some(Picker::Voices);
            }
        });
        if let Some(target) = open {
            self.open_picker(target);
        }
    }

    fn show_install(&mut self, ui: &mut Ui) {
        let install = self
            .install
            .as_ref()
            .expect("work steps always have an install view");
        let busy = self.task.is_some();
        centered(ui, |ui| {
            ui.set_max_width(INSTALL_CARD_WIDTH);
            widgets::card().inner_margin(8).show(ui, |ui| {
                ui.set_width(ui.available_width());
                for task in &install.tasks {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(16, 12))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    // The rest of the row is for the status
                                    // icon and the gap before it.
                                    let icon_space = STATUS_ICON_SIZE + ui.spacing().item_spacing.x;
                                    ui.set_width(ui.available_width() - icon_space);
                                    ui.label(RichText::new(task.title).strong());
                                    widgets::caption(ui, task.subtitle());
                                });
                                let (rect, response) = ui.allocate_exact_size(
                                    Vec2::splat(STATUS_ICON_SIZE),
                                    egui::Sense::hover(),
                                );
                                match task.state {
                                    TaskState::Pending => {}
                                    TaskState::Running => {
                                        response.widget_info(|| {
                                            egui::WidgetInfo::new(egui::Role::ProgressIndicator)
                                        });
                                        spinner(ui, rect, 28.0);
                                    }
                                    TaskState::Done => icon(ui, rect, "✔", theme::SUCCESS),
                                    TaskState::Failed => icon(ui, rect, "✖", theme::ERROR),
                                }
                            });
                        });
                }
            });
            if install.show_progress && busy {
                let (fraction, text, animate) = match &install.progress.display {
                    Some(display) => (
                        display.fraction.unwrap_or(0.0) as f32,
                        display.text.clone(),
                        display.pulse,
                    ),
                    None => (0.0, tr!("Starting…").to_owned(), true),
                };
                widgets::progress_bar(ui, fraction, &text, animate);
            }
            if let Some(error) = &install.error {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(tr!("Setup Didn't Finish"))
                        .heading()
                        .color(theme::ERROR),
                );
                ui.label(tr!("Try again, or go back to change your choices."));
                egui::CollapsingHeader::new(tr!("Details"))
                    .id_salt("setup-error-details")
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(error).color(theme::TEXT_DIM))
                                .wrap()
                                .selectable(true),
                        );
                    });
            }
        });
    }

    fn show_complete(&mut self, ui: &mut Ui, images: &mut ImageCache, step: &SetupStep) {
        centered(ui, |ui| {
            ui.set_max_width(560.0);
            if let Some(texture) = images.get(ui.ctx(), cover_resource(self.game.kind)) {
                let (rect, _) = ui.allocate_exact_size(
                    Vec2::new(380.0, 380.0 * 215.0 / 460.0),
                    egui::Sense::hover(),
                );
                super::welcome::paint_cover(
                    ui,
                    rect,
                    &texture,
                    images,
                    self.game.kind,
                    egui::Color32::WHITE,
                );
            }
            ui.label(
                RichText::new(step.title)
                    .text_style(theme::title_style())
                    .strong(),
            );
            ui.add(egui::Label::new(step.description.as_str()).wrap());
        });
    }

    fn show_mod_selection(&mut self, ui: &mut Ui, images: &mut ImageCache) {
        // The estimate arrives on a worker channel. Keep polling while
        // this screen is visible, even if the controller stays idle.
        if self.estimates_rx.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
        let mods = common::recommended_mods_for_game(self.game.kind);
        let presets = common::presets_for_game(self.game.kind);
        let preset = self.matching_preset().map(|index| &presets[index]);
        let (wide, column_width) = mod_columns(ui.available_width());
        let mut open_preset = false;
        let mut focused = None;
        let mut hovered = None;

        ui.add_space(8.0);
        ui.horizontal_top(|ui| {
            ui.add_space(24.0);
            ui.vertical(|ui| {
                ui.set_width(column_width);
                if !presets.is_empty() {
                    if widgets::choice_row(
                        ui,
                        tr!("Preset"),
                        preset.map_or(tr!("Custom"), |preset| preset.name),
                    )
                    .clicked()
                    {
                        open_preset = true;
                    }
                    if let Some(preset) = preset {
                        widgets::caption(ui, i18n::translate(preset.description));
                    }
                    if self.game.kind == GameKind::Shadow {
                        widgets::caption(ui, tr!("Choosing a mod turns off any conflicting mods."));
                    }
                }
                egui::ScrollArea::vertical()
                    .id_salt("mod-list")
                    .max_height(mod_list_height(ui.available_height()))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;
                        for (index, mod_entry) in mods.iter().enumerate() {
                            let mut checked = self.selected_mods.contains(&index);
                            let response = widgets::toggle_row(
                                ui,
                                &mut checked,
                                mod_entry.name,
                                i18n::translate(mod_entry.description),
                            );
                            if response.changed() {
                                self.set_mod_selected(index, checked);
                            }
                            if response.has_focus() {
                                focused = Some(index);
                            }
                            if response.hovered() {
                                hovered = Some(index);
                            }
                            if index == 0 && std::mem::take(&mut self.focus_primary) {
                                response.request_focus();
                            }
                        }
                    });
                widgets::caption(
                    ui,
                    &download_size_text(self.estimates.as_deref(), &self.selected_mods),
                );
            });
            if wide {
                ui.add_space(24.0);
                ui.vertical(|ui| {
                    ui.set_width(column_width);
                    egui::ScrollArea::vertical()
                        .id_salt("mod-preview")
                        .auto_shrink([false, true])
                        .show(ui, |ui| self.show_preview_panel(ui, images));
                });
            }
        });

        // Preview whichever moved last, so the mouse works while a row
        // still holds keyboard focus.
        let pointed = Pointed { focused, hovered };
        let last = std::mem::replace(&mut self.pointed, pointed);
        let moved = |now: Option<usize>, before| now.filter(|_| now != before);
        if let Some(index) = moved(hovered, last.hovered).or(moved(focused, last.focused)) {
            self.show_preview(Some(index));
        }
        // Narrow windows have no preview to load pictures for.
        let order = if wide {
            prefetch_order(mods, self.preview.index, self.preview.page)
        } else {
            Vec::new()
        };
        images.prefetch(ui.ctx(), &order);
        if open_preset {
            self.open_picker(Picker::Preset);
        }
    }

    fn show_preview_panel(&mut self, ui: &mut Ui, images: &mut ImageCache) {
        let Some(mod_entry) = self.preview_entry() else {
            return;
        };
        ui.label(RichText::new(mod_entry.name).heading().strong());
        let pages = mod_entry.pictures;
        if let Some(picture) = pages.get(self.preview.page) {
            // In a wide window the picture would grow taller than the room
            // under it allows, so it stays within a share of the height.
            let size = picture_size(ui.available_width(), ui.available_height());
            let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
            ui.painter()
                .rect_filled(rect, theme::CARD_RADIUS, theme::CARD);
            match images.get(ui.ctx(), picture) {
                Some(texture) => {
                    egui::Image::new(&texture)
                        .fit_to_exact_size(size)
                        .maintain_aspect_ratio(true)
                        .corner_radius(theme::CARD_RADIUS)
                        .paint_at(ui, rect);
                }
                None if images.failed(picture) => {}
                None => {
                    // Painted, not added: a widget here would shift the ids
                    // of the page buttons, and a click landing as the
                    // picture loads would be lost.
                    response.widget_info(|| egui::WidgetInfo::new(egui::Role::ProgressIndicator));
                    spinner(ui, rect, 40.0);
                }
            }
            let badge = if picture.contains("_before") {
                Some(tr!("Before"))
            } else if picture.contains("_after") {
                Some(tr!("After"))
            } else {
                None
            };
            if let Some(badge) = badge {
                let center = rect.center_bottom() - Vec2::new(0.0, 28.0);
                let badge_rect = egui::Rect::from_center_size(center, Vec2::new(96.0, 32.0));
                ui.painter()
                    .rect_filled(badge_rect, 16, egui::Color32::from_black_alpha(180));
                ui.painter().text(
                    center,
                    egui::Align2::CENTER_CENTER,
                    badge,
                    egui::FontId::proportional(16.0),
                    theme::TEXT,
                );
            }
            if pages.len() > 1 {
                ui.horizontal(|ui| {
                    if ui
                        .add(egui::Button::new("‹").min_size(Vec2::splat(44.0)))
                        .clicked()
                    {
                        self.turn_page(-1);
                    }
                    for page in 0..pages.len() {
                        let (dot, _) =
                            ui.allocate_exact_size(Vec2::splat(14.0), egui::Sense::hover());
                        let color = if page == self.preview.page {
                            theme::TEXT
                        } else {
                            theme::CARD_RAISED
                        };
                        ui.painter().circle_filled(dot.center(), 5.0, color);
                    }
                    if ui
                        .add(egui::Button::new("›").min_size(Vec2::splat(44.0)))
                        .clicked()
                    {
                        self.turn_page(1);
                    }
                });
            }
        }
        egui::ScrollArea::vertical()
            .id_salt("mod-description")
            .max_height(150.0)
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(i18n::translate(
                        mod_entry.full_description.unwrap_or(mod_entry.description),
                    ))
                    .wrap(),
                );
            });
        ui.horizontal_wrapped(|ui| {
            for link in mod_entry.links {
                if ui
                    .add(
                        egui::Button::new(format!("{}  ↗", link.label))
                            .min_size(Vec2::new(0.0, 44.0)),
                    )
                    .on_hover_text(link.url)
                    .clicked()
                {
                    self.events.push(SetupEvent::OpenUri(link.url.to_owned()));
                }
            }
        });
    }
}

/// The screenshots the preview may show next, most likely first: the pages
/// around the one in view, then each mod's first screenshot from the nearest
/// rows out, then the rest of the mod's pages.
fn prefetch_order(mods: &[ModEntry], index: Option<usize>, page: usize) -> Vec<&'static str> {
    let mut order = Vec::new();
    let mut add = |picture: Option<&&'static str>| {
        if let Some(&picture) = picture
            && !order.contains(&picture)
        {
            order.push(picture);
        }
    };
    let pages = index.map_or(&[][..], |index| mods[index].pictures);
    let count = pages.len();
    if count > 0 {
        for offset in [0, 1, count - 1] {
            add(pages.get((page % count + offset) % count));
        }
    }
    let index = index.unwrap_or(0);
    for distance in 0..mods.len() {
        for row in [index.checked_add(distance), index.checked_sub(distance)] {
            add(row
                .and_then(|row| mods.get(row))
                .and_then(|entry| entry.pictures.first()));
        }
    }
    for picture in pages {
        add(Some(picture));
    }
    order
}

/// The most of the preview panel's height its picture takes: its share in
/// the layout's window size, where the description and links fit under it.
const PICTURE_SHARE: f32 = 0.47;
/// The width of the install card, in points.
const INSTALL_CARD_WIDTH: f32 = 620.0;
/// The size of the status icon at the end of each install row, in points.
const STATUS_ICON_SIZE: f32 = 36.0;

/// Whether the mod list and its preview fit side by side in `width`, and how
/// wide each column is: 24 points at both sides, and 24 between two columns.
fn mod_columns(width: f32) -> (bool, f32) {
    if width >= 900.0 {
        (true, (width - 72.0) / 2.0)
    } else {
        (false, width - 48.0)
    }
}

/// The mod list leaves 40 points under it, but is never shorter than 120.
fn mod_list_height(room: f32) -> f32 {
    (room - 40.0).max(120.0)
}

/// A 16:9 preview picture as wide as `width`, unless that makes it taller
/// than [`PICTURE_SHARE`] of the `height` below it.
fn picture_size(width: f32, height: f32) -> Vec2 {
    let height = (width * 9.0 / 16.0).min(height * PICTURE_SHARE);
    Vec2::new(height * 16.0 / 9.0, height)
}

/// Space above content `content` tall that centers it in `room`, with at
/// least 24 points.
fn centering_space(room: f32, content: f32) -> f32 {
    ((room - content) / 2.0).max(24.0)
}

/// Whether content `height` differs from `last` frame's by more than half a
/// point, so centering has to measure it again.
fn height_changed(height: f32, last: f32) -> bool {
    (height - last).abs() > 0.5
}

/// A download progress callback that updates the install screen's bar.
fn step_progress(
    tx: async_channel::Sender<ProgressMsg>,
    samples: Arc<ProgressSamples>,
) -> ProgressFn {
    Box::new(move |downloaded, total| {
        publish_step_bytes(&tx, &samples, downloaded, total, tr!("Downloading…"));
    })
}

/// The game's cover on the finish screen. Sizing only, so mutation testing
/// skips it (`.cargo/mutants.toml`).
/// A spinner of `size` in the middle of `rect`. Painted only, so the widgets
/// after it keep their ids while it comes and goes.
fn spinner(ui: &Ui, rect: egui::Rect, size: f32) {
    egui::Spinner::new().paint_at(
        ui,
        egui::Rect::from_center_size(rect.center(), Vec2::splat(size)),
    );
}

fn icon(ui: &Ui, rect: egui::Rect, glyph: &str, color: egui::Color32) {
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        glyph,
        egui::FontId::proportional(28.0),
        color,
    );
}

/// Center `add` in the space left, scrolling when it does not fit.
/// Show `add` in the middle of the screen, scrolling when it doesn't fit.
fn centered(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            // Centering needs the content's height, so use last frame's.
            let id = ui.scope_id().with("content-height");
            let last = ui.data(|data| data.get_temp::<f32>(id)).unwrap_or(0.0);
            ui.add_space(centering_space(ui.available_height(), last));
            let height = ui.vertical_centered(add).response.rect.height();
            if height_changed(height, last) {
                ui.data_mut(|data| data.insert_temp(id, height));
                ui.ctx().request_repaint();
            }
            ui.add_space(24.0);
        });
}

#[cfg(test)]
#[path = "setup_tests.rs"]
pub(crate) mod tests;
