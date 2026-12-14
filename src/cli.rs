use std::io::{IsTerminal, Write};
use std::path::PathBuf;

use anyhow::{Result, anyhow, bail, ensure};
use clap::error::ErrorKind;
use clap::{Args, Parser, Subcommand};
use console::Style;
use dialoguer::{Confirm, MultiSelect, Select, theme::ColorfulTheme};

use crate::banner;
use crate::external::runtime_installer;
use crate::path_display::display_path;
use crate::setup::steps::{self, SetupAction};
use crate::setup::{common, config as setup_config, pipeline, sadx, shadow_catalog};
use crate::steam::game::{Game, GameKind};
use crate::steam::library::{self, DetectionResult};
use crate::steam::shadow;
use crate::{i18n, tr, trf};

struct CliOutput<'a> {
    writer: &'a mut dyn Write,
    use_color: bool,
    bold: Style,
    cyan: Style,
    green: Style,
    dim: Style,
}

impl<'a> CliOutput<'a> {
    fn new(writer: &'a mut dyn Write, use_color: bool) -> Self {
        CliOutput {
            writer,
            use_color,
            bold: Style::new().bold(),
            cyan: Style::new().cyan().bright(),
            green: Style::new().green().bright(),
            dim: Style::new().dim(),
        }
    }

    fn heading(&mut self, s: &str) -> std::io::Result<()> {
        if self.use_color {
            writeln!(self.writer, "{}", self.bold.apply_to(s))
        } else {
            writeln!(self.writer, "{s}")
        }
    }

    fn success(&mut self, s: &str) -> std::io::Result<()> {
        if self.use_color {
            writeln!(self.writer, "{}", self.green.apply_to(s))
        } else {
            writeln!(self.writer, "{s}")
        }
    }

    fn path(&self, s: &str) -> String {
        if self.use_color {
            self.cyan.apply_to(s).to_string()
        } else {
            s.to_string()
        }
    }

    fn bold_item(&mut self, name: &str, desc: &str) -> std::io::Result<()> {
        if self.use_color {
            writeln!(
                self.writer,
                "- {}: {}",
                self.bold.apply_to(name),
                self.dim.apply_to(desc)
            )
        } else {
            writeln!(self.writer, "- {name}: {desc}")
        }
    }

    fn writeln(&mut self, s: &str) -> std::io::Result<()> {
        writeln!(self.writer, "{s}")
    }

    fn dim_writeln(&mut self, s: &str) -> std::io::Result<()> {
        if self.use_color {
            writeln!(self.writer, "{}", self.dim.apply_to(s))
        } else {
            writeln!(self.writer, "{s}")
        }
    }
}

trait Prompt {
    fn select(&self, prompt: &str, items: &[String], default: usize) -> Result<usize>;
    fn multi_select(&self, prompt: &str, items: &[String], defaults: &[bool])
    -> Result<Vec<usize>>;
    fn confirm(&self, prompt: &str, default: bool) -> Result<bool>;
}

struct TerminalPrompt {
    use_color: bool,
}

impl TerminalPrompt {
    fn with_stderr_colors<T>(&self, action: impl FnOnce() -> T) -> T {
        let previous = console::colors_enabled_stderr();
        console::set_colors_enabled_stderr(self.use_color);
        let result = action();
        console::set_colors_enabled_stderr(previous);
        result
    }
}

impl Prompt for TerminalPrompt {
    fn select(&self, prompt: &str, items: &[String], default: usize) -> Result<usize> {
        self.with_stderr_colors(|| {
            Ok(Select::with_theme(&ColorfulTheme::default())
                .with_prompt(prompt)
                .items(items)
                .default(default)
                .interact()?)
        })
    }

    fn multi_select(
        &self,
        prompt: &str,
        items: &[String],
        defaults: &[bool],
    ) -> Result<Vec<usize>> {
        self.with_stderr_colors(|| {
            Ok(MultiSelect::with_theme(&ColorfulTheme::default())
                .with_prompt(prompt)
                .items(items)
                .defaults(defaults)
                .interact()?)
        })
    }

    fn confirm(&self, prompt: &str, default: bool) -> Result<bool> {
        self.with_stderr_colors(|| {
            Ok(Confirm::with_theme(&ColorfulTheme::default())
                .with_prompt(prompt)
                .default(default)
                .interact()?)
        })
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "adventure-mods",
    version = env!("CARGO_PKG_VERSION"),
    about = "Set up mods for Sonic Adventure DX, Sonic Adventure 2 and Shadow Recompiled on Linux",
    long_about = "Set up mods for Sonic Adventure DX, Sonic Adventure 2 and Shadow Recompiled on Linux. Finds your Steam installs, downloads community mods, and handles mod managers, runtimes, resolution, load order, and language settings so you can play right away. Run without a subcommand to launch the GUI."
)]
pub struct Cli {
    #[arg(long, help = "Disable colored CLI output")]
    no_color: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    #[command(about = "Detect supported games, Steam libraries and Proton status")]
    Detect(DetectArgs),
    #[command(about = "List presets and recommended mods for a game")]
    ListMods {
        #[arg(long, help = "Game to inspect: sadx, sa2 or shadow")]
        game: String,
    },
    #[command(about = "Run game setup in interactive or fully specified CLI mode")]
    Setup(SetupArgs),
    #[command(
        about = "Undo setup or restore the previous Shadow mod selection. Keep downloaded mods."
    )]
    Restore(RestoreArgs),
}

#[derive(Debug, Args)]
pub struct RestoreArgs {
    #[arg(long, help = "Game to restore: sadx, sa2 or shadow")]
    pub game: String,
    #[arg(long, help = "Select the game folder manually")]
    pub game_path: Option<PathBuf>,
    #[command(flatten)]
    pub detect: DetectArgs,
}

#[derive(Debug, Args, Default)]
pub struct DetectArgs {
    #[arg(
        long,
        help = "Read Steam library data from a specific libraryfolders.vdf file"
    )]
    pub libraryfolders_vdf: Option<PathBuf>,
    #[arg(
        long = "steam-library",
        help = "Add an extra Steam library root to scan",
        verbatim_doc_comment
    )]
    pub steam_libraries: Vec<PathBuf>,
}

#[derive(Debug, Args)]
pub struct SetupArgs {
    #[arg(long, help = "Game to set up: sadx, sa2 or shadow")]
    pub game: Option<String>,
    #[arg(
        long,
        help = "Comma-separated mod slugs, or none for a Shadow manager without catalog mods"
    )]
    pub mods: Option<String>,
    #[arg(long, help = "Named preset to install (SADX and Shadow Recompiled)")]
    pub preset: Option<String>,
    #[arg(long, help = "Install all recommended mods for SADX or SA2")]
    pub all_mods: bool,
    #[arg(
        long,
        help = "Confirm that Steam has exited and can access the game when the sandbox cannot check"
    )]
    pub steam_access_confirmed: bool,
    #[arg(
        long,
        help = "Subtitle language. SADX: english, japanese, french, spanish, german. SA2: english, german, spanish, french, italian, japanese"
    )]
    pub subtitle_language: Option<String>,
    #[arg(long, help = "Voice language: japanese or english")]
    pub voice_language: Option<String>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..), help = "Screen width for game settings or Shadow mod downloads")]
    pub width: Option<u32>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..), help = "Screen height for game settings or Shadow mod downloads")]
    pub height: Option<u32>,
    #[arg(long, help = "Select the game folder manually")]
    pub game_path: Option<PathBuf>,
    #[command(flatten)]
    pub detect: DetectArgs,
}

pub fn run_with_io(cli: Cli, use_color: bool, output: &mut dyn Write) -> Result<()> {
    let mut out = CliOutput::new(output, use_color);

    match cli.command {
        Some(Command::Detect(args)) => run_detect(args, &mut out),
        Some(Command::ListMods { game }) => run_list_mods(&game, &mut out),
        Some(Command::Setup(args)) => run_setup(args, &mut out),
        Some(Command::Restore(args)) => run_restore(args, &mut out),
        None => Ok(()),
    }
}

pub fn initialize_crypto_provider() -> Result<()> {
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .map_err(|_| anyhow!("failed to install TLS crypto provider: already installed"))?;
    Ok(())
}

fn run_detect(args: DetectArgs, out: &mut CliOutput) -> Result<()> {
    banner::print_header(&mut out.writer, env!("CARGO_PKG_VERSION"), out.use_color)?;

    let result = detect_games_strict(&args)?;

    if result.games.is_empty()
        && result.inaccessible.is_empty()
        && result.blocked_steam_folders.is_empty()
    {
        out.writeln(tr!("No supported games detected."))?;
        return Ok(());
    }

    if !result.games.is_empty() {
        out.heading(tr!("Detected games:"))?;
        for game in &result.games {
            out.writeln(&format!(
                "- {}: {}",
                game.kind.name(),
                out.path(&display_path(&game.path))
            ))?;
            out.writeln(&format!(
                "  {}",
                common::steam_config_status_in(game, &args.steam_libraries).message
            ))?;
        }
    }

    if !result.inaccessible.is_empty() {
        out.heading(tr!("Inaccessible Steam libraries:"))?;
        for game in &result.inaccessible {
            out.writeln(&format!(
                "- {}: {}",
                game.kind.name(),
                out.path(&display_path(&game.library_path))
            ))?;
        }
    }

    if !result.blocked_steam_folders.is_empty() {
        out.heading(tr!("Steam folders Adventure Mods can't open:"))?;
        for folder in &result.blocked_steam_folders {
            out.writeln(&format!("- {}", out.path(&display_path(folder))))?;
        }
        let how = tr!(
            "Grant access to it in the Adventure Mods window, or run this in a terminal, then try again:"
        );
        out.writeln(how)?;
        out.writeln(&library::snap_connect_command())?;
    }

    Ok(())
}

fn run_list_mods(game: &str, out: &mut CliOutput) -> Result<()> {
    let game_kind = parse_game_kind(game)?;
    banner::print_header(&mut out.writer, env!("CARGO_PKG_VERSION"), out.use_color)?;
    out.writeln(&trf!("Game: {game}", game = game_kind.name()))?;

    let presets = common::presets_for_game(game_kind);
    if !presets.is_empty() {
        out.heading(tr!("Presets:"))?;
        for preset in presets {
            out.bold_item(preset.name, i18n::translate(preset.description))?;
        }
    }

    out.heading(tr!("Mods:"))?;
    for mod_entry in common::recommended_mods_for_game(game_kind) {
        out.bold_item(
            &format!("{} [{}]", mod_entry.name, mod_entry.slug),
            i18n::translate(mod_entry.description),
        )?;
    }

    Ok(())
}

fn run_restore(args: RestoreArgs, out: &mut CliOutput) -> Result<()> {
    let game_kind = parse_game_kind(&args.game)?;
    let game_path = resolve_game_path_from(args.game_path.as_ref(), &args.detect, game_kind)?;
    banner::print_header(&mut out.writer, env!("CARGO_PKG_VERSION"), out.use_color)?;
    out.writeln(&trf!(
        "Restoring {game} at {path}",
        game = game_kind.name(),
        path = out.path(&display_path(&game_path))
    ))?;

    let report = crate::setup::restore::restore_confirmed(
        &Game::new(game_kind, game_path),
        crate::setup::restore::restore_original_game,
    )?;
    if report.changes.is_empty() && !report.needs_steam_verify {
        let nothing = tr!("Nothing to restore: this game was not modified by setup.");
        out.writeln(nothing)?;
    }
    for change in &report.changes {
        out.writeln(&format!("  {change}"))?;
    }
    if let Some(uri) =
        crate::setup::restore::steam_verify_uri(game_kind).filter(|_| report.needs_steam_verify)
    {
        out.writeln(&trf!(
            "The game was converted to the 2004 version. Verify its files in Steam to get the Steam version back: {uri}",
            uri = uri
        ))?;
    }
    out.success(tr!("Restore complete!"))?;
    Ok(())
}

fn run_setup(args: SetupArgs, out: &mut CliOutput) -> Result<()> {
    let term_width = if out.use_color {
        console::Term::stdout().size().1 as usize
    } else {
        0
    };
    if term_width >= 30 {
        banner::print_banner(&mut out.writer, out.use_color)?;
    }
    banner::print_header(&mut out.writer, env!("CARGO_PKG_VERSION"), out.use_color)?;
    out.writeln("")?;

    let rich_prompts = use_rich_prompts(&args);
    let prompt = TerminalPrompt {
        use_color: out.use_color,
    };

    // Detect once so both kind and path resolution share the same result.
    let detected = if rich_prompts && args.game.is_none() && args.game_path.is_none() {
        Some(detect_games_strict(&args.detect)?)
    } else {
        None
    };

    let game_kind = if rich_prompts {
        resolve_game_kind_rich(&args, detected.as_ref(), &prompt)?
    } else {
        resolve_game_kind(&args)?
    };
    let game_path = if rich_prompts {
        resolve_game_path_rich(&args, game_kind, detected.as_ref(), &prompt)?
    } else {
        resolve_game_path(&args, game_kind)?
    };
    let game = Game::new(game_kind, game_path.clone());
    let selected_mods = if rich_prompts {
        resolve_setup_mods_rich(&args, game_kind, &prompt)?
    } else {
        resolve_setup_mods(&args, game_kind)?
    };
    let (width, height) = match (args.width, args.height) {
        (Some(w), Some(h)) => (w, h),
        (w, h) => {
            let (dw, dh) = detect_resolution();
            (w.unwrap_or(dw), h.unwrap_or(dh))
        }
    };
    let selected_mods: Vec<_> = selected_mods
        .into_iter()
        .map(|entry| shadow_catalog::for_display(entry, width, height))
        .collect();
    let language_selection = resolve_setup_languages(
        &args,
        game_kind,
        rich_prompts.then_some(&prompt as &dyn Prompt),
    )?;

    let client = if game_kind == GameKind::Shadow {
        pipeline::reject_duplicate_install_targets(&selected_mods)?;
        shadow_catalog::check_selection(&selected_mods)?;
        common::check_shadow_mods(&game_path, &selected_mods)?;
        let client = shadow::check_setup(&game_path, &args.detect.steam_libraries)?;
        out.writeln(shadow::setup_message())?;
        if let Some(access) = &client.access_prompt {
            out.writeln(access)?;
            confirm_steam_access(
                args.steam_access_confirmed,
                rich_prompts.then_some(&prompt as &dyn Prompt),
            )?;
        }
        Some(client)
    } else {
        None
    };
    if rich_prompts {
        let summary = SetupSummary {
            game_kind,
            game_path: &game_path,
            selected_mods: &selected_mods,
            width,
            height,
            language_selection,
        };
        confirm_setup_summary(out, &summary, &prompt)?;
    }

    out.writeln(&trf!(
        "Setting up {game} at {path}",
        game = game_kind.name(),
        path = out.path(&display_path(&game_path))
    ))?;
    out.writeln("")?;

    let root = crate::setup::GameRoot::open(&game)?;
    let game_path = root.path();
    let mod_install = ModInstallStep {
        game_path,
        game_kind,
        selected_mods: &selected_mods,
        width,
        height,
        language_selection,
    };
    let actions = steps::actions_for_game(game_kind);
    let total_steps = actions.len();

    // Download the mods while the runtime, conversion and mod manager install;
    // the mod step waits for these downloads before installing.
    let stop_prefetch = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        let mut prefetch = Some(scope.spawn(|| {
            pipeline::prefetch_mod_archives(game_path, &selected_mods, &stop_prefetch, &|_, _| {})
        }));
        let result = (|| -> Result<()> {
            for (offset, action) in actions.into_iter().enumerate() {
                let step_index = offset + 1;
                let label =
                    if action == SetupAction::InstallModManager && game_kind == GameKind::Shadow {
                        tr!("Install SA Mod Manager")
                    } else {
                        action.cli_title()
                    };
                match action {
                    SetupAction::InstallDotnet => {
                        run_setup_step(out, step_index, total_steps, label, || {
                            runtime_installer::install_for_game_in(
                                game_path,
                                game_kind,
                                client.as_ref(),
                            )
                        })?;
                    }
                    SetupAction::ConvertSteam => {
                        run_download_step(out, step_index, total_steps, label, |progress_fn| {
                            sadx::convert_steam_to_2004(game_path, progress_fn)
                        })?;
                    }
                    SetupAction::InstallModManager => {
                        run_download_step(out, step_index, total_steps, label, |progress_fn| {
                            common::install_mod_manager_in(
                                game_path,
                                game_kind,
                                progress_fn,
                                client.as_ref(),
                            )
                        })?;
                    }
                    SetupAction::InstallMods => {
                        // Setup installs mods once, so the downloads are still pending here.
                        let _ = prefetch.take().map(|prefetch| prefetch.join());
                        run_mod_install_step(out, step_index, total_steps, label, &mod_install)?;
                    }
                }
            }
            Ok(())
        })();
        // A failed step ends setup; stop the downloads instead of waiting.
        stop_prefetch.store(true, std::sync::atomic::Ordering::Relaxed);
        result
    })?;
    game.verify_location()?;
    if game_kind == GameKind::Shadow {
        out.writeln(shadow::finish_message())?;
    } else {
        persist_cli_language_selection(game_kind, language_selection);
    }

    out.success(tr!("Setup complete!"))?;
    Ok(())
}

fn confirm_steam_access(confirmed: bool, prompt: Option<&dyn Prompt>) -> Result<()> {
    if confirmed {
        return Ok(());
    }
    if let Some(prompt) = prompt
        && prompt.confirm(
            tr!("Has Steam exited, and can it access the game folder?"),
            false,
        )?
    {
        return Ok(());
    }
    let message = tr!("After checking Steam, run setup again with --steam-access-confirmed.");
    bail!("{message}")
}

fn use_rich_prompts(args: &SetupArgs) -> bool {
    rich_prompts_fit(
        std::io::stdin().is_terminal(),
        std::io::stdout().is_terminal(),
        args,
    )
}

/// Menus need a person at a terminal on both ends, and only when the flags
/// leave a choice open.
fn rich_prompts_fit(stdin_is_terminal: bool, stdout_is_terminal: bool, args: &SetupArgs) -> bool {
    stdin_is_terminal && stdout_is_terminal && !setup_is_fully_specified(args)
}

fn setup_is_fully_specified(args: &SetupArgs) -> bool {
    args.game.is_some()
        && args.game_path.is_some()
        && (args.preset.is_some() || args.all_mods || args.mods.is_some())
}

fn step_heading(index: usize, total: usize, label: &str) -> String {
    trf!(
        "Step {index}/{total}: {label}",
        index = index,
        total = total,
        label = label
    )
}

fn run_setup_step<T>(
    out: &mut CliOutput,
    index: usize,
    total: usize,
    label: &str,
    action: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let heading = step_heading(index, total, label);
    out.heading(&heading)?;
    let value = action()?;
    out.writeln(tr!("Done"))?;
    out.writeln("")?;
    Ok(value)
}

fn run_download_step<T>(
    out: &mut CliOutput,
    index: usize,
    total: usize,
    label: &str,
    action: impl FnOnce(Option<crate::external::download::ProgressFn>) -> Result<T>,
) -> Result<T> {
    let heading = step_heading(index, total, label);
    out.heading(&heading)?;

    let lines = std::sync::Arc::new(std::sync::Mutex::new(ProgressLines::new(
        std::io::stderr().is_terminal(),
        out.use_color,
        out.dim.clone(),
    )));
    let progress_lines = lines.clone();
    let progress_fn: Option<crate::external::download::ProgressFn> =
        Some(Box::new(move |downloaded, total_bytes| {
            eprint!(
                "{}",
                progress_lines.lock().unwrap().update(
                    "",
                    downloaded,
                    total_bytes,
                    download_progress_text
                )
            );
        }));

    let value = action(progress_fn);
    eprint!("{}", lines.lock().unwrap().end_line());
    let value = value?;
    out.writeln(tr!("Done"))?;
    out.writeln("")?;
    Ok(value)
}

/// Download progress on stderr. An interactive terminal rewrites one line in
/// place; otherwise every update gets its own line.
struct ProgressLines {
    interactive: bool,
    use_color: bool,
    dim: Style,
    // Last printed MB per download, to avoid flooding stderr.
    last_mb: std::collections::HashMap<String, i64>,
    has_active_line: bool,
}

impl ProgressLines {
    fn new(interactive: bool, use_color: bool, dim: Style) -> Self {
        ProgressLines {
            interactive,
            use_color,
            dim,
            last_mb: std::collections::HashMap::new(),
            has_active_line: false,
        }
    }

    /// Text to print for the download `key`, or nothing while it stays
    /// within the same MB.
    fn update(
        &mut self,
        key: &str,
        downloaded: u64,
        total_bytes: Option<u64>,
        text: fn(&str, u64, Option<u64>) -> String,
    ) -> String {
        let mb = (downloaded / 1_048_576) as i64;
        let last = self.last_mb.entry(key.to_string()).or_insert(-1);
        if mb == *last {
            return String::new();
        }
        *last = mb;
        self.has_active_line = true;
        let text = text(key, downloaded, total_bytes);
        let text = if self.use_color {
            self.dim.apply_to(&text).to_string()
        } else {
            text
        };
        if self.interactive {
            format!("\r{text}")
        } else {
            format!("{text}\n")
        }
    }

    /// Forget the progress of `key`.
    fn reset(&mut self, key: &str) {
        self.last_mb.remove(key);
    }

    /// Text that moves past a line being rewritten in place, so the next
    /// output starts on a fresh line.
    fn end_line(&mut self) -> &'static str {
        if self.interactive && self.has_active_line {
            self.has_active_line = false;
            "\n"
        } else {
            ""
        }
    }
}

fn download_progress_text(_key: &str, downloaded: u64, total_bytes: Option<u64>) -> String {
    match total_bytes {
        Some(total) => format!("  {}", bytes_of_total(downloaded, total)),
        None => format!(
            "  {}",
            trf!("{size} MB downloaded", size = megabytes(downloaded))
        ),
    }
}

fn mod_progress_text(mod_name: &str, downloaded: u64, total_bytes: Option<u64>) -> String {
    let progress = match total_bytes {
        Some(total) => bytes_of_total(downloaded, total),
        None => trf!("{size} MB", size = megabytes(downloaded)),
    };
    format!("    {mod_name}: {progress}")
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / 1_048_576.0)
}

/// Like "1.5 / 3.0 MB (50%)".
fn bytes_of_total(downloaded: u64, total: u64) -> String {
    trf!(
        "{done} / {total} MB ({percent}%)",
        done = megabytes(downloaded),
        total = megabytes(total),
        percent = format!("{:.0}", downloaded as f64 / total as f64 * 100.0)
    )
}

struct ModInstallStep<'a> {
    game_path: &'a std::path::Path,
    game_kind: GameKind,
    selected_mods: &'a [&'a common::ModEntry],
    width: u32,
    height: u32,
    language_selection: setup_config::LanguageSelection,
}

struct SetupSummary<'a> {
    game_kind: GameKind,
    game_path: &'a std::path::Path,
    selected_mods: &'a [&'a common::ModEntry],
    width: u32,
    height: u32,
    language_selection: setup_config::LanguageSelection,
}

fn run_mod_install_step(
    out: &mut CliOutput,
    index: usize,
    total: usize,
    label: &str,
    step: &ModInstallStep<'_>,
) -> Result<()> {
    out.heading(&step_heading(index, total, label))?;
    let mut lines = ProgressLines::new(
        std::io::stderr().is_terminal(),
        out.use_color,
        out.dim.clone(),
    );
    let result = pipeline::install_selected_mods_and_generate_config_with_progress(
        step.game_path,
        step.game_kind,
        step.selected_mods,
        step.width,
        step.height,
        step.language_selection,
        |progress| {
            match progress {
                pipeline::InstallProgress::Started { mod_name } => {
                    eprint!("{}", lines.end_line());
                    lines.reset(mod_name);
                    let _ = out.dim_writeln(&format!(
                        "  {}",
                        trf!("Installing: {name}", name = mod_name)
                    ));
                }
                pipeline::InstallProgress::DownloadingMod {
                    mod_name,
                    downloaded,
                    total_bytes,
                } => {
                    eprint!(
                        "{}",
                        lines.update(mod_name, downloaded, total_bytes, mod_progress_text)
                    );
                }
                pipeline::InstallProgress::Finished {
                    mod_name,
                    completed,
                    total,
                } => {
                    eprint!("{}", lines.end_line());
                    lines.reset(mod_name);
                    let _ = out.writeln(&format!(
                        "  [{completed}/{total}] {}",
                        trf!("Installed: {name}", name = mod_name)
                    ));
                }
                pipeline::InstallProgress::GeneratingConfig => {
                    eprint!("{}", lines.end_line());
                    let _ = out.writeln(&format!("  {}", tr!("Saving mod settings…")));
                }
            }
            Ok(())
        },
    );
    eprint!("{}", lines.end_line());
    result?;
    out.writeln(tr!("Done"))?;
    out.writeln("")?;
    Ok(())
}

fn resolve_setup_languages(
    args: &SetupArgs,
    game_kind: GameKind,
    prompt: Option<&dyn Prompt>,
) -> Result<setup_config::LanguageSelection> {
    if game_kind == GameKind::Shadow {
        ensure!(
            args.subtitle_language.is_none() && args.voice_language.is_none(),
            "{}",
            tr!("Choose the language in Shadow Recompiled itself.")
        );
        return Ok(setup_config::LanguageSelection::defaults_for(game_kind));
    }
    let mut selection =
        setup_config::load_language_selection(setup_config::app_settings().as_ref(), game_kind);

    if let Some(value) = &args.subtitle_language {
        let subtitle = setup_config::SubtitleLanguage::parse(value)?;
        if !setup_config::SubtitleLanguage::supported_for(game_kind).contains(&subtitle) {
            bail!(trf!(
                "Subtitle language '{value}' is not supported for {game}.",
                value = value,
                game = game_kind.name()
            ));
        }
        selection.subtitle = subtitle;
    } else if let Some(p) = prompt {
        let options = setup_config::SubtitleLanguage::supported_for(game_kind);
        let labels: Vec<String> = options.iter().map(|l| l.label().to_string()).collect();
        let default_index = options
            .iter()
            .position(|&l| l == selection.subtitle)
            .unwrap_or(0);
        let selected = p.select(tr!("Subtitle language"), &labels, default_index)?;
        selection.subtitle = options[selected];
    }

    if let Some(value) = &args.voice_language {
        selection.voice = setup_config::VoiceLanguage::parse(value)?;
    } else if let Some(p) = prompt {
        let options = setup_config::VoiceLanguage::all();
        let labels: Vec<String> = options.iter().map(|l| l.label().to_string()).collect();
        let default_index = options
            .iter()
            .position(|&l| l == selection.voice)
            .unwrap_or(0);
        let selected = p.select(tr!("Voice language"), &labels, default_index)?;
        selection.voice = options[selected];
    }

    Ok(selection)
}

fn persist_cli_language_selection(
    game_kind: GameKind,
    language_selection: setup_config::LanguageSelection,
) {
    setup_config::save_language_selection(
        setup_config::app_settings().as_mut(),
        game_kind,
        language_selection,
    );
}

fn resolve_game_kind_rich(
    args: &SetupArgs,
    detected: Option<&DetectionResult>,
    prompt: &dyn Prompt,
) -> Result<GameKind> {
    if let Some(game) = &args.game {
        return parse_game_kind(game);
    }

    if args.game_path.is_some() {
        let options = GameKind::ALL;
        let labels: Vec<String> = options.iter().map(|g| g.name().to_string()).collect();
        let selection = prompt.select(tr!("Select game"), &labels, 0)?;
        return Ok(options[selection]);
    }

    let result = match detected {
        Some(r) => r,
        None => &detect_games_strict(&args.detect)?,
    };
    if result.games.len() == 1 {
        return Ok(result.games[0].kind);
    }
    if result.games.is_empty() {
        bail!(tr!(
            "No supported games detected. Pass --game and --game-path."
        ));
    }

    let items: Vec<String> = result
        .games
        .iter()
        .map(|game| format!("{} ({})", game.kind.name(), display_path(&game.path)))
        .collect();
    let selection = prompt.select(tr!("Select installation"), &items, 0)?;
    Ok(result.games[selection].kind)
}

fn resolve_game_path_rich(
    args: &SetupArgs,
    game_kind: GameKind,
    detected: Option<&DetectionResult>,
    prompt: &dyn Prompt,
) -> Result<PathBuf> {
    if let Some(path) = &args.game_path {
        return validate_game_path(game_kind, path);
    }

    let detected_now;
    let detected = match detected {
        Some(result) => result,
        None => {
            detected_now = detect_games_strict(&args.detect)?;
            &detected_now
        }
    };
    let mut games: Vec<Game> = detected
        .games
        .iter()
        .filter(|game| game.kind == game_kind)
        .cloned()
        .collect();

    match games.len() {
        0 => Err(not_detected_error(game_kind, detected)),
        1 => Ok(games.remove(0).path),
        _ => {
            let items: Vec<String> = games.iter().map(|game| display_path(&game.path)).collect();
            let selection = prompt.select(
                &trf!("Select {game} installation", game = game_kind.name()),
                &items,
                0,
            )?;
            Ok(games[selection].path.clone())
        }
    }
}

fn resolve_setup_mods_from_flags(
    args: &SetupArgs,
    game_kind: GameKind,
) -> Result<Option<Vec<&'static common::ModEntry>>> {
    if args.mods.is_some() && args.preset.is_some() {
        bail!(tr!("Cannot use both --preset and --mods at the same time"));
    }
    if args.all_mods && args.preset.is_some() {
        bail!(tr!("Cannot use --all-mods with --preset"));
    }
    if args.all_mods && args.mods.is_some() {
        bail!(tr!("Cannot use --all-mods with --mods"));
    }
    if args.all_mods {
        ensure!(
            game_kind != GameKind::Shadow,
            "{}",
            tr!("Some Shadow mods conflict. Use --preset or --mods instead of --all-mods.")
        );
        return Ok(Some(
            common::recommended_mods_for_game(game_kind)
                .iter()
                .collect(),
        ));
    }

    if let Some(preset_name) = &args.preset {
        let selected = pipeline::resolve_selected_mods(game_kind, Some(preset_name.as_str()), &[])?;
        return Ok(Some(selected));
    }

    if let Some(mods) = &args.mods {
        let selected = resolve_mods_flag(game_kind, mods)?;
        return Ok(Some(selected));
    }

    Ok(None)
}

fn resolve_mods_flag(game_kind: GameKind, mods: &str) -> Result<Vec<&'static common::ModEntry>> {
    if game_kind == GameKind::Shadow && mods.trim().eq_ignore_ascii_case("none") {
        return Ok(vec![]);
    }
    parse_mods_flag(mods)?
        .into_iter()
        .map(|identifier| resolve_mod_identifier(game_kind, identifier))
        .collect()
}

fn parse_mods_flag(mods: &str) -> Result<Vec<&str>> {
    let parsed: Vec<&str> = mods
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();

    if parsed.is_empty() {
        bail!(tr!("--mods requires at least one mod slug"));
    }

    Ok(parsed)
}

fn resolve_mod_identifier(
    game_kind: GameKind,
    identifier: &str,
) -> Result<&'static common::ModEntry> {
    common::recommended_mods_for_game(game_kind)
        .iter()
        .find(|mod_entry| mod_entry.slug.eq_ignore_ascii_case(identifier))
        .ok_or_else(|| {
            anyhow!(trf!(
                "Unknown mod slug '{slug}'. Use 'list-mods --game {game}' to see valid slugs.",
                slug = identifier,
                game = game_kind_arg(game_kind)
            ))
        })
}

fn game_kind_arg(game_kind: GameKind) -> &'static str {
    match game_kind {
        GameKind::SADX => "sadx",
        GameKind::SA2 => "sa2",
        GameKind::Shadow => "shadow",
    }
}

fn resolve_setup_mods_rich(
    args: &SetupArgs,
    game_kind: GameKind,
    prompt: &dyn Prompt,
) -> Result<Vec<&'static common::ModEntry>> {
    if let Some(selected) = resolve_setup_mods_from_flags(args, game_kind)? {
        return Ok(selected);
    }

    let presets = common::presets_for_game(game_kind);
    let mut options = Vec::new();
    for preset in presets {
        options.push(format!(
            "{} - {}",
            preset.name,
            i18n::translate(preset.description)
        ));
    }
    let all_recommended_index = if presets.is_empty() {
        let idx = options.len();
        options.push(tr!("Install all recommended mods").to_owned());
        Some(idx)
    } else {
        None
    };
    options.push(tr!("Choose mods manually").to_owned());

    let selection = prompt.select(tr!("Choose setup mode"), &options, 0)?;

    if selection < presets.len() {
        return pipeline::resolve_selected_mods(game_kind, Some(presets[selection].name), &[]);
    }
    if Some(selection) == all_recommended_index {
        return Ok(common::recommended_mods_for_game(game_kind)
            .iter()
            .collect());
    }

    let mods = common::recommended_mods_for_game(game_kind);
    let items: Vec<String> = mods
        .iter()
        .map(|mod_entry| {
            format!(
                "{} - {}",
                mod_entry.name,
                i18n::translate(mod_entry.description)
            )
        })
        .collect();
    let defaults = if game_kind == GameKind::Shadow {
        mods.iter()
            .map(|entry| presets[0].mod_names.contains(&entry.name))
            .collect()
    } else {
        vec![true; items.len()]
    };
    let selections = prompt.multi_select(
        tr!("Select mods (space to toggle, enter to confirm)"),
        &items,
        &defaults,
    )?;

    if selections.is_empty() && game_kind != GameKind::Shadow {
        bail!(tr!("Select at least one mod."));
    }

    selections
        .into_iter()
        .map(|index| {
            mods.get(index)
                .ok_or_else(|| anyhow!(trf!("Invalid mod selection {number}", number = index + 1)))
        })
        .collect()
}

fn confirm_setup_summary(
    out: &mut CliOutput,
    summary: &SetupSummary<'_>,
    prompt: &dyn Prompt,
) -> Result<()> {
    out.heading(tr!("Summary"))?;
    out.writeln(&trf!("Game: {game}", game = summary.game_kind.name()))?;
    out.writeln(&trf!(
        "Path: {path}",
        path = out.path(&display_path(summary.game_path))
    ))?;
    out.writeln(&trf!(
        "Resolution: {width}x{height}",
        width = summary.width,
        height = summary.height
    ))?;
    if summary.game_kind != GameKind::Shadow {
        out.writeln(&trf!(
            "Subtitle language: {language}",
            language = summary.language_selection.subtitle.label()
        ))?;
        out.writeln(&trf!(
            "Voice language: {language}",
            language = summary.language_selection.voice.label()
        ))?;
    }
    out.writeln(&trf!(
        "Mods selected: {count}",
        count = summary.selected_mods.len()
    ))?;
    for mod_entry in summary.selected_mods {
        out.writeln(&format!("- {}", mod_entry.name))?;
    }
    out.writeln("")?;

    if !prompt.confirm(tr!("Proceed with setup?"), true)? {
        bail!(tr!("Setup cancelled"));
    }

    Ok(())
}

fn resolve_game_kind(args: &SetupArgs) -> Result<GameKind> {
    if let Some(game) = &args.game {
        return parse_game_kind(game);
    }

    if args.game_path.is_some() {
        bail!(tr!(
            "--game-path requires --game in non-interactive mode.\nPass --game sadx, --game sa2 or --game shadow."
        ));
    }

    let result = detect_games_strict(&args.detect)?;
    if result.games.is_empty() {
        bail!(tr!(
            "No supported games detected. Pass --game and --game-path."
        ));
    }
    if result.games.len() == 1 {
        return Ok(result.games[0].kind);
    }

    bail!(trf!(
        "Multiple games detected ({games}). Pass --game to select one.",
        games = result
            .games
            .iter()
            .map(|g| g.kind.name())
            .collect::<Vec<_>>()
            .join(", ")
    ));
}

fn validate_game_path(game_kind: GameKind, path: &std::path::Path) -> Result<PathBuf> {
    ensure!(
        path.is_dir(),
        trf!(
            "Game path does not exist or is not a directory: {path}",
            path = path.display()
        )
    );

    let has_game_marker = match game_kind {
        GameKind::SADX => {
            path.join("sonic.exe").is_file() || path.join("Sonic Adventure DX.exe").is_file()
        }
        GameKind::SA2 => path.join("sonic2app.exe").is_file(),
        GameKind::Shadow => {
            return if shadow::is_install(path) {
                Ok(library::try_canonicalize(path))
            } else {
                Err(anyhow!(shadow::folder_hint()))
            };
        }
    };

    ensure!(
        has_game_marker,
        trf!(
            "{path} does not appear to be a {game} installation (expected game executable)",
            path = path.display(),
            game = game_kind.name()
        )
    );

    Ok(path.to_path_buf())
}

fn resolve_game_path(args: &SetupArgs, game_kind: GameKind) -> Result<PathBuf> {
    resolve_game_path_from(args.game_path.as_ref(), &args.detect, game_kind)
}

fn resolve_game_path_from(
    game_path: Option<&PathBuf>,
    detect: &DetectArgs,
    game_kind: GameKind,
) -> Result<PathBuf> {
    if let Some(path) = game_path {
        return validate_game_path(game_kind, path);
    }

    let detected = detect_games_strict(detect)?;
    let mut games: Vec<Game> = detected
        .games
        .iter()
        .filter(|game| game.kind == game_kind)
        .cloned()
        .collect();

    match games.len() {
        0 => Err(not_detected_error(game_kind, &detected)),
        1 => Ok(games.remove(0).path),
        _ => bail!(trf!(
            "Multiple {game} installations detected. Pass --game-path to select one.",
            game = game_kind.name()
        )),
    }
}

fn resolve_setup_mods(
    args: &SetupArgs,
    game_kind: GameKind,
) -> Result<Vec<&'static common::ModEntry>> {
    if let Some(selected) = resolve_setup_mods_from_flags(args, game_kind)? {
        return Ok(selected);
    }

    if game_kind == GameKind::Shadow {
        bail!(tr!(
            "Choose --preset, --mods or --mods none. Use 'list-mods --game shadow' for options."
        ));
    }
    bail!(trf!(
        "No mod selection specified. Pass --all-mods, --preset <name>, or --mods <slug1,slug2>.\n\
         Use 'list-mods --game {game}' to see available mods and presets.",
        game = game_kind_arg(game_kind)
    ))
}

fn detect_games_strict(args: &DetectArgs) -> Result<DetectionResult> {
    let saved = match args.libraryfolders_vdf {
        Some(_) => Vec::new(),
        None => setup_config::load_extra_library_paths(setup_config::app_settings().as_ref()),
    };
    detect_games_with_saved_libraries(args, &saved)
}

/// Detect games using the CLI flags plus `saved` library grants from the app.
///
/// An explicit libraryfolders.vdf keeps detection to exactly what was passed,
/// so saved grants only apply to the default Steam scan.
fn detect_games_with_saved_libraries(
    args: &DetectArgs,
    saved: &[PathBuf],
) -> Result<DetectionResult> {
    match &args.libraryfolders_vdf {
        Some(path) => {
            ensure!(
                path.is_file(),
                trf!(
                    "Library folders file not found: {path}",
                    path = path.display()
                )
            );
            library::detect_games_from_vdf_strict(path, &args.steam_libraries)
        }
        None => {
            let libraries: Vec<PathBuf> =
                args.steam_libraries.iter().chain(saved).cloned().collect();
            Ok(library::detect_games_with_extra_libraries(&libraries))
        }
    }
}

/// Explain why `game_kind` was not found, naming any Steam library that lists
/// it but cannot be read.
fn not_detected_error(game_kind: GameKind, result: &DetectionResult) -> anyhow::Error {
    if game_kind == GameKind::Shadow {
        return anyhow!(tr!(
            "Shadow Recompiled was not detected. Use --game-path with its Linux folder or Flatpak data folder."
        ));
    }
    if !result.blocked_steam_folders.is_empty() {
        return anyhow!(trf!(
            "{game} was not detected because Adventure Mods can't open your Steam folder. Grant \
             access to it in the Adventure Mods window, or run this in a terminal, then try again: \
             {command}",
            game = game_kind.name(),
            command = library::snap_connect_command()
        ));
    }
    let inaccessible: Vec<String> = result
        .inaccessible
        .iter()
        .filter(|game| game.kind == game_kind)
        .map(|game| display_path(&game.library_path))
        .collect();
    if inaccessible.is_empty() {
        return anyhow!(trf!(
            "{game} was not detected. Pass --game-path.",
            game = game_kind.name()
        ));
    }
    anyhow!(trf!(
        "{game} is in a Steam library that cannot be accessed: {paths}. Mount the drive, or grant \
         access to it in the Adventure Mods window, or pass --steam-library or --game-path.",
        game = game_kind.name(),
        paths = inaccessible.join(", ")
    ))
}

fn parse_game_kind(raw: &str) -> Result<GameKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "sadx" => Ok(GameKind::SADX),
        "sa2" => Ok(GameKind::SA2),
        "shadow" => Ok(GameKind::Shadow),
        other => bail!(trf!(
            "Unknown game '{game}'. Use 'sadx', 'sa2' or 'shadow'.",
            game = other
        )),
    }
}

fn gui_flag_name(arg: &str) -> &str {
    arg.split_once('=').map(|(flag, _)| flag).unwrap_or(arg)
}

fn is_known_gui_flag(arg: &str) -> bool {
    let flag = gui_flag_name(arg);
    matches!(
        flag,
        "--display" | "--class" | "--name" | "--sync" | "--g-fatal-warnings"
    ) || flag.starts_with("--gapplication-")
        || flag.starts_with("--gtk-")
        || flag.starts_with("--gdk-")
}

fn gui_flag_requires_value(arg: &str) -> bool {
    if arg.contains('=') {
        return false;
    }

    matches!(
        gui_flag_name(arg),
        "--display"
            | "--class"
            | "--name"
            | "--gapplication-app-id"
            | "--gtk-debug"
            | "--gdk-debug"
    )
}

fn has_only_gui_flags(args: &[String]) -> bool {
    let mut rest = args.iter().skip(1);
    while let Some(arg) = rest.next() {
        if arg == "--no-color" {
            continue;
        }
        if !arg.starts_with('-') || !is_known_gui_flag(arg) {
            return false;
        }
        // The value is the next argument, which must be there.
        if gui_flag_requires_value(arg) && rest.next().is_none() {
            return false;
        }
    }
    true
}

pub fn looks_like_cli(args: &[String]) -> bool {
    args.len() > 1 && !has_only_gui_flags(args)
}

pub fn run_from_args(args: Vec<String>) -> Result<bool> {
    // The console crate counts any NO_COLOR as set, even an empty one, and
    // reads it the first time it styles text. Removing the empty one lets it
    // still decide from TERM and CLICOLOR.
    if std::env::var_os("NO_COLOR").is_some_and(|value| value.is_empty()) {
        // SAFETY: main calls this first, before any thread starts.
        unsafe { std::env::remove_var("NO_COLOR") };
    }
    let is_terminal = std::io::stdout().is_terminal();
    run_from_args_with_io(
        args,
        initialize_crypto_provider,
        &mut std::io::stdout(),
        is_terminal,
    )
}

pub fn run_from_args_with_io(
    args: Vec<String>,
    initialize_runtime: impl FnOnce() -> Result<()>,
    output: &mut impl Write,
    is_terminal: bool,
) -> Result<bool> {
    if !looks_like_cli(&args) {
        return Ok(false);
    }

    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(error) => match error.kind() {
            ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
                write!(output, "{error}")?;
                return Ok(true);
            }
            _ => {
                return Err(anyhow!(
                    console::strip_ansi_codes(&error.to_string())
                        .trim_end()
                        .to_string()
                ));
            }
        },
    };

    let use_color = wants_color(cli.no_color, std::env::var_os("NO_COLOR"), is_terminal);

    initialize_runtime()?;

    run_with_io(cli, use_color, output)?;
    Ok(true)
}

/// Whether CLI output gets colors. Per no-color.org, `NO_COLOR` turns them off
/// only when it is not empty; a value that is not UTF-8 counts as set.
fn wants_color(
    no_color_flag: bool,
    no_color_env: Option<std::ffi::OsString>,
    is_terminal: bool,
) -> bool {
    let env_disables = no_color_env.is_some_and(|value| !value.is_empty());
    !no_color_flag && !env_disables && is_terminal
}

fn detect_resolution() -> (u32, u32) {
    let mut xrandr = std::process::Command::new("xrandr");
    xrandr.arg("--current");
    detect_resolution_with(crate::display::resolution_from_display_server, xrandr)
}

fn detect_resolution_with(
    detect_display: fn() -> Option<(u32, u32)>,
    mut xrandr: std::process::Command,
) -> (u32, u32) {
    let fallback = (1920u32, 1080u32);

    if let Some(res) = detect_display() {
        return res;
    }
    let output = xrandr.output();

    let output = match output {
        Ok(o) if o.status.success() => o,
        Ok(o) => {
            tracing::warn!("xrandr exited with status {}", o.status);
            return fallback;
        }
        Err(e) => {
            tracing::warn!("Could not run xrandr: {e}");
            return fallback;
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout);

    match parse_xrandr_resolution(&stdout) {
        Some((w, h)) => {
            tracing::info!("Detected resolution via xrandr: {w}x{h}");
            (w, h)
        }
        None => {
            tracing::warn!(
                "Could not detect monitor resolution via xrandr, using fallback {}x{}",
                fallback.0,
                fallback.1
            );
            fallback
        }
    }
}

fn parse_xrandr_resolution(output: &str) -> Option<(u32, u32)> {
    let mut first_connected: Option<(u32, u32)> = None;

    for line in output.lines() {
        let is_connected = line.contains(" connected ") || line.ends_with(" connected");
        if !is_connected {
            continue;
        }

        let res = line.split_whitespace().find_map(|token| {
            let (dims, _offsets) = token.split_once('+')?;
            let (w_str, h_str) = dims.split_once('x')?;
            let w = w_str.parse::<u32>().ok()?;
            let h = h_str.parse::<u32>().ok()?;
            Some((w, h))
        });

        if let Some(res) = res {
            if line.contains(" primary ") {
                return Some(res);
            }
            if first_connected.is_none() {
                first_connected = Some(res);
            }
        }
    }

    first_connected
}

#[cfg(test)]
#[path = "cli_tests.rs"]
mod tests;
