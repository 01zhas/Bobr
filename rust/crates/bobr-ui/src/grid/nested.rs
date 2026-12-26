//! Columns of the fields of composite values. They follow the columns of the result, are read
//! from the text of their parent and are never written.

use bobr_data::{RowId, Value, record};

use super::Grid;

/// A field of the composite values of a column.
pub struct Nested {
    parent: usize,
    field: usize,
    /// The type of the field, as `format_type` names it.
    pub kind: String,
}

impl Grid {
    /// The number of columns the result itself has.
    pub fn width(&self) -> usize {
        self.columns.names.len() - self.nested.len()
    }

    /// A row with the values of the nested columns after those of the result.
    pub fn row(&self, id: RowId) -> Option<Vec<Value>> {
        let mut row = self.table.row(id)?;
        for nested in &self.nested {
            let value = field(&row[nested.parent], nested.field, &nested.kind);
            row.push(value);
        }
        Some(row)
    }

    /// Adds a column for each field, given by name and type, after `parent` on the screen.
    /// Returns the index of the first one.
    pub fn expand(&mut self, parent: usize, fields: &[(String, String)]) -> usize {
        let first = self.columns.names.len();
        let prefix = self.columns.names[parent].clone();
        for (field, (name, kind)) in fields.iter().enumerate() {
            let at = self.columns.names.len();
            let after = if field == 0 { parent } else { at - 1 };
            self.columns.insert_after(format!("{prefix}.{name}"), after);
            self.nested.push(Nested {
                parent,
                field,
                kind: kind.clone(),
            });
        }
        self.selection = None;
        first
    }

    /// Hides the fields of the composites under the cursor or in the selection, or shows them
    /// again when they are hidden.
    pub fn toggle_nested(&mut self) {
        let chosen = self.selected_columns();
        let under: Vec<usize> = (self.width()..self.columns.names.len())
            .filter(|&c| chosen.iter().any(|&parent| self.is_under(c, parent)))
            .collect();
        let visible = self.columns.visible();
        let hide = under.iter().any(|c| visible.contains(c));
        for column in under {
            if hide {
                self.columns.hide(column);
            } else {
                self.columns.show(column);
            }
        }
        self.selection = None;
    }

    /// Whether `column` is a field of `parent`, or a field of one of its fields.
    fn is_under(&self, column: usize, parent: usize) -> bool {
        let Some(nested) = column
            .checked_sub(self.width())
            .and_then(|at| self.nested.get(at))
        else {
            return false;
        };
        nested.parent == parent || self.is_under(nested.parent, parent)
    }
}

fn field(value: &Value, field: usize, kind: &str) -> Value {
    let text = match value {
        Value::Text(text) => Some(text),
        Value::Opaque(opaque) => opaque.text.as_ref(),
        _ => None,
    };
    let part = text
        .and_then(|text| record::fields(text))
        .and_then(|mut fields| fields.get_mut(field).and_then(Option::take));
    let Some(part) = part else {
        return Value::Null;
    };
    match kind {
        "smallint" | "integer" | "bigint" => part.parse().map(Value::Int).ok(),
        "boolean" => Some(Value::Bool(part == "t")),
        _ => None,
    }
    .unwrap_or(Value::Text(part))
}

#[cfg(test)]
mod tests {
    use bobr_data::{Table, Value};

    use super::Grid;

    #[test]
    fn fields_follow_their_column_and_fold_with_it() {
        let mut table = Table::new(2, 1 << 20);
        let home = Value::Text("(Almaty,\"(Abai,7)\")".into());
        table.append(vec![vec![Value::Int(1), home]]).unwrap();
        let mut grid = Grid::new(table, vec!["id".into(), "home".into()]);
        let fields = |a: &str, b: &str, kind: &str| {
            [
                (a.to_string(), "text".to_string()),
                (b.to_string(), kind.to_string()),
            ]
        };
        assert_eq!(grid.expand(1, &fields("city", "street", "street")), 2);
        grid.expand(3, &fields("name", "number", "integer"));
        assert_eq!(grid.width(), 2);
        assert_eq!(grid.columns.visible(), [0, 1, 2, 3, 4, 5]);
        let row = grid.row(grid.table.order()[0]).unwrap();
        assert_eq!(row[4..], [Value::Text("Abai".into()), Value::Int(7)]);
        assert_eq!(grid.editable(grid.table.order()[0], 2), None);
        grid.select(crate::grid::Place { row: 0, column: 1 });
        grid.toggle_nested();
        assert_eq!(grid.columns.visible(), [0, 1]);
        grid.select(crate::grid::Place { row: 0, column: 1 });
        grid.toggle_nested();
        assert_eq!(grid.columns.visible(), [0, 1, 2, 3, 4, 5]);
    }
}
