//! Lifecycle of the demonstration extension: `cargo run --locked -p bobr-extensions --example demo`.

mod extension;

use bobr_core::Error;
use bobr_extensions::{ConnectionInfo, Host, Permission, Registry, Secret};
use extension::Demo;

struct SampleHost;

impl Host for SampleHost {
    fn connection(&self) -> Option<ConnectionInfo> {
        Some(ConnectionInfo {
            name: "Sample".into(),
            driver: "sqlite".into(),
        })
    }

    fn secret(&self, _extension_id: &str, _key: &str) -> Option<Secret> {
        None
    }
}

fn main() -> Result<(), Error> {
    const COMMAND: &str = "bobr.demo.describe_connection";
    let mut registry = Registry::new();
    let id = registry.install(Box::new(Demo { version: "1.0" }))?;
    registry.enable(&id)?;

    if let Err(error) = registry.run_command(COMMAND, &SampleHost) {
        println!("{}", error.report());
    }
    registry.grant(&id, Permission::Connection)?;
    println!("{}", registry.run_command(COMMAND, &SampleHost)?);

    let columns = ["id".to_owned(), "name".to_owned()];
    let mut rows = [Ok(vec![Some("1".into()), None])].into_iter();
    let mut out = Vec::new();
    registry.export("bobr.demo.tsv", &SampleHost, &columns, &mut rows, &mut out)?;
    print!("{}", String::from_utf8_lossy(&out));

    registry.update(Box::new(Demo { version: "2.0" }))?;
    println!("{}", registry.run_command(COMMAND, &SampleHost)?);
    registry.disable(&id)?;
    if let Err(error) = registry.run_command(COMMAND, &SampleHost) {
        println!("{}", error.report());
    }
    registry.uninstall(&id)
}
