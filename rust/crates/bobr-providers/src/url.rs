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
    fn refuses_a_missing_value_and_a_password() {
        assert!(expand(POSTGRESQL, &values(&[])).is_err());
        assert!(expand("x://{user}:{password}@h", &values(&[("password", "p")])).is_err());
        assert!(expand("x://[{host}", &values(&[("host", "h")])).is_err());
    }
}
