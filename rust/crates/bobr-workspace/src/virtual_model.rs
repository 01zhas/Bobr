//! What a connection says about its tables beyond the database: `virtual-models` of
//! `data-sources.json`, as `DBVModelSerializerModern` writes them. Read here are the virtual
//! unique key and the color rules of a table; everything else is kept as it is.

use regex::{Regex, RegexBuilder};
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::collections::HashMap;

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
    pub stripes: Option<Stripes>,
    pub view: Vec<ViewColumn>,
    pub transforms: Vec<Transformed>,
}

/// The transformer chosen for a column, as `DBVEntityAttribute` keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transformed {
    pub column: String,
    pub id: String,
    pub options: BTreeMap<String, String>,
}

/// `DBVGroupRowStriping`: runs of rows with the same values in `columns` take turns in color.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stripes {
    pub columns: Vec<String>,
    pub colors: [Option<Rgb>; 2],
}

/// How the result of the table was left: what the filter settings of one column say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ViewColumn {
    pub name: String,
    pub hidden: bool,
    /// Descending or not; `None` when the column does not order the rows.
    pub order: Option<bool>,
    pub condition: String,
}

pub type Rgb = (u8, u8, u8);

/// A rule of `DBVColorOverride`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Color {
    pub column: String,
    /// The name of a `DBCLogicalOperator`.
    pub operator: String,
    pub values: Vec<String>,
    /// Only the cell of the column is painted, not its row.
    pub single_column: bool,
    pub background: Option<Rgb>,
    pub foreground: Option<Rgb>,
    /// The color goes from `background` at the first value to `background2` at the second.
    pub range: bool,
    pub background2: Option<Rgb>,
    pub foreground2: Option<Rgb>,
}

impl Color {
    /// The background of a cell which [`Color::matches`], by its place in a gradient.
    pub fn background_of(&self, value: Option<&str>) -> Option<Rgb> {
        self.between(self.background, self.background2, value)
    }

    /// The text color of such a cell.
    pub fn foreground_of(&self, value: Option<&str>) -> Option<Rgb> {
        self.between(self.foreground, self.foreground2, value)
    }

    fn ends(&self) -> Option<(f64, f64)> {
        let end = |at: usize| self.values.get(at)?.parse::<f64>().ok();
        Some((end(0)?, end(1)?))
    }

    fn between(&self, from: Option<Rgb>, to: Option<Rgb>, value: Option<&str>) -> Option<Rgb> {
        let (from, to) = match (self.range, from, to) {
            (true, Some(from), Some(to)) => (from, to),
            _ => return from,
        };
        let number = value.and_then(|text| text.parse::<f64>().ok());
        let (Some(value), Some((low, high))) = (number, self.ends()) else {
            return Some(from);
        };
        let share = if high > low {
            ((value - low) / (high - low)).clamp(0., 1.)
        } else {
            0.
        };
        let mix = |a: u8, b: u8| (f64::from(a) + (f64::from(b) - f64::from(a)) * share) as u8;
        Some((mix(from.0, to.0), mix(from.1, to.1), mix(from.2, to.2)))
    }

    /// Whether a cell of the column with this text, `None` for NULL, is painted.
    pub fn matches(&self, value: Option<&str>) -> bool {
        // `DBVColorOverride` of a range does not look at the operator
        if self.range {
            let number = value.and_then(|text| text.parse::<f64>().ok());
            return number
                .zip(self.ends())
                .is_some_and(|(value, (low, high))| value >= low && value <= high);
        }
        let first = self.values.first().map(String::as_str);
        match (self.operator.as_str(), value) {
            ("IS_NULL", value) => value.is_none(),
            ("IS_NOT_NULL", value) => value.is_some(),
            // without a value DBeaver compares with NULL
            ("EQUALS", value) if first.is_none() => value.is_none(),
            ("NOT_EQUALS", value) if first.is_none() => value.is_some(),
            ("NOT_EQUALS", None) => true,
            (_, None) => false,
            (operator, Some(value)) => {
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
                    "LIKE" | "ILIKE" => first.is_some_and(|v| whole(v, true, value)),
                    "NOT_LIKE" => first.is_some_and(|v| !whole(v, true, value)),
                    "REGEX" => first.is_some_and(|v| whole(v, false, value)),
                    _ => false,
                }
            }
        }
    }
}

/// Whether all of `text` matches: a `LIKE` pattern, which ignores case and takes `*` and `?`
/// too (`SQLUtils.makeLikePattern`), or a regular expression.
fn whole(pattern: &str, like: bool, text: &str) -> bool {
    thread_local! {
        // a rule is tried on every cell painted
        static BUILT: RefCell<HashMap<(String, bool), Option<Regex>>> = RefCell::default();
    }
    let build = || {
        let source = if like {
            let mut source = String::new();
            let mut chars = pattern.chars();
            while let Some(c) = chars.next() {
                match c {
                    '%' | '*' => source.push_str(".*"),
                    '_' | '?' => source.push('.'),
                    '\\' => {
                        let next = chars.next().unwrap_or('\\');
                        source.push_str(&regex::escape(next.encode_utf8(&mut [0; 4])));
                    }
                    c => source.push_str(&regex::escape(c.encode_utf8(&mut [0; 4]))),
                }
            }
            source
        } else {
            pattern.to_owned()
        };
        RegexBuilder::new(&format!("^(?:{source})$"))
            .case_insensitive(like)
            .build()
            .ok()
    };
    BUILT.with(|built| {
        let mut built = built.borrow_mut();
        let found = built
            .entry((pattern.to_owned(), like))
            .or_insert_with(build);
        found.as_ref().is_some_and(|regex| regex.is_match(text))
    })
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
            foreground: color["foreground"].as_str().and_then(rgb),
            range: color["range"].as_bool() == Some(true),
            background2: color["background2"].as_str().and_then(rgb),
            foreground2: color["foreground2"].as_str().and_then(rgb),
        });
    }
    let stripes = &entity["group-row-striping"];
    if stripes["enabled"].as_bool() == Some(true) {
        let color = |key: &str| stripes[key].as_str().and_then(rgb);
        table.stripes = Some(Stripes {
            columns: strings(&stripes["columns"]),
            colors: [color("background1"), color("background2")],
        });
    }
    for (column, attribute) in entity["attributes"].as_object().into_iter().flatten() {
        let transforms = &attribute["transforms"];
        let Some(id) = transforms["custom"].as_str() else {
            continue;
        };
        let options = transforms["properties"].as_object();
        table.transforms.push(Transformed {
            column: column.to_owned(),
            id: id.to_owned(),
            options: options
                .into_iter()
                .flatten()
                .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
                .collect(),
        });
    }
    for column in entity["bobr-view"].as_array().into_iter().flatten() {
        let Some(name) = column["name"].as_str() else {
            continue;
        };
        table.view.push(ViewColumn {
            name: name.to_owned(),
            hidden: column["hidden"].as_bool() == Some(true),
            order: column["descending"].as_bool(),
            condition: column["condition"].as_str().unwrap_or_default().to_owned(),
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

fn written((r, g, b): Rgb) -> String {
    format!("{r},{g},{b}")
}

fn rule(color: &Color) -> Value {
    let mut rule = json!({"name": color.column, "operator": color.operator});
    if !color.values.is_empty() {
        rule["values"] = json!(color.values);
    }
    if color.single_column {
        rule["single-column"] = true.into();
    }
    if color.range {
        rule["range"] = true.into();
    }
    let colors = [
        ("background", color.background),
        ("background2", color.background2),
        ("foreground", color.foreground),
        ("foreground2", color.foreground2),
    ];
    for (key, value) in colors {
        if let Some(value) = value {
            rule[key] = written(value).into();
        }
    }
    rule
}

/// Makes `colors` the rules of the table, in this order: a later rule paints over an earlier.
pub fn set_colors(project: &mut Value, connection: &str, path: [&str; 3], colors: &[Color]) {
    let rules: Vec<Value> = colors.iter().map(rule).collect();
    *member(entity_mut(project, connection, path), "colors") = rules.into();
}

/// Adds a color rule in place of an earlier one of the same column and test.
pub fn add_color(project: &mut Value, connection: &str, path: [&str; 3], color: &Color) {
    let rule = rule(color);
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

/// Stripes the rows by groups of `columns`; none takes the stripes away.
pub fn set_stripes(
    project: &mut Value,
    connection: &str,
    path: [&str; 3],
    stripes: Option<&Stripes>,
) {
    let entity = entity_mut(project, connection, path);
    let Some(stripes) = stripes.filter(|stripes| !stripes.columns.is_empty()) else {
        if let Some(entity) = entity.as_object_mut() {
            entity.remove("group-row-striping");
        }
        return;
    };
    let mut kept = json!({"enabled": true, "columns": stripes.columns});
    for (key, color) in ["background1", "background2"]
        .into_iter()
        .zip(stripes.colors)
    {
        if let Some(color) = color {
            kept[key] = written(color).into();
        }
    }
    *member(entity, "group-row-striping") = kept;
}

/// Keeps the transformer chosen for a column, or forgets it, where DBeaver keeps it.
pub fn set_transform(
    project: &mut Value,
    connection: &str,
    path: [&str; 3],
    column: &str,
    transform: Option<(&str, &BTreeMap<String, String>)>,
) {
    let attributes = member(entity_mut(project, connection, path), "attributes");
    let attribute = member(attributes, column);
    match transform {
        Some((id, options)) => {
            *member(attribute, "transforms") = json!({"custom": id, "properties": options});
        }
        None => {
            if let Some(attribute) = attribute.as_object_mut() {
                attribute.remove("transforms");
            }
        }
    }
}

/// Keeps how the columns of the result were left. DBeaver keeps this elsewhere and does not
/// read it.
pub fn set_view(project: &mut Value, connection: &str, path: [&str; 3], columns: &[ViewColumn]) {
    let kept: Vec<Value> = columns
        .iter()
        .map(|column| {
            let mut kept = json!({"name": column.name});
            if column.hidden {
                kept["hidden"] = true.into();
            }
            if let Some(descending) = column.order {
                kept["descending"] = descending.into();
            }
            if !column.condition.is_empty() {
                kept["condition"] = column.condition.clone().into();
            }
            kept
        })
        .collect();
    *member(entity_mut(project, connection, path), "bobr-view") = kept.into();
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATH: [&str; 3] = ["shop", "public", "orders"];

    #[test]
    fn a_chosen_transformer_is_kept_until_it_is_dropped() {
        let mut project = json!({});
        let options = BTreeMap::from([("unit".to_string(), "seconds".to_string())]);
        set_transform(&mut project, "c1", PATH, "at", Some(("epoch", &options)));
        let kept = read(&project, "c1", PATH).transforms;
        assert_eq!(
            kept,
            [Transformed {
                column: "at".into(),
                id: "epoch".into(),
                options,
            }]
        );
        set_transform(&mut project, "c1", PATH, "at", None);
        assert!(read(&project, "c1", PATH).transforms.is_empty());
    }

    #[test]
    fn key_and_colors_are_kept_beside_the_rest() {
        let mut project = json!({"virtual-models": {"c1": {"shop": {"public": {
            ":orders": {"properties": {"x": "y"}},
        }}}}});
        set_key(&mut project, "c1", PATH, &["a".into(), "b".into()]);
        let rule = |column: &str, value: Option<&str>, background| Color {
            column: column.into(),
            operator: if value.is_some() { "EQUALS" } else { "IS_NULL" }.into(),
            values: value.into_iter().map(str::to_owned).collect(),
            single_column: false,
            background: Some(background),
            foreground: None,
            range: false,
            background2: None,
            foreground2: None,
        };
        add_color(&mut project, "c1", PATH, &rule("a", Some("1"), (255, 0, 0)));
        add_color(&mut project, "c1", PATH, &rule("a", Some("1"), (0, 255, 0)));
        add_color(&mut project, "c1", PATH, &rule("b", None, (0, 0, 255)));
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
    fn gradients_stripes_and_the_view_are_read_back() {
        let mut project = json!({});
        let gradient = Color {
            column: "a".into(),
            operator: "BETWEEN".into(),
            values: vec!["0".into(), "10".into()],
            single_column: true,
            background: Some((0, 0, 0)),
            foreground: Some((1, 2, 3)),
            range: true,
            background2: Some((100, 200, 50)),
            foreground2: Some((3, 2, 1)),
        };
        add_color(&mut project, "c1", PATH, &gradient);
        let stripes = Stripes {
            columns: vec!["a".into()],
            colors: [Some((9, 9, 9)), None],
        };
        set_stripes(&mut project, "c1", PATH, Some(&stripes));
        let view = [ViewColumn {
            name: "a".into(),
            hidden: true,
            order: Some(true),
            condition: "> 1".into(),
        }];
        set_view(&mut project, "c1", PATH, &view);
        let table = read(&project, "c1", PATH);
        assert_eq!(table.colors, std::slice::from_ref(&gradient));
        assert_eq!(table.stripes, Some(stripes));
        assert_eq!(table.view, view);
        assert_eq!(gradient.background_of(Some("5")), Some((50, 100, 25)));
        set_stripes(&mut project, "c1", PATH, None);
        assert_eq!(read(&project, "c1", PATH).stripes, None);
    }

    #[test]
    fn rules_test_as_dbeaver_does() {
        let test = |operator: &str, value: &str| Color {
            column: "a".into(),
            operator: operator.into(),
            values: vec![value.into()],
            single_column: false,
            background: None,
            foreground: None,
            range: false,
            background2: None,
            foreground2: None,
        };
        assert!(test("LIKE", "A_c%").matches(Some("abcdef")));
        assert!(!test("LIKE", "a.c").matches(Some("abc")));
        assert!(test("NOT_LIKE", "z*").matches(Some("abc")));
        assert!(test("REGEX", "a.+").matches(Some("abc")));
        assert!(
            !test("REGEX", "A.+").matches(Some("abc")) && !test("REGEX", "b").matches(Some("abc"))
        );
        assert!(test("NOT_EQUALS", "1").matches(None) && !test("EQUALS", "1").matches(None));
        let mut gradient = test("EQUALS", "1");
        gradient.values.push("3".into());
        gradient.range = true;
        assert!(gradient.matches(Some("2")) && !gradient.matches(Some("4")));
        set_colors(&mut Value::Null, "c1", PATH, &[gradient]);
    }

    #[test]
    fn a_table_of_another_name_has_nothing() {
        assert_eq!(read(&json!({}), "c1", PATH), Table::default());
    }
}
