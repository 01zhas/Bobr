//! A demonstration extension with one command and one exporter. It uses only the public API.

use std::io::Write;
use std::sync::Arc;

use bobr_core::{Error, ErrorCode};
use bobr_extensions::{
    API_VERSION, Command, Context, Contribution, Exporter, Extension, Manifest, Permission, Row,
};

pub struct Demo {
    pub version: &'static str,
}

impl Extension for Demo {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: "bobr.demo".into(),
            version: self.version.into(),
            api: API_VERSION,
            permissions: vec![Permission::Connection],
        }
    }

    fn contributions(&self) -> Vec<Contribution> {
        vec![
            Contribution::Command(Arc::new(DescribeConnection)),
            Contribution::Exporter(Arc::new(Tsv)),
        ]
    }
}

struct DescribeConnection;

impl Command for DescribeConnection {
    fn id(&self) -> &str {
        "bobr.demo.describe_connection"
    }

    fn run(&self, context: &Context) -> Result<String, Error> {
        Ok(match context.connection()? {
            Some(connection) => format!("{} ({})", connection.name, connection.driver),
            None => "No connection".into(),
        })
    }
}

/// Tab separated values. Tabs and line breaks inside of a value become spaces.
struct Tsv;

impl Exporter for Tsv {
    fn id(&self) -> &str {
        "bobr.demo.tsv"
    }

    fn file_extension(&self) -> &str {
        "tsv"
    }

    fn export(
        &self,
        _context: &Context,
        columns: &[String],
        rows: &mut dyn Iterator<Item = Result<Row, Error>>,
        out: &mut dyn Write,
    ) -> Result<(), Error> {
        write_row(out, columns.iter().map(String::as_str))?;
        for row in rows {
            write_row(out, row?.iter().map(|v| v.as_deref().unwrap_or("")))?;
        }
        Ok(())
    }
}

fn write_row<'a>(out: &mut dyn Write, values: impl Iterator<Item = &'a str>) -> Result<(), Error> {
    let line: Vec<String> = values.map(|v| v.replace(['\t', '\r', '\n'], " ")).collect();
    writeln!(out, "{}", line.join("\t")).map_err(|error| {
        Error::new(ErrorCode::Internal, "Cannot write the export").with_cause(&error)
    })
}
