use std::path::PathBuf;

use super::shadow;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
    pub kind: GameKind,
    pub path: PathBuf,
    pub(crate) shadow_location: Option<shadow::Location>,
}

impl Game {
    /// Capture the location in the scanning worker or at folder selection.
    /// A queued result and a confirmation dialog must keep the same target.
    pub fn new(kind: GameKind, path: PathBuf) -> Self {
        let shadow_location = (kind == GameKind::Shadow).then(|| shadow::Location::capture(&path));
        Self {
            kind,
            path,
            shadow_location,
        }
    }

    pub(crate) fn verify_location(&self) -> anyhow::Result<()> {
        if let Some(location) = &self.shadow_location {
            location.verify(&self.path, &self.path)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GameKind {
    SADX,
    SA2,
    Shadow,
}

impl GameKind {
    pub const ALL: [Self; 3] = [Self::SADX, Self::SA2, Self::Shadow];

    /// Steam store IDs only. Shadow's manager has a per-install shortcut ID.
    pub fn app_id(self) -> Option<u32> {
        match self {
            GameKind::SADX => Some(71250),
            GameKind::SA2 => Some(213610),
            GameKind::Shadow => None,
        }
    }

    /// The game with this Steam app ID, if it's one we support.
    pub fn from_app_id(app_id: u32) -> Option<Self> {
        [GameKind::SADX, GameKind::SA2]
            .into_iter()
            .find(|kind| kind.app_id() == Some(app_id))
    }

    pub fn name(self) -> &'static str {
        match self {
            GameKind::SADX => "Sonic Adventure DX",
            GameKind::SA2 => "Sonic Adventure 2",
            GameKind::Shadow => "Shadow Recompiled",
        }
    }

    pub fn install_dir(self) -> &'static str {
        match self {
            GameKind::Shadow => "ShadowRecomp",
            _ => self.name(),
        }
    }

    /// The game executable that the mod manager launches.
    pub fn game_executable(self) -> &'static str {
        match self {
            GameKind::SADX => "sonic.exe",
            GameKind::SA2 => "sonic2app.exe",
            // Manager.json expects the Windows name even for the native Linux build.
            GameKind::Shadow => "ShadowRecomp.exe",
        }
    }

    /// Numeric game type used in SA Mod Manager's Manager.json.
    pub fn manager_game_type(self) -> u32 {
        match self {
            GameKind::SADX => 1,
            GameKind::SA2 => 2,
            GameKind::Shadow => 3,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_app_id_finds_only_supported_games() {
        assert_eq!(GameKind::from_app_id(71250), Some(GameKind::SADX));
        assert_eq!(GameKind::from_app_id(213610), Some(GameKind::SA2));
        assert_eq!(GameKind::from_app_id(4000), None);
    }

    #[test]
    fn sadx_app_id() {
        assert_eq!(GameKind::SADX.app_id(), Some(71250));
    }

    #[test]
    fn sa2_app_id() {
        assert_eq!(GameKind::SA2.app_id(), Some(213610));
    }

    #[test]
    fn shadow_is_a_native_game_with_a_manager_entry_but_no_store_id() {
        let kind = GameKind::Shadow;
        assert_eq!(kind.app_id(), None);
        assert_eq!(kind.name(), "Shadow Recompiled");
        assert_eq!(kind.install_dir(), "ShadowRecomp");
        assert_eq!(kind.game_executable(), "ShadowRecomp.exe");
        assert_eq!(kind.manager_game_type(), 3);
    }

    #[test]
    fn game_names() {
        assert_eq!(GameKind::SADX.name(), "Sonic Adventure DX");
        assert_eq!(GameKind::SA2.name(), "Sonic Adventure 2");
    }

    #[test]
    fn game_install_dirs() {
        assert_eq!(GameKind::SADX.install_dir(), "Sonic Adventure DX");
        assert_eq!(GameKind::SA2.install_dir(), "Sonic Adventure 2");
    }
}
