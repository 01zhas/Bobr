//! Project archives of DBeaver (`.dbp`): a ZIP with `meta.xml` and the files of each project under
//! `projects/<name>/`, and the scripts of a project as plain files.
//!
//! An archive written here holds no password: neither the credential files of DBeaver nor
//! secrets typed into a connection.

use std::fs;
use std::io::{Cursor, Read, Seek, Write};
use std::path::Path;

use serde_json::{Map, Value, json};
use zip::write::SimpleFileOptions;

use crate::files::{inside, io, read, write_atomic};
use crate::legacy::strip_configuration;
use crate::{Error, Result, Store};

/// More than any workspace of hand-written files needs; a ZIP can claim to hold far more than
/// its own size.
const LIMIT: u64 = 512 * 1024 * 1024;

fn broken(path: &Path) -> Error {
    Error::Broken(path.display().to_string())
}

/// The names of the projects of an archive, as its `meta.xml` lists them.
pub fn projects(archive: &Path) -> Result<Vec<String>> {
    let mut zip = open(archive)?;
    let mut meta = String::new();
    zip.by_name("meta.xml")
        .map_err(|_| broken(archive))?
        .take(LIMIT)
        .read_to_string(&mut meta)
        .map_err(|_| broken(archive))?;
    let document = roxmltree::Document::parse(&meta).map_err(|_| broken(archive))?;
    let names = document
        .descendants()
        .filter(|node| node.has_tag_name("project"))
        .filter_map(|node| node.attribute("name"))
        .map(str::to_owned)
        .collect();
    Ok(names)
}

fn open(archive: &Path) -> Result<zip::ZipArchive<fs::File>> {
    let file = fs::File::open(archive).map_err(|error| io(archive, error))?;
    zip::ZipArchive::new(file).map_err(|_| broken(archive))
}

/// Unpacks projects into `into`, laid out as a workspace of DBeaver. Each of `projects` is the
/// name in the archive and the name the project gets.
pub fn extract(archive: &Path, projects: &[(String, String)], into: &Path) -> Result<()> {
    let mut zip = open(archive)?;
    for (_, target) in projects {
        check_name(target)?;
        write_atomic(&inside(into, &format!("{target}/.project"))?, b"")?;
    }
    let mut left = LIMIT;
    for at in 0..zip.len() {
        let mut entry = zip.by_index(at).map_err(|_| broken(archive))?;
        let name = entry.name().map_err(|_| broken(archive))?.into_owned();
        let Some((source, path)) = name
            .strip_prefix("projects/")
            .and_then(|rest| rest.split_once('/'))
        else {
            continue;
        };
        let Some((_, target)) = projects.iter().find(|(name, _)| name == source) else {
            continue;
        };
        if path.is_empty() || entry.is_dir() || path == ".project" {
            continue;
        }
        let file = inside(into, &format!("{target}/{path}"))?;
        let mut content = Vec::new();
        (&mut entry)
            .take(left + 1)
            .read_to_end(&mut content)
            .map_err(|_| broken(archive))?;
        left = left
            .checked_sub(content.len() as u64)
            .ok_or_else(|| broken(archive))?;
        write_atomic(&file, &content)?;
    }
    Ok(())
}

fn check_name(name: &str) -> Result<()> {
    if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\']) {
        return Err(Error::Unsafe(name.to_owned()));
    }
    Ok(())
}

/// The files below `folder`, by their path from it with `/`. Links are left out.
fn files(folder: &Path, under: &str, found: &mut Vec<String>) -> Result<()> {
    let at = match under {
        "" => folder.to_owned(),
        under => folder.join(under),
    };
    let entries = match fs::read_dir(&at) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io(&at, error)),
    };
    for entry in entries {
        let entry = entry.map_err(|error| io(&at, error))?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let path = match under {
            "" => name,
            under => format!("{under}/{name}"),
        };
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => files(folder, &path, found)?,
            Ok(kind) if kind.is_file() => found.push(path),
            _ => {}
        }
    }
    found.sort();
    Ok(())
}

fn escaped(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '&' => "&amp;".to_owned(),
            '<' => "&lt;".to_owned(),
            '>' => "&gt;".to_owned(),
            '"' => "&quot;".to_owned(),
            '\t' | '\n' | '\r' => format!("&#{};", u32::from(c)),
            // XML 1.0 has no other control characters
            c if c < ' ' => String::new(),
            c => c.to_string(),
        })
        .collect()
}

/// The `<resource>` elements of the files, nested as their folders are. `paths` are sorted.
fn resources(paths: &[String], xml: &mut String) {
    let mut open: Vec<&str> = Vec::new();
    for path in paths {
        let mut parts: Vec<&str> = path.split('/').collect();
        let file = parts.pop().unwrap_or_default();
        let same = open.iter().zip(&parts).take_while(|(a, b)| a == b).count();
        for _ in same..open.len() {
            xml.push_str("</resource>");
        }
        open.truncate(same);
        for folder in &parts[same..] {
            xml.push_str(&format!("<resource name=\"{}\">", escaped(folder)));
            open.push(folder);
        }
        xml.push_str(&format!("<resource name=\"{}\"/>", escaped(file)));
    }
    for _ in open {
        xml.push_str("</resource>");
    }
}

/// The connections of a project as `data-sources.json` holds them, without secrets.
fn data_sources(project: &Value) -> Value {
    let mut connections = project["profiles"].as_object().cloned().unwrap_or_default();
    for profile in connections.values_mut() {
        if let Some(configuration) = profile.get_mut("configuration") {
            strip_configuration(configuration);
        }
    }
    let mut networks = object(project, "network-profiles");
    for profile in networks.values_mut() {
        let handlers = profile.get_mut("handlers").and_then(Value::as_object_mut);
        for handler in handlers.into_iter().flat_map(|all| all.values_mut()) {
            strip_configuration(handler);
        }
    }
    json!({
        "folders": object(project, "folders"),
        "connections": connections,
        "connection-types": object(project, "connection-types"),
        "network-profiles": networks,
        "virtual-models": object(project, "virtual-models"),
    })
}

fn object(value: &Value, key: &str) -> Map<String, Value> {
    value[key].as_object().cloned().unwrap_or_default()
}

fn pack<W: Write + Seek>(
    store: &Store,
    state: &Value,
    projects: &[String],
    zip: &mut zip::ZipWriter<W>,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let options = SimpleFileOptions::default();
    let mut meta = String::from(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<archive version=\"1\"><projects>",
    );
    for name in projects {
        check_name(name)?;
        let folder = store.project_folder(name)?;
        let project = &state["projects"][name.as_str()];
        let mut own = Vec::new();
        files(&folder, "", &mut own)?;
        // what is written from the state replaces anything of the same name
        own.retain(|path| !path.starts_with(".dbeaver/") && path != ".project");
        let mut all = vec![
            (
                ".dbeaver/data-sources.json".to_owned(),
                format!("{:#}\n", data_sources(project)).into_bytes(),
            ),
            (
                ".dbeaver/project-metadata.json".to_owned(),
                format!("{:#}\n", json!({"resources": object(project, "links")})).into_bytes(),
            ),
        ];
        for path in &own {
            all.push((path.clone(), read(&folder.join(path))?));
        }
        all.sort();
        meta.push_str(&format!("<project name=\"{}\">", escaped(name)));
        let paths: Vec<String> = all.iter().map(|(path, _)| path.clone()).collect();
        resources(&paths, &mut meta);
        meta.push_str("</project>");
        // DBeaver wants an entry for every folder which its list names
        let mut folders = vec![format!("projects/{name}/")];
        for path in &paths {
            let parts: Vec<&str> = path.split('/').collect();
            for deep in 1..parts.len() {
                folders.push(format!("projects/{name}/{}/", parts[..deep].join("/")));
            }
        }
        folders.sort();
        folders.dedup();
        for folder in folders {
            zip.add_directory(folder, options)?;
        }
        for (path, content) in all {
            zip.start_file(format!("projects/{name}/{path}"), options)?;
            zip.write_all(&content)?;
        }
    }
    meta.push_str("</projects></archive>\n");
    zip.start_file("meta.xml", options)?;
    zip.write_all(meta.as_bytes())?;
    Ok(())
}

/// Writes the projects into an archive which DBeaver imports. `state` is the state of the store,
/// with the connections which are kept outside of it added.
pub fn export(store: &Store, state: &Value, projects: &[String], archive: &Path) -> Result<()> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    pack(store, state, projects, &mut zip)
        .map_err(|error| Error::Broken(format!("{}: {error}", archive.display())))?;
    let written = zip.finish().map_err(|_| broken(archive))?;
    write_atomic(archive, written.get_ref())
}

/// Copies the files of the unpacked projects which an import of a workspace does not take: all but
/// the scripts, which it has copied, and the settings of DBeaver, which it has read.
pub fn adopt_files(store: &Store, unpacked: &Path, projects: &[String]) -> Result<()> {
    for name in projects {
        check_name(name)?;
        let from = unpacked.join(name);
        let into = store.project_folder(name)?;
        fs::create_dir_all(&into).map_err(|error| io(&into, error))?;
        let mut found = Vec::new();
        files(&from, "", &mut found)?;
        for path in found {
            if path.starts_with(".dbeaver/") || path == ".project" || path.starts_with("Scripts/") {
                continue;
            }
            let target = inside(&into, &path)?;
            if !target.exists() {
                write_atomic(&target, &read(&from.join(&path))?)?;
            }
        }
    }
    Ok(())
}

/// Copies the scripts of a project into `folder`. A file which is there is not replaced; the
/// names of those are returned with the number of the written ones.
pub fn export_scripts(store: &Store, project: &str, folder: &Path) -> Result<(usize, Vec<String>)> {
    check_name(project)?;
    let from = store.project_folder(project)?.join("Scripts");
    copy_new(&from, folder)
}

/// Copies the SQL files of `folder` into the scripts of a project, keeping their folders.
pub fn import_scripts(store: &Store, project: &str, folder: &Path) -> Result<(usize, Vec<String>)> {
    check_name(project)?;
    if !folder.is_dir() {
        return Err(Error::Missing(folder.display().to_string()));
    }
    let into = store.project_folder(project)?.join("Scripts");
    copy_new(folder, &into)
}

fn copy_new(from: &Path, into: &Path) -> Result<(usize, Vec<String>)> {
    let mut found = Vec::new();
    files(from, "", &mut found)?;
    let (mut written, mut kept) = (0, Vec::new());
    for path in found {
        let script = Path::new(&path)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("sql"));
        if !script {
            continue;
        }
        let target = inside(into, &path)?;
        if target.exists() {
            kept.push(path);
            continue;
        }
        write_atomic(&target, &read(&from.join(&path))?)?;
        written += 1;
    }
    Ok((written, kept))
}
