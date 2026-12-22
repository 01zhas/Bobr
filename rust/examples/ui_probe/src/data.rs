//! Synthetic result set read page by page, the way a driver returns rows.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

pub const ROWS: usize = 100_000;
pub const PAGE: usize = 200;
/// Pages kept in memory. More than a tall window and its buffer need.
const MAX_PAGES: usize = 16;

pub const COLUMNS: [&str; 6] = ["id", "customer", "city", "amount", "created", "note"];

/// `None` is SQL NULL.
pub type Row = [Option<String>; COLUMNS.len()];

/// The row `index`, the same as `reference/data.sql` creates with `id = index + 1`.
pub fn row(index: usize) -> Row {
    let i = index + 1;
    let city = ["Алматы", "Астана", "Berlin", "東京", "São Paulo"][i % 5];
    let cents = i * 37 % 100_000;
    [
        Some(i.to_string()),
        Some(format!("Клиент {i}")),
        Some(city.into()),
        Some(format!("{}.{:02}", cents / 100, cents % 100)),
        Some(format!(
            "2026-{:02}-{:02} {:02}:{:02}:00",
            i % 12 + 1,
            i % 28 + 1,
            i % 24,
            i % 60
        )),
        match i {
            _ if i.is_multiple_of(7) => None,
            _ if i.is_multiple_of(11) => Some(String::new()),
            _ => Some(format!("Заметка № {i}")),
        },
    ]
}

pub fn page(number: usize) -> Vec<Row> {
    (number * PAGE..ROWS.min((number + 1) * PAGE))
        .map(row)
        .collect()
}

/// Loaded pages. The caller loads what `request` returns and passes it to `store`.
#[derive(Default)]
pub struct Pages {
    loaded: BTreeMap<usize, Vec<Row>>,
    pending: BTreeSet<usize>,
}

impl Pages {
    pub fn get(&self, index: usize) -> Option<&Row> {
        self.loaded.get(&(index / PAGE))?.get(index % PAGE)
    }

    /// Pages that `rows` need and nobody has asked for yet.
    pub fn request(&mut self, rows: Range<usize>) -> Vec<usize> {
        if rows.is_empty() {
            return Vec::new();
        }
        (rows.start / PAGE..=(rows.end - 1) / PAGE)
            .filter(|page| !self.loaded.contains_key(page) && self.pending.insert(*page))
            .collect()
    }

    /// Keeps the pages closest to `visible`, the first row on screen now.
    pub fn store(&mut self, number: usize, rows: Vec<Row>, visible: usize) {
        self.pending.remove(&number);
        self.loaded.insert(number, rows);
        while self.loaded.len() > MAX_PAGES {
            let current = visible / PAGE;
            let farthest = *self
                .loaded
                .keys()
                .max_by_key(|page| page.abs_diff(current))
                .expect("not empty");
            self.loaded.remove(&farthest);
        }
    }

    pub fn len(&self) -> usize {
        self.loaded.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_keep_null_and_empty_string_apart() {
        assert_eq!(row(6)[5], None);
        assert_eq!(row(10)[5].as_deref(), Some(""));
        assert_eq!(row(0)[1].as_deref(), Some("Клиент 1"));
        assert_eq!(row(2)[2].as_deref(), Some("東京"));
        assert_eq!(page(ROWS / PAGE - 1).last(), Some(&row(ROWS - 1)));
    }

    #[test]
    fn a_page_is_requested_once_and_memory_stays_bounded() {
        let mut pages = Pages::default();
        assert_eq!(pages.request(190..210), [0, 1]);
        assert!(pages.request(0..400).is_empty());
        assert!(pages.request(5..5).is_empty());
        for number in 0..ROWS / PAGE {
            pages.store(number, page(number), number * PAGE);
        }
        assert_eq!(pages.len(), MAX_PAGES);
        assert!(pages.get(0).is_none());
        assert_eq!(pages.get(ROWS - 1), Some(&row(ROWS - 1)));
        assert_eq!(pages.request(0..10), [0]);
    }
}
