//! Folders of connections in one project of the saved state, ported from `DataSourceRegistry`
//! and `DataSourceFolder`. A folder is a path like `a/b`; it exists when it is listed in
//! `folders`, is the parent of a listed one, or holds a connection.

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use crate::{Error, Result};

/// Every folder of a project, parents before their children.
pub fn list(project: &Value) -> BTreeSet<String> {
    let listed = project["folders"].as_object().into_iter().flatten();
    let used = project["profiles"].as_object().into_iter().flatten();
    listed
        .map(|(path, _)| path.as_str())
        .chain(used.filter_map(|(_, profile)| profile["folder"].as_str()))
        .filter(|path| !path.is_empty())
        .flat_map(|path| {
            let parents = path
                .match_indices('/')
                .map(|(end, _)| path[..end].to_owned());
            parents.chain([path.to_owned()])
        })
        .collect()
}

pub fn add(project: &mut Value, parent: Option<&str>, name: &str) -> Result<String> {
    if name.is_empty() || name.contains('/') {
        return Err(Error::Unsafe(name.to_owned()));
    }
    let path = parent.map_or_else(|| name.to_owned(), |parent| format!("{parent}/{name}"));
    if list(project).contains(&path) {
        return Err(Error::Exists(path));
    }
    member(project, "folders").insert(path.clone(), json!({}));
    Ok(path)
}

/// Renames or moves a folder with its subfolders and connections.
pub fn rename(project: &mut Value, from: &str, to: &str) -> Result<()> {
    let folders = list(project);
    if !folders.contains(from) {
        return Err(Error::Missing(from.to_owned()));
    }
    if to == from {
        return Ok(());
    }
    if to.split('/').any(str::is_empty) || under(to, from).is_some() {
        return Err(Error::Unsafe(to.to_owned()));
    }
    if folders.contains(to) {
        return Err(Error::Exists(to.to_owned()));
    }
    let moved = |path: &str| under(path, from).map(|rest| format!("{to}{rest}"));
    let listed = member(project, "folders");
    let old: Vec<String> = listed
        .keys()
        .filter(|p| moved(p).is_some())
        .cloned()
        .collect();
    for path in old {
        if let (Some(value), Some(new)) = (listed.remove(&path), moved(&path)) {
            listed.insert(new, value);
        }
    }
    listed.entry(to).or_insert_with(|| json!({}));
    for profile in member(project, "profiles").values_mut() {
        if let Some(new) = profile["folder"].as_str().and_then(moved) {
            profile["folder"] = new.into();
        }
    }
    Ok(())
}

/// Removes a folder and its subfolders. Their connections are removed too with `drop_contents`,
/// else they go to the parent of the folder.
pub fn remove(project: &mut Value, path: &str, drop_contents: bool) -> Result<()> {
    if !list(project).contains(path) {
        return Err(Error::Missing(path.to_owned()));
    }
    let parent = path.rsplit_once('/').map(|(parent, _)| parent.to_owned());
    member(project, "folders").retain(|folder, _| under(folder, path).is_none());
    // a parent which was known only through this folder stays
    if let Some(parent) = &parent {
        member(project, "folders")
            .entry(parent.clone())
            .or_insert_with(|| json!({}));
    }
    let inside = |profile: &Value| {
        profile["folder"]
            .as_str()
            .is_some_and(|folder| under(folder, path).is_some())
    };
    let profiles = member(project, "profiles");
    if drop_contents {
        profiles.retain(|_, profile| !inside(profile));
    }
    for profile in profiles.values_mut().filter(|profile| inside(profile)) {
        match (&parent, profile.as_object_mut()) {
            (Some(parent), _) => profile["folder"] = parent.as_str().into(),
            (None, Some(fields)) => {
                fields.remove("folder");
            }
            (None, None) => {}
        }
    }
    Ok(())
}

/// What follows `folder` in `path`, when `path` is the folder or lies inside it.
fn under<'a>(path: &'a str, folder: &str) -> Option<&'a str> {
    path.strip_prefix(folder)
        .filter(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn member<'a>(project: &'a mut Value, key: &str) -> &'a mut Map<String, Value> {
    if !project[key].is_object() {
        project[key] = json!({});
    }
    project[key].as_object_mut().expect("set just above")
}
