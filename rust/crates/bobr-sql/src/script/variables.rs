//! The variables of `@set`, and `${name}` in the parameters of commands.

use std::collections::BTreeMap;

/// Replaced `${}` in one text: a value that names itself must end.
const MAX_REPLACEMENTS: usize = 100;

#[derive(Clone, Debug, Default)]
pub struct Variables {
    values: BTreeMap<String, String>,
    /// Properties of the connection, such as `host` and `database`; `@set` does not change them.
    pub connection: BTreeMap<String, String>,
}

/// As DBeaver: a quoted name keeps its case, any other is the same in every case.
fn normalized(name: &str) -> String {
    match name.strip_prefix('"').and_then(|n| n.strip_suffix('"')) {
        Some(quoted) => quoted.to_owned(),
        None => name.to_uppercase(),
    }
}

/// The length of the variable name at the start of `text`, quoted or not.
fn name_length(text: &str) -> usize {
    if let Some(rest) = text.strip_prefix('"') {
        rest.find('"').map_or(0, |end| end + 2)
    } else {
        text.find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(text.len())
    }
}

impl Variables {
    pub fn set(&mut self, name: &str, value: &str) {
        self.values.insert(normalized(name), value.to_owned());
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.values
            .get(&normalized(name))
            .or_else(|| self.connection.get(&name.to_ascii_lowercase()))
            .map(String::as_str)
    }

    /// `@set name = value`.
    pub(super) fn set_command(&mut self, parameter: &str) -> Result<(), String> {
        const SYNTAX: &str = "Expected syntax:\n@set varName = value or expression";
        let parameter = parameter.trim_start();
        let (name, rest) = parameter.split_at(name_length(parameter));
        if name.is_empty() {
            return Err(format!("Missing variable name. {SYNTAX}"));
        }
        let Some((between, value)) = rest.split_once('=') else {
            return Err(format!("Bad set syntax. {SYNTAX}"));
        };
        if !between.trim().is_empty() {
            return Err(format!(
                "Unexpected characters {} after the variable name {name}. {SYNTAX}",
                between.trim()
            ));
        }
        let value = self.replace(value.trim());
        self.set(name, &value);
        Ok(())
    }

    /// `@unset name`.
    pub(super) fn unset_command(&mut self, parameter: &str) -> Result<(), String> {
        let name = parameter.trim();
        if name.is_empty() || name_length(name) != name.len() {
            return Err("Invalid Unset command. Expected syntax:\n@unset varName".into());
        }
        self.values.remove(&normalized(name));
        Ok(())
    }

    /// `GeneralUtils.replaceVariables`: `${name}` and `${name:default}`. An unknown name without
    /// a default stays.
    pub fn replace(&self, text: &str) -> String {
        let mut text = text.to_owned();
        let mut from = 0;
        let mut left = MAX_REPLACEMENTS;
        while let Some(start) = text[from..].find("${").map(|i| from + i) {
            let body = &text[start + 2..];
            let name_end = body
                .find(|c: char| !(c.is_ascii_alphanumeric() || "_.-".contains(c)))
                .unwrap_or(body.len());
            let name = &body[..name_end];
            let after = &body[name_end..];
            let (default, length) = if after.starts_with('}') {
                (None, Some(name_end + 3))
            } else if let Some(rest) = after.strip_prefix(':')
                && let Some(close) = rest.find(['$', '{', '}'])
                && close > 0
                && rest[close..].starts_with('}')
            {
                (Some(&rest[..close]), Some(name_end + close + 4))
            } else {
                (None, None)
            };
            let value = self.get(&name.to_uppercase()).or(default);
            match (value, length) {
                (Some(value), Some(length)) if !name.is_empty() && left > 0 => {
                    let value = value.to_owned();
                    text.replace_range(start..start + length, &value);
                    left -= 1;
                    // The value may name further variables.
                    from = 0;
                }
                _ => from = start + 2,
            }
        }
        text
    }
}
