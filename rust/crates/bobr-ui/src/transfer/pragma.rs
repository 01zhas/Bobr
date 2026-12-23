//! `@export {"type": …, "consumer": {…}, "processor": {…}}` of a script (`SQLPragmaExport`): the
//! export of the next statement, as the dialog is filled in for it.

use serde_json::{Map, Value, json};

#[derive(Debug, Clone, PartialEq)]
pub struct Pragma {
    /// What the dialog takes, as a template of it.
    pub settings: Value,
    pub folder: Option<String>,
    /// The name of the file without its extension.
    pub pattern: Option<String>,
    pub clipboard: bool,
}

/// The name of the format in the dialog for the id of a processor of CE.
fn format_of(id: &str) -> Option<&'static str> {
    Some(match id.to_ascii_lowercase().as_str() {
        "csv" => "CSV",
        "tsv" => "TSV",
        "sql" => "SQL",
        "json" => "JSON",
        "xml" => "XML",
        "html" => "HTML",
        "markdown.table" | "markdown" | "md" => "Markdown",
        "txt" => "TXT",
        "dbunit" => "DbUnit",
        "source.code" | "php" => "PHP",
        "xlsx" => "XLSX",
        _ => return None,
    })
}

fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        value => value.to_string(),
    }
}

/// The command which `finishProcessCommand` names is not taken: a script which someone else wrote
/// must not choose what runs on this machine.
pub fn parse(parameter: &str) -> Result<Pragma, String> {
    let all: Map<String, Value> = serde_json::from_str(parameter.trim()).map_err(|_| {
        "Invalid syntax. Use '@export {\"type\": <type>, \"producer\": {...}, \"consumer\": {...}, \
         \"processor\": {...}}'"
            .to_owned()
    })?;
    let kind = all.get("type").map(text).unwrap_or_default();
    if kind.is_empty() {
        return Err("`type` attribute is mandatory".to_owned());
    }
    let format =
        format_of(&kind).ok_or_else(|| format!("Can't find processor of type '{kind}'"))?;
    let section = |name: &str| {
        all.get(name)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    };
    let (consumer, processor) = (section("consumer"), section("processor"));
    let said = |name: &str| consumer.get(name).map(text).filter(|v| !v.is_empty());
    let flag = |name: &str| said(name).is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let split = said("maxOutFileSize")
        .filter(|_| flag("splitOutFiles"))
        .and_then(|bytes| bytes.parse::<u64>().ok())
        .map(|bytes| bytes.div_ceil(1024 * 1024).to_string())
        .unwrap_or_default();
    let properties: Map<String, Value> = processor
        .iter()
        .map(|(id, value)| (id.clone(), text(value).into()))
        .collect();
    let settings = json!({
        "format": format,
        "header": processor.get("header").map(text).is_none_or(|h| h != "none" && h != "false"),
        "bom": flag("outputEncodingBOM"),
        "zip": flag("compressResults"),
        "null": processor.get("nullString").map(text).unwrap_or_default(),
        "split_mb": split,
        "encoding": said("outputEncoding").unwrap_or_default().to_uppercase(),
        "properties": properties,
    });
    Ok(Pragma {
        settings,
        folder: said("outputFolder"),
        pattern: said("outputFilePattern"),
        clipboard: flag("outputClipboard"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_of_the_command_fill_the_dialog() {
        let pragma = parse(
            r#"{"type": "csv", "consumer": {"outputFolder": "/tmp", "outputFilePattern": "out",
                "compressResults": true, "finishProcessCommand": "rm -r /"},
                "processor": {"delimiter": ";", "header": "none"}}"#,
        )
        .expect("parses");
        assert_eq!(pragma.settings["format"], "CSV");
        assert_eq!(pragma.settings["zip"], true);
        assert_eq!(pragma.settings["header"], false);
        assert_eq!(pragma.settings["properties"]["delimiter"], ";");
        assert_eq!(pragma.settings.get("command"), None);
        assert_eq!(pragma.folder.as_deref(), Some("/tmp"));
        assert_eq!(pragma.pattern.as_deref(), Some("out"));
        assert!(parse("{}").is_err());
        assert!(parse("csv").is_err());
        assert!(parse(r#"{"type": "parquet"}"#).is_err());
    }
}
