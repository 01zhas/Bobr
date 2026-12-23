//! What DBeaver's `translateSQL` command does to a script. The command ignores the dialect it is
//! given and translates from the basic dialect into the basic one
//! (`SQLTranslatorHandler`, `SQLQueryTranslator`), so only column types change.

use sqlparser::ast::{AlterTableOperation, DataType, Ident, Statement};
use sqlparser::dialect::GenericDialect;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Token, Tokenizer};

use crate::format::{self, apply};
use crate::{Dialect, Kind, Options, Splitter};

/// A type the tree writes exactly as `name`.
fn custom(name: String) -> DataType {
    DataType::Custom(Ident::new(name).into(), Vec::new())
}

/// Renames a large type and keeps its size; `true` when the type was one of them, also when
/// the name stays.
fn translate_type(data_type: &mut DataType) -> bool {
    let name = data_type.to_string().to_uppercase();
    let (base, size) = name.split_once('(').unwrap_or((&name, ""));
    let new = match base.trim() {
        "CLOB" | "NCLOB" => "varchar",
        "BLOB" => "blob",
        "TEXT" => "text",
        _ => return false,
    };
    let name = if size.is_empty() {
        new.to_owned()
    } else {
        format!("{new}({size}")
    };
    *data_type = custom(name);
    true
}

/// Removes the `ASCII` word after a column type, which the parser does not know. It is the only
/// column option the basic dialect takes out.
fn without_ascii(sql: &str) -> Option<String> {
    let tokens = Tokenizer::new(&GenericDialect {}, sql)
        .with_unescape(false)
        .tokenize()
        .ok()?;
    let mut result = String::new();
    // The depth of parentheses and the words since the column list or the last comma in it.
    let (mut depth, mut words) = (0, 0);
    let mut removed = false;
    let mut tokens = tokens.iter().peekable();
    while let Some(token) = tokens.next() {
        match token {
            Token::LParen => {
                depth += 1;
                words = if depth == 1 { 0 } else { words };
            }
            Token::RParen => depth -= 1,
            Token::Comma if depth == 1 => words = 0,
            Token::Word(word) if depth == 1 => {
                if words > 1
                    && word.quote_style.is_none()
                    && word.value.eq_ignore_ascii_case("ascii")
                    && tokens.peek() != Some(&&Token::LParen)
                {
                    removed = true;
                    continue;
                }
                words += 1;
            }
            _ => {}
        }
        result.push_str(&token.to_string());
    }
    removed.then_some(result)
}

/// Puts the space the Java parser writes between a type and its size.
fn space_before_size(data_type: &mut DataType) {
    let name = data_type.to_string();
    if let Some((base, size)) = name.split_once('(') {
        *data_type = custom(format!("{} ({size}", base.trim_end()));
    }
}

/// The statement with its column types translated, or `None` when nothing changes.
fn translate_statement(sql: &str) -> Option<String> {
    let cut = without_ascii(sql);
    let source = cut.as_deref().unwrap_or(sql);
    let mut statements = Parser::parse_sql(&GenericDialect {}, source).ok()?;
    let [statement] = statements.as_mut_slice() else {
        return None;
    };
    let mut changed = false;
    let mut modify = false;
    let types: Vec<&mut DataType> = match statement {
        Statement::CreateTable(table) => {
            changed = cut.is_some();
            table.columns.iter_mut().map(|c| &mut c.data_type).collect()
        }
        Statement::AlterTable(table) => table
            .operations
            .iter_mut()
            .filter_map(|operation| match operation {
                AlterTableOperation::AddColumn { column_def, .. } => {
                    Some(&mut column_def.data_type)
                }
                AlterTableOperation::ModifyColumn { data_type, .. } => {
                    modify = true;
                    Some(data_type)
                }
                AlterTableOperation::ChangeColumn { data_type, .. } => Some(data_type),
                _ => None,
            })
            .collect(),
        _ => return None,
    };
    for data_type in types {
        changed |= translate_type(data_type);
        space_before_size(data_type);
    }
    if !changed {
        return None;
    }
    let mut result = statement.to_string();
    // The parser adds the word `COLUMN`, the Java one keeps the statement as it was written.
    if modify && !sql.to_uppercase().contains("COLUMN") {
        result = result.replace("MODIFY COLUMN ", "MODIFY ");
    }
    Some(result)
}

/// The script as the command prints it: every element with `;` and a line break after it, the
/// changed statements laid out again.
pub fn translate(script: &str) -> String {
    let options = Options {
        blank_lines: false,
        ..Options::default()
    };
    let mut result = String::new();
    for element in Splitter::new(Dialect::Basic, options).split(script) {
        let mut text = element.text;
        if matches!(element.kind, Kind::Query { .. })
            && let Some(changed) = translate_statement(&text)
        {
            let layout = format::Options::new(Dialect::Basic);
            text = match format::format(Dialect::Basic, &changed, None, 0, &layout) {
                Ok(formatted) => apply(&changed, &formatted.edits),
                Err(_) => changed,
            };
        }
        result.push_str(&text);
        result.push_str(";\n");
    }
    result
}
