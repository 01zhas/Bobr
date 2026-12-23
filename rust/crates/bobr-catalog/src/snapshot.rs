//! What is cached and under which key.

use std::mem::size_of;
use std::sync::Arc;

use bobr_core::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ConnectionId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ObjectKind {
    /// A catalog in JDBC terms.
    Database,
    Schema,
    Table,
    View,
    Column,
    Key,
    Index,
    Partition,
    Procedure,
    DataType,
    Sequence,
    Trigger,
    Role,
    Tablespace,
    Extension,
    EventTrigger,
    ForeignWrapper,
    ForeignServer,
    Publication,
    Subscription,
    /// One process which is connected to the server.
    ServerSession,
    Lock,
    Policy,
    Rule,
    /// An object which needs the one above it.
    Dependency,
    /// A foreign key of another table which points at the one above it.
    Reference,
    ForeignTable,
    Aggregate,
    /// One right which a role has on one object.
    Privilege,
}

/// One step of the path to an object.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Segment {
    pub kind: ObjectKind,
    /// Exactly as the database returned it: names are case-sensitive here.
    pub name: Box<str>,
}

impl Segment {
    pub fn new(kind: ObjectKind, name: impl Into<Box<str>>) -> Self {
        Self {
            kind,
            name: name.into(),
        }
    }
}

/// What is read under a path.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Request {
    /// All children of one kind.
    List(ObjectKind),
    /// One child by name. An empty answer remembers that there is no such object.
    Named(ObjectKind, Box<str>),
}

impl Request {
    pub(crate) fn kind(&self) -> ObjectKind {
        match self {
            Self::List(kind) | Self::Named(kind, _) => *kind,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Key {
    pub connection: ConnectionId,
    /// Everything that changes what the database lets this session see, such as the role.
    /// The search path does not belong here: paths are fully qualified.
    pub access: Arc<str>,
    pub path: Vec<Segment>,
    pub request: Request,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Object {
    pub kind: ObjectKind,
    pub name: Box<str>,
    /// Properties of the provider, such as the type of a column, in the provider's order.
    pub properties: Vec<(Box<str>, Box<str>)>,
}

/// The result of a load. A refusal, an empty list and a partial list stay different.
#[derive(Debug)]
pub enum Answer {
    /// Everything the session may see; cached, even when empty.
    Complete(Vec<Object>),
    /// The load stopped early. Not cached, so the next request reads again.
    Partial(Vec<Object>),
    /// The database refused; cached until a refresh.
    Denied(Error),
    /// The load failed. Not cached.
    Failed(Error),
    /// The key was invalidated while loading. Request it again.
    Stale,
}

// The allocator's header and rounding, per allocation.
const ALLOCATION: usize = 16;

fn text(value: &str) -> usize {
    value.len() + ALLOCATION
}

impl Key {
    pub(crate) fn bytes(&self) -> usize {
        let path: usize = self
            .path
            .iter()
            .map(|segment| size_of::<Segment>() + text(&segment.name))
            .sum();
        let name = match &self.request {
            Request::List(_) => 0,
            Request::Named(_, name) => text(name),
        };
        size_of::<Self>() + path + name + text(&self.access)
    }
}

impl Answer {
    /// Estimate of the heap this answer holds.
    pub(crate) fn bytes(&self) -> usize {
        let objects = match self {
            Self::Complete(objects) | Self::Partial(objects) => objects,
            Self::Denied(error) | Self::Failed(error) => return text(&error.report()),
            Self::Stale => return 0,
        };
        objects
            .iter()
            .map(|object| {
                let properties: usize = object
                    .properties
                    .iter()
                    .map(|(name, value)| {
                        size_of::<(Box<str>, Box<str>)>() + text(name) + text(value)
                    })
                    .sum();
                size_of::<Object>() + text(&object.name) + properties
            })
            .sum::<usize>()
            + size_of::<Self>()
            + ALLOCATION
    }
}
