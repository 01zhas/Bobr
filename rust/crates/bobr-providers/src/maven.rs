//! Driver files from a Maven repository: which version, from where, and whether the file is the
//! one which the repository published. Ported from `MavenArtifactReference`, `MavenArtifact`,
//! `DriverLibraryMavenArtifact` and `VersionUtils`. Dependencies of an artifact are resolved by
//! [`crate::pom`].

use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use bobr_core::{Error, ErrorCode};
use regex::Regex;
use sha1::{Digest, Sha1};

use crate::range::Range;
use crate::version::Version;

pub const CENTRAL: &str = "https://repo1.maven.org/maven2/";
/// The largest file which is downloaded.
const LIMIT: &str = "209715200";

/// `maven:/group:artifact[:classifier]:version[preferred]`, the prefix being optional.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Artifact {
    pub group: String,
    pub artifact: String,
    pub classifier: Option<String>,
    /// A version, `RELEASE`, `LATEST`, a range or a `{pattern}`.
    pub version: String,
}

impl Artifact {
    pub fn parse(path: &str) -> Result<Self, Error> {
        let path = path.strip_prefix("maven:/").unwrap_or(path);
        // as DBeaver reads it, a version in brackets is taken before the one in the path
        let (path, preferred) = match path.strip_suffix(']').and_then(|p| p.rsplit_once('[')) {
            Some((path, preferred)) => (path, Some(preferred)),
            None => (path, None),
        };
        let parts: Vec<&str> = path.split(':').map(str::trim).collect();
        let (group, artifact, classifier, version) = match parts[..] {
            [group, artifact] => (group, artifact, None, "RELEASE"),
            [group, artifact, version] => (group, artifact, None, version),
            [group, artifact, classifier, version] => (group, artifact, Some(classifier), version),
            _ => return Err(bad("Not a Maven artifact")),
        };
        let artifact = Self {
            group: group.to_owned(),
            artifact: artifact.to_owned(),
            classifier: classifier.map(str::to_owned),
            version: preferred.unwrap_or(version).to_owned(),
        };
        let parts = [&artifact.group, &artifact.artifact];
        if !parts
            .into_iter()
            .chain(&artifact.classifier)
            .all(|part| plain(part))
            || !(needs_metadata(&artifact.version) || plain(&artifact.version))
        {
            return Err(bad("Not a Maven artifact"));
        }
        Ok(artifact)
    }

    /// The version of the repository which the asked one stands for.
    pub fn concrete_version(
        &self,
        repository: &str,
        mut fetch: impl FnMut(&str) -> Result<Vec<u8>, Error>,
    ) -> Result<String, Error> {
        let version = if needs_metadata(&self.version) {
            let metadata = fetch(&self.metadata_url(repository))?;
            Metadata::parse(&String::from_utf8_lossy(&metadata))?
                .resolve(&self.version)
                .ok_or_else(|| bad("The repository has no version of the driver"))?
        } else {
            self.version.clone()
        };
        if plain(&version) {
            Ok(version)
        } else {
            Err(bad("Not a Maven version"))
        }
    }

    fn base(&self, repository: &str) -> String {
        let group = self.group.replace('.', "/");
        format!("{repository}{group}/{}/", self.artifact)
    }

    pub fn metadata_url(&self, repository: &str) -> String {
        format!("{}maven-metadata.xml", self.base(repository))
    }

    pub fn file_name(&self, version: &str) -> String {
        match &self.classifier {
            Some(classifier) => format!("{}-{version}-{classifier}.jar", self.artifact),
            None => format!("{}-{version}.jar", self.artifact),
        }
    }

    pub fn url(&self, repository: &str, version: &str) -> String {
        format!(
            "{}{version}/{}",
            self.base(repository),
            self.file_name(version)
        )
    }
}

/// Parts become names of files and pieces of addresses.
pub(crate) fn plain(part: &str) -> bool {
    !part.is_empty()
        && !part.contains("..")
        && part
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-+".contains(c))
}

/// What `maven-metadata.xml` says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Metadata {
    pub latest: Option<String>,
    pub release: Option<String>,
    pub versions: Vec<String>,
}

impl Metadata {
    pub fn parse(xml: &str) -> Result<Self, Error> {
        let document =
            roxmltree::Document::parse(xml).map_err(|_| bad("Unreadable Maven metadata"))?;
        let mut metadata = Self::default();
        for node in document.descendants() {
            let Some(text) = node.text().map(str::trim).filter(|text| !text.is_empty()) else {
                continue;
            };
            match node.tag_name().name() {
                "latest" => metadata.latest = Some(text.to_owned()),
                "release" => metadata.release = Some(text.to_owned()),
                "version"
                    if node
                        .parent()
                        .is_some_and(|p| p.tag_name().name() == "versions") =>
                {
                    metadata.versions.push(text.to_owned());
                }
                _ => {}
            }
        }
        Ok(metadata)
    }

    /// The version which `asked` stands for: as `MavenArtifact.resolveVersion`, the newest one
    /// when nothing matches. `None` for a pattern or a range which cannot be read.
    pub fn resolve(&self, asked: &str) -> Option<String> {
        let named = match asked {
            "RELEASE" => self.release.clone().filter(|version| !is_beta(version)),
            "LATEST" => self.latest.clone(),
            asked if !needs_metadata(asked) => return Some(asked.to_owned()),
            asked => match asked.strip_prefix('{').and_then(|a| a.strip_suffix('}')) {
                Some(pattern) => {
                    let pattern = Regex::new(&format!("^(?:{pattern})$")).ok()?;
                    let mut matching = self.versions.clone();
                    matching.retain(|version| pattern.is_match(version));
                    newest(&matching)
                }
                None if asked.starts_with(['[', '(']) => {
                    let range = Range::parse(asked)?;
                    self.versions
                        .iter()
                        .rev() // of equal versions the first one is taken
                        .filter(|version| range.contains(version))
                        .max_by_key(|version| Version::parse(version))
                        .cloned()
                }
                None => {
                    let range = Range::parse(asked)?;
                    match range.recommended {
                        Some(version) => Some(version),
                        None => Some(range.restrictions.first()?.lower.as_ref()?.0.clone()),
                    }
                }
            },
        };
        named.or_else(|| newest(&self.versions))
    }
}

/// Whether the version is chosen from the list of the repository.
fn needs_metadata(version: &str) -> bool {
    matches!(version, "RELEASE" | "LATEST")
        || version.starts_with(['[', '(', '{'])
        || version.ends_with([']', ')', '}'])
        || version.contains(',')
}

fn is_beta(version: &str) -> bool {
    version.contains("beta") || version.contains("alpha")
}

/// The greatest version which is not alpha or beta, or else the greatest one.
pub fn newest(versions: &[String]) -> Option<String> {
    let greatest = |stable: bool| {
        versions
            .iter()
            .filter(|version| !stable || !is_beta(version))
            .fold(None::<&String>, |best, version| match best {
                Some(best) if compare(version, best) != Ordering::Greater => Some(best),
                _ => Some(version),
            })
    };
    greatest(true).or_else(|| greatest(false)).cloned()
}

/// `VersionUtils.compareVersions`, which orders the versions of a list. It is not the order of
/// [`crate::version::Version`], which DBeaver uses for version ranges.
pub fn compare(a: &str, b: &str) -> Ordering {
    let parts = |text| str::split(text, ['.', '-', '_']).filter(|part: &&str| !part.is_empty());
    let (mut a, mut b) = (parts(a), parts(b));
    loop {
        let order = match (a.next(), b.next()) {
            (Some(a), Some(b)) => match (a.parse::<i32>(), b.parse::<i32>()) {
                (Ok(a), Ok(b)) => a.cmp(&b),
                _ => a.cmp(b),
            },
            (a, b) => return a.is_some().cmp(&b.is_some()),
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

/// Puts the jar of `artifact` into `directory` and gives its path. A file which is there already
/// is kept; a new one is written only when it has the SHA-1 which the repository gives for it.
/// `fetch` reads an address, see [`curl`].
pub fn download(
    artifact: &Artifact,
    repository: &str,
    directory: &Path,
    mut fetch: impl FnMut(&str) -> Result<Vec<u8>, Error>,
) -> Result<PathBuf, Error> {
    let version = artifact.concrete_version(repository, &mut fetch)?;
    let file = directory.join(artifact.file_name(&version));
    if file.is_file() {
        return Ok(file);
    }
    let url = artifact.url(repository, &version);
    let content = fetch(&url)?;
    let published = fetch(&format!("{url}.sha1"))?;
    // some files hold the name of the jar after the sum
    let published = String::from_utf8_lossy(&published)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let sum: String = Sha1::digest(&content)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if published != sum {
        return Err(bad("The downloaded driver does not match its checksum"));
    }
    let part = file.with_extension("jar.part");
    fs::create_dir_all(directory)
        .and_then(|()| fs::write(&part, &content))
        .and_then(|()| fs::rename(&part, &file))
        .map_err(|error| Error::new(ErrorCode::Internal, error.to_string()))?;
    Ok(file)
}

/// Puts an artifact and all it needs into `directory`. Older versions of the same libraries there
/// are removed, so that the worker loads one of each. `java` is the version profiles of a POM
/// are chosen by.
pub fn install(
    artifact: &Artifact,
    java: &str,
    repository: &str,
    directory: &Path,
    mut fetch: impl FnMut(&str) -> Result<Vec<u8>, Error>,
) -> Result<Vec<PathBuf>, Error> {
    let resolved = crate::pom::resolve(artifact, false, java, repository, &mut fetch)?;
    if let Some(missing) = resolved.missing.first() {
        return Err(bad(&format!("The repository does not have {missing}")));
    }
    let mut files = Vec::new();
    for library in &resolved.libraries {
        files.push(download(library, repository, directory, &mut fetch)?);
    }
    // only after everything has arrived
    let old = fs::read_dir(directory).into_iter().flatten().flatten();
    for path in old.map(|entry| entry.path()) {
        let replaced = resolved
            .libraries
            .iter()
            .any(|library| is_version_of(&path, library));
        if replaced && !files.contains(&path) {
            _ = fs::remove_file(path);
        }
    }
    Ok(files)
}

/// Whether the file is `artifact-<version>[-classifier].jar`.
fn is_version_of(path: &Path, artifact: &Artifact) -> bool {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let tail = match &artifact.classifier {
        Some(classifier) => format!("-{classifier}.jar"),
        None => ".jar".to_owned(),
    };
    name.strip_prefix(&artifact.artifact)
        .and_then(|rest| rest.strip_prefix('-'))
        .and_then(|rest| rest.strip_suffix(&tail))
        .is_some_and(|version| version.starts_with(|c: char| c.is_ascii_digit()))
}

/// Reads an HTTPS address with the `curl` of the system, which macOS, Linux and Windows have. It
/// uses the certificates and the proxy variables of the system.
pub fn curl(url: &str) -> Result<Vec<u8>, Error> {
    let output = Command::new("curl")
        .args(["--fail", "--silent", "--show-error", "--location"])
        .args(["--proto", "=https", "--proto-redir", "=https"])
        .args(["--connect-timeout", "20", "--max-time", "600"])
        .args(["--max-filesize", LIMIT, "--", url])
        .output()
        .map_err(|error| Error::new(ErrorCode::Internal, format!("curl: {error}")))?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        return Err(Error::new(ErrorCode::InvalidArgument, message.trim()));
    }
    Ok(output.stdout)
}

pub(crate) fn bad(message: &str) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}
