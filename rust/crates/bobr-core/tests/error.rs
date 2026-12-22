use std::error::Error as StdError;
use std::io;

use bobr_core::{Error, ErrorCode};

const URL: &str = "jdbc:postgresql://db.example.com:5432/app?user=app&password=s3cret";

#[test]
fn keeps_code_and_causes_without_the_connection_string() {
    let refused = io::Error::new(
        io::ErrorKind::ConnectionRefused,
        format!("refused by {URL}"),
    );
    let driver = Error::new(ErrorCode::Internal, format!("driver failed for {URL}"));
    let driver = driver.with_cause(&refused);
    let error = Error::new(ErrorCode::Database, format!("Cannot connect to {URL}"));
    let error = error.with_cause(&driver);

    assert_eq!(error.code(), ErrorCode::Database);
    assert_eq!(
        error.report(),
        "database: Cannot connect to [REDACTED]\n\
         caused by: driver failed for [REDACTED]\n\
         caused by: refused by [REDACTED]"
    );
    assert_eq!(
        error.source().unwrap().to_string(),
        "driver failed for [REDACTED]"
    );
    let debug = format!("{error:?}");
    assert!(!debug.contains("db.example.com") && !debug.contains("s3cret"));
}
