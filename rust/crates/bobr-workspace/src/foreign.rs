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

//! The connections of other programs, as `org.jkiss.dbeaver.ui.config.migration` reads them.
//! Nothing is written. A password stays a [`Secret`] until the user agrees to keep it.
//!
//! Only PostgreSQL connections can be taken over yet. The others are still listed, so that the
//! user sees what was left out.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use blowfish::Blowfish;
use blowfish::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use bobr_core::credentials::Secret;
use encoding_rs::{Encoding, UTF_8};
use roxmltree::{Document, Node};
use serde_json::Value;
use sha1::{Digest, Sha1};

use crate::{Error, Result};

/// The program, or the file format, which the connections come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    PgAdmin,
    DataGrip,
    Navicat,
    DbVisualizer,
    Squirrel,
    Workbench,
    Csv,
    Xml,
}

/// The names are those of DBeaver's import wizards; they are not translated.
pub const SOURCES: [(Source, &str); 8] = [
    (Source::PgAdmin, "pgAdmin 4"),
    (Source::DataGrip, "DataGrip / JetBrains"),
    (Source::Navicat, "Navicat"),
    (Source::DbVisualizer, "DBVisualizer"),
    (Source::Squirrel, "SQL Squirrel"),
    (Source::Workbench, "MySQL Workbench"),
    (Source::Csv, "CSV"),
    (Source::Xml, "XML"),
];

/// Why a connection cannot be taken over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Left {
    /// It is not a PostgreSQL connection.
    Database,
    /// Its address is not one which host, port and database can be read from.
    Address,
}

#[derive(Default)]
pub struct Ssh {
    pub host: String,
    pub port: String,
    pub user: String,
    /// `PASSWORD`, `PUBLIC_KEY` or `AGENT`.
    pub auth: &'static str,
    pub key: String,
}

#[derive(Default)]
pub struct Found {
    pub name: String,
    /// What the program calls the driver, for the list.
    pub driver: String,
    pub left: Option<Left>,
    pub host: String,
    pub port: String,
    pub database: String,
    pub user: String,
    pub url: String,
    pub password: Option<Secret>,
    /// Properties of the driver. None of them holds a password.
    pub properties: BTreeMap<String, String>,
    pub ssh: Option<Ssh>,
}

/// The formats of a single file, whose encoding the user can say.
pub fn has_encoding(source: Source) -> bool {
    matches!(source, Source::Navicat | Source::Csv | Source::Xml)
}

/// Where the program keeps its connections, when it has one such place. For DataGrip it is the
/// project which was opened last.
pub fn default_path(source: Source, home: &Path) -> Option<PathBuf> {
    let found = match source {
        Source::DbVisualizer => home.join(".dbvis"),
        Source::Squirrel => home.join(".squirrel-sql"),
        Source::Workbench if cfg!(target_os = "macos") => {
            home.join("Library/Application Support/MySQL/Workbench/connections.xml")
        }
        Source::Workbench => home.join(".mysql/workbench/connections.xml"),
        Source::DataGrip => recent_project(home)?,
        _ => return None,
    };
    found.exists().then_some(found)
}

/// The connections at `path`: a file, or the folder of the program or of the project. An empty
/// `encoding` is UTF-8, or UTF-16 when the file starts with its mark.
pub fn read(source: Source, path: &Path, home: &Path, encoding: &str) -> Result<Vec<Found>> {
    let encoding = match encoding.trim() {
        "" => None,
        label => Some(
            Encoding::for_label(label.as_bytes())
                .ok_or_else(|| Error::Broken(format!("encoding {label}")))?,
        ),
    };
    let text = |path: &Path| match encoding.filter(|_| has_encoding(source)) {
        None => text(path),
        Some(encoding) => {
            let bytes = std::fs::read(path)
                .map_err(|error| Error::Io(path.display().to_string(), error))?;
            Ok(encoding.decode(&bytes).0.into_owned())
        }
    };
    let found = match source {
        Source::PgAdmin => pgadmin(&text(path)?, home),
        Source::DataGrip => datagrip(path, home),
        Source::Navicat => navicat(&text(path)?),
        Source::DbVisualizer => dbvisualizer(path),
        Source::Squirrel => squirrel(path),
        Source::Workbench => workbench(&text(path)?),
        Source::Csv => Some(csv(&text(path)?)),
        Source::Xml => custom_xml(&text(path)?),
    };
    let found = found.ok_or_else(|| Error::Broken(path.display().to_string()))?;
    Ok(found.into_iter().map(complete).collect())
}

/// The text of a file, which is UTF-8 unless its first bytes say UTF-16.
fn text(path: &Path) -> Result<String> {
    let shown = || path.display().to_string();
    let bytes = std::fs::read(path).map_err(|error| Error::Io(shown(), error))?;
    let (encoding, _) = Encoding::for_bom(&bytes).unwrap_or((UTF_8, 0));
    let (text, _, broken) = encoding.decode(&bytes);
    match broken {
        true => Err(Error::Broken(shown())),
        false => Ok(text.into_owned()),
    }
}

/// Takes host, port and database from the address, as `adaptConnectionUrl` does, and marks a
/// connection which has no address at all.
fn complete(mut found: Found) -> Found {
    if found.left.is_some() {
        return found;
    }
    if !found.url.is_empty() {
        match address(&found.url) {
            Some(address) => {
                let take = |value: String, into: &mut String| {
                    if !value.is_empty() {
                        *into = value;
                    }
                };
                take(address.host, &mut found.host);
                take(address.port, &mut found.port);
                take(address.database, &mut found.database);
                for (name, value) in address.parameters {
                    match name.as_str() {
                        "user" if found.user.is_empty() => found.user = value,
                        "password" if found.password.is_none() => {
                            found.password = Some(Secret::new(value));
                        }
                        _ => _ = found.properties.entry(name).or_insert(value),
                    }
                }
            }
            None if found.host.is_empty() => found.left = Some(Left::Address),
            None => {}
        }
    }
    // a password under any name is not a setting of the profile
    found
        .properties
        .retain(|name, _| !name.to_ascii_lowercase().contains("password"));
    found
}

struct Address {
    host: String,
    port: String,
    database: String,
    parameters: Vec<(String, String)>,
}

/// `jdbc:postgresql://host[:port]/[database][?name=value&…]`.
fn address(url: &str) -> Option<Address> {
    let rest = url.strip_prefix("jdbc:postgresql://")?;
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (server, database) = rest.split_once('/').unwrap_or((rest, ""));
    let (host, port) = match server.rsplit_once(':') {
        // several servers stay as they are written
        Some((host, port)) if !server.contains(',') && port.chars().all(|c| c.is_ascii_digit()) => {
            (host, port)
        }
        _ => (server, ""),
    };
    let parameters = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    Some(Address {
        host: host.to_owned(),
        port: port.to_owned(),
        database: database.to_owned(),
        parameters,
    })
}

fn is_postgresql_url(url: &str) -> bool {
    url.starts_with("jdbc:postgresql:")
}

fn secret(value: &str) -> Option<Secret> {
    (!value.is_empty()).then(|| Secret::new(value.to_owned()))
}

fn elements<'a, 'i>(node: Node<'a, 'i>) -> impl Iterator<Item = Node<'a, 'i>> {
    node.children().filter(Node::is_element)
}

fn child<'a, 'i>(node: Node<'a, 'i>, tag: &str) -> Option<Node<'a, 'i>> {
    elements(node).find(|n| n.tag_name().name() == tag)
}

fn body<'a>(node: Node<'a, '_>, tag: &str) -> &'a str {
    child(node, tag).and_then(|n| n.text()).unwrap_or_default()
}

/// `ssl_mode` to `sslMode`, the way `underscoreToCamelCase` does.
fn camel_case(name: &str) -> String {
    let mut found = String::new();
    let mut up = false;
    for c in name.chars() {
        match c {
            '_' => up = !found.is_empty(),
            c if up => {
                found.extend(c.to_uppercase());
                up = false;
            }
            c => found.extend(c.to_lowercase()),
        }
    }
    found
}

/// A string or a number of JSON as text.
fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        _ => String::new(),
    }
}

/// The `servers.json` which pgAdmin 4 exports.
fn pgadmin(text: &str, home: &Path) -> Option<Vec<Found>> {
    let root: Value = serde_json::from_str(text).ok()?;
    let servers = root.get("Servers").and_then(Value::as_object);
    let mut servers: Vec<(&String, &Value)> = servers.into_iter().flatten().collect();
    // the keys are numbers written as text
    servers.sort_by_key(|(key, _)| key.parse::<u64>().unwrap_or(u64::MAX));
    let mut list = Vec::new();
    for (_, server) in servers {
        let of = |name: &str| plain(&server[name]);
        let host = match of("Host") {
            host if host.is_empty() => of("host"),
            host => host,
        };
        if host.is_empty() {
            continue;
        }
        let parameters = server["ConnectionParameters"].as_object();
        let properties = parameters
            .into_iter()
            .flatten()
            .filter_map(|(name, value)| {
                let value = plain(value).replace("<STORAGE_DIR>", &home.to_string_lossy());
                (!value.is_empty()).then(|| (camel_case(name), value))
            })
            .collect();
        list.push(Found {
            name: of("Name"),
            driver: "PostgreSQL".to_owned(),
            host,
            port: of("Port"),
            database: of("MaintenanceDB"),
            user: of("Username"),
            properties,
            ..Found::default()
        });
    }
    Some(list)
}

/// One connection of the custom CSV and XML formats.
fn custom(values: &HashMap<String, String>) -> Option<Found> {
    let of = |name: &str| values.get(name).cloned().unwrap_or_default();
    let name = of("name");
    if name.is_empty() {
        return None;
    }
    let url = of("url");
    let other = !url.is_empty() && !is_postgresql_url(&url);
    Some(Found {
        name,
        driver: "PostgreSQL".to_owned(),
        left: other.then_some(Left::Database),
        host: of("host"),
        port: of("port"),
        database: of("database"),
        user: of("user"),
        url,
        password: secret(&of("password")),
        ..Found::default()
    })
}

/// The rows of a CSV text: `,` between fields, `"` around them, doubled or after `\` inside.
fn rows(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if matches!(chars.peek(), Some('"' | '\\')) => field.extend(chars.next()),
            '"' if quoted && chars.peek() == Some(&'"') => field.extend(chars.next()),
            '"' => quoted = !quoted,
            ',' if !quoted => row.push(std::mem::take(&mut field)),
            '\n' if !quoted => {
                if field.ends_with('\r') {
                    field.pop();
                }
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            c => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

fn csv(text: &str) -> Vec<Found> {
    let mut rows = rows(text).into_iter();
    let header = rows.next().unwrap_or_default();
    rows.filter_map(|row| custom(&header.iter().cloned().zip(row).collect()))
        .collect()
}

fn attributes(node: Node) -> HashMap<String, String> {
    node.attributes()
        .map(|a| (a.name().to_owned(), a.value().to_owned()))
        .collect()
}

fn custom_xml(text: &str) -> Option<Vec<Found>> {
    let document = Document::parse(text).ok()?;
    let children = elements(document.root_element());
    Some(children.filter_map(|n| custom(&attributes(n))).collect())
}

/// The password of a `.ncx` file. Navicat ciphers it with Blowfish under a key which it
/// publishes in its program, so this hides it from a glance and no more.
///
/// DBeaver deciphers the last, shorter block with the wrong direction of the cipher, so that only
/// passwords of a whole number of blocks come out right. This is what Navicat does.
fn navicat_password(hex: &str) -> Option<Secret> {
    let digits = hex.as_bytes();
    if digits.is_empty() || !digits.len().is_multiple_of(2) || !hex.is_ascii() {
        return None;
    }
    let data = (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    let key = Sha1::digest(b"3DC5CA39");
    let cipher: Blowfish = Blowfish::new_from_slice(&key).ok()?;
    let mut vector = [0xff_u8; 8].into();
    cipher.encrypt_block(&mut vector);
    let mut clear = Vec::with_capacity(data.len());
    for chunk in data.chunks(8) {
        if let Ok(whole) = <[u8; 8]>::try_from(chunk) {
            let mut block = whole.into();
            cipher.decrypt_block(&mut block);
            clear.extend(block.iter().zip(&vector).map(|(a, b)| a ^ b));
            vector.iter_mut().zip(whole).for_each(|(v, c)| *v ^= c);
        } else {
            cipher.encrypt_block(&mut vector);
            clear.extend(chunk.iter().zip(&vector).map(|(a, b)| a ^ b));
        }
    }
    String::from_utf8(clear).ok().map(Secret::new)
}

fn navicat(text: &str) -> Option<Vec<Found>> {
    let document = Document::parse(text).ok()?;
    let found = elements(document.root_element()).filter_map(|node| {
        let of = |name: &str| node.attribute(name).unwrap_or_default().to_owned();
        let name = of("ConnectionName");
        if name.is_empty() {
            return None;
        }
        let kind = of("ConnType");
        let other = !kind.is_empty() && !kind.eq_ignore_ascii_case("POSTGRESQL");
        Some(Found {
            name,
            driver: match kind.is_empty() {
                true => "PostgreSQL".to_owned(),
                false => kind,
            },
            left: other.then_some(Left::Database),
            host: of("Host"),
            port: of("Port"),
            database: of("Database"),
            user: of("UserName"),
            password: navicat_password(&of("Password")),
            ..Found::default()
        })
    });
    Some(found.collect())
}

/// The values of one `<data-source>` or `<sshConfig>`, named as DBeaver names them:
/// `tag.attribute`, `tag` for a text and `property$name`.
type Values = HashMap<String, String>;

fn collect(node: Node, into: &mut Values) {
    for node in node.descendants().filter(Node::is_element) {
        let tag = node.tag_name().name();
        match tag {
            "property" => {
                let name = node.attribute("name").unwrap_or_default();
                if !name.starts_with("com.intellij") {
                    let value = node.attribute("value").unwrap_or_default();
                    into.insert(format!("property${name}"), value.to_owned());
                }
            }
            "ssh-properties" => {
                into.insert("ssh.enabled".to_owned(), body(node, "enabled").to_owned());
                into.insert("ssh.id".to_owned(), body(node, "ssh-config-id").to_owned());
            }
            _ => {
                for attribute in node.attributes() {
                    into.insert(
                        format!("{tag}.{}", attribute.name()),
                        attribute.value().to_owned(),
                    );
                }
                if let Some(text) = node.text().filter(|text| !text.trim().is_empty()) {
                    into.insert(tag.to_owned(), text.to_owned());
                }
            }
        }
    }
}

/// Adds the elements `tag` of an XML text to `into`, by their attribute `id`.
fn gather(text: &str, tag: &str, id: &str, into: &mut Vec<(String, Values)>) -> Option<()> {
    let document = Document::parse(text).ok()?;
    let nodes = document
        .descendants()
        .filter(|n| n.tag_name().name() == tag);
    for node in nodes {
        let key = node.attribute(id).unwrap_or_default().to_owned();
        let at = into.iter().position(|(k, _)| *k == key).unwrap_or_else(|| {
            into.push((key, Values::new()));
            into.len() - 1
        });
        collect(node, &mut into[at].1);
    }
    Some(())
}

/// The `<data-source>` elements of a text which was copied from an IDE: the whole XML, or the
/// elements among other lines.
pub fn read_pasted(text: &str) -> Result<Vec<Found>> {
    let broken = || Error::Broken("the pasted text".to_owned());
    let mut fragments = String::from("<root>");
    let mut rest = text;
    while let Some(start) = rest.find("<data-source ") {
        let Some(end) = rest[start..].find("</data-source>") else {
            break;
        };
        let end = start + end + "</data-source>".len();
        fragments.push_str(&rest[start..end]);
        rest = &rest[end..];
    }
    fragments.push_str("</root>");
    let mut sources = Vec::new();
    gather(&fragments, "data-source", "uuid", &mut sources).ok_or_else(broken)?;
    if sources.is_empty() {
        return Err(broken());
    }
    let found = sources.iter().map(|(_, values)| jetbrains(values, &[]));
    Ok(found.map(complete).collect())
}

/// Where the JetBrains IDEs keep what is not part of a project.
fn jetbrains_folder(home: &Path) -> PathBuf {
    match cfg!(target_os = "macos") {
        true => home.join("Library/Application Support/JetBrains"),
        false => home.join(".config/JetBrains"),
    }
}

/// The project which a JetBrains IDE had open last.
fn recent_project(home: &Path) -> Option<PathBuf> {
    let products = std::fs::read_dir(jetbrains_folder(home)).ok()?;
    products.flatten().find_map(|product| {
        let text = text(&product.path().join("options/recentProjects.xml")).ok()?;
        let document = Document::parse(&text).ok()?;
        let mut options = document
            .descendants()
            .filter(|n| n.tag_name().name() == "option");
        let option = options.find(|n| n.attribute("name") == Some("lastOpenedProject"))?;
        let value = option.attribute("value")?;
        let path = match value.split_once("$/") {
            Some((_, rest)) => home.join(rest),
            None => PathBuf::from(value),
        };
        path.exists().then_some(path)
    })
}

/// The connections of a project folder, or of one `dataSources.xml`.
fn datagrip(path: &Path, home: &Path) -> Option<Vec<Found>> {
    let mut sources = Vec::new();
    if path.is_dir() {
        let idea = path.join(".idea");
        let shared = text(&idea.join("dataSources.xml")).ok()?;
        gather(&shared, "data-source", "uuid", &mut sources)?;
        if let Ok(local) = text(&idea.join("dataSources.local.xml")) {
            let mut more = Vec::new();
            gather(&local, "data-source", "uuid", &mut more)?;
            for (id, values) in &mut sources {
                if let Some((_, local)) = more.iter().find(|(other, _)| other == id) {
                    values.extend(local.clone());
                }
            }
        }
    } else {
        gather(&text(path).ok()?, "data-source", "uuid", &mut sources)?;
    }
    let mut ssh = Vec::new();
    let products = std::fs::read_dir(jetbrains_folder(home)).into_iter();
    for product in products.flatten().flatten() {
        if let Ok(text) = text(&product.path().join("options/sshConfigs.xml")) {
            // a file which cannot be read leaves its tunnels without their servers
            _ = gather(&text, "sshConfig", "id", &mut ssh);
        }
    }
    let found = sources.iter().map(|(_, values)| jetbrains(values, &ssh));
    Some(found.collect())
}

fn jetbrains(values: &Values, ssh: &[(String, Values)]) -> Found {
    let of = |name: &str| values.get(name).cloned().unwrap_or_default();
    let url = of("jdbc-url");
    let kind = match of("database-info.dbms") {
        kind if kind.is_empty() => of("driver-ref"),
        kind => kind,
    };
    let postgresql = match url.is_empty() {
        true => kind.to_ascii_lowercase().starts_with("postgres"),
        false => is_postgresql_url(&url),
    };
    let properties = values
        .iter()
        .filter_map(|(name, value)| {
            Some((name.strip_prefix("property$")?.to_owned(), value.clone()))
        })
        .collect();
    let server = ssh.iter().find(|(id, _)| *id == of("ssh.id"));
    let tunnel = server.filter(|_| !of("ssh.enabled").eq_ignore_ascii_case("false"));
    let tunnel = tunnel.map(|(_, server)| {
        let of = |name: &str| {
            let value = server.get(&format!("sshConfig.{name}"));
            value.cloned().unwrap_or_default()
        };
        let key = of("keyPath");
        let auth = match () {
            _ if !key.is_empty() => "PUBLIC_KEY",
            _ if of("authType") == "OPEN_SSH" => "AGENT",
            _ => "PASSWORD",
        };
        Ssh {
            host: of("host"),
            port: of("port"),
            user: of("username"),
            auth,
            key,
        }
    });
    Found {
        name: of("data-source.name"),
        driver: kind,
        left: (!postgresql).then_some(Left::Database),
        user: of("user-name"),
        url,
        properties,
        ssh: tunnel,
        ..Found::default()
    }
}

/// The tunnels of `sshservers.xml`, by their ids.
fn dbvis_tunnels(text: &str) -> HashMap<String, Ssh> {
    let Ok(document) = Document::parse(text) else {
        return HashMap::new();
    };
    let servers = child(document.root_element(), "SshServers");
    servers
        .into_iter()
        .flat_map(elements)
        .map(|server| {
            let of = |name: &str| body(server, name).to_owned();
            let public = of("AuthenticationType") == "PUBLIC_KEY";
            let tunnel = Ssh {
                host: of("SshHost"),
                port: of("SshPort"),
                user: of("SshUserid"),
                auth: if public { "PUBLIC_KEY" } else { "PASSWORD" },
                key: match public {
                    true => of("SshPrivateKeyFile"),
                    false => String::new(),
                },
            };
            let id = server.attribute("id").unwrap_or_default();
            (id.to_owned(), tunnel)
        })
        .collect()
}

/// The `.dbvis` folder, with the settings of version 7 and of the current versions.
fn dbvisualizer(folder: &Path) -> Option<Vec<Found>> {
    let mut list = Vec::new();
    let mut read = false;
    for (version, current) in [("config70", false), ("config233", true)] {
        let folder = folder.join(version);
        let Ok(settings) = text(&folder.join("dbvis.xml")) else {
            continue;
        };
        let document = Document::parse(&settings).ok()?;
        read = true;
        let root = document.root_element();
        let mut tunnels = match current {
            true => dbvis_tunnels(&text(&folder.join("sshservers.xml")).unwrap_or_default()),
            false => HashMap::new(),
        };
        let databases = child(root, "Databases").into_iter().flat_map(elements);
        for database in databases {
            let of = |name: &str| body(database, name).to_owned();
            let variables = child(database, "UrlVariables").and_then(|v| child(v, "Driver"));
            let variable = |name: &str| {
                let found = variables.into_iter().flat_map(elements);
                let mut found = found.filter(|v| v.attribute("UrlVariableName") == Some(name));
                let value = found.next().and_then(|v| v.text());
                value.unwrap_or_default().to_owned()
            };
            let (name, driver, url) = (of("Alias"), of("Driver"), of("Url"));
            let mut host = variable("Server");
            if current && url.is_empty() && host.is_empty() {
                host = "localhost".to_owned();
            }
            if name.is_empty() || driver.is_empty() || (url.is_empty() && host.is_empty()) {
                continue;
            }
            let postgresql = match url.is_empty() {
                true => driver.to_ascii_lowercase().contains("postgres"),
                false => is_postgresql_url(&url),
            };
            // DBeaver gives a tunnel also to the connections after the one which names it
            let tunnel = child(database, "SshServers")
                .into_iter()
                .flat_map(elements)
                .find(|server| body(*server, "Enabled") == "true")
                .and_then(|server| tunnels.remove_entry(server.attribute("id")?));
            let ssh = tunnel.map(|(id, tunnel)| {
                // another connection may use the same server
                let copy = Ssh {
                    host: tunnel.host.clone(),
                    port: tunnel.port.clone(),
                    user: tunnel.user.clone(),
                    auth: tunnel.auth,
                    key: tunnel.key.clone(),
                };
                tunnels.insert(id, tunnel);
                copy
            });
            list.push(Found {
                name,
                driver,
                left: (!postgresql).then_some(Left::Database),
                host,
                port: variable("Port"),
                database: variable("Database"),
                user: of("Userid"),
                url,
                ssh,
                ..Found::default()
            });
        }
    }
    read.then_some(list)
}

/// The `.squirrel-sql` folder.
fn squirrel(folder: &Path) -> Option<Vec<Found>> {
    let drivers = text(&folder.join("SQLDrivers.xml")).ok()?;
    let drivers = Document::parse(&drivers).ok()?;
    let aliases = text(&folder.join("SQLAliases23.xml")).ok()?;
    let aliases = Document::parse(&aliases).ok()?;
    let beans = |root: Node<'_, '_>, class: &str| {
        let beans = elements(root).filter(|n| n.tag_name().name() == "Bean");
        beans
            .filter(|n| n.attribute("Class") == Some(class))
            .map(|n| n.id())
            .collect::<Vec<_>>()
    };
    let id = |node: Node, tag: &str| {
        child(node, tag).map_or_else(String::new, |n| body(n, "string").to_owned())
    };
    let mut known: HashMap<String, (String, String)> = HashMap::new();
    let class = "net.sourceforge.squirrel_sql.fw.sql.SQLDriver";
    for node in beans(drivers.root_element(), class) {
        let node = drivers.get_node(node)?;
        let driver = (
            body(node, "name").to_owned(),
            body(node, "driverClassName").to_owned(),
        );
        if !driver.0.is_empty() && !driver.1.is_empty() && !body(node, "url").is_empty() {
            known.insert(id(node, "identifier"), driver);
        }
    }
    let mut list = Vec::new();
    let class = "net.sourceforge.squirrel_sql.client.gui.db.SQLAlias";
    for node in beans(aliases.root_element(), class) {
        let node = aliases.get_node(node)?;
        let Some((driver, class)) = known.get(&id(node, "driverIdentifier")) else {
            continue;
        };
        list.push(Found {
            name: body(node, "name").to_owned(),
            driver: driver.clone(),
            left: (class != "org.postgresql.Driver").then_some(Left::Database),
            user: body(node, "userName").to_owned(),
            url: body(node, "url").to_owned(),
            password: secret(body(node, "password")),
            ..Found::default()
        });
    }
    Some(list)
}

/// The `connections.xml` of MySQL Workbench. It holds only MySQL connections, so they are listed
/// and left for the stage of that database.
fn workbench(text: &str) -> Option<Vec<Found>> {
    let document = Document::parse(text).ok()?;
    let list = elements(document.root_element()).next()?;
    let keyed = |node: Node<'_, '_>, key: &str| {
        let found = elements(node).find(|n| n.attribute("key") == Some(key));
        found.map(|n| n.id())
    };
    let value = |node: Node<'_, '_>, key: &str| {
        let found = keyed(node, key).and_then(|id| document.get_node(id));
        found.and_then(|n| n.text()).unwrap_or_default().to_owned()
    };
    let found = elements(list).map(|node| {
        let parameters = keyed(node, "parameterValues").and_then(|id| document.get_node(id));
        let of = |key: &str| parameters.map_or_else(String::new, |p| value(p, key));
        Found {
            name: value(node, "name"),
            driver: "MySQL".to_owned(),
            left: Some(Left::Database),
            host: of("hostName"),
            port: of("port"),
            user: of("userName"),
            ..Found::default()
        }
    });
    Some(found.collect())
}
