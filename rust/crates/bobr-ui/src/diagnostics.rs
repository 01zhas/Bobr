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

//! What a report about a problem may hold. It is put together from a fixed list of facts, never
//! from messages, profiles or paths, so that it cannot carry a host, a user or a password.

use std::collections::BTreeMap;

use crate::connection::Java;
use crate::layout::data::Data;
use crate::settings::model::{PARAMS, Scope};

pub fn report(data: &Data, java: &Java) -> String {
    let found = |yes: bool| if yes { "found" } else { "missing" };
    let mut lines = vec![
        format!("bobr {}", env!("CARGO_PKG_VERSION")),
        format!("system {} {}", std::env::consts::OS, std::env::consts::ARCH),
        format!(
            "JAVA_HOME {}",
            if std::env::var_os("JAVA_HOME").is_some() {
                "set"
            } else {
                "not set"
            }
        ),
        format!("jdbc worker {}", found(java.worker.exists())),
    ];
    for jar in java.jars() {
        let name = std::path::Path::new(&jar).file_name();
        lines.extend(name.map(|name| format!("driver jar {}", name.to_string_lossy())));
    }
    lines.push(format!("projects {}", data.projects().len()));
    let mut drivers = BTreeMap::<String, usize>::new();
    for profile in data.profiles() {
        *drivers.entry(profile.driver).or_default() += 1;
    }
    for (driver, count) in drivers {
        lines.push(format!("connections of driver {driver}: {count}"));
    }
    let values = data.values();
    for param in PARAMS {
        if let Some(value) = values.own(&Scope::Global, param.key) {
            lines.push(format!("setting {} = {value}", param.key));
        }
    }
    lines.push(format!("imported preferences {}", values.imported()));
    lines.push(String::new());
    lines.join("\n")
}
