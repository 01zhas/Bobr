//! Driver files from a Maven repository: which version, from where, and whether the file is the
//! one which the repository published. Ported from `MavenArtifactReference`, `MavenArtifact`,
//! `DriverLibraryMavenArtifact` and `VersionUtils`. Dependencies of an artifact and version ranges
//! are not resolved.

use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use bobr_core::{Error, ErrorCode};
use sha1::{Digest, Sha1};

pub const CENTRAL: &str = "https://repo1.maven.org/maven2/";
/// The largest file which is downloaded.
const LIMIT: &str = "209715200";

/// `maven:/group:artifact[:classifier]:version[preferred]`, the prefix being optional.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Artifact {
    pub group: String,
    pub artifact: String,
    pub classifier: Option<String>,
    /// A version, `RELEASE` or `LATEST`.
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
        let parts = [&artifact.group, &artifact.artifact, &artifact.version];
        if !parts
            .into_iter()
            .chain(&artifact.classifier)
            .all(|part| plain(part))
        {
            return Err(bad("Not a Maven artifact"));
        }
        Ok(artifact)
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
fn plain(part: &str) -> bool {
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

    /// The version which `asked` stands for.
    pub fn resolve(&self, asked: &str) -> Option<String> {
        let named = match asked {
            "RELEASE" => self.release.clone().filter(|version| !is_beta(version)),
            "LATEST" => self.latest.clone(),
            version => return Some(version.to_owned()),
        };
        named.or_else(|| newest(&self.versions))
    }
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
    let version = match artifact.version.as_str() {
        "RELEASE" | "LATEST" => {
            let metadata = fetch(&artifact.metadata_url(repository))?;
            Metadata::parse(&String::from_utf8_lossy(&metadata))?
                .resolve(&artifact.version)
                .filter(|version| plain(version))
                .ok_or_else(|| bad("The repository has no version of the driver"))?
        }
        version => version.to_owned(),
    };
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

fn bad(message: &str) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}
