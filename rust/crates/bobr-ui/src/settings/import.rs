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

//! The preferences of an existing DBeaver workspace. Those Bobr has a parameter for become its
//! global value; all the others are kept by name, so that nothing is lost before Bobr learns them.

use std::fs;
use std::path::Path;

use super::model::{FETCH_SIZE, Scope, Values, param};

/// Where Eclipse keeps the preferences of the plug-ins inside a workspace.
const SETTINGS: &str = ".metadata/.plugins/org.eclipse.core.runtime/.settings";

/// Preferences of DBeaver with a parameter of the same meaning.
const KNOWN: &[(&str, &str)] = &[("resultset.maxrows", FETCH_SIZE)];

/// Words in the names of preferences which may hold a secret; those are not copied.
const SECRET: &[&str] = &["password", "passwd", "secret", "token"];

/// Reads `*.prefs` of the workspace into the values and returns how many preferences were read.
/// A value which is already set here stays.
pub fn preferences(workspace: &Path, values: &mut Values) -> usize {
    let mut found = Vec::new();
    for entry in fs::read_dir(workspace.join(SETTINGS))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(plugin) = name.strip_suffix(".prefs") else {
            continue;
        };
        if !plugin.starts_with("org.jkiss.dbeaver") {
            continue;
        }
        let text = fs::read_to_string(entry.path()).unwrap_or_default();
        for line in text.lines().filter(|line| !line.starts_with('#')) {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let lower = key.to_lowercase();
            if key == "eclipse.preferences.version" || SECRET.iter().any(|w| lower.contains(w)) {
                continue;
            }
            found.push((plugin.to_owned(), key.to_owned(), value.to_owned()));
        }
    }
    found.sort();
    for (_, key, value) in &found {
        let Some((_, ours)) = KNOWN.iter().find(|(theirs, _)| theirs == key) else {
            continue;
        };
        let value = value.parse::<u64>().ok().map(Into::into);
        if let Some(value) = value.filter(|v| param(ours).is_some_and(|p| p.accepts(v)))
            && values.own(&Scope::Global, ours).is_none()
        {
            values.set(&Scope::Global, ours, Some(value));
        }
    }
    let count = found.len();
    values.keep_imported(
        found
            .into_iter()
            .map(|(plugin, key, value)| (format!("{plugin}/{key}"), value)),
    );
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_preferences_are_kept_and_secrets_are_not() {
        let root = std::env::temp_dir().join(format!("bobr-prefs-{}", std::process::id()));
        fs::create_dir_all(root.join(SETTINGS)).unwrap();
        fs::write(
            root.join(SETTINGS).join("org.jkiss.dbeaver.model.prefs"),
            "eclipse.preferences.version=1\nresultset.maxrows=500\nsome.thing=yes\nproxy.password=x\n",
        )
        .unwrap();
        let mut values = Values::default();
        assert_eq!(preferences(&root, &mut values), 2);
        assert_eq!(values.effective(&Scope::Global, FETCH_SIZE), 500);
        assert_eq!(values.imported(), 2);
        let stored = values.into_value();
        assert_eq!(
            stored["imported"]["org.jkiss.dbeaver.model/some.thing"],
            "yes"
        );
        assert!(!stored.to_string().contains("proxy.password"));
        fs::remove_dir_all(root).unwrap();
    }
}
