//! Connection addresses from the templates of the driver declarations, such as
//! `jdbc:postgresql://{host}[:{port}]/[{database}]` (`DatabaseURL.generateUrlByTemplate`).

use std::collections::BTreeMap;

use bobr_core::{Error, ErrorCode};

fn invalid(message: String) -> Error {
    Error::new(ErrorCode::InvalidArgument, message)
}

/// Fills `{name}` from `values`. A part in `[...]` is left out when one of its values is missing
/// or empty; outside such a part a missing value is an error.
pub(crate) fn expand(template: &str, values: &BTreeMap<&str, &str>) -> Result<String, Error> {
    // The text of each open part and whether it is still complete.
    let mut parts = vec![(String::new(), true)];
    let mut chars = template.chars();
    while let Some(c) = chars.next() {
        match c {
            '[' => parts.push((String::new(), true)),
            ']' if parts.len() > 1 => {
                let (text, complete) = parts.pop().expect("an open part");
                if complete {
                    parts.last_mut().expect("the address").0.push_str(&text);
                }
            }
            '{' => {
                let name: String = chars.by_ref().take_while(|&c| c != '}').collect();
                // An address ends up in logs and history.
                if name == "password" {
                    return Err(invalid(
                        "A password cannot be part of an address".to_owned(),
                    ));
                }
                let part = parts.last_mut().expect("the address");
                match values.get(name.as_str()).filter(|value| !value.is_empty()) {
                    Some(value) => part.0.push_str(value),
                    None => part.1 = false,
                }
                if !part.1 && parts.len() == 1 {
                    return Err(invalid(format!("The connection needs a value for {name}")));
                }
            }
            c => parts.last_mut().expect("the address").0.push(c),
        }
    }
    if parts.len() != 1 {
        return Err(invalid("The address template is broken".to_owned()));
    }
    Ok(parts.remove(0).0)
}

/// One sequence of literals and parameters: a template with each optional part taken or not.
#[derive(Clone)]
enum Token<'a> {
    Char(char),
    Name(&'a str),
}

fn variants(template: &str) -> Vec<Vec<Token<'_>>> {
    // The variants of each open part, the ones with more optional parts first.
    let mut open: Vec<Vec<Vec<Token<'_>>>> = vec![vec![Vec::new()]];
    let mut rest = template;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        let tokens = match c {
            '[' => {
                open.push(vec![Vec::new()]);
                continue;
            }
            ']' if open.len() > 1 => {
                let mut part = open.pop().expect("an open part");
                part.push(Vec::new());
                part
            }
            '{' => {
                let (name, after) = rest.split_once('}').unwrap_or((rest, ""));
                rest = after;
                vec![vec![Token::Name(name)]]
            }
            c => vec![vec![Token::Char(c)]],
        };
        let last = open.last_mut().expect("the address");
        *last = last
            .iter()
            .flat_map(|head| tokens.iter().map(|tail| [&head[..], &tail[..]].concat()))
            .collect();
    }
    open.swap_remove(0)
}

/// What the address holds at the parameters of the tokens, `None` when it does not fit them.
fn matches<'a>(tokens: &[Token<'a>], address: &str) -> Option<Vec<(&'a str, String)>> {
    let Some((token, tokens)) = tokens.split_first() else {
        return address.is_empty().then(Vec::new);
    };
    match *token {
        Token::Char(c) => matches(tokens, address.strip_prefix(c)?),
        Token::Name(name) => {
            // the characters of `DatabaseURL.getPropertyRegex`; a path may hold any
            let path = name == "folder" || name == "file";
            let fits = |c: char| path || c.is_ascii_alphanumeric() || "_-.~".contains(c);
            let longest = address.find(|c| !fits(c)).unwrap_or(address.len());
            let ends = (1..=longest)
                .rev()
                .filter(|&end| address.is_char_boundary(end));
            ends.into_iter().find_map(|end| {
                let mut found = matches(tokens, &address[end..])?;
                found.push((name, address[..end].to_owned()));
                Some(found)
            })
        }
    }
}

/// The parts of an address which was typed, by the template of a driver: the reverse of the
/// expansion (`DatabaseURL.extractConfigurationFromUrl`). `None` when it is not of this form.
pub fn recognize(template: &str, address: &str) -> Option<BTreeMap<String, String>> {
    let found = variants(template)
        .iter()
        .find_map(|tokens| matches(tokens, address))?;
    Some(
        found
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const POSTGRESQL: &str = "jdbc:postgresql://{host}[:{port}]/[{database}]";

    fn values<'a>(pairs: &[(&'a str, &'a str)]) -> BTreeMap<&'a str, &'a str> {
        pairs.iter().copied().collect()
    }

    #[test]
    fn leaves_out_optional_parts_without_values() {
        let full = values(&[("host", "db"), ("port", "5433"), ("database", "app")]);
        assert_eq!(
            expand(POSTGRESQL, &full).unwrap(),
            "jdbc:postgresql://db:5433/app"
        );
        let host = values(&[("host", "db"), ("port", "")]);
        assert_eq!(expand(POSTGRESQL, &host).unwrap(), "jdbc:postgresql://db/");
        let nested = "x://{host}[;a={user}[;b={database}]]";
        assert_eq!(expand(nested, &values(&[("host", "h")])).unwrap(), "x://h");
        assert_eq!(
            expand(nested, &values(&[("host", "h"), ("user", "u")])).unwrap(),
            "x://h;a=u"
        );
    }

    #[test]
    fn reads_the_parts_of_a_typed_address() {
        let parts = recognize(POSTGRESQL, "jdbc:postgresql://db-1.local:5433/app").unwrap();
        assert_eq!(parts["host"], "db-1.local");
        assert_eq!(parts["port"], "5433");
        assert_eq!(parts["database"], "app");
        let parts = recognize(POSTGRESQL, "jdbc:postgresql://db/").unwrap();
        assert_eq!(parts.keys().collect::<Vec<_>>(), ["host"]);
        for other in [
            "jdbc:postgresql://db",
            "jdbc:postgresql://user:p@db/app",
            "jdbc:mysql://db/app",
        ] {
            assert!(recognize(POSTGRESQL, other).is_none(), "{other}");
        }
        let file = recognize("jdbc:sqlite:{file}", "jdbc:sqlite:/tmp/a b.db").unwrap();
        assert_eq!(file["file"], "/tmp/a b.db");
    }

    #[test]
    fn refuses_a_missing_value_and_a_password() {
        assert!(expand(POSTGRESQL, &values(&[])).is_err());
        assert!(expand("x://{user}:{password}@h", &values(&[("password", "p")])).is_err());
        assert!(expand("x://[{host}", &values(&[("host", "h")])).is_err());
    }
}
