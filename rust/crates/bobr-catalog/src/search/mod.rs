//! Global search of objects by name, fragment, path and kind, over what the catalog has read.
//!
//! The index never asks a database. The caller feeds it every listing it gets from the
//! [`Catalog`](crate::Catalog) with [`Index::apply`], forgets with [`Index::remove`] what it
//! invalidates, and may load in the background what [`Index::unlisted`] names.
//!
//! A search reads every name. On 100 000 objects that takes milliseconds
//! (`experiments/object-search`), so there is no second structure to keep in step.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

use crate::{Answer, ConnectionId, Key, Object, ObjectKind, Request, Segment};

/// Where a hit leads. It stays the same when the index is read again, and objects with the same
/// name in two schemas have different targets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub connection: ConnectionId,
    /// From the top of the connection down to the object itself.
    pub path: Vec<Segment>,
}

/// Best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rank {
    Exact,
    Prefix,
    /// Starts after `_`, `$`, `.`, `-` or a space.
    Word,
    Substring,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub target: Target,
    pub rank: Rank,
    /// The matched part of the name, counted in characters.
    pub highlight: Range<usize>,
}

/// Why a part of a connection may be missing from the results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GapReason {
    /// The listing stopped early.
    Partial,
    /// The database refused to list.
    Denied,
    /// A database or schema whose content was never listed.
    NotListed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gap {
    pub connection: ConnectionId,
    /// The container of what is missing.
    pub path: Vec<Segment>,
    pub reason: GapReason,
}

#[derive(Debug, Default)]
pub struct Found {
    /// The best hits, at most the limit of the search.
    pub hits: Vec<Hit>,
    /// All matches, also those beyond the limit.
    pub total: usize,
}

struct Entry {
    kind: ObjectKind,
    name: Box<str>,
    /// The name in lower case, only when it differs.
    folded: Option<Box<str>>,
}

impl Entry {
    fn new(kind: ObjectKind, name: &str) -> Self {
        let folded = fold(name);
        Self {
            kind,
            name: name.into(),
            folded: (folded != name).then(|| folded.into()),
        }
    }

    fn folded(&self) -> &str {
        self.folded.as_deref().unwrap_or(&self.name)
    }
}

#[derive(Default)]
struct Container {
    entries: Vec<Entry>,
    /// Kinds which were listed, with what kept a listing from being whole.
    listed: HashMap<ObjectKind, Option<GapReason>>,
}

/// The names of the objects of all connections, each under its container.
#[derive(Default)]
pub struct Index {
    connections: HashMap<ConnectionId, HashMap<Vec<Segment>, Container>>,
}

/// One character becomes one character, so that positions in the folded name are positions in
/// the name.
fn fold(text: &str) -> String {
    text.chars()
        .map(|c| c.to_lowercase().next().unwrap_or(c))
        .collect()
}

fn matched(folded: &str, needle: &str) -> Option<(Rank, usize)> {
    let at = folded.find(needle)?;
    let word = |at: usize| folded[..at].ends_with(['_', '$', '.', '-', ' ']);
    let rank = if at == 0 && folded.len() == needle.len() {
        (Rank::Exact, at)
    } else if at == 0 {
        (Rank::Prefix, at)
    } else if let Some((at, _)) = folded.match_indices(needle).find(|(at, _)| word(*at)) {
        (Rank::Word, at)
    } else {
        (Rank::Substring, at)
    };
    Some(rank)
}

/// Whether the parts occur, in order, in the names of the path.
fn under(path: &[String], parts: &[&str]) -> bool {
    let mut names = path.iter();
    parts
        .iter()
        .all(|part| names.any(|name| name.contains(part)))
}

struct Candidate<'a> {
    rank: Rank,
    at: usize,
    entry: &'a Entry,
    connection: ConnectionId,
    path: &'a [Segment],
}

impl Candidate<'_> {
    fn order(&self, other: &Self) -> std::cmp::Ordering {
        let key = |c: &Self| (c.rank, c.entry.name.len(), c.connection.0);
        key(self)
            .cmp(&key(other))
            .then_with(|| self.entry.folded().cmp(other.entry.folded()))
            .then_with(|| self.entry.name.cmp(&other.entry.name))
            .then_with(|| {
                let names = |c: &Self| c.path.iter().map(|s| &*s.name);
                names(self).cmp(names(other))
            })
    }
}

impl Index {
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes the answer of the catalog for a key. A complete list replaces what was known of
    /// that kind there, so that what the session can no longer see is gone. A failed or stale
    /// answer changes nothing.
    pub fn apply(&mut self, key: &Key, answer: &Answer) {
        match (&key.request, answer) {
            (Request::List(kind), Answer::Complete(objects)) => {
                self.replace(key, *kind, objects, None);
            }
            (Request::List(kind), Answer::Partial(objects)) => {
                self.add(key, *kind, objects);
            }
            (Request::List(kind), Answer::Denied(_)) => {
                self.replace(key, *kind, &[], Some(GapReason::Denied));
            }
            (Request::Named(kind, name), Answer::Complete(objects) | Answer::Partial(objects)) => {
                if objects.is_empty() {
                    let mut path = key.path.clone();
                    path.push(Segment::new(*kind, name.clone()));
                    self.remove(key.connection, &path);
                } else {
                    let container = self.container(key);
                    for object in objects {
                        let known = container
                            .entries
                            .iter()
                            .any(|e| e.kind == object.kind && e.name == object.name);
                        if !known {
                            container
                                .entries
                                .push(Entry::new(object.kind, &object.name));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn container(&mut self, key: &Key) -> &mut Container {
        self.connections
            .entry(key.connection)
            .or_default()
            .entry(key.path.clone())
            .or_default()
    }

    fn add(&mut self, key: &Key, kind: ObjectKind, objects: &[Object]) {
        let container = self.container(key);
        let known: BTreeSet<&str> = container
            .entries
            .iter()
            .filter(|e| e.kind == kind)
            .map(|e| &*e.name)
            .collect();
        let new: Vec<Entry> = objects
            .iter()
            .filter(|o| !known.contains(&*o.name))
            .map(|o| Entry::new(kind, &o.name))
            .collect();
        drop(known);
        container.entries.extend(new);
        container.listed.insert(kind, Some(GapReason::Partial));
    }

    fn replace(&mut self, key: &Key, kind: ObjectKind, objects: &[Object], gap: Option<GapReason>) {
        let kept: BTreeSet<&str> = objects.iter().map(|o| &*o.name).collect();
        let container = self.container(key);
        let gone: Vec<Box<str>> = container
            .entries
            .iter()
            .filter(|e| e.kind == kind && !kept.contains(&*e.name))
            .map(|e| e.name.clone())
            .collect();
        container.entries.retain(|e| e.kind != kind);
        container
            .entries
            .extend(objects.iter().map(|o| Entry::new(kind, &o.name)));
        container.listed.insert(kind, gap);
        if gone.is_empty() {
            return;
        }
        // one pass for all of them, however many are gone
        let gone: BTreeSet<&str> = gone.iter().map(|name| &**name).collect();
        if let Some(containers) = self.connections.get_mut(&key.connection) {
            let depth = key.path.len();
            containers.retain(|path, _| {
                !path.starts_with(&key.path)
                    || path
                        .get(depth)
                        .is_none_or(|s| s.kind != kind || !gone.contains(&*s.name))
            });
        }
    }

    fn remove_below(&mut self, connection: ConnectionId, path: &[Segment]) {
        if let Some(containers) = self.connections.get_mut(&connection) {
            containers.retain(|parent, _| !parent.starts_with(path));
        }
    }

    /// Forgets the object at `path` and everything below it. An empty path forgets the whole
    /// connection: disconnect or a change of role.
    pub fn remove(&mut self, connection: ConnectionId, path: &[Segment]) {
        let Some((last, parent)) = path.split_last() else {
            self.connections.remove(&connection);
            return;
        };
        if let Some(container) = self
            .connections
            .get_mut(&connection)
            .and_then(|c| c.get_mut(parent))
        {
            container
                .entries
                .retain(|e| e.kind != last.kind || e.name != last.name);
        }
        self.remove_below(connection, path);
    }

    /// The best `limit` objects whose name has `query`, without regard to case. With dots, as in
    /// `sales.rep`, the last part is for the name and the parts before it for the path, unless
    /// the name has the whole text. An empty `kinds` means all kinds.
    pub fn search(&self, query: &str, kinds: &[ObjectKind], limit: usize) -> Found {
        let whole = fold(query.trim());
        if whole.is_empty() {
            return Found::default();
        }
        let mut parts: Vec<&str> = whole.split('.').filter(|p| !p.is_empty()).collect();
        let last = if parts.len() > 1 { parts.pop() } else { None };
        let mut candidates = Vec::new();
        for (&connection, containers) in &self.connections {
            for (path, container) in containers {
                let by_path = last.is_some() && {
                    let names: Vec<String> = path.iter().map(|s| fold(&s.name)).collect();
                    under(&names, &parts)
                };
                for entry in &container.entries {
                    if !kinds.is_empty() && !kinds.contains(&entry.kind) {
                        continue;
                    }
                    let found = matched(entry.folded(), &whole).map(|m| (m, whole.len()));
                    let found = found.or_else(|| {
                        let last = last.filter(|_| by_path)?;
                        matched(entry.folded(), last).map(|m| (m, last.len()))
                    });
                    if let Some(((rank, at), length)) = found {
                        let start = entry.folded()[..at].chars().count();
                        let length = entry.folded()[at..at + length].chars().count();
                        candidates.push((
                            Candidate {
                                rank,
                                at: start,
                                entry,
                                connection,
                                path,
                            },
                            length,
                        ));
                    }
                }
            }
        }
        let total = candidates.len();
        if limit < total {
            candidates.select_nth_unstable_by(limit, |a, b| a.0.order(&b.0));
            candidates.truncate(limit);
        }
        candidates.sort_unstable_by(|a, b| a.0.order(&b.0));
        let hits = candidates
            .into_iter()
            .map(|(c, length)| {
                let mut path = c.path.to_vec();
                path.push(Segment::new(c.entry.kind, c.entry.name.clone()));
                Hit {
                    target: Target {
                        connection: c.connection,
                        path,
                    },
                    rank: c.rank,
                    highlight: c.at..c.at + length,
                }
            })
            .collect();
        Found { hits, total }
    }

    /// Where the results may be incomplete. A connection of which nothing was read is not known
    /// here.
    pub fn gaps(&self) -> Vec<Gap> {
        let mut gaps = Vec::new();
        for (&connection, containers) in &self.connections {
            for (path, container) in containers {
                for reason in container.listed.values().flatten() {
                    gaps.push(Gap {
                        connection,
                        path: path.clone(),
                        reason: *reason,
                    });
                }
            }
        }
        for (connection, path) in self.unlisted(usize::MAX) {
            gaps.push(Gap {
                connection,
                path,
                reason: GapReason::NotListed,
            });
        }
        gaps
    }

    /// Up to `limit` databases and schemas with nothing listed under them: what a background
    /// job may load next, a few at a time.
    pub fn unlisted(&self, limit: usize) -> Vec<(ConnectionId, Vec<Segment>)> {
        let mut unlisted = Vec::new();
        for (&connection, containers) in &self.connections {
            for (path, container) in containers {
                for entry in &container.entries {
                    if !matches!(entry.kind, ObjectKind::Database | ObjectKind::Schema) {
                        continue;
                    }
                    let mut below = path.clone();
                    below.push(Segment::new(entry.kind, entry.name.clone()));
                    let listed = containers.get(&below).is_some_and(|c| !c.listed.is_empty());
                    if !listed && unlisted.len() < limit {
                        unlisted.push((connection, below));
                    }
                }
            }
        }
        unlisted
    }
}
