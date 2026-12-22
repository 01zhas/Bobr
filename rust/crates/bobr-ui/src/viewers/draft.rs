//! The value under view: what came from the database and what the user made of it.

use bobr_data::{Lob, LobPreview, LobSource, Value};

use super::markup;

/// The most of a large object the viewer holds. A longer one is shown in part and cannot be edited.
pub const LOB_LIMIT: usize = 16 << 20;

const LOB_CHUNK: usize = 64 << 10;

/// What the column says about the text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Format {
    #[default]
    Plain,
    Json,
    Xml,
}

impl Format {
    /// A guess for a column which does not say.
    pub fn guess(bytes: &[u8]) -> Format {
        let Ok(text) = std::str::from_utf8(bytes) else {
            return Format::Plain;
        };
        let text = text.trim();
        if (text.starts_with('{') || text.starts_with('[')) && markup::check_json(text).is_ok() {
            Format::Json
        } else if text.starts_with('<') && markup::check_xml(text).is_ok() {
            Format::Xml
        } else {
            Format::Plain
        }
    }

    pub fn check(self, text: &str) -> Result<(), markup::Problem> {
        match self {
            Format::Plain => Ok(()),
            Format::Json => markup::check_json(text),
            Format::Xml => markup::check_xml(text),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Draft {
    /// `None` is SQL `NULL`, which is not an empty value.
    source: Option<Vec<u8>>,
    /// The copy the user changes.
    edited: Option<Vec<u8>>,
    pub format: Format,
    /// The column holds bytes and not characters.
    pub binary: bool,
    /// Only the beginning of the value is here.
    pub truncated: bool,
}

impl Draft {
    pub fn new(source: Option<Vec<u8>>, format: Format, binary: bool) -> Draft {
        Draft {
            source,
            edited: None,
            format,
            binary,
            truncated: false,
        }
    }

    /// `None` for a value which is not text or bytes: it is shown by the table as it is.
    pub fn of(value: &Value, format: Format) -> Option<Draft> {
        match value {
            Value::Null => Some(Draft::new(None, format, false)),
            Value::Text(text) => Some(Draft::new(Some(text.clone().into_bytes()), format, false)),
            Value::Bytes(bytes) => Some(Draft::new(Some(bytes.clone()), format, true)),
            _ => None,
        }
    }

    /// Reads a large object in chunks, up to `limit` bytes.
    pub fn load(
        lob: &Lob,
        source: &mut dyn LobSource,
        format: Format,
        limit: usize,
    ) -> Result<Draft, bobr_core::Error> {
        let binary = matches!(lob.preview, LobPreview::Bytes(_));
        let mut bytes = Vec::new();
        let mut chunk = vec![0; LOB_CHUNK];
        let mut truncated = false;
        loop {
            let count = source.read(lob.id, bytes.len() as u64, &mut chunk)?;
            if count == 0 {
                break;
            }
            let room = limit - bytes.len();
            bytes.extend_from_slice(&chunk[..count.min(room)]);
            if count > room {
                truncated = true;
                break;
            }
        }
        let mut draft = Draft::new(Some(bytes), format, binary);
        draft.truncated = truncated;
        Ok(draft)
    }

    pub fn is_null(&self) -> bool {
        self.bytes_or_null().is_none()
    }

    fn bytes_or_null(&self) -> Option<&[u8]> {
        self.edited.as_deref().or(self.source.as_deref())
    }

    /// What the viewers show; `NULL` shows as nothing.
    pub fn bytes(&self) -> &[u8] {
        self.bytes_or_null().unwrap_or_default()
    }

    /// The value as text. Bytes which are not UTF-8 have none: showing them with replacement
    /// characters and writing that back would change the value.
    pub fn text(&self) -> Option<&str> {
        let text = std::str::from_utf8(self.bytes());
        match text {
            Ok(text) => Some(text),
            // the cut of a long value may split the last character
            Err(error) if self.truncated && error.error_len().is_none() => {
                std::str::from_utf8(&self.bytes()[..error.valid_up_to()]).ok()
            }
            Err(_) => None,
        }
    }

    pub fn editable(&self) -> bool {
        !self.truncated
    }

    /// Replaces the copy. A copy equal to the source is no change.
    pub fn set(&mut self, bytes: Vec<u8>) {
        if !self.editable() {
            return;
        }
        self.edited = (self.source.as_deref() != Some(&bytes[..])).then_some(bytes);
    }

    pub fn is_changed(&self) -> bool {
        self.edited.is_some()
    }

    /// Drops the copy.
    pub fn revert(&mut self) {
        self.edited = None;
    }

    /// The new value to record, `None` when nothing was changed. A value which was valid JSON or
    /// XML, or is in a column of that type, is not replaced by an invalid one.
    pub fn change(&self) -> Result<Option<Value>, markup::Problem> {
        let Some(edited) = &self.edited else {
            return Ok(None);
        };
        let text = std::str::from_utf8(edited);
        if self.format != Format::Plain {
            let Ok(text) = text else {
                return Err(markup::Problem::not_text());
            };
            self.format.check(text)?;
        }
        Ok(Some(match text {
            Ok(text) if !self.binary => Value::Text(text.to_owned()),
            _ if self.binary => Value::Bytes(edited.clone()),
            _ => return Err(markup::Problem::not_text()),
        }))
    }
}
