//! Viewers of one cell value: text, JSON, XML, bytes and images.
//!
//! All of them look at one [`Draft`]: the source bytes and, after a change, a copy. Nothing is
//! written here; [`Draft::change`] gives the new bytes to whoever keeps the edits of the table.

pub mod draft;
pub mod hex;
pub mod markup;
pub mod picture;
mod view;

pub use draft::{Draft, Format};
pub use view::{Mode, ValueViewer};

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The value in a new file which only this user can read, named by what it looks like.
pub fn temporary_file(draft: &Draft) -> std::io::Result<PathBuf> {
    static NUMBER: AtomicUsize = AtomicUsize::new(0);
    let extension = match image::guess_format(draft.bytes()) {
        Ok(format) => format.extensions_str()[0],
        Err(_) if draft.format == Format::Json => "json",
        Err(_) if draft.format == Format::Xml => "xml",
        Err(_) if draft.text().is_some() => "txt",
        Err(_) => "bin",
    };
    let directory = std::env::temp_dir().join(format!(
        "bobr-{}-{}",
        std::process::id(),
        NUMBER.fetch_add(1, Ordering::Relaxed)
    ));
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    // fails if the name is taken, so nothing of another user is written to
    builder.create(&directory)?;
    let path = directory.join(format!("value.{extension}"));
    std::fs::write(&path, draft.bytes())?;
    Ok(path)
}
