//! Which keywords the LSM grammar of DBeaver allows after the words before the cursor.
//!
//! `grammar.tsv` is the parser network (ATN) of `SQLStandardParser`, written by the Java recorder
//! `SQLKeywordGrammarRecorder`. An Earley parser runs the words over it; from where it stands, the
//! reserved words which may follow are collected as `LSMInspections.collectFollowingTerms` of Java
//! does: rules which read names are not entered, and a finished rule returns to every place from
//! which its caller calls it.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;

use sqlparser::tokenizer::Token;

const DATA: &str = include_str!("grammar.tsv");
/// The rule of the start state, which no rule calls.
const TOP: u16 = u16::MAX;
/// The origin of a rule which was entered while collecting the words.
const AHEAD: u32 = u32::MAX;
/// Longer statements are not predicted: the parse grows with the square of an ambiguity.
const LIMIT: usize = 2000;

enum Edge {
    Skip(u32),
    Call {
        start: u32,
        follow: u32,
        rule: u16,
    },
    Match {
        target: u32,
        tokens: Vec<(u16, u16)>,
        negated: bool,
    },
}

struct Network {
    edges: Vec<Vec<Edge>>,
    start: u32,
    /// The rules whose words are names.
    names: HashSet<u16>,
    /// Tokens by their symbolic names and literals.
    words: HashMap<&'static str, u16>,
    literals: HashMap<&'static str, u16>,
    reserved: HashMap<u16, &'static str>,
    /// Where a rule may return to inside a caller.
    follows: HashMap<(u16, u16), Vec<u32>>,
    /// The states a rule ends in have no edges of their own.
    stops: HashSet<u32>,
}

fn network() -> &'static Network {
    static NETWORK: OnceLock<Network> = OnceLock::new();
    NETWORK.get_or_init(load)
}

fn load() -> Network {
    let mut network = Network {
        edges: Vec::new(),
        start: 0,
        names: HashSet::new(),
        words: HashMap::new(),
        literals: HashMap::new(),
        reserved: HashMap::new(),
        follows: HashMap::new(),
        stops: HashSet::new(),
    };
    let number = |field: &str| field.parse::<u32>().unwrap_or_default();
    let ranges = |fields: &[&str]| {
        fields
            .iter()
            .filter_map(|range| range.split_once('-'))
            .map(|(from, to)| (number(from) as u16, number(to) as u16))
            .collect()
    };
    let push = |edges: &mut Vec<Vec<Edge>>, state: u32, edge: Edge| {
        if edges.len() <= state as usize {
            edges.resize_with(state as usize + 1, Vec::new);
        }
        edges[state as usize].push(edge);
    };
    for line in DATA.lines() {
        let fields: Vec<&'static str> = line.split('\t').collect();
        match fields[..] {
            ["token", id, symbol, literal, reserved] => {
                let id = number(id) as u16;
                network.words.insert(symbol, id);
                if !literal.is_empty() {
                    network.literals.insert(literal.trim_matches('\''), id);
                }
                if reserved == "1" {
                    network.reserved.insert(id, symbol);
                }
            }
            ["name", rule] => {
                network.names.insert(number(rule) as u16);
            }
            ["start", state] => network.start = number(state),
            ["skip", from, to] => push(&mut network.edges, number(from), Edge::Skip(number(to))),
            ["rule", from, start, follow, rule] => push(
                &mut network.edges,
                number(from),
                Edge::Call {
                    start: number(start),
                    follow: number(follow),
                    rule: number(rule) as u16,
                },
            ),
            [kind @ ("match" | "any"), from, to, ..] => push(
                &mut network.edges,
                number(from),
                Edge::Match {
                    target: number(to),
                    tokens: ranges(&fields[3..]),
                    negated: kind == "any",
                },
            ),
            _ => {}
        }
    }
    // Which rule each state belongs to, to know where a finished rule may return.
    let mut owner: HashMap<u32, u16> = HashMap::new();
    let mut open = vec![(network.start, TOP)];
    while let Some((state, rule)) = open.pop() {
        if owner.insert(state, rule).is_some() {
            continue;
        }
        let edges = network
            .edges
            .get(state as usize)
            .map_or(&[][..], Vec::as_slice);
        if edges.is_empty() {
            network.stops.insert(state);
        }
        for edge in edges {
            match *edge {
                Edge::Skip(target) | Edge::Match { target, .. } => open.push((target, rule)),
                Edge::Call {
                    start,
                    follow,
                    rule: called,
                } => {
                    open.push((start, called));
                    open.push((follow, rule));
                    let follows = network.follows.entry((called, rule)).or_default();
                    if !follows.contains(&follow) {
                        follows.push(follow);
                    }
                }
            }
        }
    }
    // The end of a rule has no edges here: Java's edges back to the callers are left out.
    network
}

fn matches(tokens: &[(u16, u16)], negated: bool, token: u16) -> bool {
    tokens
        .iter()
        .any(|&(from, to)| (from..=to).contains(&token))
        != negated
}

/// The token of the grammar for a word of the text; `None` when the grammar has no such token.
fn token(network: &Network, token: &Token) -> Option<u16> {
    let named = |name: &str| network.words.get(name).copied();
    match token {
        Token::Word(word) => match word.quote_style {
            Some('[') => named("DelimitedIdentifier"),
            Some(_) => named("Quotted"),
            // Words which are no keywords are lexed as identifiers.
            None => named(&word.value.to_uppercase()).or_else(|| named("Identifier")),
        },
        Token::Number(number, _) => {
            if number.contains(['e', 'E']) {
                named("ApproximateNumericLiteral")
            } else if number.contains('.') {
                named("DecimalLiteral")
            } else {
                named("UnsignedInteger")
            }
        }
        Token::SingleQuotedString(_) | Token::EscapedStringLiteral(_) => {
            named("StringLiteralContent")
        }
        Token::Placeholder(mark) if mark == "?" => named("QuestionMark"),
        Token::Neq => named("NotEqualsOperator"),
        Token::Placeholder(_) => named("Identifier"),
        other => network.literals.get(other.to_string().as_str()).copied(),
    }
}

/// A state, the rule it is in and the position where that rule started.
type Item = (u32, u16, u32);
/// Who waits for a rule which started at a position: where to go on, in which rule.
type Waiting = HashMap<(u16, u32), Vec<Item>>;

/// Everything reachable from `seeds` without reading a token.
fn closure(network: &Network, at: u32, seeds: Vec<Item>, waiting: &mut Waiting) -> Vec<Item> {
    let mut seen: HashSet<Item> = seeds.iter().copied().collect();
    let mut items = seeds;
    let mut finished: HashSet<u16> = HashSet::new();
    let mut next = 0;
    while next < items.len() {
        let (state, rule, origin) = items[next];
        next += 1;
        let mut add = |items: &mut Vec<Item>, item: Item| {
            if seen.insert(item) {
                items.push(item);
            }
        };
        if network.stops.contains(&state) {
            if origin == at {
                finished.insert(rule);
            }
            for item in waiting.get(&(rule, origin)).cloned().unwrap_or_default() {
                add(&mut items, item);
            }
            continue;
        }
        for edge in network.edges.get(state as usize).into_iter().flatten() {
            match *edge {
                Edge::Skip(target) => add(&mut items, (target, rule, origin)),
                Edge::Call {
                    start,
                    follow,
                    rule: called,
                } => {
                    let back = (follow, rule, origin);
                    let callers = waiting.entry((called, at)).or_default();
                    if !callers.contains(&back) {
                        callers.push(back);
                    }
                    add(&mut items, (start, called, at));
                    // The called rule may already have matched nothing.
                    if finished.contains(&called) {
                        add(&mut items, back);
                    }
                }
                Edge::Match { .. } => {}
            }
        }
    }
    items
}

pub(super) struct Prediction {
    /// The reserved words which may come next, in upper case.
    pub words: BTreeSet<&'static str>,
    /// Whether a column may stand here, and with it a function.
    pub column: bool,
}

/// The rule which reads a reference to a column.
fn column_rule() -> u16 {
    static RULE: OnceLock<u16> = OnceLock::new();
    *RULE.get_or_init(|| {
        DATA.lines()
            .filter_map(|line| line.strip_prefix("name\t"))
            .nth(1)
            .and_then(|rule| rule.parse().ok())
            .unwrap_or_default()
    })
}

/// What may follow `tokens`; `None` when the grammar does not accept them.
pub(super) fn predict(tokens: &[Token]) -> Option<Prediction> {
    if tokens.is_empty() || tokens.len() > LIMIT {
        return None;
    }
    let network = network();
    let mut waiting = Waiting::new();
    let mut items = closure(network, 0, vec![(network.start, TOP, 0)], &mut waiting);
    let mut scanned = Vec::new();
    for (position, word) in tokens.iter().enumerate() {
        let id = token(network, word)?;
        scanned = items
            .iter()
            .flat_map(|&(state, rule, origin)| {
                network
                    .edges
                    .get(state as usize)
                    .into_iter()
                    .flatten()
                    .filter_map(move |edge| match edge {
                        Edge::Match {
                            target,
                            tokens,
                            negated,
                        } if matches(tokens, *negated, id) => Some((*target, rule, origin)),
                        _ => None,
                    })
            })
            .collect::<Vec<Item>>();
        scanned.sort_unstable();
        scanned.dedup();
        if scanned.is_empty() {
            return None;
        }
        let at = position as u32 + 1;
        items = closure(network, at, scanned.clone(), &mut waiting);
    }

    let mut prediction = Prediction {
        words: BTreeSet::new(),
        column: false,
    };
    let column = column_rule();
    // The callers of the rules entered from here on, and which of those rules have finished.
    let mut ahead: HashMap<u16, Vec<u16>> = HashMap::new();
    let mut finished: HashSet<u16> = HashSet::new();
    let mut seen = HashSet::new();
    let mut open = scanned;
    while let Some((state, rule, origin)) = open.pop() {
        if !seen.insert((state, rule, origin)) {
            continue;
        }
        let returns = |caller: u16| {
            let states = network.follows.get(&(rule, caller));
            states.into_iter().flatten().copied()
        };
        if network.stops.contains(&state) {
            if origin == AHEAD {
                finished.insert(rule);
                for &caller in ahead.get(&rule).into_iter().flatten() {
                    open.extend(returns(caller).map(|follow| (follow, caller, AHEAD)));
                }
            } else {
                for &(_, caller, origin) in waiting.get(&(rule, origin)).into_iter().flatten() {
                    open.extend(returns(caller).map(|follow| (follow, caller, origin)));
                }
            }
            continue;
        }
        for edge in network.edges.get(state as usize).into_iter().flatten() {
            match edge {
                Edge::Skip(target) => open.push((*target, rule, origin)),
                Edge::Call {
                    start,
                    rule: called,
                    ..
                } => {
                    prediction.column |= *called == column;
                    if network.names.contains(called) {
                        continue;
                    }
                    let callers = ahead.entry(*called).or_default();
                    if !callers.contains(&rule) {
                        callers.push(rule);
                        if finished.contains(called) {
                            let states = network.follows.get(&(*called, rule));
                            let states = states.into_iter().flatten();
                            open.extend(states.map(|&follow| (follow, rule, AHEAD)));
                        }
                    }
                    open.push((*start, *called, AHEAD));
                }
                Edge::Match {
                    tokens, negated, ..
                } => {
                    if !negated {
                        for &(from, to) in tokens {
                            let words = (from..=to).filter_map(|id| network.reserved.get(&id));
                            prediction.words.extend(words);
                        }
                    }
                }
            }
        }
    }
    Some(prediction)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::{Grammar, tokenize};

    fn words(sql: &str) -> Option<BTreeSet<&'static str>> {
        let tokens: Vec<Token> = tokenize(Grammar::Generic, sql)
            .0
            .into_iter()
            .map(|lexeme| lexeme.token)
            .collect();
        predict(&tokens).map(|prediction| prediction.words)
    }

    /// Prints how the words differ from those Java predicts for the same beginnings.
    #[test]
    fn against_java() {
        let mut same = 0;
        let mut all = 0;
        for line in include_str!("../../tests/fixtures/java-keywords.tsv").lines() {
            let (sql, expected) = line.split_once('\t').expect("two columns");
            let expected: BTreeSet<&str> = expected.split_whitespace().collect();
            let found = words(sql);
            all += 1;
            let Some(found) = found else {
                println!("{sql:?}: not parsed, Java {}", expected.len());
                continue;
            };
            let missing: Vec<_> = expected.difference(&found).collect();
            let extra: Vec<_> = found.difference(&expected).collect();
            if missing.is_empty() && extra.is_empty() {
                same += 1;
            } else {
                println!("{sql:?}: missing {missing:?} extra {extra:?}");
            }
        }
        println!("{same} of {all} the same");
        // A change which moves away from Java has to say so.
        assert!(same >= 26, "{same}");
    }
}
