//! What settings must not hold.

use crate::{Error, ErrorCode};

const SECRET_KEYS: [&str; 8] = [
    "password",
    "passwd",
    "pwd",
    "secret",
    "token",
    "passphrase",
    "apikey",
    "privatekey",
];

/// Refuses a setting that carries a secret. The message names neither the key nor the value:
/// either may be what the user mistyped.
pub(super) fn check(key: &str, value: &str) -> Result<(), Error> {
    if secret_key(key) || secret_in(value) {
        return Err(Error::new(
            ErrorCode::InvalidArgument,
            "Passwords, keys and tokens are not settings: they belong to the credential store",
        ));
    }
    Ok(())
}

fn secret_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase().replace(['-', '_', '.'], "");
    SECRET_KEYS.iter().any(|word| key.contains(word))
}

/// Finds `user:password@host` in an address, `password=...` in its parameters and the
/// `user/password@host` form of Oracle.
fn secret_in(value: &str) -> bool {
    let userinfo = value.split("//").skip(1).any(|rest| {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        authority
            .rsplit_once('@')
            .is_some_and(|(user, _)| user.contains(':'))
    });
    let parameter = value.split(['?', '&', ';', ' ', ',', '(']).any(|part| {
        part.split_once('=')
            .is_some_and(|(key, value)| !value.is_empty() && secret_key(key))
    });
    let oracle = value
        .strip_prefix("jdbc:oracle:")
        .and_then(|rest| rest.split_once(':'))
        .and_then(|(_, rest)| rest.split_once('@'))
        .is_some_and(|(user, _)| user.contains('/'));
    userinfo || parameter || oracle
}
