//! The files or the stream of a transfer.
//!
//! A file is written beside its destination and gets its name only when the whole transfer has
//! succeeded, so a failure or a cancel leaves an existing file as it was.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use bobr_core::{Error, ErrorCode};
use zip::ZipWriter;
use zip::write::{SimpleFileOptions, StreamWriter};

use crate::Options;
use crate::pipeline::io_error;

const BUFFER: usize = 64 * 1024;

pub enum Destination<'a> {
    /// The first file. Further parts of a split file get `_2`, `_3` before the extension.
    File(PathBuf),
    /// Gets the bytes as they are written. What was written stays written.
    Stream(&'a mut dyn Write),
}

/// Counts what the destination really took.
struct Counted<W> {
    inner: W,
    bytes: u64,
}

impl<W: Write> Write for Counted<W> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(buffer)?;
        self.bytes += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

type Streamed<'a> = BufWriter<Counted<&'a mut dyn Write>>;

/// The part which is being written.
enum Sink<'a> {
    None,
    File(BufWriter<File>),
    Zip(Box<ZipWriter<BufWriter<File>>>),
    Stream(Streamed<'a>),
    ZipStream(Box<ZipWriter<StreamWriter<Streamed<'a>>>>),
}

/// A written part which has no name yet. Dropping it removes the file.
struct Staged {
    temporary: PathBuf,
    target: PathBuf,
}

impl Drop for Staged {
    fn drop(&mut self) {
        // published files are gone already
        let _ = fs::remove_file(&self.temporary);
    }
}

pub(crate) struct Output<'a> {
    /// The first destination file, `None` for a stream.
    first: Option<PathBuf>,
    stream: Option<&'a mut dyn Write>,
    sink: Sink<'a>,
    staged: Vec<Staged>,
    split: Option<u64>,
    zip: bool,
    prefix: Vec<u8>,
    replace: bool,
    /// Bytes of the current part before compression, and of the parts before it.
    part: u64,
    before: u64,
}

/// `name.csv` for the first part, `name_2.csv` for the second.
fn part_name(first: &Path, number: usize) -> PathBuf {
    if number == 1 {
        return first.to_owned();
    }
    let mut name = first.file_stem().unwrap_or_default().to_owned();
    name.push(format!("_{number}"));
    if let Some(extension) = first.extension() {
        name.push(".");
        name.push(extension);
    }
    first.with_file_name(name)
}

fn create_beside(target: &Path) -> Result<(PathBuf, File), Error> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut name = OsString::from(".");
    name.push(target.file_name().unwrap_or_default());
    name.push(format!(
        ".{}-{}.part",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let temporary = target.with_file_name(name);
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|e| io_error("The file cannot be created", &e))?;
    // A file which is replaced keeps its permissions.
    if let Ok(old) = fs::metadata(target) {
        let _ = file.set_permissions(old.permissions());
    }
    Ok((temporary, file))
}

fn exists_error(path: &Path) -> Error {
    Error::new(
        ErrorCode::InvalidArgument,
        format!("The file exists already: {}", path.display()),
    )
}

impl<'a> Output<'a> {
    pub fn new(destination: Destination<'a>, options: &Options) -> Self {
        let (first, stream) = match destination {
            Destination::File(path) => (Some(path), None),
            Destination::Stream(stream) => (None, Some(stream)),
        };
        Self {
            // a stream is one part
            split: first.as_ref().and(options.split_bytes),
            first,
            stream,
            sink: Sink::None,
            staged: Vec::new(),
            zip: options.zip,
            prefix: options.prefix.clone(),
            replace: options.replace,
            part: 0,
            before: 0,
        }
    }

    pub fn open(&mut self) -> Result<(), Error> {
        let failed =
            |e: zip::result::ZipError| io_error("The archive cannot be written", &e.into());
        let entry = |name: &Path| {
            name.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        };
        if let Some(first) = self.first.clone() {
            let name = part_name(&first, self.staged.len() + 1);
            let mut target = name.clone();
            if self.zip {
                target.as_mut_os_string().push(".zip");
            }
            // a link is followed: the file behind it is replaced, not the link
            let target = fs::canonicalize(&target).unwrap_or(target);
            if !self.replace && target.symlink_metadata().is_ok() {
                return Err(exists_error(&target));
            }
            let (temporary, file) = create_beside(&target)?;
            self.staged.push(Staged { temporary, target });
            let file = BufWriter::with_capacity(BUFFER, file);
            self.sink = if self.zip {
                let mut zip = ZipWriter::new(file);
                zip.start_file(entry(&name), SimpleFileOptions::default().large_file(true))
                    .map_err(failed)?;
                Sink::Zip(Box::new(zip))
            } else {
                Sink::File(file)
            };
        } else if let Some(stream) = self.stream.take() {
            let stream = BufWriter::with_capacity(
                BUFFER,
                Counted {
                    inner: stream,
                    bytes: 0,
                },
            );
            self.sink = if self.zip {
                let mut zip = ZipWriter::new_stream(stream);
                zip.start_file("data", SimpleFileOptions::default().large_file(true))
                    .map_err(failed)?;
                Sink::ZipStream(Box::new(zip))
            } else {
                Sink::Stream(stream)
            };
        }
        self.part = 0;
        let prefix = std::mem::take(&mut self.prefix);
        let written = self.write_all(&prefix);
        self.prefix = prefix;
        written.map_err(|e| io_error("The data cannot be written", &e))
    }

    pub fn full(&self) -> bool {
        self.split.is_some_and(|limit| self.part >= limit)
    }

    /// Ends the current part and starts the next one.
    pub fn next(&mut self) -> Result<(), Error> {
        self.close()?;
        self.open()
    }

    /// Writes out what is buffered. A file is also forced to the disk before it can be published.
    pub fn close(&mut self) -> Result<(), Error> {
        let failed = |e: io::Error| io_error("The data cannot be written", &e);
        match &mut self.sink {
            Sink::None => {}
            Sink::File(file) => {
                file.flush().map_err(failed)?;
                file.get_ref().sync_all().map_err(failed)?;
            }
            Sink::Stream(stream) => stream.flush().map_err(failed)?,
            Sink::Zip(_) => {
                let Sink::Zip(zip) = std::mem::replace(&mut self.sink, Sink::None) else {
                    unreachable!("matched above");
                };
                let mut file = zip.finish().map_err(|e| failed(e.into()))?;
                file.flush().map_err(failed)?;
                file.get_ref().sync_all().map_err(failed)?;
            }
            Sink::ZipStream(_) => {
                let Sink::ZipStream(zip) = std::mem::replace(&mut self.sink, Sink::None) else {
                    unreachable!("matched above");
                };
                let mut stream = zip.finish().map_err(|e| failed(e.into()))?.into_inner();
                stream.flush().map_err(failed)?;
                self.before = stream.get_ref().bytes;
            }
        }
        Ok(())
    }

    /// Gives the written files their names. `files` gets those which have one now.
    pub fn publish(&mut self, files: &mut Vec<PathBuf>) -> Result<(), Error> {
        self.sink = Sink::None;
        for staged in &self.staged {
            let failed = |e: io::Error| io_error("The file cannot be published", &e);
            if self.replace {
                fs::rename(&staged.temporary, &staged.target).map_err(failed)?;
            } else {
                // A link fails when the name is taken meanwhile; a rename would replace the file.
                match fs::hard_link(&staged.temporary, &staged.target) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                        return Err(exists_error(&staged.target));
                    }
                    // file systems without links: take the name first
                    Err(_) => {
                        File::create_new(&staged.target).map_err(failed)?;
                        fs::rename(&staged.temporary, &staged.target).map_err(failed)?;
                    }
                }
            }
            files.push(staged.target.clone());
        }
        Ok(())
    }

    /// Bytes of the data so far; for a stream what it took.
    pub fn bytes(&self) -> u64 {
        match &self.sink {
            Sink::Stream(stream) => stream.get_ref().bytes,
            _ if self.first.is_none() => self.before,
            _ => self.before + self.part,
        }
    }
}

impl Write for Output<'_> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let written = match &mut self.sink {
            Sink::None => return Err(io::Error::other("The output is closed")),
            Sink::File(file) => file.write(buffer)?,
            Sink::Zip(zip) => zip.write(buffer)?,
            Sink::Stream(stream) => stream.write(buffer)?,
            Sink::ZipStream(zip) => zip.write(buffer)?,
        };
        self.part += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Output<'_> {
    fn drop(&mut self) {
        // A buffered writer would try a failed block again when it is dropped.
        match std::mem::replace(&mut self.sink, Sink::None) {
            Sink::File(file) => drop(file.into_parts()),
            Sink::Stream(stream) => drop(stream.into_parts()),
            _ => {}
        }
    }
}
