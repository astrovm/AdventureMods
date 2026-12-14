use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;

use super::common::ModEntry;
use crate::settings::{EXTRA_LIBRARY_PATHS_KEY, Settings, Value};
use crate::steam::game::GameKind;
use crate::trf;

/// Convert a Linux path to a Wine Z: drive path with backslashes.
pub fn linux_to_wine_path(path: &Path) -> String {
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    format!("Z:{}\\", resolved.to_string_lossy().replace('/', "\\"))
}

/// Return the game's canonical `system` directory path.
pub fn system_dir(game_path: &Path) -> std::path::PathBuf {
    game_path.join("system")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubtitleLanguage {
    English,
    Japanese,
    French,
    German,
    Spanish,
    Italian,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceLanguage {
    English,
    Japanese,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LanguageSelection {
    pub subtitle: SubtitleLanguage,
    pub voice: VoiceLanguage,
}

impl SubtitleLanguage {
    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "english" => Ok(Self::English),
            "japanese" => Ok(Self::Japanese),
            "french" => Ok(Self::French),
            "german" => Ok(Self::German),
            "spanish" => Ok(Self::Spanish),
            "italian" => Ok(Self::Italian),
            _ => bail!(trf!("Unknown subtitle language '{value}'", value = value)),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::English => "english",
            Self::Japanese => "japanese",
            Self::French => "french",
            Self::German => "german",
            Self::Spanish => "spanish",
            Self::Italian => "italian",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Japanese => "日本語",
            Self::French => "Français",
            Self::German => "Deutsch",
            Self::Spanish => "Español",
            Self::Italian => "Italiano",
        }
    }

    pub fn supported_for(game_kind: GameKind) -> &'static [Self] {
        match game_kind {
            GameKind::SADX => &[
                SubtitleLanguage::Japanese,
                SubtitleLanguage::English,
                SubtitleLanguage::French,
                SubtitleLanguage::Spanish,
                SubtitleLanguage::German,
            ],
            GameKind::Shadow => &[],
            GameKind::SA2 => &[
                SubtitleLanguage::English,
                SubtitleLanguage::German,
                SubtitleLanguage::Spanish,
                SubtitleLanguage::French,
                SubtitleLanguage::Italian,
                SubtitleLanguage::Japanese,
            ],
        }
    }
}

impl VoiceLanguage {
    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "english" => Ok(Self::English),
            "japanese" => Ok(Self::Japanese),
            _ => bail!(trf!("Unknown voice language '{value}'", value = value)),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::English => "english",
            Self::Japanese => "japanese",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Japanese => "日本語",
        }
    }

    pub fn all() -> &'static [Self] {
        const ALL: &[VoiceLanguage] = &[VoiceLanguage::Japanese, VoiceLanguage::English];
        ALL
    }
}

impl LanguageSelection {
    pub fn defaults_for(_game_kind: GameKind) -> Self {
        Self {
            subtitle: SubtitleLanguage::English,
            voice: VoiceLanguage::Japanese,
        }
    }
}

pub fn voice_code(language: VoiceLanguage) -> u32 {
    match language {
        VoiceLanguage::Japanese => 0,
        VoiceLanguage::English => 1,
    }
}

pub fn subtitle_settings_key(game_kind: GameKind) -> &'static str {
    match game_kind {
        GameKind::SADX => "sadx-subtitle-language",
        GameKind::SA2 => "sa2-subtitle-language",
        GameKind::Shadow => "shadow-subtitle-language",
    }
}

pub fn voice_settings_key(game_kind: GameKind) -> &'static str {
    match game_kind {
        GameKind::SADX => "sadx-voice-language",
        GameKind::SA2 => "sa2-voice-language",
        GameKind::Shadow => "shadow-voice-language",
    }
}

pub fn mods_settings_key(game_kind: GameKind) -> &'static str {
    match game_kind {
        GameKind::SADX => "sadx-mods",
        GameKind::SA2 => "sa2-mods",
        GameKind::Shadow => "shadow-mods",
    }
}

/// The mods picked last time. A preset is kept by name, so it still brings
/// the preset's mods after an update changes them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModChoice {
    Preset(String),
    Mods(Vec<String>),
}

pub fn load_mod_choice(settings: Option<&Settings>, game_kind: GameKind) -> Option<ModChoice> {
    match settings?.value(mods_settings_key(game_kind))? {
        Value::String(preset) => Some(ModChoice::Preset(preset.clone())),
        Value::Strings(mods) => Some(ModChoice::Mods(mods.clone())),
        _ => None,
    }
}

pub fn save_mod_choice(settings: Option<&mut Settings>, game_kind: GameKind, choice: ModChoice) {
    let Some(settings) = settings else {
        return;
    };
    let value = match choice {
        ModChoice::Preset(preset) => Value::String(preset),
        ModChoice::Mods(mods) => Value::Strings(mods),
    };
    settings.set(mods_settings_key(game_kind), value);
}

pub fn app_settings() -> Option<Settings> {
    Settings::load()
}

/// Steam libraries and native game folders granted through the folder picker.
pub fn load_extra_library_paths(settings: Option<&Settings>) -> Vec<PathBuf> {
    settings
        .map(|settings| {
            settings
                .strings(EXTRA_LIBRARY_PATHS_KEY)
                .into_iter()
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default()
}

pub fn save_extra_library_paths(settings: Option<&mut Settings>, paths: &[PathBuf]) {
    let Some(settings) = settings else {
        return;
    };
    let paths = paths
        .iter()
        .filter_map(|path| path.to_str().map(String::from))
        .collect();
    settings.set(EXTRA_LIBRARY_PATHS_KEY, Value::Strings(paths));
}

pub fn load_language_selection(
    settings: Option<&Settings>,
    game_kind: GameKind,
) -> LanguageSelection {
    let defaults = LanguageSelection::defaults_for(game_kind);
    let Some(settings) = settings else {
        return defaults;
    };

    let subtitle = settings
        .string(subtitle_settings_key(game_kind))
        .and_then(|value| SubtitleLanguage::parse(value).ok())
        .filter(|language| SubtitleLanguage::supported_for(game_kind).contains(language))
        .unwrap_or(defaults.subtitle);
    let voice = settings
        .string(voice_settings_key(game_kind))
        .and_then(|value| VoiceLanguage::parse(value).ok())
        .filter(|language| VoiceLanguage::all().contains(language))
        .unwrap_or(defaults.voice);

    LanguageSelection { subtitle, voice }
}

pub fn save_language_selection(
    settings: Option<&mut Settings>,
    game_kind: GameKind,
    selection: LanguageSelection,
) {
    let Some(settings) = settings else {
        return;
    };

    settings.set(
        subtitle_settings_key(game_kind),
        Value::String(selection.subtitle.as_str().to_owned()),
    );
    settings.set(
        voice_settings_key(game_kind),
        Value::String(selection.voice.as_str().to_owned()),
    );
}

// --- Shared JSON structures for SA Mod Manager config files ---

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct ManagerJson {
    pub settings_version: u32,
    pub current_set_game: u32,
    pub theme: u32,
    pub language: u32,
    pub mod_author: String,
    pub enable_developer_mode: bool,
    pub keep_manager_open: bool,
    pub update_settings: UpdateSettings,
    pub game_entries: Vec<GameEntry>,
    #[serde(rename = "managerWidth")]
    pub manager_width: u32,
    #[serde(rename = "managerHeight")]
    pub manager_height: u32,
    pub keep_mod_order: bool,
    pub use_software_rendering: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct UpdateSettings {
    pub enable_manager_boot_check: bool,
    pub enable_mods_boot_check: bool,
    pub enable_loader_boot_check: bool,
    pub update_time_out_c_d: u32,
    pub update_check_count: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct GameEntry {
    pub name: String,
    pub directory: String,
    pub executable: String,
    #[serde(rename = "Type")]
    pub game_type: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct ProfilesJson {
    pub profile_index: u32,
    pub profiles_list: Vec<ProfileEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct ProfileEntry {
    pub name: String,
    pub filename: String,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct DebugSettings {
    pub enable_debug_console: bool,
    pub enable_debug_screen: bool,
    pub enable_debug_file: bool,
    pub enable_debug_crash_log: bool,
    pub enable_show_console: Option<bool>,
}

impl Default for DebugSettings {
    fn default() -> Self {
        Self {
            enable_debug_console: false,
            enable_debug_screen: false,
            enable_debug_file: false,
            enable_debug_crash_log: true,
            enable_show_console: None,
        }
    }
}

// --- Shared file writers ---

pub fn write_manager_json(game_path: &Path, game_kind: GameKind) -> Result<()> {
    let (dir, wine_path) = if game_kind == GameKind::Shadow {
        let dir = crate::steam::shadow::manager_dir(game_path).join("SAManager");
        let host = crate::steam::shadow::host_path(game_path);
        (
            dir,
            linux_to_wine_path(&host).trim_end_matches('\\').to_owned(),
        )
    } else {
        (game_path.join("SAManager"), linux_to_wine_path(game_path))
    };
    let manager = ManagerJson {
        settings_version: 3,
        current_set_game: 0,
        theme: 0,
        language: 0,
        mod_author: String::new(),
        enable_developer_mode: false,
        keep_manager_open: true,
        update_settings: UpdateSettings {
            enable_manager_boot_check: true,
            enable_mods_boot_check: true,
            enable_loader_boot_check: true,
            update_time_out_c_d: 0,
            update_check_count: 0,
        },
        game_entries: vec![GameEntry {
            name: game_kind.name().to_string(),
            directory: wine_path,
            executable: game_kind.game_executable().to_string(),
            game_type: game_kind.manager_game_type(),
        }],
        manager_width: 590,
        manager_height: 600,
        keep_mod_order: false,
        use_software_rendering: true,
    };

    std::fs::create_dir_all(&dir)?;
    let path = dir.join("Manager.json");
    let mut json = serde_json::to_value(&manager)?;
    if game_kind == GameKind::Shadow && path.try_exists()? {
        // The portable manager can be customized after the first run. Keep
        // its other games, theme and update preferences when the folder moves.
        let mut previous: serde_json::Value = serde_json::from_slice(&std::fs::read(&path)?)?;
        let games = previous
            .get_mut("GameEntries")
            .and_then(serde_json::Value::as_array_mut)
            .context("Invalid GameEntries in Manager.json")?;
        let entry = &json["GameEntries"][0];
        if let Some(index) = games.iter().position(|game| game["Type"] == entry["Type"]) {
            games[index]["Directory"] = entry["Directory"].clone();
            games[index]["Executable"] = entry["Executable"].clone();
            previous["CurrentSetGame"] = index.into();
        } else {
            games.insert(0, entry.clone());
            previous["CurrentSetGame"] = 0.into();
        }
        json = previous;
    }
    let mut temp = super::common::replacement_file(&path)?;
    serde_json::to_writer_pretty(&mut temp, &json)?;
    temp.persist(path).context("Failed to write Manager.json")?;
    Ok(())
}

pub fn write_profiles_json(game_path: &Path, rel_dir: &str) -> Result<()> {
    let profiles = ProfilesJson {
        profile_index: 0,
        profiles_list: vec![ProfileEntry {
            name: "Default".to_string(),
            filename: "Default.json".to_string(),
        }],
    };

    let dir = game_path.join(rel_dir);
    std::fs::create_dir_all(&dir)?;
    let json = serde_json::to_string_pretty(&profiles)?;
    std::fs::write(dir.join("Profiles.json"), json).context("Failed to write Profiles.json")
}

pub fn write_default_json<T: Serialize>(
    game_path: &Path,
    profile: &T,
    rel_dir: &str,
) -> Result<()> {
    let dir = game_path.join(rel_dir);
    std::fs::create_dir_all(&dir)?;
    let json = serde_json::to_string_pretty(profile)?;
    std::fs::write(dir.join("Default.json"), json).context("Failed to write Default.json")
}

pub fn write_samanager_txt(game_path: &Path) -> Result<()> {
    let wine_path = linux_to_wine_path(game_path);
    let dir = game_path.join("mods/.modloader");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("samanager.txt"), format!("{}\n", wine_path))
        .context("Failed to write samanager.txt")
}

/// Collect mod directory names from selected mods.
pub fn mod_dir_names(selected_mods: &[&ModEntry]) -> Vec<String> {
    selected_mods
        .iter()
        .filter_map(|m| m.dir_name.map(|d| d.to_string()))
        .collect()
}

/// Build a patches map from a list of (name, enabled) pairs.
pub fn build_patches(patches: &[(&str, bool)]) -> std::collections::BTreeMap<String, bool> {
    patches
        .iter()
        .map(|&(name, enabled)| (name.to_string(), enabled))
        .collect()
}

/// Generate config files for a game, dispatching to the game-specific generator.
pub fn generate_config(
    game_path: &Path,
    game_kind: GameKind,
    selected_mods: &[&ModEntry],
    width: u32,
    height: u32,
    language_selection: LanguageSelection,
) -> Result<()> {
    match game_kind {
        GameKind::SADX => super::sadx_config::generate_sadx_config(
            game_path,
            selected_mods,
            width,
            height,
            language_selection,
        ),
        GameKind::Shadow => {
            // A manager save or manual edit may have changed a folder since
            // the parallel download workers checked it.
            for entry in selected_mods {
                super::common::validate_shadow_install(game_path, entry)?;
            }
            let selected = selected_mods
                .iter()
                .filter_map(|entry| entry.dir_name)
                .collect::<Vec<_>>();
            let catalog = super::shadow_catalog::RECOMMENDED_MODS
                .iter()
                .filter_map(|entry| entry.dir_name)
                .collect::<Vec<_>>();
            super::shadow_profile::apply(game_path, &selected, &catalog)
        }
        GameKind::SA2 => super::sa2_config::generate_sa2_config(
            game_path,
            selected_mods,
            width,
            height,
            language_selection,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_to_wine_path_uses_z_drive_with_trailing_backslash() {
        let path = Path::new("/home/user/.steam/steamapps/common/Sonic Adventure DX");
        assert_eq!(
            linux_to_wine_path(path),
            "Z:\\home\\user\\.steam\\steamapps\\common\\Sonic Adventure DX\\"
        );
    }

    #[test]
    fn system_dir_always_uses_lowercase() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("System")).unwrap();
        assert_eq!(system_dir(tmp.path()), tmp.path().join("system"));
    }

    #[test]
    fn write_manager_json_sadx() {
        let tmp = tempfile::tempdir().unwrap();
        write_manager_json(tmp.path(), GameKind::SADX).unwrap();

        let content = std::fs::read_to_string(tmp.path().join("SAManager/Manager.json")).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();
        assert_eq!(parsed["GameEntries"][0]["Name"], "Sonic Adventure DX");
        assert_eq!(parsed["GameEntries"][0]["Executable"], "sonic.exe");
        assert_eq!(parsed["GameEntries"][0]["Type"], 1);
    }

    #[test]
    fn write_manager_json_sa2() {
        let tmp = tempfile::tempdir().unwrap();
        write_manager_json(tmp.path(), GameKind::SA2).unwrap();

        let content = std::fs::read_to_string(tmp.path().join("SAManager/Manager.json")).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();
        assert_eq!(parsed["GameEntries"][0]["Name"], "Sonic Adventure 2");
        assert_eq!(parsed["GameEntries"][0]["Executable"], "sonic2app.exe");
        assert_eq!(parsed["GameEntries"][0]["Type"], 2);
    }

    #[test]
    fn write_profiles_json_creates_default_profile() {
        let tmp = tempfile::tempdir().unwrap();
        write_profiles_json(tmp.path(), "mods/.modloader/profiles").unwrap();

        let path = tmp.path().join("mods/.modloader/profiles/Profiles.json");
        let content = std::fs::read_to_string(path).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();
        assert_eq!(parsed["ProfileIndex"], 0);
        assert_eq!(parsed["ProfilesList"][0]["Name"], "Default");
    }

    #[test]
    fn write_samanager_txt_writes_wine_game_path() {
        let tmp = tempfile::tempdir().unwrap();
        write_samanager_txt(tmp.path()).unwrap();

        let content =
            std::fs::read_to_string(tmp.path().join("mods/.modloader/samanager.txt")).unwrap();
        assert!(content.starts_with("Z:\\"));
        assert!(content.ends_with("\\\n"));
    }

    #[test]
    fn mod_dir_names_skips_mods_without_dir_name() {
        use crate::setup::common::{ModEntry, ModSource};
        let mods = [
            ModEntry {
                name: "A",
                slug: "a",
                source: ModSource::DirectUrl { url: "https://a" },
                description: "",
                full_description: None,
                pictures: &[],
                dir_name: Some("DirA"),
                links: &[],
            },
            ModEntry {
                name: "B",
                slug: "b",
                source: ModSource::DirectUrl { url: "https://b" },
                description: "",
                full_description: None,
                pictures: &[],
                dir_name: None,
                links: &[],
            },
        ];
        let refs: Vec<&ModEntry> = mods.iter().collect();
        let dirs = mod_dir_names(&refs);
        assert_eq!(dirs, vec!["DirA"]);
    }

    #[test]
    fn manager_json_field_names() {
        let tmp = tempfile::tempdir().unwrap();
        write_manager_json(tmp.path(), GameKind::SADX).unwrap();

        let content = std::fs::read_to_string(tmp.path().join("SAManager/Manager.json")).unwrap();
        assert!(
            content.contains("\"UpdateTimeOutCD\""),
            "Should be UpdateTimeOutCD"
        );
    }

    #[test]
    fn subtitle_language_parses_known_values() {
        assert_eq!(
            SubtitleLanguage::parse("english").unwrap(),
            SubtitleLanguage::English
        );
        assert_eq!(
            SubtitleLanguage::parse("japanese").unwrap(),
            SubtitleLanguage::Japanese
        );
        assert_eq!(
            SubtitleLanguage::parse("italian").unwrap(),
            SubtitleLanguage::Italian
        );
    }

    #[test]
    fn language_values_expose_all_supported_labels_and_codes() {
        for language in [
            SubtitleLanguage::English,
            SubtitleLanguage::Japanese,
            SubtitleLanguage::French,
            SubtitleLanguage::German,
            SubtitleLanguage::Spanish,
            SubtitleLanguage::Italian,
        ] {
            assert!(!language.as_str().is_empty());
            assert!(!language.label().is_empty());
        }
        assert_eq!(VoiceLanguage::English.as_str(), "english");
        assert_eq!(VoiceLanguage::Japanese.as_str(), "japanese");
        assert_eq!(voice_code(VoiceLanguage::English), 1);
    }

    #[test]
    fn voice_language_rejects_unknown_value() {
        assert!(VoiceLanguage::parse("klingon").is_err());
    }

    #[test]
    fn voice_codes_match_the_games() {
        // Both games number their voice tracks Japanese 0, English 1.
        assert_eq!(voice_code(VoiceLanguage::Japanese), 0);
        assert_eq!(voice_code(VoiceLanguage::English), 1);
    }

    /// `value` with each letter's case set by `upper`, and the given padding.
    fn styled(value: &str, upper: &[bool], pad: (&str, &str)) -> String {
        let letters: String = value
            .chars()
            .zip(upper.iter().cycle())
            .map(|(c, &up)| if up { c.to_ascii_uppercase() } else { c })
            .collect();
        format!("{}{letters}{}", pad.0, pad.1)
    }

    proptest::proptest! {
        #[test]
        fn languages_parse_back_from_their_names_in_any_case(
            upper in proptest::collection::vec(proptest::bool::ANY, 1..12),
            pad in (" {0,2}", "[ \t]{0,2}"),
        ) {
            for &language in VoiceLanguage::all() {
                let text = styled(language.as_str(), &upper, (&pad.0, &pad.1));
                proptest::prop_assert_eq!(VoiceLanguage::parse(&text).unwrap(), language);
            }
            for kind in [GameKind::SADX, GameKind::SA2] {
                for &language in SubtitleLanguage::supported_for(kind) {
                    let text = styled(language.as_str(), &upper, (&pad.0, &pad.1));
                    proptest::prop_assert_eq!(SubtitleLanguage::parse(&text).unwrap(), language);
                }
            }
        }
    }

    #[test]
    fn sadx_defaults_match_existing_behavior() {
        let defaults = LanguageSelection::defaults_for(GameKind::SADX);
        assert_eq!(defaults.subtitle, SubtitleLanguage::English);
        assert_eq!(defaults.voice, VoiceLanguage::Japanese);
    }

    #[test]
    fn sa2_defaults_match_existing_behavior() {
        let defaults = LanguageSelection::defaults_for(GameKind::SA2);
        assert_eq!(defaults.subtitle, SubtitleLanguage::English);
        assert_eq!(defaults.voice, VoiceLanguage::Japanese);
    }

    #[test]
    fn settings_keys_match_game_language_preferences() {
        assert_eq!(
            subtitle_settings_key(GameKind::SADX),
            "sadx-subtitle-language"
        );
        assert_eq!(voice_settings_key(GameKind::SADX), "sadx-voice-language");
        assert_eq!(
            subtitle_settings_key(GameKind::SA2),
            "sa2-subtitle-language"
        );
        assert_eq!(voice_settings_key(GameKind::SA2), "sa2-voice-language");
        assert!(SubtitleLanguage::parse("klingon").is_err());
    }

    #[test]
    fn language_selection_without_settings_uses_defaults_and_saves_nothing() {
        let chosen = LanguageSelection {
            subtitle: SubtitleLanguage::French,
            voice: VoiceLanguage::English,
        };

        // Without a settings schema (e.g. an uninstalled build) the choice is
        // simply not remembered, and the next load falls back to the defaults.
        save_language_selection(None, GameKind::SA2, chosen);

        assert_eq!(
            load_language_selection(None, GameKind::SA2),
            LanguageSelection::defaults_for(GameKind::SA2)
        );
        assert_ne!(load_language_selection(None, GameKind::SA2), chosen);
        save_extra_library_paths(None, &[PathBuf::from("/ignored")]);
        assert!(load_extra_library_paths(None).is_empty());
    }

    #[test]
    fn language_and_library_choices_are_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = Settings::load_from(dir.path(), &|| None);
        let chosen = LanguageSelection {
            subtitle: SubtitleLanguage::French,
            voice: VoiceLanguage::English,
        };

        save_language_selection(Some(&mut settings), GameKind::SA2, chosen);
        save_extra_library_paths(Some(&mut settings), &[PathBuf::from("/data/Steam")]);

        let settings = Settings::load_from(dir.path(), &|| None);
        assert_eq!(
            load_language_selection(Some(&settings), GameKind::SA2),
            chosen
        );
        assert_eq!(
            load_language_selection(Some(&settings), GameKind::SADX),
            LanguageSelection::defaults_for(GameKind::SADX)
        );
        assert_eq!(
            load_extra_library_paths(Some(&settings)),
            vec![PathBuf::from("/data/Steam")]
        );
    }

    #[test]
    fn mod_choices_are_remembered_per_game() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = Settings::load_from(dir.path(), &|| None);
        assert_eq!(load_mod_choice(Some(&settings), GameKind::SADX), None);

        let preset = ModChoice::Preset("DX Enhanced".into());
        let mods = ModChoice::Mods(vec!["SA2 Render Fix".into()]);
        save_mod_choice(Some(&mut settings), GameKind::SADX, preset.clone());
        save_mod_choice(Some(&mut settings), GameKind::SA2, mods.clone());
        save_mod_choice(None, GameKind::SA2, ModChoice::Mods(Vec::new()));

        let mut settings = Settings::load_from(dir.path(), &|| None);
        assert_eq!(
            load_mod_choice(Some(&settings), GameKind::SADX),
            Some(preset)
        );
        assert_eq!(load_mod_choice(Some(&settings), GameKind::SA2), Some(mods));
        assert_eq!(load_mod_choice(None, GameKind::SA2), None);

        // Nothing picked is a choice too, not a missing one.
        let none = ModChoice::Mods(Vec::new());
        save_mod_choice(Some(&mut settings), GameKind::SA2, none.clone());
        assert_eq!(load_mod_choice(Some(&settings), GameKind::SA2), Some(none));

        settings.set("sadx-mods", Value::Int(3));
        assert_eq!(load_mod_choice(Some(&settings), GameKind::SADX), None);
    }

    #[test]
    fn unsupported_saved_languages_fall_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = Settings::load_from(dir.path(), &|| None);
        settings.set("sa2-subtitle-language", Value::String("klingon".into()));
        settings.set("sa2-voice-language", Value::String("klingon".into()));

        assert_eq!(
            load_language_selection(Some(&settings), GameKind::SA2),
            LanguageSelection::defaults_for(GameKind::SA2)
        );
    }

    #[test]
    fn shadow_manager_tracks_the_selected_game_and_keeps_custom_options() -> Result<()> {
        use serde_json::{Value, json};
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        let manager = crate::steam::shadow::manager_dir(path).join("SAManager/Manager.json");
        let kind = GameKind::Shadow;
        assert!(SubtitleLanguage::supported_for(kind).is_empty());
        assert_eq!(subtitle_settings_key(kind), "shadow-subtitle-language");
        assert_eq!(voice_settings_key(kind), "shadow-voice-language");
        assert_eq!(mods_settings_key(kind), "shadow-mods");
        write_manager_json(path, kind)?;
        assert!(!path.join("SAManager").exists());
        let read = || -> Result<Value> { Ok(serde_json::from_slice(&std::fs::read(&manager)?)?) };
        let fresh = read()?;
        let shadow = &fresh["GameEntries"][0];
        assert_eq!(shadow["Type"], 3);
        assert_eq!(shadow["Name"], "Shadow Recompiled");
        assert_eq!(shadow["Executable"], "ShadowRecomp.exe");
        assert_eq!(
            shadow["Directory"],
            linux_to_wine_path(path).trim_end_matches('\\')
        );
        assert_eq!(fresh["UseSoftwareRendering"], true);
        let other = json!({"Type": 2, "Directory":"original", "Executable":"sonic2app.exe"});
        for (games, index) in [
            (json!([other]), 0),
            (
                json!([other,{"Type":3,"Directory":"old","Executable":"old","Custom":42}]),
                1,
            ),
        ] {
            let doc = json!({"Theme":5,"GameEntries":games,"CurrentSetGame":99,"UpdateSettings":{"EnableManagerBootCheck":false}});
            std::fs::write(&manager, doc.to_string())?;
            write_manager_json(path, kind)?;
            let changed = read()?;
            assert_eq!(changed["Theme"], 5);
            assert_eq!(changed["UpdateSettings"], doc["UpdateSettings"]);
            assert_eq!(changed["CurrentSetGame"], index);
            assert_eq!(changed["GameEntries"].as_array().expect("games").len(), 2);
            assert_eq!(changed["GameEntries"][1 - index], other);
            assert_eq!(
                changed["GameEntries"][index]["Directory"],
                shadow["Directory"]
            );
            assert_eq!(
                changed["GameEntries"][index]["Executable"],
                shadow["Executable"]
            );
            if index == 1 {
                assert_eq!(changed["GameEntries"][index]["Custom"], 42);
            }
            write_manager_json(path, kind)?;
            assert_eq!(changed, read()?);
        }
        for bad in ["{", "[]", "false", "null", r#"{"GameEntries":1}"#] {
            std::fs::write(&manager, bad)?;
            assert!(write_manager_json(path, kind).is_err());
            assert_eq!(std::fs::read_to_string(&manager)?, bad);
        }
        Ok(())
    }
}
