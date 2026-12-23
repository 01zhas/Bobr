//! The text formats against the text of the Java exporters: an empty table and rows with a nested
//! value, quotes, Unicode and NULL. The SQL export runs against PostgreSQL in `database.rs`.

use std::collections::BTreeMap;

use bobr_core::Error;
use bobr_data::{DateTime, LobSource, Value};
use bobr_transfer::Column;
use bobr_transfer::csv::{Encoding, UTF_8};
use bobr_transfer::formats::{Context, Kind, create};

struct NoLobs;

impl LobSource for NoLobs {
    fn read(&mut self, _: u64, _: u64, _: &mut [u8]) -> Result<usize, Error> {
        Ok(0)
    }
}

fn columns() -> Vec<Column> {
    ["id", "Note", "list", "gone"]
        .map(|name| Column { name: name.into() })
        .into()
}

fn rows() -> Vec<Vec<Value>> {
    vec![
        vec![
            Value::Int(1),
            Value::Text("a \"b\" 'c' <d&> |é\n".into()),
            Value::Array(vec![Value::Array(vec![Value::Int(2)]), Value::Null]),
            Value::Null,
        ],
        vec![
            Value::Double(f64::NAN),
            Value::Text(String::new()),
            Value::Bytes(vec![0, 255]),
            Value::Null,
        ],
    ]
}

fn context() -> Context {
    Context {
        schema: Some("public".into()),
        table: "t x".into(),
        ..Context::default()
    }
}

fn write_as(
    kind: Kind,
    properties: &[(&str, &str)],
    context: Context,
    rows: &[Vec<Value>],
) -> String {
    let properties: BTreeMap<String, String> = properties
        .iter()
        .map(|(id, value)| ((*id).to_owned(), (*value).to_owned()))
        .collect();
    let mut format = create(kind, &properties, context).unwrap();
    let columns = columns();
    let mut out = Vec::new();
    format.header(&columns, &mut out).unwrap();
    for row in rows {
        format.row(&columns, row, &mut NoLobs, &mut out).unwrap();
    }
    format.footer(&columns, &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

fn text(kind: Kind, properties: &[(&str, &str)]) -> String {
    write_as(kind, properties, context(), &rows())
}

fn empty(kind: Kind) -> String {
    write_as(kind, &[], context(), &[])
}

#[test]
fn every_format_is_found_by_its_id() {
    for kind in Kind::ALL {
        assert_eq!(Kind::from_id(kind.id()), Some(kind));
    }
    let wrong = BTreeMap::from([("keywordCase".to_owned(), "mixed".to_owned())]);
    assert!(create(Kind::Sql, &wrong, context()).is_err());
}

#[test]
fn json_reads_back() {
    let found: serde_json::Value = serde_json::from_str(&text(Kind::Json, &[])).unwrap();
    let rows = &found["t x"];
    assert_eq!(rows[0]["id"], 1);
    assert_eq!(rows[0]["Note"], "a \"b\" 'c' <d&> |é\n");
    assert_eq!(rows[0]["list"], "{'{'2'}',''}");
    assert!(rows[0]["gone"].is_null());
    assert_eq!(rows[1]["id"], "NaN");
    assert_eq!(rows[1]["Note"], "");
    let empty: serde_json::Value = serde_json::from_str(&empty(Kind::Json)).unwrap();
    assert_eq!(empty["t x"], serde_json::json!([]));
}

#[test]
fn json_columns_and_dates() {
    let context = Context {
        table: "t".into(),
        json_columns: vec![1],
        ..Context::default()
    };
    let at = "2024-01-02T03:04:05.5".parse_timestamp();
    let row = vec![
        at.clone(),
        Value::Text("{\"a\":[1]}".into()),
        Value::TimestampTz {
            local: match at {
                Value::Timestamp(local) => local,
                _ => unreachable!(),
            },
            offset: bobr_data::UtcOffset::new(5 * 3600).unwrap(),
            zone: None,
        },
        Value::Null,
    ];
    let out = write_as(
        Kind::Json,
        &[("exportJsonValues", "json"), ("printTableName", "false")],
        context,
        &[row],
    );
    let found: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(found[0]["id"], "2024-01-02T03:04:05.500");
    assert_eq!(found[0]["Note"]["a"][0], 1);
    assert_eq!(found[0]["list"], "2024-01-01T22:04:05.500Z");
}

trait ParseTimestamp {
    fn parse_timestamp(&self) -> Value;
}

impl ParseTimestamp for str {
    fn parse_timestamp(&self) -> Value {
        let value = bobr_data::Pattern::new("yyyy-MM-dd'T'HH:mm:ss.S")
            .unwrap()
            .parse(self)
            .unwrap();
        assert!(matches!(value, Value::Timestamp(DateTime { .. })));
        value
    }
}

#[test]
fn xml_and_dbunit() {
    assert_eq!(
        text(Kind::Xml, &[("includeDoctype", "true")]),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE t_x [\n  <!ELEMENT t_x (DATA_RECORD*)>\n  \
         <!ELEMENT DATA_RECORD (id?,Note?,list?,gone?)+>\n  <!ELEMENT id (#PCDATA)>\n  \
         <!ELEMENT Note (#PCDATA)>\n  <!ELEMENT list (#PCDATA)>\n  \
         <!ELEMENT gone (#PCDATA)>\n]>\n<t_x>\n  <DATA_RECORD>\n    <id>1</id>\n    \
         <Note>a &quot;b&quot; &#39;c&#39; &lt;d&amp;&gt; |é\n</Note>\n    \
         <list>{&#39;{&#39;2&#39;}&#39;,&#39;&#39;}</list>\n    <gone></gone>\n  </DATA_RECORD>\n  <DATA_RECORD>\n    \
         <id>NaN</id>\n    <Note></Note>\n    <list>00FF</list>\n    <gone></gone>\n  \
         </DATA_RECORD>\n</t_x>\n"
    );
    assert_eq!(
        text(Kind::DbUnit, &[]),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<dataset>\n    \
         <T_X ID=\"1\" NOTE=\"a &quot;b&quot; &#39;c&#39; &lt;d&amp;&gt; |é\n\" \
         LIST=\"{&#39;{&#39;2&#39;}&#39;,&#39;&#39;}\" GONE=\"[NULL]\"/>\n    \
         <T_X ID=\"NaN\" NOTE=\"\" LIST=\"AP8=\" GONE=\"[NULL]\"/>\n</dataset>\n"
    );
    assert!(empty(Kind::Xml).ends_with("<t_x>\n</t_x>\n"));
    assert!(empty(Kind::DbUnit).ends_with("<dataset>\n</dataset>\n"));
}

#[test]
fn html() {
    let out = text(Kind::Html, &[]);
    assert!(out.contains("<tr><th colspan=\"4\"><pre><code>t x</code></pre></th></tr>"));
    assert!(out.contains(
        "<tr class=\"odd\"><td>1</td><td>a \"b\" 'c' &lt;d&amp;&gt; |é<br></td>\
         <td>{'{'2'}',''}</td><td>&nbsp;</td></tr>\n<tr><td>NaN</td>"
    ));
    assert!(empty(Kind::Html).ends_with("<th>gone</th></tr></table></body></html>"));
}

#[test]
fn markdown() {
    assert_eq!(
        text(Kind::Markdown, &[]),
        "|id|Note|list|gone|\n|--|----|----|----|\n\
         |1|a \"b\" 'c' <d&> &#124;é<br>|{'{'2'}',''}||\n|NaN||00FF||\n"
    );
    assert_eq!(
        write_as(
            Kind::Markdown,
            &[("confluenceFormat", "true"), ("escapeCellContent", "true")],
            context(),
            &[vec![Value::Text("a``b|c".into())]],
        ),
        "||id||Note||list||gone||\n|```a``b```&#124;`c`|\n"
    );
}

#[test]
fn txt() {
    assert_eq!(
        text(Kind::Txt, &[]),
        "|id |Note              |list        |gone|\n\
         |---|------------------|------------|----|\n\
         |1  |a \"b\" 'c' <d&> |é¶|{'{'2'}',''}|    |\n\
         |NaN|                  |00FF        |    |\n"
    );
    assert_eq!(
        empty(Kind::Txt),
        "|id |Note|list|gone|\n|---|----|----|----|\n"
    );
}

#[test]
fn sql() {
    assert_eq!(
        text(Kind::Sql, &[]),
        "INSERT INTO public.\"t x\" (id,\"Note\",list,gone) VALUES\n\t \
         (1,'a \"b\" ''c'' <d&> |é\n','{{\"2\"},NULL}',NULL),\n\t \
         ('NaN','','\\x00FF',NULL);\n"
    );
    assert_eq!(
        text(
            Kind::Sql,
            &[
                ("rowsInStatement", "1"),
                ("upsertKeyword", "ON CONFLICT"),
                ("insertOnConflict", "DO NOTHING"),
                ("keywordCase", "lower"),
                ("omitSchema", "true"),
                ("userTableName", "u"),
            ]
        )
        .lines()
        .last()
        .unwrap(),
        "insert into u (id,\"Note\",list,gone) values ('NaN','','\\x00FF',NULL) \
         on conflict DO NOTHING;"
    );
    assert_eq!(empty(Kind::Sql), "");
}

#[test]
fn source_code() {
    let out = text(Kind::SourceCode, &[]);
    assert!(out.starts_with("<?php\n$t x = array(\n\tarray(\n\t\t\"id\" => 1,\n"));
    assert!(out.contains("\"gone\" => null\n\t),\n\tarray(\n"));
    assert!(out.ends_with("\n);\n?>"));
    assert!(empty(Kind::SourceCode).ends_with("= array(\n\n);\n?>"));
}

#[test]
fn another_encoding() {
    let context = Context {
        encoding: Encoding::for_label(b"windows-1251").unwrap(),
        ..context()
    };
    let properties = BTreeMap::new();
    let mut format = create(Kind::Xml, &properties, context).unwrap();
    let mut out = Vec::new();
    let columns = [Column {
        name: "ы中".into()
    }];
    format.header(&columns, &mut out).unwrap();
    format
        .row(
            &columns,
            &[Value::Text("ы中".into())],
            &mut NoLobs,
            &mut out,
        )
        .unwrap();
    assert!(out.ends_with(b"<\xfb_>\xfb?</\xfb_>\n  </DATA_RECORD>\n"));
    assert_ne!(UTF_8.name(), "windows-1251");
}
