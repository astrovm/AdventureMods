//! Register a non-Steam shortcut while Steam is closed.
//!
//! Both files belong to Steam. Validate the complete input before adding anything,
//! then splice in just the new entry. The read-only VDF parser's map loses
//! comments, order and duplicates, so it cannot safely round-trip config.vdf.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use tempfile::NamedTempFile;

const NAME: &str = "Shadow Recompiled - SA Mod Manager";
const EMPTY: &[u8] = b"\x00shortcuts\0\x08\x08";
const MAX_DEPTH: usize = 64;

struct Shortcut {
    name: &'static str,
    exe: String,
    start_dir: String,
    id: u32,
}

impl Shortcut {
    fn for_manager(manager: &Path) -> Result<Self> {
        ensure!(
            manager.is_absolute(),
            "Steam needs an absolute manager path"
        );
        let path = manager
            .to_str()
            .context("Steam needs a UTF-8 manager path")?;
        ensure!(
            !path.contains(['"', '$', '`', '\\']) && !path.contains(char::is_control),
            "Steam cannot safely quote this manager path"
        );
        let dir = manager.parent().context("Missing manager file name")?;
        ensure!(
            manager.file_name().is_some() && !path.ends_with('/') && !path.ends_with("/."),
            "Missing manager file name"
        );
        let exe = format!("\"{path}\"");
        let name = if manager
            .ancestors()
            .any(|dir| dir.ends_with(super::shadow::FLATPAK_DATA))
        {
            "Shadow Recompiled (Flatpak) - SA Mod Manager"
        } else {
            NAME
        };
        // Steam accepts an explicit shortcut ID. Use the conventional CRC-32
        // of the exact stored Exe + AppName, with the non-Steam bit set.
        let mut crc = u32::MAX;
        for byte in exe.bytes().chain(name.bytes()) {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ if crc & 1 == 0 { 0 } else { 0xedb8_8320 };
            }
        }
        Ok(Self {
            name,
            exe,
            start_dir: format!("\"{}\"", dir.display()),
            id: !crc | 0x8000_0000,
        })
    }

    fn append(&self, bytes: &[u8]) -> Result<Option<Vec<u8>>> {
        let root = shortcut_root(bytes)?;
        let entries = root.get("shortcuts")?.object()?;
        let mut next = 0;
        let mut found = false;
        for (key, value) in &entries.fields {
            let index = key.parse::<u32>()?;
            ensure!(index.to_string() == *key, "Invalid Steam shortcut index");
            next = next.max(
                index
                    .checked_add(1)
                    .context("Steam shortcut index overflow")?,
            );
            let entry = value.object()?;
            let Value::Number(id) = entry.get("appid")? else {
                bail!("Invalid Steam shortcut appid");
            };
            let name = entry.get("appname")?.string()?;
            let exe = entry.get("exe")?.string()?;
            let same_target = path_matches(exe, &self.exe);
            if *id == self.id || name.eq_ignore_ascii_case(self.name.as_bytes()) || same_target {
                ensure!(
                    !found
                        && *id == self.id
                        && name == self.name.as_bytes()
                        && same_target
                        && path_matches(entry.get("startdir")?.string()?, &self.start_dir),
                    "An existing Steam shortcut conflicts with {}",
                    self.name
                );
                found = true;
            }
        }
        if found {
            return Ok(None);
        }
        // Keep everything up to the closing markers of "shortcuts" and the root.
        let mut out = bytes[..bytes.len() - 2].to_vec();
        out.extend(format!("\0{next}\0\x02appid\0").as_bytes());
        out.extend(self.id.to_le_bytes());
        for (key, value) in [
            ("AppName", self.name),
            ("Exe", &self.exe),
            ("StartDir", &self.start_dir),
            ("icon", ""),
            ("ShortcutPath", ""),
            ("LaunchOptions", ""),
        ] {
            out.extend(format!("\x01{key}\0{value}\0").as_bytes());
        }
        for (key, value) in [
            ("IsHidden", 0_u32),
            ("AllowDesktopConfig", 1),
            ("AllowOverlay", 1),
        ] {
            out.extend(format!("\x02{key}\0").as_bytes());
            out.extend(value.to_le_bytes());
        }
        out.extend(b"\0tags\0\x08\x08\x08\x08");
        Ok(Some(out))
    }
}

fn shortcut_root(bytes: &[u8]) -> Result<Object<'_>> {
    let mut input = bytes;
    let root = binary_object(&mut input, 0)?;
    ensure!(
        input.is_empty() && root.fields.len() == 1,
        "Invalid shortcuts.vdf root"
    );
    Ok(root)
}

/// Absolute targets in the active user's non-Steam library. Treat the paths
/// as hints only. Never interpret launch options or execute a command.
pub(super) fn executables(root: &Path) -> Result<Vec<PathBuf>> {
    let file = user_dir(root)?.join("config/shortcuts.vdf");
    let Some(bytes) = read_file(&file)? else {
        return Ok(Vec::new());
    };
    let shortcuts = shortcut_root(&bytes)?;
    let entries = shortcuts.get("shortcuts")?.object()?;
    Ok(entries
        .fields
        .values()
        .filter_map(|value| {
            let bytes = value.object().ok()?.get("exe").ok()?.string().ok()?;
            let exe = str::from_utf8(bytes).ok()?;
            let path = exe
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(exe);
            let path = Path::new(path);
            path.is_absolute().then(|| path.to_owned())
        })
        .collect())
}

// Steam and other shortcut editors use both quoted and unquoted paths.
fn path_matches(value: &[u8], quoted: &str) -> bool {
    value == quoted.as_bytes() || value == quoted.trim_matches('"').as_bytes()
}

/// The same unsigned ID is used for the shortcut, Proton mapping and prefix.
pub fn app_id(manager: &Path) -> Result<u32> {
    Ok(Shortcut::for_manager(manager)?.id)
}

// Text and binary KeyValues have the same map structure. We only interpret
// string and integer fields. Keep arbitrary binary string values as bytes.
enum Value<'a> {
    Object(Object<'a>),
    String(&'a [u8]),
    Number(u32),
    Other,
}

impl Value<'_> {
    fn object(&self) -> Result<&Object<'_>> {
        match self {
            Value::Object(object) => Ok(object),
            _ => bail!("Expected a VDF object"),
        }
    }

    fn string(&self) -> Result<&[u8]> {
        match self {
            Value::String(value) => Ok(value),
            _ => bail!("Expected a VDF string"),
        }
    }
}

#[derive(Default)]
struct Object<'a> {
    fields: HashMap<String, Value<'a>>,
    // Number of bytes from a text object's closing brace to EOF.
    tail: usize,
}

impl<'a> Object<'a> {
    fn add(&mut self, key: &str, value: Value<'a>) -> Result<()> {
        ensure!(
            self.fields
                .insert(key.to_ascii_lowercase(), value)
                .is_none(),
            "Duplicate VDF key"
        );
        Ok(())
    }

    fn get(&self, key: &str) -> Result<&Value<'a>> {
        self.fields
            .get(key)
            .with_context(|| format!("Missing VDF field {key}"))
    }
}

fn c_string<'a>(input: &mut &'a [u8]) -> Result<&'a [u8]> {
    let end = input
        .iter()
        .position(|&b| b == 0)
        .context("Unterminated VDF string")?;
    let (value, rest) = input.split_at(end);
    *input = &rest[1..];
    Ok(value)
}

fn binary_object<'a>(input: &mut &'a [u8], depth: usize) -> Result<Object<'a>> {
    ensure!(depth < MAX_DEPTH, "Too many nested VDF objects");
    let mut object = Object::default();
    loop {
        let tag = *input.split_off_first().context("Truncated shortcuts.vdf")?;
        if tag == 8 {
            return Ok(object);
        }
        let key = str::from_utf8(c_string(input)?)?;
        let value = match tag {
            0 => Value::Object(binary_object(input, depth + 1)?),
            1 => Value::String(c_string(input)?),
            2 => {
                let mut bytes = [0; 4];
                input.read_exact(&mut bytes)?;
                Value::Number(u32::from_le_bytes(bytes))
            }
            // Float, pointer, color and 64-bit integer fields.
            3 | 4 | 6 | 7 | 10 => {
                let size = if tag < 7 { 4 } else { 8 };
                input
                    .split_off(..size)
                    .context("Truncated binary VDF field")?;
                Value::Other
            }
            _ => bail!("Unsupported binary VDF type {tag}"),
        };
        object.add(key, value)?;
    }
}

fn skip_space(mut input: &str) -> &str {
    loop {
        input = input.trim_start_matches([' ', '\t', '\r', '\n']);
        let Some(comment) = input.strip_prefix("//") else {
            return input;
        };
        input = comment.split_once('\n').map_or("", |(_, rest)| rest);
    }
}

// All keys and values we match are literal ASCII. Leave escaped bytes in
// other values alone, but consume their escaped quotes and backslashes.
fn quoted<'a>(input: &mut &'a str) -> Result<&'a str> {
    let text = input
        .strip_prefix('"')
        .context("Expected a quoted VDF string")?;
    let mut chars = text.char_indices();
    while let Some((index, ch)) = chars.next() {
        match ch {
            '"' => {
                *input = skip_space(chars.as_str());
                return Ok(&text[..index]);
            }
            '\\' => {
                chars.next();
            }
            _ => {}
        }
    }
    bail!("Unterminated VDF string")
}

fn text_object<'a>(input: &mut &'a str, depth: usize) -> Result<Object<'a>> {
    ensure!(depth < MAX_DEPTH, "Too many nested VDF objects");
    *input = skip_space(input.strip_prefix('{').context("Expected a VDF object")?);
    let mut object = Object::default();
    while !input.starts_with('}') {
        let key = quoted(input)?;
        let value = if input.starts_with('{') {
            Value::Object(text_object(input, depth + 1)?)
        } else {
            Value::String(quoted(input)?.as_bytes())
        };
        object.add(key, value)?;
    }
    object.tail = input.len();
    *input = skip_space(&input[1..]);
    Ok(object)
}

fn text_root<'a>(text: &'a str, key: &str) -> Result<Object<'a>> {
    ensure!(!text.contains('\0'), "Unexpected NUL in text VDF");
    let mut input = skip_space(text.strip_prefix('\u{feff}').unwrap_or(text));
    ensure!(
        quoted(&mut input)?.eq_ignore_ascii_case(key),
        "Expected {key}"
    );
    let root = text_object(&mut input, 0)?;
    ensure!(input.is_empty(), "Trailing data in text VDF");
    Ok(root)
}

fn mapping(text: &str, id: u32) -> Result<Option<String>> {
    let root = text_root(text, "InstallConfigStore")?;
    let mut parent = &root;
    let path = [
        "Software",
        "Valve",
        "Steam",
        "CompatToolMapping",
        &id.to_string(),
    ];
    for (n, key) in path.iter().enumerate() {
        if let Some(value) = parent.fields.get(&key.to_ascii_lowercase()) {
            parent = value.object()?;
            continue;
        }
        let close = text.len() - parent.tail;
        let mut result = text.to_owned();
        let mut block = String::new();
        for (level, key) in path.iter().enumerate().skip(n) {
            let indent = "\t".repeat(level + 1);
            block.push_str(&format!("\n{indent}\"{key}\"\n{indent}{{"));
        }
        for (key, value) in [("name", "proton_10"), ("config", ""), ("priority", "250")] {
            block.push_str(&format!("\n\t\t\t\t\t\t\"{key}\"\t\t\"{value}\""));
        }
        for level in (n..path.len()).rev() {
            block.push_str(&format!("\n{}}}", "\t".repeat(level + 1)));
        }
        // Leave the existing closing line and its indentation intact. An
        // inline object needs a new closing line after the inserted block.
        let before = text[..close].trim_end_matches([' ', '\t']);
        let at = if let Some(line) = before.strip_suffix('\n') {
            line.strip_suffix('\r').unwrap_or(line).len()
        } else {
            block.push('\n');
            block.push_str(&"\t".repeat(n));
            close
        };
        if text.contains("\r\n") {
            block = block.replace('\n', "\r\n");
        }
        result.insert_str(at, &block);
        return Ok(Some(result));
    }
    ensure!(
        parent.get("name")?.string()? == b"proton_10",
        "A different compatibility tool is set for {NAME}"
    );
    Ok(None)
}

fn login_accounts(text: &str) -> Result<(Option<u32>, Vec<u32>)> {
    let users = text_root(text, "users")?;
    let mut recent = None;
    let mut accounts = Vec::new();
    for (key, user) in users.fields {
        // Public individual SteamID64 = 0x01100001 followed by the account ID.
        let id = key.parse::<u64>()?;
        ensure!(id.to_string() == key, "Invalid SteamID");
        let account = u32::try_from(
            id.checked_sub(0x0110_0001_0000_0000)
                .context("Invalid SteamID")?,
        )?;
        ensure!(account != 0, "Invalid Steam account");
        accounts.push(account);
        if let Some(flag) = user.object()?.fields.get("mostrecent") {
            match flag.string()? {
                b"0" => {}
                b"1" => ensure!(
                    recent.replace(account).is_none(),
                    "Multiple recent Steam accounts"
                ),
                _ => bail!("Invalid MostRecent flag"),
            }
        }
    }
    Ok((recent, accounts))
}

fn user_dir(root: &Path) -> Result<PathBuf> {
    let userdata = root.join("userdata");
    require_dir(&userdata).context("Cannot access Steam's userdata directory")?;
    let login = read_file(&root.join("config/loginusers.vdf"))
        .context("Cannot read Steam loginusers.vdf")?;
    let (recent, accounts) = match login {
        Some(bytes) => login_accounts(str::from_utf8(&bytes)?)?,
        None => (None, Vec::new()),
    };
    if let Some(id) = recent {
        let path = userdata.join(id.to_string());
        require_dir(&path).context("Cannot access the most recent Steam account")?;
        return Ok(path);
    }

    let mut candidate = None;
    for entry in fs::read_dir(userdata)? {
        let entry = entry?;
        let name = entry.file_name();
        let Ok(id) = name.to_string_lossy().parse::<u32>() else {
            continue;
        };
        if id == 0 || name != id.to_string().as_str() {
            continue;
        }
        let kind = entry.file_type()?;
        ensure!(!kind.is_symlink(), "Cannot verify a linked Steam account");
        if kind.is_dir() {
            ensure!(
                accounts.is_empty() || accounts.contains(&id),
                "Steam login and userdata accounts do not match"
            );
            ensure!(
                candidate.replace(entry.path()).is_none(),
                "Cannot determine the active Steam account"
            );
        }
    }
    candidate.context("No Steam account found")
}

fn require_dir(path: &Path) -> Result<()> {
    ensure!(
        fs::symlink_metadata(path)?.is_dir(),
        "Expected a Steam directory"
    );
    Ok(())
}

fn read_file(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        meta => {
            ensure!(meta?.is_file(), "Expected a regular Steam file");
            Ok(Some(fs::read(path)?))
        }
    }
}

// Stage both files in their own directories. A rename cannot expose a partial
// file, and rechecking the original catches edits made during preparation.
struct Pending<'a> {
    path: &'a Path,
    original: Option<&'a [u8]>,
    file: NamedTempFile,
}

impl<'a> Pending<'a> {
    fn stage(path: &'a Path, original: Option<&'a [u8]>, bytes: &[u8]) -> Result<Self> {
        let parent = path.parent().context("Missing Steam directory")?;
        let permissions = check_destination(parent, original.map(|_| path))?;
        let mut file = NamedTempFile::new_in(parent)?;
        file.write_all(bytes)?;
        if let Some(permissions) = permissions {
            file.as_file().set_permissions(permissions)?;
        }
        file.as_file().sync_all()?;
        Ok(Self {
            path,
            original,
            file,
        })
    }

    fn publish_or_restore(self, rollback: Option<Pending<'_>>) -> Result<()> {
        let result = self.publish();
        if let (Err(error), Some(backup)) = (&result, rollback) {
            backup.publish().with_context(|| {
                format!("Failed to install the Steam shortcut ({error}) and restore config.vdf")
            })?;
        }
        result
    }

    fn publish(self) -> Result<()> {
        if let Some(original) = self.original {
            ensure!(
                read_file(self.path)?.as_deref() == Some(original),
                "Steam file changed during setup"
            );
            self.file.persist(self.path)?;
        } else {
            self.file.persist_noclobber(self.path)?;
        }
        Ok(())
    }
}

// Install the tool first. If the process stops between renames, the next
// registration reuses that mapping and finishes creating the shortcut.
fn install(
    config: &Path,
    old: &[u8],
    new: Option<&str>,
    shortcut: Option<Pending<'_>>,
) -> Result<()> {
    let rollback = if let Some(text) = new {
        // Reserve the rollback copy before committing, while we can still
        // abort without changing either file (for example, on a full disk).
        let rollback = shortcut
            .as_ref()
            .map(|_| Pending::stage(config, Some(text.as_bytes()), old))
            .transpose()?;
        Pending::stage(config, Some(old), text.as_bytes())?.publish()?;
        rollback
    } else {
        None
    };
    if let Some(shortcut) = shortcut {
        shortcut.publish_or_restore(rollback)?;
    }
    Ok(())
}

/// Add the manager to the active Steam account and select Proton 10 for it.
/// Steam must be closed. Use the most recent account, or the sole account
/// directory when Steam has no recent flag. Refuse to replace a conflicting
/// entry. Repeating registration also completes an interrupted installation.
pub(super) fn register(steam_root: &Path, manager: &Path, user: &Path) -> Result<()> {
    configure(steam_root, manager, Some(user)).map(|_| ())
}

/// Inspect the same files as registration under the configuration lock. No
/// directories or files are created until a caller supplies the verified user.
pub(super) fn validate(steam_root: &Path, manager: &Path) -> Result<(PathBuf, bool)> {
    configure(steam_root, manager, None)
}

fn configure(
    steam_root: &Path,
    manager: &Path,
    expected: Option<&Path>,
) -> Result<(PathBuf, bool)> {
    let shortcut = Shortcut::for_manager(manager)?;
    let dir = steam_root.join("config");
    require_dir(&dir).context("Cannot access Steam's config directory")?;
    let lock = File::open(&dir)?;
    lock.try_lock().context("Steam configuration is busy")?;
    let config = dir.join("config.vdf");
    let old = read_file(&config)?.context("Missing Steam config.vdf")?;
    let new =
        mapping(str::from_utf8(&old)?, shortcut.id).context("Cannot configure Steam config.vdf")?;

    let user = user_dir(steam_root)?;
    if let Some(previous) = expected {
        ensure!(user == previous, "The Steam account changed during setup");
    }
    let user_config = user.join("config");
    let exists = user_config.try_exists()?;
    if exists {
        require_dir(&user_config)?;
    }
    let path = user_config.join("shortcuts.vdf");
    let bytes = read_file(&path)?;
    let updated = shortcut
        .append(bytes.as_deref().unwrap_or(EMPTY))
        .context("Cannot configure Steam shortcuts.vdf")?;
    if expected.is_none() {
        // Check only the files that will actually change. A fully configured,
        // read-only client is sufficient when updating the manager.
        if new.is_some() {
            check_destination(&dir, Some(&config))?;
        }
        if updated.is_some() {
            check_destination(
                if exists { &user_config } else { &user },
                bytes.as_ref().map(|_| path.as_path()),
            )?;
        }
        return Ok((user, updated.is_none()));
    }
    if !exists {
        fs::create_dir(&user_config)?;
    }
    let pending = updated
        .map(|updated| Pending::stage(&path, bytes.as_deref(), &updated))
        .transpose()?;
    install(&config, &old, new.as_deref(), pending)?;
    Ok((user, true))
}

fn check_destination(dir: &Path, file: Option<&Path>) -> Result<Option<fs::Permissions>> {
    if dir.metadata()?.permissions().readonly() {
        return Err(std::io::Error::new(
            ErrorKind::PermissionDenied,
            "Steam directory is read-only",
        )
        .into());
    }
    // A rename in a writable directory can replace a read-only file.
    file.map(|path| {
        let metadata = path.symlink_metadata()?;
        ensure!(metadata.is_file(), "Expected a regular Steam file");
        let permissions = metadata.permissions();
        ensure!(!permissions.readonly(), "Steam file is read-only");
        fs::OpenOptions::new().write(true).open(path)?;
        Ok(permissions)
    })
    .transpose()
}

#[cfg(test)]
#[path = "shortcut_tests.rs"]
mod tests;
