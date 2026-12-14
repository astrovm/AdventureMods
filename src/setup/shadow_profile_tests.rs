use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{Value, json};

use super::{BACKUP, apply, is_managed, restore};

const DIR: &str = "mods/.modloader/profiles";
const CATALOG: &[&str] = &["High-Res", "reloaded", "ui-fixes"];

fn game_with_profiles() -> Result<(tempfile::TempDir, PathBuf)> {
    let game = tempfile::tempdir()?;
    let dir = game.path().join(DIR);
    fs::create_dir_all(&dir)?;
    Ok((game, dir))
}

fn read(path: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

// Shadow Recompiled 1.0.1 looks for a lowercase index on Linux.
fn native_profile(dir: &Path) -> Result<Value> {
    let index = dir.join("profiles.json");
    let file = if index.exists() {
        let profiles = read(&index)?;
        let active = profiles
            .get("ProfileIndex")
            .cloned()
            .map(serde_json::from_value::<usize>)
            .transpose()?
            .unwrap_or_default();
        serde_json::from_value::<String>(profiles["ProfilesList"][active]["Filename"].clone())?
    } else {
        "Default.json".into()
    };
    read(&dir.join(file))
}

#[test]
fn manager_and_native_loader_use_the_same_non_default_profile() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    let index = json!({
        "ProfileIndex": 1,
        "ProfilesList": [
            {"Name": "Default", "Filename": "Default.json"},
            {"Name": "My setup", "Filename": "My setup.json"}
        ]
    });
    let default = br#"{"EnabledMods":["Unrelated"]}"#;
    fs::write(dir.join("Profiles.json"), index.to_string())?;
    fs::write(dir.join("Default.json"), default)?;
    let mut custom = json!({
        "SettingsVersion": 1,
        "TestSpawn": {"UseLevel": true, "UseEvent": false, "LevelIndex": 5, "EventIndex": -1},
        "GamePath": r"Z:\tmp\game",
        "EnabledMods": ["Fixture", "reloaded"],
        "EnabledCodes": ["RunFast"],
        "ModsList": ["Fixture", "reloaded", "Disabled"],
        "Future": {"value": 123}
    });
    fs::write(dir.join("My setup.json"), custom.to_string())?;
    apply(game.path(), &["ui-fixes", "High-Res"], CATALOG)?;
    custom["EnabledMods"] = json!(["Fixture", "ui-fixes", "High-Res"]);
    custom["ModsList"] = json!(["Fixture", "Disabled", "ui-fixes", "High-Res"]);
    assert_eq!(native_profile(&dir)?, custom);
    assert_eq!(read(&dir.join("profiles.json"))?, index);
    assert!(!dir.join("Profiles.json").exists());
    assert_eq!(read(&dir.join("My setup.json"))?, custom);
    assert_eq!(fs::read(dir.join("Default.json"))?, default);
    Ok(())
}

#[test]
fn fresh_setup_matches_manager_139_and_restore_disables_only_managed_mods() -> Result<()> {
    let game = tempfile::tempdir()?;
    let dir = game.path().join(DIR);
    assert!(!is_managed(game.path()));
    assert!(!restore(game.path())?);
    assert!(!dir.exists());

    apply(game.path(), &["High-Res", "ui-fixes"], CATALOG)?;
    assert!(is_managed(game.path()));
    let expected_index = json!({
        "ProfileIndex": 0, "ProfilesList": [{"Name": "Default", "Filename": "Default.json"}]
    });
    assert!(!dir.join("Profiles.json").exists());
    assert_eq!(read(&dir.join("profiles.json"))?, expected_index);
    let expected = json!({
        "SettingsVersion": 1,
        "TestSpawn": {"UseLevel": false, "UseEvent": false, "LevelIndex": -1, "EventIndex": -1},
        "GamePath": format!("Z:{}", game.path().canonicalize()?.display().to_string().replace('/', "\\")),
        "EnabledMods": ["High-Res", "ui-fixes"], "EnabledCodes": [], "ModsList": ["High-Res", "ui-fixes"]
    });
    assert_eq!(native_profile(&dir)?, expected);

    let mut edited = expected;
    edited["EnabledMods"] = json!(["High-Res", "New user mod", "ui-fixes"]);
    edited["EnabledCodes"] = json!(["New code"]);
    edited["TestSpawn"]["UseEvent"] = json!(true);
    edited["ModsList"] = json!(["New user mod", "High-Res", "ui-fixes", "Inactive"]);
    fs::write(dir.join("Default.json"), edited.to_string())?;
    fs::create_dir_all(game.path().join("mods/High-Res/save"))?;
    fs::write(
        game.path().join("mods/High-Res/.adventure-mods-source"),
        "url=https://fixture.test/hi\nfolder=High-Res\n",
    )?;
    let save = game.path().join("mods/High-Res/save/progress.bin");
    fs::write(&save, "progress")?;
    assert!(restore(game.path())?);
    edited["EnabledMods"] = json!(["New user mod"]);
    edited["ModsList"] = json!(["New user mod", "Inactive"]);
    assert_eq!(native_profile(&dir)?, edited);
    assert_eq!(fs::read(save)?, b"progress");
    assert!(!is_managed(game.path()));
    assert!(!restore(game.path())?);
    Ok(())
}

#[test]
fn reapply_preserves_the_first_activation_per_profile_and_later_manager_saves() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    let mut index = json!({
        "ProfileIndex": 0,
        "ProfilesList": [
            {"Name": "Default", "Filename": "Default.json"},
            {"Name": "Custom", "Filename": "Custom.json"}
        ],
        "Future": 2
    });
    let original = json!({
        "EnabledMods": ["reloaded", "User", "ui-fixes", "Other"],
        "ModsList": ["Disabled", "User", "ui-fixes", "Other", "reloaded"],
        "EnabledCodes": ["Original"]
    });
    fs::write(dir.join("Profiles.json"), index.to_string())?;
    fs::write(dir.join("Default.json"), original.to_string())?;
    let custom = json!({"EnabledMods":["User2"],"ModsList":["User2","Disabled2"]});
    fs::write(dir.join("Custom.json"), custom.to_string())?;
    apply(game.path(), &["High-Res"], CATALOG)?;
    assert_eq!(
        native_profile(&dir)?["EnabledMods"],
        json!(["User", "Other", "High-Res"])
    );
    apply(game.path(), &["High-Res"], CATALOG)?;
    apply(game.path(), &["SFX Overhaul"], &["SFX Overhaul"])?;
    assert_eq!(
        native_profile(&dir)?["EnabledMods"],
        json!(["User", "Other", "SFX Overhaul"])
    );

    index["ProfileIndex"] = json!(1);
    fs::write(dir.join("profiles.json"), index.to_string())?;
    assert_eq!(native_profile(&dir)?, custom);
    apply(game.path(), &["ui-fixes"], CATALOG)?;
    assert_eq!(
        native_profile(&dir)?["EnabledMods"],
        json!(["User2", "ui-fixes"])
    );
    assert!(restore(game.path())?);
    assert_eq!(read(&dir.join("Default.json"))?, original);
    assert_eq!(read(&dir.join("Custom.json"))?, custom);
    assert_eq!(read(&dir.join("Profiles.json"))?, index);
    assert!(!dir.join("profiles.json").exists());
    assert_eq!(native_profile(&dir)?, original);
    Ok(())
}

#[test]
fn lowercase_only_or_identical_indexes_follow_the_active_profile() -> Result<()> {
    for duplicate in [false, true] {
        let (game, dir) = game_with_profiles()?;
        let index = br#"{"ProfilesList":[{"Filename":"Solo.json","Name":"Solo"}]}"#;
        fs::write(dir.join("profiles.json"), index)?;
        if duplicate {
            fs::write(dir.join("Profiles.json"), index)?;
        }
        fs::write(
            dir.join("Solo.json"),
            r#"{"EnabledMods":["ui-fixes","User"]}"#,
        )?;
        apply(game.path(), &[], CATALOG)?;
        assert_eq!(native_profile(&dir)?["EnabledMods"], json!(["User"]));
        assert_eq!(fs::read(dir.join("profiles.json"))?, index);
        assert!(!dir.join("Profiles.json").exists());
        let changed =
            br#"{"ProfileIndex":0,"ProfilesList":[{"Filename":"Solo.json","Name":"Updated"}]}"#;
        fs::write(dir.join("profiles.json"), changed)?;
        assert!(restore(game.path())?);
        assert_eq!(fs::read(dir.join("profiles.json"))?, changed);
        assert_eq!(dir.join("Profiles.json").exists(), duplicate);
        if duplicate {
            assert_eq!(fs::read(dir.join("Profiles.json"))?, changed);
        }
        assert_eq!(
            native_profile(&dir)?["EnabledMods"],
            json!(["ui-fixes", "User"])
        );
    }
    Ok(())
}

#[test]
fn bad_input_does_not_overwrite_user_files() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    fs::write(dir.join("Default.json"), "{}")?;
    let index = dir.join("Profiles.json");
    for bad in [
        "{",
        "[]",
        "{}",
        r#"{"ProfileIndex":-1,"ProfilesList":[]}"#,
        r#"{"ProfileIndex":1,"ProfilesList":[{"Filename":"Default.json"}]}"#,
        r#"{"ProfilesList":[{"Filename":"Deleted.json"}]}"#,
        r#"{"ProfilesList":[{}]}"#,
    ] {
        fs::write(&index, bad)?;
        assert!(apply(game.path(), &["High-Res"], CATALOG).is_err(), "{bad}");
        assert_eq!(fs::read_to_string(&index)?, bad);
        assert_eq!(fs::read(dir.join("Default.json"))?, b"{}");
        assert!(!is_managed(game.path()));
    }
    for name in [
        "../save.json",
        "/save.json",
        r"C:\save.json",
        r"..\save.json",
        "C:file.json",
        "bad\0.json",
        ".json",
        "..json",
        "...json",
        "settings",
        "PROFILES.json",
        ".modloader.json",
        BACKUP,
    ] {
        assert!(super::profile_path(&dir, name).is_err(), "{name:?}");
        let bad = json!({"ProfilesList":[{"Filename":name}]}).to_string();
        fs::write(&index, &bad)?;
        assert!(
            apply(game.path(), &["High-Res"], CATALOG).is_err(),
            "{name:?}"
        );
        assert_eq!(fs::read_to_string(&index)?, bad);
    }
    let valid = r#"{"ProfilesList":[{"Filename":"Default.json"}]}"#;
    fs::write(&index, valid)?;
    for bad in [
        "{",
        "[]",
        "null",
        r#"{"EnabledMods":[1]}"#,
        r#"{"ModsList":"bad"}"#,
    ] {
        fs::write(dir.join("Default.json"), bad)?;
        assert!(apply(game.path(), &[], CATALOG).is_err(), "{bad}");
        assert_eq!(fs::read_to_string(dir.join("Default.json"))?, bad);
    }
    fs::write(dir.join("Default.json"), "{}")?;
    fs::write(dir.join("profiles.json"), "{}")?;
    assert!(apply(game.path(), &[], CATALOG).is_err());
    assert_eq!(fs::read(dir.join("profiles.json"))?, b"{}");
    assert_eq!(fs::read_to_string(index)?, valid);
    assert!(!is_managed(game.path()));
    Ok(())
}

#[test]
fn rejects_unknown_duplicate_or_unsafe_selections() -> Result<()> {
    let game = tempfile::tempdir()?;
    assert!(apply(game.path(), &["Other"], CATALOG).is_err());
    assert!(apply(game.path(), &["High-Res", "High-Res"], CATALOG).is_err());
    for name in ["", ".", "..", "a/b", r"a\b", "C:file", "a\0b", ".MODLOADER"] {
        assert!(apply(game.path(), &[name], &[name]).is_err(), "{name:?}");
    }
    assert!(!is_managed(game.path()));
    assert!(!game.path().join(DIR).exists());
    Ok(())
}

#[test]
fn never_writes_through_symlinks() -> Result<()> {
    use std::os::unix::fs::symlink;
    let outside = tempfile::tempdir()?;
    for name in [
        "game",
        "game/mods",
        "game/mods/.modloader",
        "game/mods/.modloader/profiles",
    ] {
        let root = tempfile::tempdir()?;
        let link = root.path().join(name);
        fs::create_dir_all(link.parent().context("Missing parent")?)?;
        symlink(outside.path(), &link)?;
        let game = root.path().join("game");
        assert!(apply(&game, &["ui-fixes"], CATALOG).is_err(), "{name}");
        assert!(restore(&game).is_err(), "{name}");
        assert!(!is_managed(&game));
        assert_eq!(fs::read_dir(outside.path())?.count(), 0);
    }

    let external = outside.path().join("settings.json");
    let initial = r#"{"ProfilesList":[{"Filename":"Default.json"}],"EnabledMods":["User"]}"#;
    fs::write(&external, initial)?;
    for name in ["Profiles.json", "profiles.json", "Default.json", BACKUP] {
        let (game, dir) = game_with_profiles()?;
        symlink(&external, dir.join(name))?;
        assert!(
            apply(game.path(), &["ui-fixes"], CATALOG).is_err(),
            "{name}"
        );
        assert!(dir.join(name).is_symlink());
        assert!(!is_managed(game.path()));
        assert_eq!(fs::read_to_string(&external)?, initial);
    }

    let game = tempfile::tempdir()?;
    apply(game.path(), &["ui-fixes"], CATALOG)?;
    let path = game.path().join(DIR).join("Default.json");
    fs::remove_file(&path)?;
    symlink(&external, &path)?;
    assert!(restore(game.path()).is_err());
    assert!(is_managed(game.path()));
    assert!(path.is_symlink());
    assert_eq!(fs::read_to_string(external)?, initial);
    Ok(())
}

#[test]
fn failed_write_rolls_back_new_and_existing_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let existing = dir.path().join("existing");
    let new = dir.path().join("new");
    fs::write(&existing, "user contents")?;
    let error = super::Edits::run(|edits| {
        edits.write(existing.clone(), Some(b"user contents".to_vec()), &json!(1))?;
        edits.write(new.clone(), None, &json!(2))?;
        assert_eq!(read(&existing)?, 1);
        assert_eq!(read(&new)?, 2);
        edits.write(dir.path().to_owned(), None, &json!(3))
    });
    assert!(error.is_err());
    assert_eq!(fs::read(&existing)?, b"user contents");
    assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    Ok(())
}

#[test]
fn corrupt_or_malicious_recovery_data_never_changes_the_profile_or_escapes() -> Result<()> {
    let game = tempfile::tempdir()?;
    let dir = game.path().join(DIR);
    apply(game.path(), &["High-Res"], CATALOG)?;
    let marker = dir.join(BACKUP);
    let saved = read(&marker)?;
    let profile = fs::read(dir.join("Default.json"))?;
    let external = dir.join("../save.json");
    fs::write(&external, &profile)?;
    let mut forged = saved.clone();
    forged["profiles"]["../save.json"] = forged["profiles"]["Default.json"].clone();
    let mut invalid = saved.clone();
    invalid["profiles"]["Default.json"]["catalog"] = json!(["../evil"]);
    for data in [
        "{".into(),
        forged.to_string(),
        invalid.to_string(),
        json!({"profiles":{}, "index":"Manager"}).to_string(),
    ] {
        fs::write(&marker, &data)?;
        assert!(apply(game.path(), &["reloaded"], CATALOG).is_err());
        assert!(restore(game.path()).is_err());
        assert_eq!(fs::read(&external)?, profile);
        assert_eq!(fs::read(dir.join("Default.json"))?, profile);
        assert_eq!(fs::read_to_string(&marker)?, data);
    }
    fs::write(&marker, saved.to_string())?;
    fs::remove_file(dir.join("Default.json"))?;
    assert!(restore(game.path()).is_err());
    assert!(is_managed(game.path()));
    Ok(())
}

#[test]
fn index_changed_by_another_writer_aborts_restore_without_partial_edits() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    fs::write(
        dir.join("Profiles.json"),
        r#"{"ProfilesList":[{"Filename":"Default.json"}]}"#,
    )?;
    fs::write(dir.join("Default.json"), "{}")?;
    apply(game.path(), &["ui-fixes"], CATALOG)?;
    let original = fs::read(dir.join("Default.json"))?;
    let manager = dir.join("Profiles.json");
    fs::write(&manager, "independent")?;
    assert!(restore(game.path()).is_err());
    assert!(is_managed(game.path()));
    assert_eq!(fs::read(&manager)?, b"independent");
    assert_eq!(fs::read(dir.join("Default.json"))?, original);
    fs::remove_file(manager)?;
    assert!(restore(game.path())?);
    Ok(())
}

proptest::proptest! {
    #[test]
    fn round_trip_preserves_all_original_positions(
        entries in proptest::collection::vec(0_u8..6, 0..30)
    ) {
        let names = ["reloaded", "ui-fixes", "High-Res", "User", "Other", "Extra"];
        let mut mods = super::Mods {
            enabled_mods: entries.iter().map(|&i| names[usize::from(i)].to_owned()).collect(),
            mods_list: entries.iter().rev().map(|&i| names[usize::from(i)].to_owned()).collect(),
        };
        let mut original = super::Original {
            applied: None,
            previous_file: None,
            file: super::ProfileId { inode: 42, created: None },
            mods: mods.clone(),
            catalog: CATALOG.iter().map(|s| s.to_string()).collect(),
        };
        original.edit(&mut mods, Some(&["High-Res", "ui-fixes"]));
        proptest::prop_assert!(mods.enabled_mods.ends_with(&["High-Res".into(), "ui-fixes".into()]));
        original.edit(&mut mods, None);
        proptest::prop_assert_eq!(&mods.enabled_mods, &original.mods.enabled_mods);
        proptest::prop_assert_eq!(&mods.mods_list, &original.mods.mods_list);
        let before=mods.clone();
        original.remember(&super::Mods::default());
        original.edit(&mut mods,Some(&[]));
        original.edit(&mut mods,None);
        proptest::prop_assert_eq!(mods.enabled_mods, before.enabled_mods);
        proptest::prop_assert_eq!(mods.mods_list, before.mods_list);
    }

    #[test]
    fn filenames_never_escape_the_profiles_directory(stem in ".{0,80}") {
        let root = Path::new("profiles");
        if let Ok(path) = super::profile_path(root, &format!("{stem}.json")) {
            proptest::prop_assert_eq!(path.parent(), Some(root));
            proptest::prop_assert!(!stem.contains(['\\', '/', ':', '\0']));
            proptest::prop_assert!(!stem.eq_ignore_ascii_case("profiles"));
        }
    }
}

#[test]
fn a_new_manager_profile_with_keep_mods_unchecked_has_null_lists() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    fs::write(
        dir.join("Profiles.json"),
        r#"{"ProfilesList":[{"Filename":"Empty.json"}]}"#,
    )?;
    let path = dir.join("Empty.json");
    fs::write(
        &path,
        r#"{"EnabledMods":null,"EnabledCodes":null,"ModsList":[]}"#,
    )?;
    apply(game.path(), &["reloaded"], CATALOG)?;
    assert_eq!(read(&path)?["EnabledMods"], json!(["reloaded"]));
    assert_eq!(read(&path)?["EnabledCodes"], Value::Null);
    assert!(restore(game.path())?);
    assert_eq!(read(&path)?["EnabledMods"], json!([]));
    Ok(())
}

#[test]
fn metadata_errors_are_distinct_from_missing_files() -> Result<()> {
    let game = tempfile::tempdir()?;
    let file = game.path().join("not-a-directory");
    fs::write(&file, "fixture")?;
    assert!(super::read_file(&file.join("missing")).is_err());
    assert!(super::read_file(&game.path().join("missing"))?.is_none());
    Ok(())
}

#[test]
fn two_spellings_of_one_file_do_not_cause_an_unlink() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    let index = br#"{"ProfileIndex":0,"ProfilesList":[{"Filename":"Default.json"}]}"#;
    let lower = dir.join("profiles.json");
    let upper = dir.join("Profiles.json");
    fs::write(&lower, index)?;
    // Model a case-insensitive volume on a case-sensitive test filesystem.
    fs::hard_link(&lower, &upper)?;
    fs::write(dir.join("Default.json"), "{}")?;
    apply(game.path(), &["ui-fixes"], CATALOG)?;
    assert_eq!(native_profile(&dir)?["EnabledMods"], json!(["ui-fixes"]));
    assert_eq!(fs::read(&upper)?, index);
    assert!(restore(game.path())?);
    assert_eq!(fs::read(&lower)?, index);
    assert_eq!(fs::read(&upper)?, index);
    Ok(())
}

#[test]
fn rollback_preserves_a_later_manager_save_and_undoes_the_other_writes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let pending = dir.path().join("pending");
    let profile = dir.path().join("Default.json");
    fs::write(&profile, "{}")?;
    let result = super::Edits::run(|edits| {
        edits.write(pending.clone(), None, &json!(1))?;
        edits.write(
            profile.clone(),
            Some(b"{}".to_vec()),
            &json!({"EnabledMods":["ui-fixes"]}),
        )?;
        fs::write(&profile, r#"{"EnabledMods":["User"]}"#)?;
        anyhow::bail!("simulated failure after manager save")
    });
    assert!(result.is_err());
    assert_eq!(read(&profile)?["EnabledMods"], json!(["User"]));
    assert!(!pending.exists());
    Ok(())
}

#[test]
fn a_profile_switch_during_setup_cancels_activation() -> Result<()> {
    let game = tempfile::tempdir()?;
    let dir = game.path().join(DIR);
    fs::create_dir_all(&dir)?;
    let manager = dir.join("Profiles.json");
    let default = dir.join("Default.json");
    fs::write(&default, "{}")?;
    let mut profiles = json!({"ProfileIndex":0,"ProfilesList":[
        {"Filename":"Default.json"},{"Filename":"Second.json"}
    ]});
    fs::write(&manager, profiles.to_string())?;
    let initial = super::read_index(&dir)?;
    profiles["ProfileIndex"] = json!(1);
    let result = super::Edits::run(|edits| {
        edits.write(
            default.clone(),
            Some(b"{}".to_vec()),
            &json!({"EnabledMods":["ui-fixes"]}),
        )?;
        fs::write(&manager, profiles.to_string())?;
        edits.activate_index(&dir, initial)
    });
    assert!(result.is_err());
    assert_eq!(read(&manager)?, profiles);
    assert_eq!(fs::read(&default)?, b"{}");
    assert!(!dir.join("profiles.json").exists());
    Ok(())
}

#[test]
fn a_second_setup_or_restore_cannot_race_the_first() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    apply(game.path(), &["High-Res"], CATALOG)?;
    let active = fs::File::open(&dir)?;
    active.try_lock()?;
    assert!(apply(game.path(), &["reloaded"], CATALOG).is_err());
    assert!(restore(game.path()).is_err());
    assert_eq!(native_profile(&dir)?["EnabledMods"], json!(["High-Res"]));
    assert!(is_managed(game.path()));
    drop(active);
    assert!(restore(game.path())?);
    Ok(())
}

#[test]
fn an_altered_backup_cannot_claim_user_mods() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    apply(game.path(), &["reloaded"], &["reloaded"])?;
    let backup = dir.join(BACKUP);
    let before = fs::read(dir.join("Default.json"))?;
    let edit = fs::read_to_string(&backup)?.replace("reloaded", "User mod");
    fs::write(&backup, &edit)?;
    assert!(restore(game.path()).is_err());
    assert!(apply(game.path(), &[], &["reloaded"]).is_err());
    assert_eq!(fs::read(dir.join("Default.json"))?, before);
    assert_eq!(fs::read_to_string(backup)?, edit);
    Ok(())
}

#[test]
fn a_profile_keeps_its_permissions_and_read_only_files_block_the_edit() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let (game, dir) = game_with_profiles()?;
    let profile = dir.join("Default.json");
    let content = r#"{"EnabledMods":["User mod"]}"#;
    fs::write(&profile, content)?;
    fs::set_permissions(&profile, fs::Permissions::from_mode(0o444))?;
    assert!(apply(game.path(), &["reloaded"], &["reloaded"]).is_err());
    assert_eq!(fs::read_to_string(&profile)?, content);
    assert!(!dir.join(BACKUP).exists());
    fs::set_permissions(&profile, fs::Permissions::from_mode(0o640))?;
    apply(game.path(), &["reloaded"], &["reloaded"])?;
    assert_eq!(profile.metadata()?.permissions().mode() & 0o777, 0o640);
    restore(game.path())?;
    assert_eq!(profile.metadata()?.permissions().mode() & 0o777, 0o640);
    Ok(())
}

#[test]
fn restores_a_renamed_profile_without_touching_a_reused_filename() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    let original = dir.join("Default.json");
    fs::write(&original, r#"{"EnabledMods":["User","ui-fixes"]}"#)?;
    apply(game.path(), &["reloaded"], CATALOG)?;
    let renamed = dir.join("My run.json");
    fs::rename(&original, &renamed)?;
    fs::write(
        dir.join("profiles.json"),
        r#"{"ProfilesList":[{"Filename":"My run.json"},{"Filename":"Default.json"}]}"#,
    )?;
    let replacement = br#"{"EnabledMods":["Other","reloaded"]}"#;
    fs::write(&original, replacement)?;
    let mut edited = read(&renamed)?;
    edited["EnabledMods"] = json!(["User", "reloaded", "Other mod"]);
    fs::write(&renamed, edited.to_string())?;
    apply(game.path(), &["High-Res"], CATALOG)?;
    assert!(restore(game.path())?);
    assert_eq!(fs::read(&original)?, replacement);
    assert_eq!(
        read(&renamed)?["EnabledMods"],
        json!(["User", "ui-fixes", "Other mod"])
    );
    Ok(())
}

#[test]
fn manual_mod_with_a_catalog_folder_keeps_its_activation() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    let custom = game.path().join("mods/reloaded");
    fs::create_dir_all(&custom)?;
    fs::write(custom.join("mod.ini"), "Name=Personal")?;
    let original = json!({"EnabledMods":["reloaded","User"],"ModsList":["User","reloaded"]});
    fs::write(dir.join("Default.json"), original.to_string())?;
    apply(game.path(), &[], CATALOG)?;
    assert_eq!(native_profile(&dir)?, original);
    assert!(apply(game.path(), &["reloaded"], CATALOG).is_err());
    assert_eq!(native_profile(&dir)?, original);
    assert!(restore(game.path())?);
    assert_eq!(native_profile(&dir)?, original);
    Ok(())
}

#[test]
fn restore_refuses_a_hard_link_that_makes_a_profile_rename_ambiguous() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    apply(game.path(), &["reloaded"], CATALOG)?;
    let file = dir.join("Default.json");
    let before = fs::read(&file)?;
    let second = dir.join("Other.json");
    fs::hard_link(&file, &second)?;
    assert!(
        restore(game.path())
            .expect_err("ambiguous")
            .to_string()
            .contains("Linked")
    );
    assert_eq!(fs::read(&file)?, before);
    assert_eq!(fs::read(&second)?, before);
    fs::remove_file(&second)?;
    assert!(restore(game.path())?);
    Ok(())
}

#[test]
fn failed_index_cleanup_keeps_managed_profiles_recoverable() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let (game, dir) = game_with_profiles()?;
    apply(game.path(), &["reloaded"], CATALOG)?;
    let path = dir.join("Default.json");
    let open = fs::File::open(&path)?;
    let mut profile = read(&path)?;
    profile["EnabledMods"] = json!(["User", "reloaded"]);
    fs::write(&path, profile.to_string())?;
    let extra = dir.join("Profiles.json");
    fs::copy(dir.join("profiles.json"), &extra)?;
    fs::set_permissions(&extra, fs::Permissions::from_mode(0o444))?;
    assert!(apply(game.path(), &["ui-fixes"], CATALOG).is_err());
    assert_eq!(read(&path)?, profile);
    fs::remove_file(extra)?;
    apply(game.path(), &["ui-fixes"], CATALOG)?;
    assert!(restore(game.path())?);
    assert_eq!(read(&path)?["EnabledMods"], json!(["User"]));
    drop(open);
    Ok(())
}

#[test]
fn rollback_after_a_profile_switch_keeps_the_original_file_identity() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    apply(game.path(), &["reloaded"], CATALOG)?;
    let path = dir.join("Default.json");
    let open = fs::File::open(&path)?;
    let before = fs::read(&path)?;
    let result = super::Edits::run(|edits| {
        edits.write(
            path.clone(),
            Some(before.clone()),
            &json!({"EnabledMods":[]}),
        )?;
        anyhow::bail!("index changed")
    });
    assert!(result.is_err());
    assert!(super::same_file(&open.metadata()?, &path.metadata()?));
    assert_eq!(fs::read(&path)?, before);
    assert!(restore(game.path())?);
    Ok(())
}

#[test]
fn moving_the_complete_game_to_another_drive_keeps_recovery() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    let original = json!({"EnabledMods":["ui-fixes","User"],"ModsList":["Other"]});
    fs::write(dir.join("Default.json"), original.to_string())?;
    apply(game.path(), &["reloaded"], CATALOG)?;
    for reapply in [false, true] {
        let (copy, target) = game_with_profiles()?;
        for file in fs::read_dir(&dir)? {
            let file = file?;
            fs::copy(file.path(), target.join(file.file_name()))?;
        }
        super::validate(copy.path(), &[])?;
        if reapply {
            apply(copy.path(), &["High-Res"], CATALOG)?;
        }
        assert!(restore(copy.path())?);
        assert_eq!(native_profile(&target)?, original);
        assert!(is_managed(game.path()));
    }
    Ok(())
}

#[test]
fn deleted_inactive_profile_does_not_block_other_profiles_or_match_a_reuse() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    apply(game.path(), &["reloaded"], CATALOG)?;
    let default = dir.join("Default.json");
    let old = fs::File::open(&default)?;
    let custom = dir.join("Custom.json");
    fs::write(&custom, r#"{"EnabledMods":["Personal"]}"#)?;
    fs::write(
        dir.join("profiles.json"),
        r#"{"ProfilesList":[{"Filename":"Custom.json"}]}"#,
    )?;
    apply(game.path(), &["ui-fixes"], CATALOG)?;
    fs::remove_file(&default)?;
    fs::write(&default, r#"{"EnabledMods":["Other","reloaded"]}"#)?;
    assert!(restore(game.path()).is_err());
    assert_eq!(read(&default)?["EnabledMods"], json!(["Other", "reloaded"]));
    fs::remove_file(&default)?;
    apply(game.path(), &["High-Res"], CATALOG)?;
    assert!(restore(game.path())?);
    assert!(!default.exists());
    assert_eq!(read(&custom)?["EnabledMods"], json!(["Personal"]));
    drop(old);
    Ok(())
}

#[test]
fn failed_restore_can_be_retried_after_fixing_directory_permissions() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let (game, dir) = game_with_profiles()?;
    apply(game.path(), &["reloaded"], CATALOG)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555))?;
    let result = restore(game.path());
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755))?;
    assert!(result.is_err());
    assert!(restore(game.path())?);
    Ok(())
}

#[test]
fn parallel_downloads_share_the_profile_lock_but_block_activation() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    apply(game.path(), &["reloaded"], CATALOG)?;
    let reader = fs::File::open(&dir)?;
    reader.try_lock_shared()?;
    super::validate(game.path(), &["ui-fixes"])?;
    assert!(apply(game.path(), &["ui-fixes"], CATALOG).is_err());
    assert!(restore(game.path()).is_err());
    drop(reader);
    assert!(restore(game.path())?);
    Ok(())
}

#[test]
fn manual_mod_conflicts_are_checked_again_when_the_profile_is_published() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    let manual = game.path().join("mods/Manual");
    fs::create_dir(&manual)?;
    let source = dir.join("Default.json");
    let original = br#"{"EnabledMods":["Manual","..","Missing","Linked"]}"#;
    fs::write(&source, original)?;
    std::os::unix::fs::symlink(&manual, game.path().join("mods/Linked"))?;
    super::validate(game.path(), &["ui-fixes"])?;
    fs::write(manual.join("mod.ini"), "Name=Shadow Reloaded")?;
    assert!(apply(game.path(), &["ui-fixes"], CATALOG).is_err());
    assert!(!is_managed(game.path()));
    assert_eq!(fs::read(source)?, original);
    Ok(())
}

#[test]
fn moved_recovery_never_attaches_to_different_mods_or_an_unlisted_profile() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    apply(game.path(), &["reloaded"], CATALOG)?;
    let (copy, target) = game_with_profiles()?;
    for file in fs::read_dir(&dir)? {
        let file = file?;
        fs::copy(file.path(), target.join(file.file_name()))?;
    }
    let profile = target.join("Default.json");
    let applied = fs::read(&profile)?;
    let modified = br#"{"EnabledMods":["Personal","ui-fixes"]}"#;
    fs::write(&profile, modified)?;
    assert!(restore(copy.path()).is_err());
    assert_eq!(fs::read(&profile)?, modified);
    fs::write(&profile, applied)?;
    fs::write(
        target.join("profiles.json"),
        r#"{"ProfilesList":[{"Filename":"Custom.json"}]}"#,
    )?;
    assert!(restore(copy.path()).is_err());
    Ok(())
}

#[test]
fn a_manager_save_before_publish_cannot_be_overwritten() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    apply(game.path(), &["reloaded"], CATALOG)?;
    let profile = dir.join("Default.json");
    let saved = fs::read(&profile)?;
    let manager_edit = br#"{"EnabledMods":["User","reloaded"]}"#;
    fs::write(&profile, manager_edit)?;
    let result = super::Edits::run(|edits| {
        edits.write(
            profile.clone(),
            Some(saved),
            &json!({"EnabledMods":["ui-fixes"]}),
        )
    });
    assert!(
        result
            .expect_err("manager save")
            .to_string()
            .contains("changed")
    );
    assert_eq!(fs::read(&profile)?, manager_edit);
    assert!(restore(game.path())?);
    assert_eq!(read(&profile)?["EnabledMods"], json!(["User"]));
    Ok(())
}

#[test]
fn a_portable_copy_and_a_renamed_file_cannot_claim_the_same_profile() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    apply(game.path(), &["reloaded"], CATALOG)?;
    let profile = dir.join("Default.json");
    let renamed = dir.join("Second.json");
    fs::rename(&profile, &renamed)?;
    fs::write(
        dir.join("profiles.json"),
        r#"{"ProfilesList":[{"Filename":"Second.json"}]}"#,
    )?;
    // Simulate a merged folder with two recovery entries. Both match
    // Second.json, one by original file identity and one by copied name.
    let backup = dir.join(BACKUP);
    let mut record = read(&backup)?;
    record["directory"]["inode"] = json!(0);
    record["profiles"]["Second.json"] = record["profiles"]["Default.json"].clone();
    record["profiles"]["Second.json"]["file"]["inode"] = json!(0);
    fs::write(&backup, record.to_string())?;
    let error = restore(game.path()).expect_err("ambiguous profile");
    assert!(error.to_string().contains("Ambiguous"), "{error}");
    assert_eq!(read(&renamed)?["EnabledMods"], json!(["reloaded"]));
    Ok(())
}

#[test]
fn moved_profile_follows_a_rename_even_if_the_old_name_is_reused() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    fs::write(
        dir.join("Default.json"),
        r#"{"EnabledMods":["Personal"],"EnabledCodes":["My codes"]}"#,
    )?;
    apply(game.path(), &["reloaded"], CATALOG)?;
    for reuse in [true, false] {
        let (copy, target) = game_with_profiles()?;
        fs::copy(dir.join(BACKUP), target.join(BACKUP))?;
        fs::copy(dir.join("Default.json"), target.join("My run.json"))?;
        let mut list = vec![json!({"Filename":"My run.json"})];
        let replacement = br#"{"EnabledMods":["Other","reloaded"]}"#;
        if reuse {
            fs::write(target.join("Default.json"), replacement)?;
            list.push(json!({"Filename":"Default.json"}));
        }
        fs::write(
            target.join("profiles.json"),
            json!({"ProfilesList":list}).to_string(),
        )?;
        assert!(restore(copy.path())?);
        if reuse {
            assert_eq!(fs::read(target.join("Default.json"))?, replacement);
        }
        assert_eq!(
            read(&target.join("My run.json"))?["EnabledMods"],
            json!(["Personal"])
        );
        assert!(!is_managed(copy.path()));
    }
    Ok(())
}

#[test]
fn moved_identical_profiles_keep_the_backup_for_manual_recovery() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    apply(game.path(), &["reloaded"], CATALOG)?;
    let (copy, target) = game_with_profiles()?;
    fs::copy(dir.join(BACKUP), target.join(BACKUP))?;
    let applied = fs::read(dir.join("Default.json"))?;
    fs::write(target.join("My run.json"), &applied)?;
    fs::write(target.join("Default.json"), &applied)?;
    fs::write(
        target.join("profiles.json"),
        r#"{"ProfilesList":[{"Filename":"My run.json"},{"Filename":"Default.json"}]}"#,
    )?;
    assert!(restore(copy.path()).is_err());
    assert!(is_managed(copy.path()));
    assert_eq!(fs::read(target.join("Default.json"))?, applied);
    assert_eq!(fs::read(target.join("My run.json"))?, applied);
    Ok(())
}

#[test]
fn interrupted_backup_publish_can_be_retried_or_restored() -> Result<()> {
    for retry in [false, true] {
        let (game, dir) = game_with_profiles()?;
        let profile = dir.join("Default.json");
        fs::write(&profile, r#"{"EnabledMods":["Personal"]}"#)?;
        // Retain the exact original file, as if the process stopped before exchange.
        let before = dir.join("before");
        fs::hard_link(&profile, &before)?;
        apply(game.path(), &["ui-fixes"], CATALOG)?;
        fs::rename(&before, &profile)?;
        if retry {
            apply(game.path(), &["High-Res"], CATALOG)?;
        }
        assert!(restore(game.path())?);
        assert_eq!(read(&profile)?["EnabledMods"], json!(["Personal"]));
    }
    Ok(())
}

#[test]
fn manual_flashbacks_and_a_managed_copy_cannot_be_activated_together() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    let manual = game.path().join("mods/Remastered Flashbacks 16x10");
    fs::create_dir(&manual)?;
    fs::write(
        manual.join("mod.ini"),
        "Name=16x10 Remastered Flashbacks\nGameBananaItemId=747389",
    )?;
    fs::write(
        dir.join("Default.json"),
        r#"{"EnabledMods":["Remastered Flashbacks 16x10"]}"#,
    )?;
    let error =
        super::validate(game.path(), &["Remastered Flashbacks"]).expect_err("duplicate variant");
    assert!(error.to_string().contains("16x10"));
    super::validate(game.path(), &["reloaded"])?;
    Ok(())
}

#[test]
fn interrupted_first_profile_and_index_writes_are_recoverable() -> Result<()> {
    for retry in [true, false] {
        let (game, dir) = game_with_profiles()?;
        apply(game.path(), &["reloaded"], CATALOG)?;
        fs::remove_file(dir.join("Default.json"))?;
        fs::remove_file(dir.join("profiles.json"))?;
        if retry {
            apply(game.path(), &["High-Res"], CATALOG)?;
        }
        assert!(restore(game.path())?);
        assert!(!is_managed(game.path()));
        assert_eq!(dir.join("Default.json").exists(), retry);
    }
    let (game, dir) = game_with_profiles()?;
    fs::write(dir.join("Profiles.json"), super::DEFAULT_INDEX)?;
    fs::write(dir.join("Default.json"), r#"{"EnabledMods":["Personal"]}"#)?;
    apply(game.path(), &["reloaded"], CATALOG)?;
    fs::rename(dir.join("profiles.json"), dir.join("Profiles.json"))?;
    assert!(restore(game.path())?);
    assert!(dir.join("Profiles.json").is_file());
    assert!(!dir.join("profiles.json").exists());
    assert_eq!(
        read(&dir.join("Default.json"))?["EnabledMods"],
        json!(["Personal"])
    );
    Ok(())
}

#[test]
fn restore_retries_a_failed_index_or_backup_change_after_deleting_the_managed_profile() -> Result<()>
{
    use std::os::unix::fs::PermissionsExt;
    for both in [true, false] {
        let (game, dir) = game_with_profiles()?;
        if both {
            fs::write(dir.join("Default.json"), "{}")?;
            fs::write(dir.join("profiles.json"), super::DEFAULT_INDEX)?;
            fs::write(dir.join("Profiles.json"), super::DEFAULT_INDEX)?;
        }
        apply(game.path(), &["reloaded"], CATALOG)?;
        let custom = dir.join("Custom.json");
        let original = br#"{"EnabledMods":["My mod","reloaded"]}"#;
        fs::write(&custom, original)?;
        fs::write(
            dir.join("profiles.json"),
            r#"{"ProfilesList":[{"Filename":"Custom.json"}]}"#,
        )?;
        fs::remove_file(dir.join("Default.json"))?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555))?;
        let error = restore(game.path()).expect_err("read-only directory");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755))?;
        assert_eq!(
            error.downcast::<std::io::Error>()?.kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert!(is_managed(game.path()));
        assert!(restore(game.path())?);
        assert!(!is_managed(game.path()));
        assert_eq!(fs::read(custom)?, original);
        assert_eq!(dir.join("Profiles.json").exists(), both);
        if both {
            assert_eq!(
                fs::read(dir.join("Profiles.json"))?,
                fs::read(dir.join("profiles.json"))?
            );
        }
    }
    Ok(())
}

#[test]
fn restore_finishes_the_index_before_removing_the_last_recovery_record() -> Result<()> {
    use rustix::fs::inotify;
    use std::mem::MaybeUninit;
    for both in [false, true] {
        let (game, dir) = game_with_profiles()?;
        let index = r#"{"ProfileIndex":1,"ProfilesList":[{"Filename":"Default.json"},{"Filename":"Alternate.json"}]}"#;
        fs::write(dir.join("Profiles.json"), index)?;
        if both {
            fs::write(dir.join("profiles.json"), index)?;
        }
        fs::write(dir.join("Default.json"), r#"{"EnabledMods":["Main"]}"#)?;
        fs::write(dir.join("Alternate.json"), r#"{"EnabledMods":["Alt"]}"#)?;
        apply(game.path(), &["reloaded"], CATALOG)?;
        assert_eq!(
            native_profile(&dir)?["EnabledMods"],
            json!(["Alt", "reloaded"])
        );
        // Observe the actual publication order, without interrupting a process
        // at a timing-dependent point between two filesystem operations.
        let watch = inotify::init(inotify::CreateFlags::NONBLOCK)?;
        inotify::add_watch(
            &watch,
            dir.as_path(),
            inotify::WatchFlags::MOVED_TO
                | inotify::WatchFlags::DELETE
                | inotify::WatchFlags::CREATE,
        )?;
        assert!(restore(game.path())?);
        let mut buf = [MaybeUninit::uninit(); 4096];
        let mut reader = inotify::Reader::new(watch, &mut buf);
        let mut published = false;
        loop {
            let event = reader.next()?;
            let name = event.file_name().context("missing name")?.to_str()?;
            if name == "Profiles.json" {
                published = true;
            }
            if name == BACKUP && event.events().contains(inotify::ReadFlags::DELETE) {
                assert!(
                    published,
                    "recovery ended before the original index was in place"
                );
                break;
            }
        }
        assert_eq!(dir.join("profiles.json").exists(), both);
        assert_eq!(
            native_profile(&dir)?["EnabledMods"],
            if both {
                json!(["Alt"])
            } else {
                json!(["Main"])
            }
        );
        assert_eq!(fs::read_to_string(dir.join("Profiles.json"))?, index);
    }
    Ok(())
}

#[test]
fn restore_rejects_new_manual_conflicts_before_editing_any_profile() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    let manual = game.path().join("mods/My UI");
    fs::create_dir(&manual)?;
    fs::write(manual.join("mod.ini"), "Name=UI Fixes")?;
    let path = dir.join("Default.json");
    fs::write(&path, r#"{"EnabledMods":["reloaded","custom"]}"#)?;
    apply(game.path(), &[], CATALOG)?;
    let changed = br#"{"EnabledMods":["My UI","custom"],"ModsList":["reloaded","My UI"]}"#;
    fs::write(&path, changed)?;
    let backup = fs::read(dir.join(BACKUP))?;
    let err = restore(game.path()).expect_err("manual UI Fixes conflicts with restored Reloaded");
    assert!(err.to_string().contains("My UI"), "{err}");
    assert_eq!(fs::read(&path)?, changed);
    assert_eq!(fs::read(dir.join(BACKUP))?, backup);
    fs::write(&path, r#"{"EnabledMods":["custom"],"ModsList":["My UI"]}"#)?;
    assert!(restore(game.path())?);
    assert_eq!(read(&path)?["EnabledMods"], json!(["reloaded", "custom"]));
    assert_eq!(read(&path)?["ModsList"], json!(["My UI"]));
    Ok(())
}

#[test]
fn an_index_reusing_a_deleted_profile_identity_is_not_a_profile() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    apply(game.path(), &["reloaded"], CATALOG)?;
    let index = dir.join("profiles.json");
    fs::rename(dir.join("Default.json"), &index)?;
    let fresh = br#"{"ProfilesList":[{"Filename":"New.json"}]}"#;
    fs::write(&index, fresh)?;
    fs::write(dir.join("New.json"), "{}")?;
    assert!(restore(game.path())?);
    assert_eq!(fs::read(&index)?, fresh);
    assert_eq!(fs::read(dir.join("New.json"))?, b"{}");
    Ok(())
}

#[test]
fn an_uppercase_only_read_only_index_blocks_setup_before_the_first_change() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let (game, dir) = game_with_profiles()?;
    let path = dir.join("Profiles.json");
    fs::write(&path, super::DEFAULT_INDEX)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o444))?;
    fs::write(dir.join("Default.json"), "{}")?;
    assert!(super::validate(game.path(), &[]).is_err());
    assert!(apply(game.path(), &[], CATALOG).is_err());
    assert!(!is_managed(game.path()));
    assert_eq!(fs::read(path)?, super::DEFAULT_INDEX);
    Ok(())
}

#[test]
fn a_profile_switch_during_restore_rolls_back_only_our_own_changes() -> Result<()> {
    use super::{Edits, IndexCase};
    for manager in [false, true] {
        let (game, dir) = game_with_profiles()?;
        let profile = dir.join("Default.json");
        let native = dir.join("profiles.json");
        let upper = dir.join("Profiles.json");
        let before = super::DEFAULT_INDEX;
        let alternate = br#"{"ProfilesList":[{"Filename":"Other.json"}]}"#;
        fs::write(&profile, "{}")?;
        fs::write(&native, before)?;
        let err = Edits::run(|edits| {
            edits.write(
                profile.clone(),
                Some(b"{}".to_vec()),
                &json!({"EnabledMods":["reloaded"]}),
            )?;
            if manager {
                fs::rename(&native, &upper)?;
            } else {
                fs::write(&native, alternate)?;
            }
            edits.restore_index(&dir, IndexCase::Manager, before.to_vec())
        })
        .expect_err("the manager changed the profile index");
        assert!(err.to_string().contains("index changed"), "{err}");
        assert_eq!(fs::read(profile)?, b"{}");
        if manager {
            assert_eq!(fs::read(upper)?, before);
            assert!(!native.exists());
        } else {
            assert_eq!(fs::read(native)?, alternate);
            assert!(!upper.exists());
        }
        assert!(!is_managed(game.path()));
    }
    Ok(())
}

#[test]
fn shadow_profile_preserves_a_manager_save_between_preparation_and_exchange() -> Result<()> {
    let (_game, dir) = game_with_profiles()?;
    let path = dir.join("Default.json");
    fs::write(&path, b"original")?;
    let edit = super::Edit {
        path: path.clone(),
        before: Some(fs::read(&path)?),
        after: Some(b"replacement".to_vec()),
    };
    fs::write(&path, b"manager save")?;
    for bytes in [b"replacement".as_slice(), b"second manager save"] {
        let prepared = tempfile::NamedTempFile::new_in(&dir)?;
        let extra = prepared.path().to_owned();
        fs::write(&extra, bytes)?;
        let result = edit.replace(prepared);
        assert_eq!(fs::read(&path)?, b"manager save");
        assert!(result.is_err());
        if bytes == b"replacement" {
            assert!(!extra.exists());
        } else {
            assert_eq!(fs::read(extra)?, bytes);
        }
    }
    Ok(())
}

#[test]
fn shadow_profile_a_failed_undo_keeps_both_recovery_identities() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    apply(game.path(), &["reloaded"], CATALOG)?;
    let profile = dir.join("Default.json");
    let before = fs::read(&profile)?;
    let marker = dir.join(BACKUP);
    let first = fs::read(&marker)?;
    let mut backup = super::parse_backup(&dir, &first)?;
    let saved = backup
        .profiles
        .get_mut("Default.json")
        .context("first setup")?;
    let mut next: super::Profile = serde_json::from_slice(&before)?;
    saved.edit(&mut next.mods, Some(&["ui-fixes"]));
    let (edit, tmp) = super::prepare_change(
        saved,
        profile.clone(),
        Some(before),
        &next,
        tempfile::NamedTempFile::new_in(&dir)?,
    )?
    .context("change")?;
    let result = super::Edits::run(|edits| {
        edits.write(marker.clone(), Some(first), &backup)?;
        edits.commit(edit, Some(tmp))?;
        fs::write(
            &profile,
            r#"{"EnabledMods":["ui-fixes","User"],"Volume":17}"#,
        )?;
        fs::write(
            dir.join("profiles.json"),
            r#"{"ProfilesList":[{"Filename":"Default.json"}],"ProfileIndex":0}"#,
        )?;
        edits.activate_index(
            &dir,
            (
                super::IndexCase::Native,
                Some(super::DEFAULT_INDEX.to_vec()),
            ),
        )
    });
    assert!(
        result
            .expect_err("save prevents rollback")
            .to_string()
            .contains("roll back")
    );
    assert_eq!(read(&profile)?["Volume"], 17);
    assert!(restore(game.path())?);
    assert_eq!(read(&profile)?["EnabledMods"], json!(["User"]));
    assert_eq!(read(&profile)?["Volume"], 17);
    Ok(())
}

#[test]
fn shadow_profile_replacement_mod_does_not_inherit_a_personal_mod_activation() -> Result<()> {
    let (game, dir) = game_with_profiles()?;
    let manual = game.path().join("mods/reloaded");
    fs::create_dir(&manual)?;
    fs::write(manual.join("mod.ini"), "Name=My own mod")?;
    let profile = dir.join("Default.json");
    fs::write(
        &profile,
        r#"{"EnabledMods":["reloaded","User"],"ModsList":["User","reloaded"]}"#,
    )?;
    apply(game.path(), &[], CATALOG)?;
    fs::write(&profile, r#"{"EnabledMods":["User"],"ModsList":["User"]}"#)?;
    fs::rename(&manual, game.path().join("My mod"))?;
    fs::create_dir(&manual)?;
    fs::write(manual.join("mod.ini"), "Name=Shadow Reloaded")?;
    fs::write(
        manual.join(".adventure-mods-source"),
        "folder=reloaded\nurl=official\n",
    )?;
    apply(game.path(), &["reloaded"], CATALOG)?;
    assert_eq!(
        native_profile(&dir)?["EnabledMods"],
        json!(["User", "reloaded"])
    );
    assert!(restore(game.path())?);
    assert_eq!(native_profile(&dir)?["EnabledMods"], json!(["User"]));
    assert_eq!(native_profile(&dir)?["ModsList"], json!(["User"]));
    Ok(())
}

#[test]
fn shadow_profile_keeps_priority_when_a_personal_mod_is_temporarily_disabled() -> Result<()> {
    for extra in [false, true] {
        let (game, dir) = game_with_profiles()?;
        let profile = dir.join("Default.json");
        let first =
            json!({"EnabledMods":["User","reloaded"],"ModsList":["User","reloaded","High-Res"]});
        fs::write(&profile, first.to_string())?;
        apply(game.path(), &[], CATALOG)?;
        fs::write(&profile, r#"{"EnabledMods":[],"ModsList":[]}"#)?;
        let catalog: &[&str] = if extra { &["SFX Overhaul"] } else { CATALOG };
        apply(game.path(), &[], catalog)?;
        fs::write(&profile, r#"{"EnabledMods":["User"],"ModsList":["User"]}"#)?;
        assert!(restore(game.path())?);
        assert_eq!(native_profile(&dir)?, first);
    }
    Ok(())
}
