//! What a connection says about its tables beyond the database: `virtual-models` of
//! `data-sources.json`, as `DBVModelSerializerModern` writes them. Read here are the virtual
//! unique key and the color rules of a table; everything else is kept as it is.

use serde_json::{Map, Value, json};

const MODELS: &str = "virtual-models";
/// The id of `DBSEntityConstraintType.VIRTUAL_KEY`.
const VIRTUAL_KEY: &str = "vpk";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Table {
    /// The columns of the virtual unique key.
    pub key: Vec<String>,
    /// The key is made of all columns.
    pub all_columns: bool,
    pub colors: Vec<Color>,
}

/// A rule of `DBVColorOverride`. Gradients are shown with their first color.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Color {
    pub column: String,
    /// The name of a `DBCLogicalOperator`.
    pub operator: String,
    pub values: Vec<String>,
    /// Only the cell of the column is painted, not its row.
    pub single_column: bool,
    pub background: Option<(u8, u8, u8)>,
}

impl Color {
    /// Whether a cell of the column with this text, `None` for NULL, is painted.
    pub fn matches(&self, value: Option<&str>) -> bool {
        match (self.operator.as_str(), value) {
            ("IS_NULL", value) => value.is_none(),
            ("IS_NOT_NULL", value) => value.is_some(),
            (_, None) => false,
            (operator, Some(value)) => {
                let first = self.values.first().map(String::as_str);
                let order = |other: &str| match (value.parse::<f64>(), other.parse::<f64>()) {
                    (Ok(a), Ok(b)) => a.total_cmp(&b),
                    _ => value.cmp(other),
                };
                let any = || self.values.iter().any(|v| order(v).is_eq());
                match operator {
                    "EQUALS" | "IN" => any(),
                    "NOT_EQUALS" => !any(),
                    "GREATER" => first.is_some_and(|v| order(v).is_gt()),
                    "GREATER_EQUALS" => first.is_some_and(|v| order(v).is_ge()),
                    "LESS" => first.is_some_and(|v| order(v).is_lt()),
                    "LESS_EQUALS" => first.is_some_and(|v| order(v).is_le()),
                    "BETWEEN" => {
                        first.is_some_and(|v| order(v).is_ge())
                            && self.values.get(1).is_some_and(|v| order(v).is_le())
                    }
                    "CONTAINS" => first.is_some_and(|v| value.contains(v)),
                    _ => false,
                }
            }
        }
    }
}

/// `path` names the database, the schema and the table.
fn entity<'a>(project: &'a Value, connection: &str, path: [&str; 3]) -> &'a Value {
    &project[MODELS][connection][path[0]][path[1]][format!(":{}", path[2])]
}

fn member<'a>(value: &'a mut Value, key: &str) -> &'a mut Value {
    if !value.is_object() {
        *value = Value::Object(Map::new());
    }
    &mut value[key]
}

fn entity_mut<'a>(project: &'a mut Value, connection: &str, path: [&str; 3]) -> &'a mut Value {
    let model = member(member(project, MODELS), connection);
    let schema = member(member(model, path[0]), path[1]);
    member(schema, &format!(":{}", path[2]))
}

fn rgb(text: &str) -> Option<(u8, u8, u8)> {
    let mut parts = text.split(',').map(|part| part.trim().parse::<u8>().ok());
    Some((parts.next()??, parts.next()??, parts.next()??))
}

pub fn read(project: &Value, connection: &str, path: [&str; 3]) -> Table {
    let entity = entity(project, connection, path);
    let mut table = Table::default();
    // the first constraint with columns is the key, as `DBVEntity.getBestIdentifier` takes it
    for constraint in entity["constraints"].as_object().into_iter().flatten() {
        let constraint = constraint.1;
        table.all_columns = constraint["useAllColumns"].as_bool() == Some(true);
        table.key = strings(&constraint["attributes"]);
        if table.all_columns || !table.key.is_empty() {
            break;
        }
    }
    for color in entity["colors"].as_array().into_iter().flatten() {
        let (Some(column), Some(operator)) = (color["name"].as_str(), color["operator"].as_str())
        else {
            continue;
        };
        table.colors.push(Color {
            column: column.to_owned(),
            operator: operator.to_owned(),
            values: strings(&color["values"]),
            single_column: color["single-column"].as_bool() == Some(true),
            background: color["background"].as_str().and_then(rgb),
        });
    }
    table
}

fn strings(value: &Value) -> Vec<String> {
    let text = |value: &Value| match value {
        Value::String(text) => Some(text.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    };
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(text)
        .collect()
}

/// Makes `columns` the virtual key of the table; none takes the key away.
pub fn set_key(project: &mut Value, connection: &str, path: [&str; 3], columns: &[String]) {
    let entity = entity_mut(project, connection, path);
    if columns.is_empty() {
        if let Some(entity) = entity.as_object_mut() {
            entity.remove("constraints");
        }
        return;
    }
    let name = format!("{}_{VIRTUAL_KEY}", path[2]);
    let key = json!({"type": VIRTUAL_KEY, "attributes": columns});
    *member(entity, "constraints") = Value::Object(Map::from_iter([(name, key)]));
}

/// Paints the rows where `column` is `value`, `None` for NULL, in place of an earlier rule of
/// the same value.
pub fn add_color(
    project: &mut Value,
    connection: &str,
    path: [&str; 3],
    column: &str,
    value: Option<&str>,
    background: (u8, u8, u8),
) {
    let (r, g, b) = background;
    let mut rule = json!({
        "name": column,
        "operator": if value.is_some() { "EQUALS" } else { "IS_NULL" },
        "background": format!("{r},{g},{b}"),
    });
    if let Some(value) = value {
        rule["values"] = json!([value]);
    }
    let colors = member(entity_mut(project, connection, path), "colors");
    let mut all = colors.as_array().cloned().unwrap_or_default();
    all.retain(|old| {
        (&old["name"], &old["operator"], &old["values"])
            != (&rule["name"], &rule["operator"], &rule["values"])
    });
    all.push(rule);
    *colors = all.into();
}

/// Takes away the color rules of a column.
pub fn clear_colors(project: &mut Value, connection: &str, path: [&str; 3], column: &str) {
    let colors = member(entity_mut(project, connection, path), "colors");
    let mut all = colors.as_array().cloned().unwrap_or_default();
    all.retain(|old| old["name"] != column);
    *colors = all.into();
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATH: [&str; 3] = ["shop", "public", "orders"];

    #[test]
    fn key_and_colors_are_kept_beside_the_rest() {
        let mut project = json!({"virtual-models": {"c1": {"shop": {"public": {
            ":orders": {"properties": {"x": "y"}},
        }}}}});
        set_key(&mut project, "c1", PATH, &["a".into(), "b".into()]);
        add_color(&mut project, "c1", PATH, "a", Some("1"), (255, 0, 0));
        add_color(&mut project, "c1", PATH, "a", Some("1"), (0, 255, 0));
        add_color(&mut project, "c1", PATH, "b", None, (0, 0, 255));
        let table = read(&project, "c1", PATH);
        assert_eq!(table.key, ["a", "b"]);
        assert_eq!(table.colors.len(), 2);
        assert_eq!(table.colors[0].background, Some((0, 255, 0)));
        assert!(table.colors[0].matches(Some("1.0")) && !table.colors[0].matches(None));
        assert!(table.colors[1].matches(None) && !table.colors[1].matches(Some("")));
        clear_colors(&mut project, "c1", PATH, "a");
        set_key(&mut project, "c1", PATH, &[]);
        let table = read(&project, "c1", PATH);
        assert!(table.key.is_empty() && table.colors.len() == 1);
        assert_eq!(entity(&project, "c1", PATH)["properties"]["x"], "y");
    }

    #[test]
    fn a_table_of_another_name_has_nothing() {
        assert_eq!(read(&json!({}), "c1", PATH), Table::default());
    }
}
