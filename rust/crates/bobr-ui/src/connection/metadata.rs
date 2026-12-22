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

//! Metadata of the active connection for the proposals of the editors.

use std::sync::Arc;
use std::time::Duration;

use bobr_catalog::{Catalog, ConnectionId, ObjectKind};
use bobr_providers::pg;
use bobr_sql::Dialect;
use bobr_sql::completion::Session;
use gpui_kit::{App, Global};

use super::Active;
use crate::editor::language::{Language, Source};

const TIMEOUT: Duration = Duration::from_secs(30);
/// Objects kept in memory for one connection.
const CACHE: usize = 10_000;

/// The catalog of one connection, shared by the editors.
struct Cache {
    generation: u64,
    catalog: Catalog,
}

impl Global for Cache {}

fn catalog(generation: u64, cx: &mut App) -> Catalog {
    if let Some(cache) = cx.try_global::<Cache>()
        && cache.generation == generation
    {
        return cache.catalog.clone();
    }
    let catalog = Catalog::new(CACHE);
    cx.set_global(Cache {
        generation,
        catalog: catalog.clone(),
    });
    catalog
}

/// The language of an editor without a connection. PostgreSQL is the only one so far.
pub fn offline() -> Language {
    Language {
        dialect: Dialect::PostgreSql,
        connection: None,
    }
}

/// The first schema of the search path. It asks the database, so call it off the window thread.
pub fn current_schema(active: &Active) -> Option<String> {
    if active.driver.provider != pg::ID {
        return None;
    }
    let path = pg::search_path(&active.worker, active.session, TIMEOUT).ok()?;
    path.into_iter().next()
}

/// The language of an editor of `active`, whose unqualified names are those of `schema`.
pub fn language(active: Arc<Active>, schema: Option<String>, cx: &mut App) -> Language {
    if active.driver.provider != pg::ID {
        return offline();
    }
    let session = Session {
        connection: ConnectionId(active.generation),
        access: Arc::from(active.name.as_str()),
        root: Vec::new(),
        namespace: ObjectKind::Schema,
        schema,
    };
    let catalog = catalog(active.generation, cx);
    let load = Arc::new(move |load: bobr_catalog::Load| {
        let answer = pg::load(&active.worker, active.session, load.key(), TIMEOUT);
        load.finish(answer);
    });
    Language {
        dialect: Dialect::PostgreSql,
        connection: Some(Source {
            session,
            catalog,
            load,
        }),
    }
}
