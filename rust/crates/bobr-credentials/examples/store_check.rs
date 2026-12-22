//! Writes a test secret to the real store of this system, reads it back and deletes it.
//! Run it by hand: `cargo run -p bobr-credentials --example store_check`.

use bobr_core::credentials::Secret;

fn main() {
    let store = bobr_credentials::system_store();
    let account = format!("store-check-{}/password", std::process::id());
    let secret = Secret::new("bobr-store-check");
    if store.set(&account, &secret).is_err() {
        println!("unavailable: passwords will be asked again");
        return;
    }
    let read = store.get(&account);
    let deleted = store.delete(&account);
    assert_eq!(read, Ok(Some(secret)));
    assert_eq!(deleted, Ok(()));
    assert_eq!(store.get(&account), Ok(None));
    println!("saved, read and deleted");
}
