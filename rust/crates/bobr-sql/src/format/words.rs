//! The words of each dialect that the formatter treats specially.
//!
//! `data/format.tsv` is written by the Java classes (`SQLFormatterCorpusRecorder`).

use std::collections::HashSet;
use std::sync::OnceLock;

use crate::profile::{CharSet, unescape};

#[derive(Default)]
pub(super) struct Words {
    name: String,
    /// Words the Java dialect classifies as keywords, in upper case. Types and functions are not.
    pub keywords: HashSet<String>,
    pub functions: HashSet<String>,
    /// A name may start with a digit.
    pub digit_start: bool,
    pub identifier_part: CharSet,
    pub quoted_part: CharSet,
}

pub(super) fn words(dialect: &str) -> &'static Words {
    static WORDS: OnceLock<Vec<Words>> = OnceLock::new();
    WORDS
        .get_or_init(|| parse(include_str!("../../data/format.tsv")))
        .iter()
        .find(|words| words.name == dialect)
        .expect("every dialect has its words")
}

fn parse(data: &str) -> Vec<Words> {
    let mut all: Vec<Words> = Vec::new();
    for line in data.lines() {
        let (key, value) = line.split_once('\t').unwrap_or((line, ""));
        if key == "dialect" {
            all.push(Words {
                name: value.to_owned(),
                ..Words::default()
            });
            continue;
        }
        let words = all.last_mut().expect("dialect line first");
        match key {
            "keyword" => drop(words.keywords.insert(unescape(value).to_uppercase())),
            "function" => drop(words.functions.insert(unescape(value))),
            "digit_start" => words.digit_start = true,
            "identifier_part" => words.identifier_part = CharSet::parse(value),
            "quoted_part" => words.quoted_part = CharSet::parse(value),
            other => panic!("unknown format key {other}"),
        }
    }
    all
}
