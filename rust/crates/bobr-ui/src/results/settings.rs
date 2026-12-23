//! The filter settings of a result, as the dialog of DBeaver: which columns are shown, how the
//! loaded rows are ordered and a condition per column. Also the hints of the condition field.

use bobr_data::Value;
use gpui_kit::component::input::InputState;
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, Window};

use crate::i18n::tr;

/// How many hints are offered at once.
const HINTS: usize = 8;
const KEYWORDS: [&str; 7] = ["AND", "OR", "NOT", "IS NULL", "LIKE", "IN", "BETWEEN"];

pub(super) struct Column {
    pub name: String,
    pub shown: bool,
    /// Descending or not; `None` when the column does not order the rows.
    pub order: Option<bool>,
    pub condition: Entity<InputState>,
}

/// The settings of one set of columns. They stay when the same columns are read again.
pub(super) struct Settings {
    pub columns: Vec<Column>,
    pub open: bool,
}

impl Settings {
    pub fn new<T: 'static>(names: &[String], window: &mut Window, cx: &mut Context<T>) -> Self {
        let columns = names
            .iter()
            .map(|name| Column {
                name: name.clone(),
                shown: true,
                order: None,
                condition: cx
                    .new(|cx| InputState::new(window, cx).placeholder(tr("results.settings.hint"))),
            })
            .collect();
        Self {
            columns,
            open: false,
        }
    }

    pub fn is_for(&self, names: &[String]) -> bool {
        self.columns.iter().map(|column| &column.name).eq(names)
    }
}

/// The SQL condition of the columns which have one; empty for none. A text which does not begin
/// with an operator is a value the column equals.
pub fn condition(columns: &[(&str, &str)]) -> String {
    let parts: Vec<String> = columns
        .iter()
        .filter(|(_, text)| !text.trim().is_empty())
        .map(|(name, text)| {
            let text = text.trim();
            let first = text
                .split([' ', '('])
                .next()
                .unwrap_or_default()
                .to_ascii_uppercase();
            let operator = text.starts_with(['=', '<', '>', '!', '~'])
                || ["IS", "LIKE", "ILIKE", "IN", "BETWEEN", "NOT"].contains(&first.as_str());
            let equals = if operator { "" } else { "= " };
            // the closing bracket on its own line, so that a comment does not eat it
            format!("(\"{}\" {equals}{text}\n)", name.replace('"', "\"\""))
        })
        .collect();
    parts.join(" AND ")
}

/// The condition which keeps the rows with this value of the column, or with `exclude` all
/// others. `None` for a value which has no text to compare with.
pub fn value_condition(name: &str, value: &Value, exclude: bool) -> Option<String> {
    let name = name.replace('"', "\"\"");
    let test = match value {
        Value::Null if exclude => "IS NOT NULL".to_owned(),
        Value::Null => "IS NULL".to_owned(),
        Value::Bytes(_) => return None,
        value => {
            let operator = if exclude { "IS DISTINCT FROM" } else { "=" };
            format!("{operator} '{}'", value.text()?.replace('\'', "''"))
        }
    };
    Some(format!("(\"{name}\" {test})"))
}

/// What may follow the last word of `text`: columns and keywords which begin with it. Each hint
/// is the word to show and the whole text after it is taken.
pub fn hints(text: &str, columns: &[String]) -> Vec<(String, String)> {
    // inside a text constant a word is data
    if text.matches('\'').count() % 2 == 1 {
        return Vec::new();
    }
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let start = text
        .char_indices()
        .rev()
        .take_while(|(_, c)| word(*c))
        .last()
        .map_or(text.len(), |(at, _)| at);
    let (before, typed) = text.split_at(start);
    if typed.is_empty() {
        return Vec::new();
    }
    let lower = typed.to_lowercase();
    let columns = columns.iter().map(|name| {
        // a name which SQL would read as another one is quoted
        let plain = name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            && !name.starts_with(|c: char| c.is_ascii_digit());
        let written = if plain {
            name.clone()
        } else {
            format!("\"{}\"", name.replace('"', "\"\""))
        };
        (name.as_str(), written)
    });
    let keywords = KEYWORDS.map(|word| (word, word.to_owned()));
    columns
        .chain(keywords)
        .filter(|(name, _)| name.to_lowercase().starts_with(&lower) && *name != typed)
        .take(HINTS)
        .map(|(name, written)| (name.to_owned(), format!("{before}{written} ")))
        .collect()
}
