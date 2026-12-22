//! A list with a gap: the formatter inserts and removes tokens at a position that only moves
//! forward or a little back, where a plain vector would shift the whole tail every time.

use std::ops::{Index, IndexMut};

pub(super) struct GapList<T> {
    front: Vec<T>,
    /// The part after the gap, last element first.
    back: Vec<T>,
}

impl<T> GapList<T> {
    pub fn new(items: Vec<T>) -> Self {
        GapList {
            front: items,
            back: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.front.len() + self.back.len()
    }

    fn move_gap(&mut self, at: usize) {
        while self.front.len() > at {
            let item = self.front.pop().expect("front is longer");
            self.back.push(item);
        }
        while self.front.len() < at {
            let item = self.back.pop().expect("index in range");
            self.front.push(item);
        }
    }

    pub fn insert(&mut self, at: usize, item: T) {
        self.move_gap(at);
        self.front.push(item);
    }

    pub fn remove(&mut self, at: usize) -> T {
        self.move_gap(at);
        self.back.pop().expect("index in range")
    }

    pub fn into_vec(mut self) -> Vec<T> {
        self.front.extend(self.back.into_iter().rev());
        self.front
    }
}

impl<T> Index<usize> for GapList<T> {
    type Output = T;

    fn index(&self, at: usize) -> &T {
        match at.checked_sub(self.front.len()) {
            None => &self.front[at],
            Some(after) => &self.back[self.back.len() - 1 - after],
        }
    }
}

impl<T> IndexMut<usize> for GapList<T> {
    fn index_mut(&mut self, at: usize) -> &mut T {
        match at.checked_sub(self.front.len()) {
            None => &mut self.front[at],
            Some(after) => {
                let last = self.back.len() - 1;
                &mut self.back[last - after]
            }
        }
    }
}
