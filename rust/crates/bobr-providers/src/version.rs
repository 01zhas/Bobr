//! Order of Maven versions, for the choice of a driver version. Ported from `ComparableVersion`
//! of the registry, which is Maven's own. Only ASCII digits are read as numbers.

use std::cmp::Ordering;

const QUALIFIERS: [&str; 7] = ["alpha", "beta", "milestone", "rc", "snapshot", "", "sp"];
const RELEASE: &str = "5";

#[derive(Debug)]
enum Item {
    /// Digits without leading zeros; zero is empty.
    Number(String),
    Word(String),
    List(Vec<Item>),
}

/// A version as it compares: `1.0.0`, `1` and `1.ga` are equal, `1-rc1` comes before `1`.
#[derive(Debug)]
pub struct Version(Vec<Item>);

impl Version {
    pub fn parse(text: &str) -> Self {
        let text = text.to_lowercase();
        // The open lists; each one is the last item of the list before it.
        let mut lists = vec![Vec::new()];
        let mut digits = false;
        let mut start = 0;
        let push = |lists: &mut Vec<Vec<Item>>, item| {
            if let Some(list) = lists.last_mut() {
                list.push(item);
            }
        };
        for (at, c) in text.char_indices() {
            match c {
                '.' | '-' => {
                    let item = if at == start {
                        number("")
                    } else {
                        part(digits, &text[start..at])
                    };
                    push(&mut lists, item);
                    start = at + 1;
                    if c == '-' {
                        lists.push(Vec::new());
                    }
                }
                _ if c.is_ascii_digit() => {
                    if !digits && at > start {
                        push(&mut lists, word(&text[start..at], true));
                        start = at;
                        lists.push(Vec::new());
                    }
                    digits = true;
                }
                _ => {
                    if digits && at > start {
                        push(&mut lists, part(true, &text[start..at]));
                        start = at;
                        lists.push(Vec::new());
                    }
                    digits = false;
                }
            }
        }
        if text.len() > start {
            push(&mut lists, part(digits, &text[start..]));
        }
        let mut list = lists.pop().unwrap_or_default();
        normalize(&mut list);
        while let Some(mut parent) = lists.pop() {
            parent.push(Item::List(list));
            normalize(&mut parent);
            list = parent;
        }
        Self(list)
    }
}

fn part(digits: bool, text: &str) -> Item {
    if digits {
        number(text)
    } else {
        word(text, false)
    }
}

fn number(digits: &str) -> Item {
    Item::Number(digits.trim_start_matches('0').to_owned())
}

fn word(text: &str, before_digit: bool) -> Item {
    let text = match text {
        "a" if before_digit => "alpha",
        "b" if before_digit => "beta",
        "m" if before_digit => "milestone",
        "ga" | "final" => "",
        "cr" => "rc",
        other => other,
    };
    Item::Word(text.to_owned())
}

/// Known qualifiers in their order, then the others by the alphabet.
fn rank(word: &str) -> String {
    match QUALIFIERS.iter().position(|known| *known == word) {
        Some(at) => at.to_string(),
        None => format!("{}-{word}", QUALIFIERS.len()),
    }
}

/// Drops the trailing zeros, release words and empty lists.
fn normalize(list: &mut Vec<Item>) {
    for at in (0..list.len()).rev() {
        let nothing = match &list[at] {
            Item::Number(digits) => digits.is_empty(),
            Item::Word(word) => rank(word) == RELEASE,
            Item::List(items) => items.is_empty(),
        };
        if nothing {
            list.remove(at);
        } else if !matches!(list[at], Item::List(_)) {
            break;
        }
    }
}

/// An item against nothing, where the other version is shorter.
fn against_end(item: &Item) -> Ordering {
    match item {
        Item::Number(digits) if digits.is_empty() => Ordering::Equal,
        Item::Number(_) => Ordering::Greater,
        Item::Word(word) => rank(word).as_str().cmp(RELEASE),
        Item::List(items) => items.first().map_or(Ordering::Equal, against_end),
    }
}

fn compare(left: &Item, right: &Item) -> Ordering {
    match (left, right) {
        (Item::Number(a), Item::Number(b)) => a.len().cmp(&b.len()).then_with(|| a.cmp(b)),
        (Item::Number(_), _) => Ordering::Greater,
        (_, Item::Number(_)) => Ordering::Less,
        (Item::Word(a), Item::Word(b)) => rank(a).cmp(&rank(b)),
        (Item::Word(_), Item::List(_)) => Ordering::Less,
        (Item::List(_), Item::Word(_)) => Ordering::Greater,
        (Item::List(a), Item::List(b)) => compare_lists(a, b),
    }
}

fn compare_lists(left: &[Item], right: &[Item]) -> Ordering {
    (0..left.len().max(right.len()))
        .map(|at| match (left.get(at), right.get(at)) {
            (Some(a), Some(b)) => compare(a, b),
            (Some(a), None) => against_end(a),
            (None, Some(b)) => against_end(b).reverse(),
            (None, None) => Ordering::Equal,
        })
        .find(|order| *order != Ordering::Equal)
        .unwrap_or(Ordering::Equal)
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        compare_lists(&self.0, &other.0)
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Version {}
