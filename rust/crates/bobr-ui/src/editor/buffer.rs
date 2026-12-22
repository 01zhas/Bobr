/*
 * DBeaver - Universal Database Manager
 * Copyright (C) 2010-2026 DBeaver Corp and others
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

//! A script file: opened and saved without changing a byte which the user did not change.

use std::fs::{self, File, OpenOptions};
use std::hash::{DefaultHasher, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};

/// Above this size the editor works without highlighting and folding: highlighting took about
/// 200 bytes of memory for each byte of the script.
pub const LARGE: usize = 256 << 10;
/// Larger files are not opened: the text is held in memory as a whole.
const MAX: u64 = 256 << 20;

#[derive(Debug)]
pub enum FileError {
    Io(io::Error),
    TooLarge,
    /// The bytes are not text of the encoding, or it could not write them back as they were.
    Encoding(&'static str),
    /// The text has characters which the encoding of the file cannot hold.
    Unencodable(&'static str),
    /// Another program changed or removed the file since it was read.
    Changed,
}

impl From<io::Error> for FileError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// How a file is written, and what it looked like when it was last read or written.
pub struct Document {
    path: PathBuf,
    encoding: &'static Encoding,
    bom: bool,
    /// Every line ends with CR LF. The editor then holds LF only.
    crlf: bool,
    /// Size and hash of the file, `None` for a file which is not there yet.
    disk: Option<(u64, u64)>,
}

fn fingerprint(bytes: &[u8]) -> (u64, u64) {
    let mut hasher = DefaultHasher::new();
    hasher.write(bytes);
    (bytes.len() as u64, hasher.finish())
}

fn read(path: &Path) -> Result<Vec<u8>, FileError> {
    if fs::metadata(path)?.len() > MAX {
        return Err(FileError::TooLarge);
    }
    Ok(fs::read(path)?)
}

fn encode(text: &str, encoding: &'static Encoding, bom: bool) -> Result<Vec<u8>, FileError> {
    let mut bytes = Vec::with_capacity(text.len() + 3);
    // encoding_rs does not write UTF-16
    if encoding == UTF_16LE || encoding == UTF_16BE {
        let unit: fn(u16) -> [u8; 2] = if encoding == UTF_16LE {
            u16::to_le_bytes
        } else {
            u16::to_be_bytes
        };
        let start = bom.then_some(0xfeff);
        bytes.extend(start.into_iter().chain(text.encode_utf16()).flat_map(unit));
        return Ok(bytes);
    }
    if bom && encoding == UTF_8 {
        bytes.extend_from_slice(b"\xef\xbb\xbf");
    }
    let (encoded, _, lost) = encoding.encode(text);
    if lost {
        return Err(FileError::Unencodable(encoding.name()));
    }
    bytes.extend_from_slice(&encoded);
    Ok(bytes)
}

/// The text of a file, refused when it could not be written back byte for byte.
fn decode(
    mut bytes: Vec<u8>,
    encoding: &'static Encoding,
    mark: usize,
) -> Result<String, FileError> {
    let refused = FileError::Encoding(encoding.name());
    if encoding == UTF_8 {
        // valid UTF-8 has one byte form, and the buffer of a large file is used as it is
        bytes.drain(..mark);
        return String::from_utf8(bytes).map_err(|_| refused);
    }
    let Some(text) = encoding.decode_without_bom_handling_and_without_replacement(&bytes[mark..])
    else {
        return Err(refused);
    };
    // some encodings read more than one byte sequence as the same character
    if encode(&text, encoding, mark > 0).ok().as_deref() != Some(&bytes[..]) {
        return Err(refused);
    }
    Ok(text.into_owned())
}

impl Document {
    /// A file which is only written by the first save.
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            encoding: UTF_8,
            bom: false,
            crlf: false,
            disk: None,
        }
    }

    /// The file and its text for the editor. A byte order mark names the encoding; without one it
    /// is `encoding`, UTF-8 unless the user chose another.
    pub fn open(
        path: PathBuf,
        encoding: Option<&'static Encoding>,
    ) -> Result<(Self, String), FileError> {
        let bytes = read(&path)?;
        let disk = fingerprint(&bytes);
        let (encoding, mark) =
            Encoding::for_bom(&bytes).unwrap_or_else(|| (encoding.unwrap_or(UTF_8), 0));
        let mut text = decode(bytes, encoding, mark)?;
        let lines = text.matches('\n').count();
        let crlf = lines > 0
            && text.matches("\r\n").count() == lines
            && text.matches('\r').count() == lines;
        if crlf {
            text.retain(|c| c != '\r');
        }
        let document = Self {
            path,
            encoding,
            bom: mark > 0,
            crlf,
            disk: Some(disk),
        };
        Ok((document, text))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn encoding(&self) -> &'static str {
        self.encoding.name()
    }

    pub fn has_bom(&self) -> bool {
        self.bom
    }

    pub fn is_crlf(&self) -> bool {
        self.crlf
    }

    /// Whether the file is no longer what was last read or written.
    pub fn changed_on_disk(&self) -> bool {
        match (read(&self.path), self.disk) {
            (Ok(bytes), Some(known)) => fingerprint(&bytes) != known,
            (Err(FileError::Io(e)), None) => e.kind() != io::ErrorKind::NotFound,
            _ => true,
        }
    }

    /// Writes a new file next to the old one and renames it over, so that a failure leaves the old
    /// file whole. `overwrite` is the answer of the user to [`FileError::Changed`].
    pub fn save(&mut self, text: &str, overwrite: bool) -> Result<(), FileError> {
        let bytes = if self.crlf {
            encode(&text.replace('\n', "\r\n"), self.encoding, self.bom)?
        } else {
            encode(text, self.encoding, self.bom)?
        };
        if !overwrite && self.changed_on_disk() {
            return Err(FileError::Changed);
        }
        // a link stays a link, its target gets the text
        let target = fs::canonicalize(&self.path).unwrap_or_else(|_| self.path.clone());
        let mut name = std::ffi::OsString::from(".");
        name.push(
            target
                .file_name()
                .ok_or(io::ErrorKind::InvalidInput)
                .map_err(io::Error::from)?,
        );
        name.push(format!(".bobr-{}", std::process::id()));
        let temporary = target.with_file_name(name);
        let written = write(&temporary, &target, &bytes);
        if written.is_err() {
            // it may not have been created at all
            let _ = fs::remove_file(&temporary);
        }
        written?;
        self.disk = Some(fingerprint(&bytes));
        Ok(())
    }
}

fn write(temporary: &Path, target: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file: File = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temporary)?;
    if let Ok(old) = fs::metadata(target) {
        file.set_permissions(old.permissions())?;
    }
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(temporary, target)
}
