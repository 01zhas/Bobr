//! The cache: one load per key at a time, a byte limit, invalidation by path.

use std::collections::{BTreeMap, HashMap};
use std::mem::{size_of, take};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bobr_core::{Error, ErrorCode};

use crate::{Answer, ConnectionId, Key, Segment};

/// Shared by all readers of metadata; clones use the same cache.
#[derive(Clone)]
pub struct Catalog(Arc<Mutex<State>>);

struct State {
    limit: usize,
    bytes: usize,
    clock: u64,
    ready: HashMap<Arc<Key>, Entry>,
    /// Ready keys by last use, oldest first.
    used: BTreeMap<u64, Arc<Key>>,
    loading: HashMap<Arc<Key>, Arc<Flight>>,
    generations: HashMap<ConnectionId, u64>,
}

struct Entry {
    answer: Arc<Answer>,
    bytes: usize,
    used: u64,
}

#[derive(Default)]
struct Flight {
    answer: Mutex<Option<Arc<Answer>>>,
    done: Condvar,
}

impl Flight {
    /// The first answer wins: a late load cannot replace `Stale`.
    fn settle(&self, answer: Arc<Answer>) {
        lock(&self.answer).get_or_insert(answer);
        self.done.notify_all();
    }
}

// No caller code runs under these locks, so a poisoned one still holds consistent data.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One reader's interest in a key. Dropping it cancels only this reader.
pub struct Ticket(Arc<Flight>);

impl Ticket {
    pub fn get(&self) -> Option<Arc<Answer>> {
        lock(&self.0.answer).clone()
    }

    /// Waits up to `timeout`. A reader that can be canceled calls this in a loop.
    pub fn wait(&self, timeout: Duration) -> Option<Arc<Answer>> {
        let answer = lock(&self.0.answer);
        let (answer, _) = self
            .0
            .done
            .wait_timeout_while(answer, timeout, |answer| answer.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        answer.clone()
    }
}

/// The duty to read one key from the database. Dropping it unfinished fails the readers.
pub struct Load {
    catalog: Catalog,
    key: Arc<Key>,
    flight: Arc<Flight>,
}

impl Load {
    pub fn key(&self) -> &Key {
        &self.key
    }

    pub fn finish(self, answer: Answer) {
        self.settle(answer);
    }

    fn settle(&self, answer: Answer) {
        let answer = Arc::new(answer);
        {
            let mut state = lock(&self.catalog.0);
            // An invalidation removed this load: its answer is out of date.
            if !state
                .loading
                .get(&self.key)
                .is_some_and(|flight| Arc::ptr_eq(flight, &self.flight))
            {
                return;
            }
            state.loading.remove(&self.key);
            if matches!(*answer, Answer::Complete(_) | Answer::Denied(_)) {
                state.store(Arc::clone(&self.key), Arc::clone(&answer));
            }
        }
        self.flight.settle(answer);
    }
}

impl Drop for Load {
    fn drop(&mut self) {
        // After `finish` the key is no longer loading, and this changes nothing.
        if lock(&self.flight.answer).is_none() {
            self.settle(Answer::Failed(Error::new(
                ErrorCode::Internal,
                "Metadata load was abandoned",
            )));
        }
    }
}

impl State {
    fn store(&mut self, key: Arc<Key>, answer: Arc<Answer>) {
        // The key is shared by both maps; the constant covers their slots.
        let bytes = key.bytes() + answer.bytes() + 2 * size_of::<Entry>();
        if bytes > self.limit {
            return;
        }
        self.clock += 1;
        self.bytes += bytes;
        self.used.insert(self.clock, Arc::clone(&key));
        self.ready.insert(
            key,
            Entry {
                answer,
                bytes,
                used: self.clock,
            },
        );
        while self.bytes > self.limit {
            let Some((_, oldest)) = self.used.pop_first() else {
                break;
            };
            if let Some(entry) = self.ready.remove(&oldest) {
                self.bytes -= entry.bytes;
            }
        }
    }

    fn touch(&mut self, key: &Key) -> Option<Arc<Answer>> {
        let entry = self.ready.get_mut(key)?;
        let shared = self.used.remove(&entry.used)?;
        self.clock += 1;
        entry.used = self.clock;
        self.used.insert(self.clock, shared);
        Some(Arc::clone(&entry.answer))
    }
}

impl Catalog {
    /// `limit` bounds the estimated bytes of cached answers. Loads in progress do not count.
    pub fn new(limit: usize) -> Self {
        Self(Arc::new(Mutex::new(State {
            limit,
            bytes: 0,
            clock: 0,
            ready: HashMap::new(),
            used: BTreeMap::new(),
            loading: HashMap::new(),
            generations: HashMap::new(),
        })))
    }

    /// Asks for a key. A returned [`Load`] means that nobody is reading it yet and the caller
    /// must do it, preferably not on the thread that waits for the ticket.
    pub fn request(&self, key: Key) -> (Ticket, Option<Load>) {
        let mut state = lock(&self.0);
        if let Some(answer) = state.touch(&key) {
            let flight = Flight::default();
            flight.settle(answer);
            return (Ticket(Arc::new(flight)), None);
        }
        if let Some(flight) = state.loading.get(&key) {
            return (Ticket(Arc::clone(flight)), None);
        }
        let key = Arc::new(key);
        let flight = Arc::new(Flight::default());
        state.loading.insert(Arc::clone(&key), Arc::clone(&flight));
        let load = Load {
            catalog: self.clone(),
            key,
            flight: Arc::clone(&flight),
        };
        (Ticket(flight), Some(load))
    }

    /// Forgets the object at `path`, everything below it, and its parent's lists and lookups of
    /// the same kind, for every access context. Use it for a refresh and after DDL.
    /// An empty path forgets the whole connection: reconnect, role change, close.
    pub fn invalidate(&self, connection: ConnectionId, path: &[Segment]) {
        let affected = |key: &Key| {
            key.connection == connection
                && (key.path.starts_with(path)
                    || path.split_last().is_some_and(|(last, parent)| {
                        // Lookups of siblings too: a rename can end a remembered absence.
                        key.path == parent && key.request.kind() == last.kind
                    }))
        };
        let stale: Vec<Arc<Flight>> = {
            let mut state = lock(&self.0);
            *state.generations.entry(connection).or_default() += 1;
            let mut freed = 0;
            let mut removed = Vec::new();
            state.ready.retain(|key, entry| {
                let keep = !affected(key);
                if !keep {
                    freed += entry.bytes;
                    removed.push(entry.used);
                }
                keep
            });
            state.bytes -= freed;
            for used in removed {
                state.used.remove(&used);
            }
            let loading = take(&mut state.loading);
            let (stale, kept): (HashMap<_, _>, HashMap<_, _>) =
                loading.into_iter().partition(|(key, _)| affected(key));
            state.loading = kept;
            stale.into_values().collect()
        };
        for flight in stale {
            flight.settle(Arc::new(Answer::Stale));
        }
    }

    /// Grows with every invalidation of the connection. A reader that built something from the
    /// catalog, such as the query model of an editor, rebuilds it when this changes.
    pub fn generation(&self, connection: ConnectionId) -> u64 {
        lock(&self.0)
            .generations
            .get(&connection)
            .copied()
            .unwrap_or(0)
    }

    pub fn cached_bytes(&self) -> usize {
        lock(&self.0).bytes
    }
}
