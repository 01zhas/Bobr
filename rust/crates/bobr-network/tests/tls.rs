use std::path::PathBuf;

use bobr_core::credentials::Secret;
use bobr_network::tls::{Tls, Verify, postgresql_properties};

fn tls(verify: Verify) -> Tls {
    Tls {
        verify,
        root_certificate: Some(PathBuf::from("/certs/root.crt")),
        client: Some(("/certs/me.crt".into(), "/certs/me.pk8".into())),
        key_password: Some(Secret::new("s3cretMARKER")),
    }
}

fn names(verify: Verify, tunneled: bool) -> Vec<String> {
    postgresql_properties(&tls(verify), tunneled)
        .unwrap()
        .iter()
        .map(|(name, value)| match *name {
            "sslmode" => value.expose().to_owned(),
            name => name.to_owned(),
        })
        .collect()
}

#[test]
fn checks_are_passed_on_and_never_weakened() {
    let all = ["sslrootcert", "sslcert", "sslkey", "sslpassword"];
    assert_eq!(names(Verify::Disable, false), ["disable"]);
    for (verify, mode) in [
        (Verify::Require, "require"),
        (Verify::VerifyCa, "verify-ca"),
        (Verify::VerifyFull, "verify-full"),
    ] {
        assert_eq!(names(verify, false), [&[mode][..], &all[..]].concat());
    }
    assert!(postgresql_properties(&tls(Verify::VerifyFull), true).is_err());
    assert_eq!(names(Verify::VerifyCa, true)[0], "verify-ca");
    let properties = postgresql_properties(&tls(Verify::VerifyFull), false).unwrap();
    assert!(!format!("{properties:?}").contains("s3cretMARKER"));
}
