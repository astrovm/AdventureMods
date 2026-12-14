use super::*;
use crate::steam::vdf;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use tempfile::TempDir;

const MANAGER: &str = "/games/Shadow Recompiled/SAModManager.exe";
const SHORTCUTS: &str = "userdata/42/config/shortcuts.vdf";
const CONFIG: &str = "config/config.vdf";
const LOGIN: &str = "config/loginusers.vdf";
const BASE: &str = r#""InstallConfigStore" { "Software" { "valve" { "Steam" {
    "CompatToolMapping" { "0" { "name" "proton_experimental" } }
} } } }"#;
const OTHER: &[u8] = b"\x00shortcuts\0\x007\0\x02appid\0\x01\x02\x03\xff\
    \x01appname\0Other\0\x01exe\0\"/games/Other\"\0\x01StartDir\0/games\0\
    \x00tags\0\x010\0one\0\x011\0two\0\x08\x08\x08\x08";

const FIRST: &[u8] = b"\x00shortcuts\0\x000\0\x02appid\0s\xc3\xac\xce\
    \x01AppName\0Shadow Recompiled - SA Mod Manager\0\
    \x01Exe\0\"/games/Shadow Recompiled/SAModManager.exe\"\0\
    \x01StartDir\0\"/games/Shadow Recompiled\"\0\
    \x01icon\0\0\x01ShortcutPath\0\0\x01LaunchOptions\0\0\
    \x02IsHidden\0\0\0\0\0\x02AllowDesktopConfig\0\x01\0\0\0\
    \x02AllowOverlay\0\x01\0\0\0\x00tags\0\x08\x08\x08\x08";

fn steam() -> Result<TempDir> {
    let dir = tempfile::tempdir()?;
    fs::create_dir(dir.path().join("config"))?;
    fs::create_dir_all(dir.path().join("userdata/42/config"))?;
    fs::write(dir.path().join(CONFIG), BASE)?;
    Ok(dir)
}

fn register(root: &Path, manager: &Path) -> Result<()> {
    super::register(root, manager, &user_dir(root)?)
}

fn setup(root: &Path) -> Result<()> {
    register(root, Path::new(MANAGER))
}

#[test]
fn detection_reads_only_absolute_executables_in_the_chosen_account() -> Result<()> {
    let dir = steam()?;
    let root = dir.path();
    assert!(executables(root)?.is_empty());
    fs::write(root.join(SHORTCUTS), OTHER)?;
    assert_eq!(executables(root)?, [PathBuf::from("/games/Other")]);
    let b = root.join("userdata/7/config");
    fs::create_dir_all(&b)?;
    fs::write(b.join("shortcuts.vdf"), FIRST)?;
    assert!(executables(root).is_err(), "no active account");
    fs::write(
        root.join(LOGIN),
        r#""users" { "76561197960265735" { "MostRecent" "1" } }"#,
    )?;
    assert_eq!(executables(root)?, [PathBuf::from(MANAGER)]);
    for (raw, expected) in [
        (&b"/games/ShadowRecomp"[..], Some("/games/ShadowRecomp")),
        (
            b"\"/games/Path With Spaces/ShadowRecomp\"",
            Some("/games/Path With Spaces/ShadowRecomp"),
        ),
        (b"\"/games/ShadowRecomp", None),
        (b"./ShadowRecomp", None),
        (b"\"ShadowRecomp\"", None),
        (b"\xff", None),
    ] {
        let bytes = replace(OTHER, b"\"/games/Other\"", raw);
        fs::write(b.join("shortcuts.vdf"), bytes)?;
        assert_eq!(
            executables(root)?,
            expected.map(PathBuf::from).into_iter().collect::<Vec<_>>()
        );
    }
    Ok(())
}

#[test]
fn id_matches_independent_crc32_vectors() -> Result<()> {
    // zlib.crc32 of the quoted executable followed by the display name, high bit set.
    assert_eq!(app_id(Path::new(MANAGER))?, 3467428723);
    assert_eq!(app_id(Path::new("/media/固/SAModManager.exe"))?, 3282788263);
    assert_eq!(
        app_id(Path::new("/games/Shadow/SAModManager.exe"))?,
        2149605027
    );
    Ok(())
}

#[test]
fn refuses_unusable_paths() -> Result<()> {
    let steam = steam()?;
    for path in [
        Path::new("SAModManager.exe"),
        Path::new("/"),
        Path::new("/games/.."),
        Path::new("/games/"),
        Path::new("/games/."),
        Path::new("/a$b/SAModManager.exe"),
        Path::new("/a\\b/SAModManager.exe"),
        Path::new("/a\x60b/SAModManager.exe"),
        Path::new("/a\"b/SAModManager.exe"),
        Path::new("/a\0b/SAModManager.exe"),
        Path::new("/a\nb/SAModManager.exe"),
        Path::new(std::ffi::OsStr::from_bytes(b"/bad\xff/SAModManager.exe")),
    ] {
        assert!(app_id(path).is_err(), "{path:?}");
        assert!(register(steam.path(), path).is_err(), "{path:?}");
    }
    assert!(!steam.path().join(SHORTCUTS).exists());
    assert_eq!(fs::read_to_string(steam.path().join(CONFIG))?, BASE);
    Ok(())
}

#[test]
fn creates_shortcut_and_explicit_mapping_once() -> Result<()> {
    let steam = steam()?;
    let root = steam.path();
    let shortcuts = root.join(SHORTCUTS);
    let config = root.join(CONFIG);
    setup(root)?;

    let bytes = fs::read(&shortcuts)?;
    assert_eq!(bytes, FIRST);

    let text = fs::read_to_string(&config)?;
    assert!(text.contains("\n\t\t\t\t\t\"3467428723\"\n\t\t\t\t\t{\n"));
    let parsed = vdf::parse(&text).expect("valid config");
    let mut mapping = &parsed;
    for key in [
        "InstallConfigStore",
        "Software",
        "Valve",
        "Steam",
        "CompatToolMapping",
    ] {
        mapping = mapping.get(key).expect("mapping path");
    }
    assert_eq!(
        mapping
            .get("0")
            .and_then(|v| v.get("name"))
            .and_then(vdf::VdfValue::as_str),
        Some("proton_experimental")
    );
    let tool = mapping.get("3467428723").expect("new mapping");
    for (key, value) in [("name", "proton_10"), ("config", ""), ("priority", "250")] {
        assert_eq!(tool.get(key).and_then(vdf::VdfValue::as_str), Some(value));
    }

    let inode = |path: &Path| fs::metadata(path).map(|m| m.ino());
    let before = (inode(&config)?, inode(&shortcuts)?);
    setup(root)?;
    assert_eq!((inode(&config)?, inode(&shortcuts)?), before);
    assert_eq!(fs::read(&shortcuts)?, bytes);
    assert_eq!(fs::read_to_string(&config)?, text);
    Ok(())
}

#[test]
fn selects_recent_account_and_appends_after_sparse_keys() -> Result<()> {
    let steam = steam()?;
    let root = steam.path();
    fs::create_dir_all(root.join("userdata/7/config"))?;
    fs::write(
        root.join(LOGIN),
        format!(
            r#""users" {{ {} {} }}"#,
            login(SEVEN, "0"),
            login(FORTY_TWO, "1").replace("MostRecent", "mostrecent"),
        ),
    )?;
    fs::write(root.join(SHORTCUTS), OTHER)?;
    setup(root)?;
    assert!(!root.join("userdata/7/config/shortcuts.vdf").exists());
    let bytes = fs::read(root.join(SHORTCUTS))?;
    let inserted = bytes
        .strip_prefix(&OTHER[..OTHER.len() - 2])
        .expect("untouched original");
    assert!(inserted.starts_with(b"\x008\0\x02appid\0s\xc3\xac\xce"));
    Ok(())
}

#[test]
fn never_guesses_between_accounts() -> Result<()> {
    let steam = steam()?;
    let root = steam.path();
    fs::create_dir_all(root.join("userdata/7/config"))?;
    assert!(setup(root).is_err());
    assert!(!root.join(SHORTCUTS).exists());
    assert!(!root.join("userdata/7/config/shortcuts.vdf").exists());
    assert_eq!(fs::read_to_string(root.join(CONFIG))?, BASE);
    Ok(())
}

#[test]
fn refuses_truncated_shortcuts_and_invalid_or_conflicting_config() -> Result<()> {
    let steam = steam()?;
    let root = steam.path();
    let shortcuts = root.join(SHORTCUTS);
    let config = root.join(CONFIG);
    for n in 0..OTHER.len() {
        fs::write(&shortcuts, &OTHER[..n])?;
        assert!(setup(root).is_err(), "truncated at {n}");
        assert_eq!(fs::read(&shortcuts)?, OTHER[..n]);
        assert_eq!(fs::read_to_string(&config)?, BASE);
    }
    fs::write(&shortcuts, OTHER)?;
    for bad in [
        BASE.replace("\"0\"", "\"3467428723\""),
        BASE.replace("InstallConfigStore", "unexpected"),
        format!("{BASE} garbage"),
        "not VDF".to_owned(),
    ] {
        fs::write(&config, &bad)?;
        assert!(setup(root).is_err());
        assert_eq!(fs::read_to_string(&config)?, bad);
        assert_eq!(fs::read(&shortcuts)?, OTHER);
    }
    Ok(())
}

#[test]
fn refuses_a_shortcuts_symlink() -> Result<()> {
    let steam = steam()?;
    let root = steam.path();
    symlink(root.join("other"), root.join(SHORTCUTS))?;
    assert!(setup(root).is_err());
    assert!(root.join(SHORTCUTS).is_symlink());
    assert!(!root.join("other").exists());
    assert_eq!(fs::read_to_string(root.join(CONFIG))?, BASE);
    Ok(())
}

fn replace(bytes: &[u8], old: &[u8], new: &[u8]) -> Vec<u8> {
    let at = bytes
        .windows(old.len())
        .position(|w| w == old)
        .expect("fixture contains field");
    [&bytes[..at], new, &bytes[at + old.len()..]].concat()
}

#[test]
fn binary_layout_matches_steam_and_accepts_user_customization() -> Result<()> {
    let shortcut = Shortcut::for_manager(Path::new(MANAGER))?;
    assert_eq!(shortcut.append(EMPTY)?.as_deref(), Some(FIRST));
    let mut bytes = replace(FIRST, b"AppName", b"appname");
    bytes = replace(&bytes, b"Exe", b"exe");
    bytes = replace(
        &bytes,
        b"\"/games/Shadow Recompiled\"",
        b"/games/Shadow Recompiled",
    );
    bytes = replace(
        &bytes,
        b"\"/games/Shadow Recompiled/SAModManager.exe\"",
        MANAGER.as_bytes(),
    );
    bytes = replace(&bytes, b"icon\0\0", b"icon\0/custom/icon.png\0");
    assert_eq!(shortcut.append(&bytes)?, None);
    Ok(())
}

#[test]
fn rejects_identity_conflicts_even_if_a_matching_entry_is_also_present() -> Result<()> {
    let steam = steam()?;
    let root = steam.path();
    let path = root.join(SHORTCUTS);
    let second = replace(FIRST, b"\x000\0", b"\x001\0");
    let duplicated = [&FIRST[..FIRST.len() - 2], &second[b"\0shortcuts\0".len()..]].concat();
    for conflict in [
        replace(FIRST, b"s\xc3\xac\xce", b"\0\0\0\0"),
        replace(FIRST, b"SA Mod Manager", b"Renamed"),
        replace(FIRST, b"SAModManager.exe", b"SomethingElse.exe"),
        replace(FIRST, b"StartDir\0\"/games/", b"StartDir\0\"/other/"),
        replace(OTHER, b"\x01\x02\x03\xff", b"s\xc3\xac\xce"),
        replace(OTHER, b"Other\0", b"Shadow Recompiled - SA Mod Manager\0"),
        replace(OTHER, b"\"/games/Other\"", MANAGER.as_bytes()),
        duplicated,
    ] {
        fs::write(&path, &conflict)?;
        assert!(setup(root).is_err());
        assert_eq!(fs::read(&path)?, conflict);
        assert_eq!(fs::read_to_string(root.join(CONFIG))?, BASE);
    }
    Ok(())
}

#[test]
fn rejects_malformed_or_ambiguous_binary_data() -> Result<()> {
    let shortcut = Shortcut::for_manager(Path::new(MANAGER))?;
    for bad in [
        [OTHER, b"\x08"].concat(),
        b"\x08".to_vec(),
        b"\x00shortcuts\0\x08\x00extra\0\x08\x08".to_vec(),
        b"\x00shortcuts\0\x017\0string\0\x08\x08".to_vec(),
        b"\x00shortcuts\0\x009\0\x07field\0\x08".to_vec(),
        b"\x01shortcuts\0string\0\x08".to_vec(),
        replace(OTHER, b"shortcuts", b"badroot"),
        replace(OTHER, b"appid", b"missing"),
        replace(OTHER, b"exe", b"missing"),
        replace(OTHER, b"\x01appname\0Other\0", b"\x02appname\0\0\0\0\0"),
        replace(FIRST, b"StartDir", b"missing"),
        replace(
            FIRST,
            b"\x01StartDir\0",
            b"\x02StartDir\0\0\0\0\0\x01other\0",
        ),
        replace(OTHER, b"7\0", b"x\0"),
        replace(OTHER, b"7\0", b"07\0"),
        replace(OTHER, b"7\0", b"4294967295\0"),
        replace(OTHER, b"\x02appid", b"\x03appid"),
        replace(OTHER, b"\x02appid", b"\xffappid"),
        replace(OTHER, b"\x01appname", b"\x01wrong"),
        replace(OTHER, b"\x01exe\0", b"\x02exe\0\x01\0\0\0\x01other\0"),
        replace(OTHER, b"\x01exe\0", b"\x01EXE\0other\0\x01exe\0"),
        replace(OTHER, b"\x01exe", b"\x01\xff"),
    ] {
        assert!(shortcut.append(&bad).is_err(), "{bad:?}");
    }
    Ok(())
}

#[test]
fn preserves_binary_values_and_does_not_confuse_nested_fields_for_a_shortcut() -> Result<()> {
    let shortcut = Shortcut::for_manager(Path::new(MANAGER))?;
    let values = b"\x03Float\0\x08\0\x08\0\x04Ptr\0\0\0\0\0\x06Color\0\xff\xff\0\0\
        \x07U64\0\0\0\0\0\0\0\0\0\x0aI64\0\x08\x08\x08\x08\x08\x08\x08\x08\
        \x00Nested\0\x02appid\0s\xc3\xac\xce\x01AppName\0\xff\0\x08\x00tags";
    let original = replace(OTHER, b"\0tags", values);
    let updated = shortcut.append(&original)?.expect("new shortcut");
    assert_eq!(
        &updated[..original.len() - 2],
        &original[..original.len() - 2]
    );
    assert_eq!(shortcut.append(&updated)?, None);
    Ok(())
}

#[test]
fn nesting_is_bounded_for_both_formats() {
    let binary = |n| [b"\0x\0".repeat(n), vec![8; n + 1]].concat();
    let text = |n| {
        format!(
            "\"users\"{}{}",
            " { \"x\"".repeat(n),
            " {}".to_owned() + &"}".repeat(n)
        )
    };
    assert!(binary_object(&mut binary(63).as_slice(), 0).is_ok());
    assert!(binary_object(&mut binary(64).as_slice(), 0).is_err());
    assert!(text_root(&text(63), "users").is_ok());
    assert!(text_root(&text(64), "users").is_err());
}

fn mapped_config(tool: &str) -> String {
    BASE.replace("\"0\"", "\"3467428723\"")
        .replace("proton_experimental", tool)
}

#[test]
fn inserts_only_the_missing_hierarchy_and_preserves_original_text() -> Result<()> {
    let id = 3467428723;
    let levels = ["Software", "Valve", "Steam", "CompatToolMapping"];
    for depth in 0..=levels.len() {
        let mut head = "\u{feff}// before\r\n\"INSTALLConfigStore\" {".to_owned();
        for key in &levels[..depth] {
            head.push_str(&format!("\r\n\"{}\" {{", key.to_uppercase()));
        }
        head.push_str("\r\n\"apps\" { \"3467428723\" { \"name\" \"other\" } }\r\n");
        head.push_str(r#""escaped" "取 \\ \" } // {""#);
        head.push_str("// } \"CompatToolMapping\" {\r\n");
        let tail = format!("{}\r\n// end", "}".repeat(depth + 1));
        let input = format!("{head}{tail}");
        let updated = mapping(&input, id)?.expect("new mapping");
        assert!(updated.starts_with(&head));
        assert!(updated.ends_with(&tail));
        assert!(!updated.replace("\r\n", "").contains('\n'));
        let tree = vdf::parse(&updated).expect("valid output");
        let mut current = tree.get("InstallConfigStore").expect("root");
        for key in levels {
            current = current.get(key).expect("mapping object");
        }
        assert_eq!(
            current
                .get("3467428723")
                .and_then(|x| x.get("name"))
                .and_then(vdf::VdfValue::as_str),
            Some("proton_10")
        );
        assert_eq!(mapping(&updated, id)?, None);
    }
    Ok(())
}

#[test]
fn malformed_text_never_becomes_a_new_configuration() {
    for bad in [
        "".to_string(),
        "\"InstallConfigStore\"".to_string(),
        "\"InstallConfigStore\" \"not a map\"".to_string(),
        "\"InstallConfigStore\" {".to_string(),
        "\"InstallConfigStore\" { \"key\" \"value\\".to_string(),
        format!("{BASE}\0"),
        BASE.replace("\"valve\"", "\"Valve\" {} \"valve\""),
        BASE.replace("\"Steam\"", "\"Steam\" \"value\" \"else\""),
        BASE.replace("\"0\"", "\"3467428723\" {} \"3467428723\""),
        mapped_config("proton_10").replace("\"name\"", "\"name\" \"a\" \"Name\""),
        mapped_config("proton_10").replace("\"name\"", "\"missing\""),
        mapped_config("proton_10").replace("\"proton_10\"", "{}"),
    ] {
        assert!(mapping(&bad, 3467428723).is_err(), "{bad}");
    }
}

#[test]
fn recovers_if_only_one_file_was_installed() -> Result<()> {
    let steam = steam()?;
    let root = steam.path();
    let path = root.join(SHORTCUTS);
    let config = root.join(CONFIG);
    fs::write(&config, mapped_config("proton_10"))?;
    let before = fs::metadata(&config)?.ino();
    setup(root)?;
    assert_eq!(fs::metadata(&config)?.ino(), before);
    assert_eq!(fs::read(&path)?, FIRST);

    fs::write(&config, BASE)?;
    let before = fs::metadata(&path)?.ino();
    setup(root)?;
    assert_eq!(fs::metadata(&path)?.ino(), before);
    assert!(fs::read_to_string(&config)?.contains("proton_10"));
    Ok(())
}

// Synthetic SteamID64 values for fixture folders 0, 7 and 42.
const ZERO: &str = "76561197960265728";
const SEVEN: &str = "76561197960265735";
const FORTY_TWO: &str = "76561197960265770";

fn login(fixture: &str, flag: &str) -> String {
    format!(r#""{fixture}" {{ "MostRecent" "{flag}" }}"#)
}

#[test]
fn missing_recent_flag_uses_only_a_single_real_account_directory() -> Result<()> {
    let steam = steam()?;
    let root = steam.path();
    for name in ["0", "not-a-user", "01", "+12", "4294967296"] {
        fs::create_dir(root.join("userdata").join(name))?;
    }
    fs::write(root.join("userdata/9"), b"file")?;
    for users in [
        String::new(),
        login(FORTY_TWO, "0"),
        r#""76561197960265770" { "timestamp" "1" }"#.to_owned(),
    ] {
        fs::write(root.join(LOGIN), format!("\"users\" {{ {users} }}"))?;
        assert_eq!(user_dir(root)?, root.join("userdata/42"));
    }
    fs::remove_dir_all(root.join("userdata/42"))?;
    assert!(setup(root).is_err());
    Ok(())
}

#[test]
fn malformed_or_ambiguous_login_never_falls_back_to_another_account() -> Result<()> {
    let steam = steam()?;
    let root = steam.path();
    for users in [
        login(SEVEN, "1"),
        login(ZERO, "1"),
        login(FORTY_TWO, "bad"),
        login(SEVEN, "1") + &login(FORTY_TWO, "1"),
        login(FORTY_TWO, "1") + &login(FORTY_TWO, "0"),
        "\"invalid\" {}".to_owned(),
        "\"+76561197960265770\" { \"MostRecent\" \"1\" }".to_owned(),
        "\"42\" {}".to_owned(),
        "\"18446744073709551615\" {}".to_owned(),
        "\"76561197960265770\" { \"MostRecent\" {} }".to_owned(),
        "\"76561197960265770\" \"value\"".to_owned(),
    ] {
        fs::write(root.join(LOGIN), format!("\"users\" {{ {users} }}"))?;
        assert!(setup(root).is_err(), "invalid Steam login accepted");
        assert_eq!(fs::read_to_string(root.join(CONFIG))?, BASE);
        assert!(!root.join(SHORTCUTS).exists());
    }
    Ok(())
}

#[test]
fn creates_the_users_missing_config_directory() -> Result<()> {
    let steam = steam()?;
    let root = steam.path();
    fs::remove_dir(root.join("userdata/42/config"))?;
    setup(root)?;
    assert_eq!(fs::read(root.join(SHORTCUTS))?, FIRST);
    Ok(())
}

#[test]
fn never_follows_symlinks_inside_the_steam_root() -> Result<()> {
    for name in [
        "config",
        CONFIG,
        "userdata",
        "userdata/42",
        "userdata/42/config",
    ] {
        let steam = steam()?;
        let root = steam.path();
        let path = root.join(name);
        let outside = tempfile::tempdir()?;
        let target = outside.path().join("target");
        fs::rename(&path, &target)?;
        symlink(&target, &path)?;
        assert!(setup(root).is_err(), "{name}");
        assert!(path.is_symlink());
        assert_eq!(fs::read_to_string(root.join(CONFIG))?, BASE);
        assert!(!root.join(SHORTCUTS).exists());
    }
    Ok(())
}

#[test]
fn rejects_missing_or_nonregular_files_and_concurrent_registration() -> Result<()> {
    let steam = steam()?;
    let root = steam.path();
    let lock = File::open(root.join("config"))?;
    lock.try_lock()?;
    assert!(setup(root).is_err());
    drop(lock);
    fs::remove_file(root.join(CONFIG))?;
    assert!(setup(root).is_err());
    fs::create_dir(root.join(CONFIG))?;
    assert!(setup(root).is_err());
    assert!(!root.join(SHORTCUTS).exists());
    Ok(())
}

#[test]
fn failed_publication_restores_config_and_keeps_concurrent_edits() -> Result<()> {
    let steam = steam()?;
    let root = steam.path();
    let path = root.join(SHORTCUTS);
    let config = root.join(CONFIG);
    let text = mapped_config("proton_10");
    for original in [None, Some(OTHER)] {
        if let Some(bytes) = original {
            fs::write(&path, bytes)?;
        }
        let pending = Pending::stage(&path, original, FIRST)?;
        fs::write(&path, b"concurrent edit")?;
        assert!(install(&config, BASE.as_bytes(), Some(&text), Some(pending)).is_err());
        assert_eq!(fs::read(&path)?, b"concurrent edit");
        assert_eq!(fs::read_to_string(&config)?, BASE);
        assert_eq!(fs::read_dir(root.join("config"))?.count(), 1);
        assert_eq!(fs::read_dir(root.join("userdata/42/config"))?.count(), 1);
    }
    Ok(())
}

#[test]
fn failed_config_publication_leaves_no_shortcut_or_temporary_files() -> Result<()> {
    let steam = steam()?;
    let root = steam.path();
    let path = root.join(SHORTCUTS);
    let config = root.join(CONFIG);
    let pending = Pending::stage(&path, None, FIRST)?;
    fs::write(&config, b"concurrent edit")?;
    assert!(install(&config, BASE.as_bytes(), Some("changed"), Some(pending)).is_err());
    assert_eq!(fs::read(&config)?, b"concurrent edit");
    assert!(!path.exists());
    assert_eq!(fs::read_dir(root.join("config"))?.count(), 1);
    assert_eq!(fs::read_dir(root.join("userdata/42/config"))?.count(), 0);
    Ok(())
}

#[test]
fn rollback_refuses_to_replace_a_newer_config() -> Result<()> {
    let steam = steam()?;
    let root = steam.path();
    let config = root.join(CONFIG);
    let path = root.join(SHORTCUTS);
    let rollback = Pending::stage(&config, Some(b"our edit"), BASE.as_bytes())?;
    let pending = Pending::stage(&path, None, FIRST)?;
    fs::write(&config, b"newer config")?;
    fs::write(&path, b"newer shortcuts")?;
    let err = pending
        .publish_or_restore(Some(rollback))
        .expect_err("both files changed");
    assert!(err.to_string().contains("restore config.vdf"));
    assert_eq!(fs::read(&config)?, b"newer config");
    assert_eq!(fs::read(&path)?, b"newer shortcuts");
    Ok(())
}

#[test]
fn cannot_stage_in_a_read_only_directory() -> Result<()> {
    for folder in ["userdata/42/config", "config"] {
        let steam = steam()?;
        let root = steam.path();
        let dir = root.join(folder);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555))?;
        let result = setup(root);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755))?;
        let error = result.expect_err("a staged file needs write access");
        assert_eq!(
            error.downcast_ref::<std::io::Error>().map(|e| e.kind()),
            Some(ErrorKind::PermissionDenied)
        );
        assert_eq!(fs::read_to_string(root.join(CONFIG))?, BASE);
        assert!(!root.join(SHORTCUTS).exists());
        assert_eq!(fs::read_dir(root.join("userdata/42/config"))?.count(), 0);
        assert_eq!(fs::read_dir(root.join("config"))?.count(), 1);
    }
    Ok(())
}

#[test]
fn reports_io_errors_instead_of_treating_files_as_missing() -> Result<()> {
    let steam = steam()?;
    let root = steam.path();
    let config = root.join(CONFIG);
    assert!(read_file(&config.join("file-in-a-file")).is_err());
    fs::write(root.join(LOGIN), b"\xff")?;
    assert!(setup(root).is_err());
    fs::remove_file(root.join(LOGIN))?;
    fs::create_dir(root.join(LOGIN))?;
    assert!(setup(root).is_err());
    fs::remove_dir(root.join(LOGIN))?;
    assert_eq!(fs::read_to_string(&config)?, BASE);
    fs::write(&config, b"\xff")?;
    assert!(setup(root).is_err());
    assert_eq!(fs::read(&config)?, b"\xff");
    assert!(!root.join(SHORTCUTS).exists());
    Ok(())
}

#[test]
fn existing_file_permissions_are_retained() -> Result<()> {
    let steam = steam()?;
    let root = steam.path();
    let config = root.join(CONFIG);
    let shortcuts = root.join(SHORTCUTS);
    fs::write(&shortcuts, OTHER)?;
    fs::set_permissions(&shortcuts, fs::Permissions::from_mode(0o640))?;
    fs::set_permissions(&config, fs::Permissions::from_mode(0o604))?;
    setup(root)?;
    assert_eq!(fs::metadata(&shortcuts)?.mode() & 0o777, 0o640);
    assert_eq!(fs::metadata(&config)?.mode() & 0o777, 0o604);
    Ok(())
}

#[test]
fn never_picks_a_different_account_if_one_is_a_symlink() -> Result<()> {
    let steam = steam()?;
    let root = steam.path();
    let external = tempfile::tempdir()?;
    symlink(external.path(), root.join("userdata/7"))?;
    assert!(setup(root).is_err());
    assert!(!root.join(SHORTCUTS).exists());
    assert!(!external.path().join("config").exists());
    assert_eq!(fs::read_to_string(root.join(CONFIG))?, BASE);
    Ok(())
}

#[test]
fn respects_read_only_files_but_needs_no_write_access_on_repeat() -> Result<()> {
    for name in [CONFIG, SHORTCUTS] {
        let steam = steam()?;
        let root = steam.path();
        let path = root.join(name);
        fs::write(root.join(SHORTCUTS), OTHER)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444))?;
        assert!(setup(root).is_err());
        assert_eq!(fs::read_to_string(root.join(CONFIG))?, BASE);
        assert_eq!(fs::read(root.join(SHORTCUTS))?, OTHER);

        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        setup(root)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444))?;
        let inode = fs::metadata(&path)?.ino();
        setup(root)?;
        assert_eq!(fs::metadata(&path)?.ino(), inode);
    }
    Ok(())
}

#[test]
fn appends_before_the_closing_line_of_a_steam_formatted_config() -> Result<()> {
    let config = "\"InstallConfigStore\"\n{\n\t\"Software\"\n\t{\n\t}\n}\n";
    let out = mapping(config, 42)?.expect("new mapping");
    assert!(out.contains("\t{\n\t\t\"Valve\"\n\t\t{\n"));
    assert!(out.ends_with("\t\t}\n\t}\n}\n"));
    Ok(())
}

proptest::proptest! {
    #[test]
    fn binary_insertion_is_lossless_and_idempotent(
        value in proptest::collection::vec(1u8..=255, 0..200),
    ) {
        let original = replace(OTHER, b"one", &value);
        let shortcut = Shortcut::for_manager(Path::new(MANAGER)).expect("valid path");
        let out = shortcut.append(&original).expect("valid bytes").expect("new entry");
        proptest::prop_assert!(out.starts_with(&original[..original.len()-2]));
        proptest::prop_assert_eq!(shortcut.append(&out).expect("valid output"), None);
    }

    #[test]
    fn embedded_unrelated_string_cannot_redirect_the_mapping(value in "[^\\x00]{0,160}") {
        let value = value.replace('\\', "\\\\").replace('"', "\\\"");
        let original = format!("\"InstallConfigStore\" {{ \"decoy\" \"{value}\" }}");
        let output = mapping(&original, 1).expect("valid text").expect("inserted");
        proptest::prop_assert!(output.starts_with(&original[..original.len()-1]));
        proptest::prop_assert_eq!(mapping(&output, 1).expect("valid output"), None);
        proptest::prop_assert!(vdf::parse(&output).is_some());
    }

    #[test]
    fn damaged_vdf_is_rejected_or_remains_idempotent(
        changes in proptest::collection::vec((0usize..128, proptest::prelude::any::<u8>()), 0..6)
    ) {
        let mut binary = OTHER.to_vec();
        let mut text = BASE.as_bytes().to_vec();
        for (pos, byte) in changes {
            binary[pos % OTHER.len()] = byte;
            text[pos % BASE.len()] = byte;
        }

        let shortcut = Shortcut::for_manager(Path::new(MANAGER)).expect("valid path");
        match shortcut.append(&binary) {
            Ok(bytes) => {
                let out = bytes.expect("no manager in the original");
                proptest::prop_assert!(out.starts_with(&binary[..binary.len()-2]));
                proptest::prop_assert_eq!(shortcut.append(&out).expect("valid output"), None);
            }
            Err(_) => proptest::prop_assert_ne!(binary.as_slice(), OTHER),
        }

        let text = String::from_utf8_lossy(&text);
        match mapping(&text, 3467428723) {
            Ok(value) => {
                let out = value.expect("no manager mapping in the original");
                proptest::prop_assert!(vdf::parse(&out).is_some());
                proptest::prop_assert_eq!(mapping(&out, 3467428723).expect("valid output"), None);
            }
            Err(_) => proptest::prop_assert_ne!(&text, BASE),
        }
    }
}

#[test]
fn login_records_must_agree_with_the_only_userdata_directory() -> Result<()> {
    let steam = steam()?;
    let dir = steam.path();
    fs::write(
        dir.join(LOGIN),
        format!("\"users\" {{ {} }}", login(SEVEN, "0")),
    )?;
    assert!(setup(dir).is_err());
    assert!(!dir.join(SHORTCUTS).exists());
    assert_eq!(fs::read_to_string(dir.join(CONFIG))?, BASE);
    Ok(())
}

#[test]
fn separate_native_and_flatpak_shortcuts_can_coexist() -> Result<()> {
    let steam = steam()?;
    let root = steam.path();
    let flat = Path::new(
        "/home/user/.var/app/io.github.foxworkshop.shadowrecomp/data/.adventure-mods/manager/SAModManager.exe",
    );
    setup(root)?;
    register(root, flat)?;
    let both = fs::read(root.join(SHORTCUTS))?;
    assert_eq!(
        both.windows(8)
            .filter(|word| *word == b"\x01AppName")
            .count(),
        2
    );
    assert!(
        String::from_utf8_lossy(&both).contains("Shadow Recompiled (Flatpak) - SA Mod Manager")
    );
    for file in [flat, Path::new(MANAGER)] {
        assert!(fs::read_to_string(root.join(CONFIG))?.contains(&app_id(file)?.to_string()));
        register(root, file)?;
    }
    assert_eq!(fs::read(root.join(SHORTCUTS))?, both);
    Ok(())
}
