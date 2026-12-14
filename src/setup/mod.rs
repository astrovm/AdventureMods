pub mod common;
pub mod config;
pub mod pipeline;
pub mod restore;
pub mod sa2;
mod sa2_catalog;
pub mod sa2_config;
pub mod sadx;
mod sadx_catalog;
pub mod sadx_config;
pub mod shadow_catalog;
pub mod shadow_profile;
pub mod steps;
pub mod types;

/// A single installation for the whole operation, including prefetch threads,
/// retries and archive extraction. Keep the directory open until the last user
/// finishes, even if the original path is replaced while a download is pending.
#[derive(Clone)]
pub(crate) struct GameRoot(std::sync::Arc<GameDirectory>);

struct GameDirectory {
    path: std::path::PathBuf,
    handle: Option<std::fs::File>,
}

impl Drop for GameDirectory {
    fn drop(&mut self) {
        if self.handle.is_some() {
            // A cancelled install may still have a prefetch worker. Discard
            // its entries after the last worker exits, while the file is
            // still open and its /proc path cannot be reused by another game.
            common::forget_prefetched_archives(&self.path);
        }
    }
}

impl GameRoot {
    pub(crate) fn open(game: &crate::steam::game::Game) -> anyhow::Result<Self> {
        use std::os::fd::AsRawFd;
        let Some(location) = &game.shadow_location else {
            return Ok(Self(std::sync::Arc::new(GameDirectory {
                path: game.path.clone(),
                handle: None,
            })));
        };
        game.verify_location()?;
        let handle = shadow_profile::open_dir(&game.path)?;
        // 7-Zip runs in another process. Its /proc/self refers to the child.
        // The final dot makes symlink_metadata inspect the open directory.
        let path = std::path::PathBuf::from(format!(
            "/proc/{}/fd/{}/.",
            std::process::id(),
            handle.as_raw_fd()
        ));
        location.verify(&game.path, &path)?;
        Ok(Self(std::sync::Arc::new(GameDirectory {
            path,
            handle: Some(handle),
        })))
    }

    pub(crate) fn path(&self) -> &std::path::Path {
        &self.0.path
    }
}
