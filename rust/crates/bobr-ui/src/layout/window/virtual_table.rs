//! The virtual model of the table of a result: its key for a table without a primary one, and
//! its color rules. Kept in the workspace in the format of DBeaver.

use bobr_data::transform::Transform;
use bobr_workspace::virtual_model::{self, Color, Table, ViewColumn};
use gpui_kit::{App, Context, Window};
use serde_json::Value;

use super::{MainWindow, save};
use crate::connection::{self, Active};
use crate::grid::Striping;
use crate::results::VirtualAction;

/// The virtual models of the project of a connection, as they are now.
pub(super) struct VirtualModel {
    project: Value,
    connection: String,
    database: String,
    /// The schema of an unqualified name.
    schema: String,
}

impl VirtualModel {
    /// What is said about the table of a name as written in a statement.
    pub(super) fn table(&self, written: &str) -> Table {
        let (schema, name) = self.name(written);
        let path = [self.database.as_str(), &schema, &name];
        virtual_model::read(&self.project, &self.connection, path)
    }

    /// The columns by which the rows are striped, and the two colors.
    pub(super) fn stripes(&self, sql: &str, columns: &[String]) -> Option<Striping> {
        let stripes = self.table(&save::source_table(sql)?).stripes?;
        let at = |name: &String| columns.iter().position(|column| column == name);
        let groups = stripes.columns.iter().map(at).collect::<Option<Vec<_>>>()?;
        Some((groups, stripes.colors))
    }

    /// How the filter settings of the table of `sql` were left.
    pub(super) fn view(&self, sql: &str) -> Vec<ViewColumn> {
        let table = save::source_table(sql).map(|written| self.table(&written));
        table.map(|table| table.view).unwrap_or_default()
    }

    fn name(&self, written: &str) -> (String, String) {
        let (schema, name) = parts(written);
        (schema.unwrap_or_else(|| self.schema.clone()), name)
    }

    /// The color rules of the table of `sql` which name a column of the result.
    /// The transformers chosen before for columns of the table, by their places.
    pub(super) fn transforms(&self, sql: &str, columns: &[String]) -> Vec<(usize, Transform)> {
        let Some(written) = save::source_table(sql) else {
            return Vec::new();
        };
        let kept = self.table(&written).transforms.into_iter();
        kept.filter_map(|kept| {
            let column = columns.iter().position(|column| *column == kept.column)?;
            let transform = Transform {
                id: kept.id,
                options: kept.options,
            };
            Some((column, transform))
        })
        .collect()
    }

    pub(super) fn colors(&self, sql: &str, columns: &[String]) -> Vec<(usize, Color)> {
        let Some(written) = save::source_table(sql) else {
            return Vec::new();
        };
        let at = |color: Color| {
            let at = columns.iter().position(|column| *column == color.column)?;
            Some((at, color))
        };
        let colors = self.table(&written).colors;
        colors.into_iter().filter_map(at).collect()
    }
}

/// Splits a written name as PostgreSQL reads it: quotes keep the case and the dots.
fn parts(written: &str) -> (Option<String>, String) {
    let mut parts = vec![String::new()];
    let mut quoted = false;
    let mut chars = written.chars().peekable();
    while let Some(c) = chars.next() {
        let last = parts.len() - 1;
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                parts[last].push('"');
            }
            '"' => quoted = !quoted,
            '.' if !quoted => parts.push(String::new()),
            c if quoted => parts[last].push(c),
            c => parts[last].push(c.to_ascii_lowercase()),
        }
    }
    let name = parts.pop().unwrap_or_default();
    (parts.pop(), name)
}

impl MainWindow {
    pub(super) fn virtual_model(&self, active: &Active, cx: &App) -> VirtualModel {
        VirtualModel {
            project: Self::data(cx).state()["projects"][&active.project].clone(),
            connection: active.id.clone(),
            database: active.database(),
            schema: self
                .session
                .schema
                .clone()
                .unwrap_or_else(|| "public".into()),
        }
    }

    /// Changes the virtual model of the table of a result and paints its rows anew.
    pub(super) fn change_virtual_model(
        &mut self,
        number: usize,
        action: &VirtualAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((Some(sql), generation)) = self.console.statement_of(number) else {
            return;
        };
        let names = self.console.columns_of_tab(number).into_iter();
        let columns: Vec<String> = names.map(|(name, _)| name).collect();
        let Some(active) = connection::global(cx).read(cx).of(generation) else {
            return;
        };
        let model = self.virtual_model(&active, cx);
        let Some(written) = save::source_table(&sql) else {
            return;
        };
        let (schema, name) = model.name(&written);
        if *action == VirtualAction::EditColors {
            let colors = model.table(&written).colors;
            if let Some(view) = self.console.view_of(number) {
                crate::results::colors::open(view.downgrade(), columns, &colors, window, cx);
            }
            return;
        }
        let (project, id, database) = (active.project.clone(), model.connection, model.database);
        let stored = Self::data(cx).store.edit_projects(|projects| {
            let at = &mut projects[&project];
            let path = [database.as_str(), schema.as_str(), name.as_str()];
            match action {
                VirtualAction::Key(key) => virtual_model::set_key(at, &id, path, key),
                VirtualAction::Color(color) => virtual_model::add_color(at, &id, path, color),
                VirtualAction::Stripes(columns) => {
                    let stripes = virtual_model::Stripes {
                        columns: columns.clone(),
                        colors: [Some((128, 128, 128)), None],
                    };
                    virtual_model::set_stripes(at, &id, path, Some(&stripes))
                }
                VirtualAction::Colors(colors) => virtual_model::set_colors(at, &id, path, colors),
                // it only opens the dialog
                VirtualAction::EditColors => {}
                VirtualAction::View(view) => virtual_model::set_view(at, &id, path, view),
                VirtualAction::Transform(column, transform) => {
                    let transform = transform.as_ref().map(|t| (t.id.as_str(), &t.options));
                    virtual_model::set_transform(at, &id, path, column, transform)
                }
                VirtualAction::ClearColors(column) => {
                    virtual_model::clear_colors(at, &id, path, column)
                }
            }
        });
        if let Err(error) = stored {
            self.report(error.to_string(), window, cx);
            return;
        }
        let Some(grid) = self.console.grid_of(number) else {
            return;
        };
        let model = self.virtual_model(&active, cx);
        let (colors, stripes) = (model.colors(&sql, &columns), model.stripes(&sql, &columns));
        grid.update(cx, |grid, cx| grid.update(cx, |d| d.paint(colors, stripes)));
    }
}

#[cfg(test)]
mod tests {
    use super::parts;

    #[test]
    fn a_written_name_splits_outside_quotes() {
        assert_eq!(parts("Orders"), (None, "orders".into()));
        assert_eq!(parts(r#""A.b".C"#), (Some("A.b".into()), "c".into()));
        assert_eq!(
            parts(r#"public."x""y""#),
            (Some("public".into()), "x\"y".into())
        );
    }
}
