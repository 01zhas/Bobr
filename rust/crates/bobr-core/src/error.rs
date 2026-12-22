use std::error::Error as StdError;
use std::fmt;

use crate::redact;

/// What went wrong, as a stable code for callers, adapters and logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorCode {
    /// The caller passed a value that the operation does not accept.
    InvalidArgument,
    /// The database or its driver reported a failure.
    Database,
    /// A defect in Bobr itself.
    Internal,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidArgument => "invalid_argument",
            Self::Database => "database",
            Self::Internal => "internal",
        }
    }
}

/// An error that is safe to log: every text in it went through [`redact`].
///
/// Causes are kept as text, not as the original objects. Otherwise `Debug` or `source()` could
/// return a connection string that `Display` hides.
#[derive(Debug)]
pub struct Error {
    code: ErrorCode,
    message: String,
    cause: Option<Box<Cause>>,
}

impl Error {
    pub fn new(code: ErrorCode, message: impl AsRef<str>) -> Self {
        Self {
            code,
            message: redact(message.as_ref()),
            cause: None,
        }
    }

    /// Records `cause` and everything behind it.
    pub fn with_cause(mut self, cause: &(dyn StdError + 'static)) -> Self {
        self.cause = Some(Box::new(Cause::new(cause)));
        self
    }

    pub fn code(&self) -> ErrorCode {
        self.code
    }

    /// The error and its causes, one per line, for a log or a bug report.
    pub fn report(&self) -> String {
        let mut report = format!("{}: {self}", self.code.as_str());
        let mut cause = self.source();
        while let Some(current) = cause {
            report.push_str(&format!("\ncaused by: {current}"));
            cause = current.source();
        }
        report
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.cause.as_deref().map(|cause| cause as _)
    }
}

#[derive(Debug)]
struct Cause {
    message: String,
    source: Option<Box<Cause>>,
}

impl Cause {
    fn new(error: &(dyn StdError + 'static)) -> Self {
        Self {
            message: redact(&error.to_string()),
            source: error.source().map(|source| Box::new(Self::new(source))),
        }
    }
}

impl fmt::Display for Cause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl StdError for Cause {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.source.as_deref().map(|source| source as _)
    }
}
