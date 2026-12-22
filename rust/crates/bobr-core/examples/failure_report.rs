//! Reads the text of a driver failure from stdin and prints the report that Bobr would log.

use std::io::{Error as IoError, Read, stdin};

use bobr_core::{Error, ErrorCode};

fn main() -> Result<(), IoError> {
    let mut driver_message = String::new();
    stdin().read_to_string(&mut driver_message)?;
    let cause = IoError::other(driver_message.trim_end());
    let error = Error::new(ErrorCode::Database, "Cannot connect").with_cause(&cause);
    println!("{}", error.report());
    Ok(())
}
