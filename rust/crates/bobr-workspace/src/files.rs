//! Safe paths, atomic writes and the files the user edits.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{Error, Result};

/// What a file held when it was read, to notice a change made by someone else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp(pub(crate) u64);

impl Stamp {
    /// FNV-1a, which gives the same value in every build, unlike the standard hasher.
    pub(crate) fn of(content: &[u8]) -> Self {
        Stamp(content.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        }))
    }
}

/// An edit which was not saved when the client stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Buffer {
    /// The name the editor gave it, unique among open editors.
    pub id: String,
    pub project: String,
    pub path: String,
    pub text: String,
    /// What the file held when the editor read it; `None` for a new script.
    pub base: Option<Stamp>,
}

pub(crate) fn io(path: &Path, error: std::io::Error) -> Error {
    let path = path.display().to_string();
    if error.kind() == ErrorKind::NotFound {
        Error::Missing(path)
    } else {
        Error::Io(path, error)
    }
}

/// `root` joined with a relative path which cannot leave it: only plain names, none of them a
/// symbolic link.
pub(crate) fn inside(root: &Path, relative: &str) -> Result<PathBuf> {
    let unsafe_path = || Error::Unsafe(relative.to_owned());
    let mut path = root.to_owned();
    for component in Path::new(relative).components() {
        let Component::Normal(name) = component else {
            return Err(unsafe_path());
        };
        path.push(name);
        if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(unsafe_path());
        }
    }
    if path == root {
        return Err(unsafe_path());
    }
    Ok(path)
}

pub(crate) fn read(path: &Path) -> Result<Vec<u8>> {
    fs::read(path).map_err(|error| io(path, error))
}

/// Replaces a file as a whole: after a failure or a crash it holds either the old content or the
/// new one. The client uses it for its own files too.
pub fn write_atomic(path: &Path, content: &[u8]) -> Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().ok_or_else(|| Error::Unsafe(String::new()))?;
    fs::create_dir_all(parent).map_err(|error| io(parent, error))?;
    let temporary = parent.join(format!(
        ".bobr-{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let written = fs::File::create_new(&temporary)
        .and_then(|mut file| {
            file.write_all(content)?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&temporary, path));
    if let Err(error) = written {
        let _ = fs::remove_file(&temporary);
        return Err(io(path, error));
    }
    // The rename itself must reach the disk. Windows cannot open a directory this way.
    #[cfg(unix)]
    fs::File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| io(parent, error))?;
    Ok(())
}
