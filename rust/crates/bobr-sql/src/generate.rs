//! The SQL that "Generate SQL" writes for tables and for rows of a result, as the generators of
//! `org.jkiss.dbeaver.model.sql.generator` write it. Names and values come in ready to be put
//! into a statement: the caller knows the quoting rules of the database.

use std::fmt::Write as _;

/// What a column holds, as far as a placeholder value needs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Boolean,
    Number,
    /// Text, dates and documents: an empty string stands for them.
    Text,
    Other,
}

#[derive(Clone, Debug)]
pub struct Column {
    pub name: String,
    pub kind: Kind,
    pub default: Option<String>,
    /// The database fills it: an identity, a sequence or a generated column.
    pub auto: bool,
}

impl Column {
    fn placeholder(&self) -> &str {
        match &self.default {
            Some(default) if !default.is_empty() => default,
            _ => match self.kind {
                Kind::Boolean => "false",
                Kind::Number => "0",
                Kind::Text => "''",
                Kind::Other => "?",
            },
        }
    }
}

#[derive(Clone, Debug)]
pub struct ForeignKey {
    /// Columns of this table.
    pub columns: Vec<String>,
    /// The full name of the table referred to, as [`Table::name`] has it.
    pub table: String,
    pub referred: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Table {
    /// With its schema.
    pub name: String,
    /// The bare name, unquoted, from which an alias is made.
    pub bare: String,
    pub columns: Vec<Column>,
    /// The columns which identify a row: the primary key, or a unique index without `NULL`s.
    pub key: Vec<usize>,
    pub foreign_keys: Vec<ForeignKey>,
}

impl Table {
    fn names<'a>(columns: impl Iterator<Item = &'a Column>) -> String {
        columns
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn keys(&self) -> impl Iterator<Item = &Column> {
        self.key.iter().map(|&i| &self.columns[i])
    }

    /// The columns outside the key, or all of them without one.
    fn values(&self) -> impl Iterator<Item = &Column> {
        self.columns
            .iter()
            .enumerate()
            .filter(|(i, _)| !self.key.contains(i))
            .map(|(_, c)| c)
    }
}

fn assignments<'a>(columns: impl Iterator<Item = &'a Column>, between: &str) -> String {
    columns
        .map(|c| format!("{}={}", c.name, c.placeholder()))
        .collect::<Vec<_>>()
        .join(between)
}

/// Each table gets its statement, one after the other.
fn each(tables: &[Table], write: impl Fn(&Table, &mut String)) -> String {
    let mut sql = String::new();
    for table in tables {
        write(table, &mut sql);
    }
    sql.trim().to_owned()
}

pub fn select(tables: &[Table]) -> String {
    each(tables, |table, sql| {
        let columns = Table::names(table.columns.iter());
        let columns = match columns.as_str() {
            "" => "* ".to_owned(),
            _ => columns + "\n",
        };
        let _ = writeln!(sql, "SELECT {columns}FROM {};", table.name);
    })
}

pub fn insert(tables: &[Table]) -> String {
    each(tables, |table, sql| {
        let values: Vec<&str> = table.columns.iter().map(Column::placeholder).collect();
        let _ = write!(
            sql,
            "INSERT INTO {}\n({})\nVALUES({});\n",
            table.name,
            Table::names(table.columns.iter()),
            values.join(", ")
        );
    })
}

pub fn update(tables: &[Table]) -> String {
    each(tables, |table, sql| {
        let _ = write!(
            sql,
            "UPDATE {}\nSET {}",
            table.name,
            assignments(table.values(), ", ")
        );
        if !table.key.is_empty() {
            let _ = write!(sql, "\nWHERE {}", assignments(table.keys(), " AND "));
        }
        sql.push_str(";\n");
    })
}

pub fn delete(tables: &[Table]) -> String {
    each(tables, |table, sql| {
        let condition = match table.key.is_empty() {
            true => assignments(table.columns.iter(), " AND "),
            false => assignments(table.keys(), " AND "),
        };
        let _ = write!(sql, "DELETE FROM {}\nWHERE {condition};\n", table.name);
    })
}

pub fn merge(tables: &[Table]) -> String {
    each(tables, |table, sql| {
        let _ = write!(
            sql,
            "MERGE INTO {} AS tgt\nUSING SOURCE_TABLE AS src\n",
            table.name
        );
        if table.key.is_empty() {
            sql.push_str(
                "ON ('/* insert attributes equality here, e.g. tgt.ID = src.ID AND ... */')\n",
            );
        } else {
            let on: Vec<String> = table
                .keys()
                .map(|c| format!("tgt.{0}=src.{0}", c.name))
                .collect();
            let _ = writeln!(sql, "ON ({})", on.join(" AND "));
        }
        let set: Vec<String> = table
            .values()
            .filter(|c| !c.auto)
            .map(|c| format!("{0}=src.{0}", c.name))
            .collect();
        let inserted: Vec<&Column> = table.columns.iter().filter(|c| !c.auto).collect();
        let sources: Vec<String> = inserted.iter().map(|c| format!("src.{}", c.name)).collect();
        let _ = write!(
            sql,
            "WHEN MATCHED\nTHEN UPDATE SET\n{}\nWHEN NOT MATCHED\nTHEN INSERT ({})\nVALUES ({});\n",
            set.join(", "),
            Table::names(inserted.into_iter()),
            sources.join(", ")
        );
    })
}

/// The condition which joins two tables: a foreign key from either of them, or else the key
/// columns of one found by name in the other.
fn condition(left: &Table, a: &str, right: &Table, b: &str) -> Option<String> {
    let equal = |x: &str, xs: &[String], y: &str, ys: &[String]| {
        xs.iter()
            .zip(ys)
            .map(|(l, r)| format!("{x}.{l} = {y}.{r}"))
            .collect::<Vec<_>>()
            .join(" AND ")
    };
    let by_key = |from: &Table, x: &str, to: &Table, y: &str| {
        let names: Vec<String> = from.keys().map(|c| c.name.clone()).collect();
        let found = names
            .iter()
            .all(|n| to.columns.iter().any(|c| c.name == *n));
        (!names.is_empty() && found).then(|| equal(x, &names, y, &names))
    };
    let by_reference = |from: &Table, x: &str, to: &Table, y: &str| {
        let key = from.foreign_keys.iter().find(|k| k.table == to.name)?;
        Some(equal(x, &key.columns, y, &key.referred))
    };
    by_reference(left, a, right, b)
        .or_else(|| by_reference(right, b, left, a))
        .or_else(|| by_key(left, a, right, b))
        .or_else(|| by_key(right, b, left, a))
}

/// One query over all the tables, with `JOIN` clauses or with the conditions in `WHERE`.
/// `reserved` tells whether a word cannot be an alias.
pub fn join(tables: &[Table], clauses: bool, reserved: impl Fn(&str) -> bool) -> String {
    let mut aliases: Vec<String> = Vec::new();
    for table in tables {
        let alias = crate::alias(&table.bare, &reserved, |a| aliases.iter().any(|o| o == a));
        aliases.push(alias);
    }
    let selected: Vec<String> = aliases.iter().map(|a| format!("{a}.*")).collect();
    let from: Vec<String> = tables
        .iter()
        .zip(&aliases)
        .map(|(t, a)| format!("{} {a}", t.name))
        .collect();
    let mut sql = format!("SELECT {}\nFROM ", selected.join(", "));
    match clauses {
        true => sql.push_str(from.first().map_or("", String::as_str)),
        false => {
            sql.push_str(&from.join(", "));
            sql.push_str("\nWHERE ");
        }
    }
    let mut joined = false;
    for i in 1..tables.len() {
        let found =
            (0..i).find_map(|k| condition(&tables[k], &aliases[k], &tables[i], &aliases[i]));
        match found {
            Some(on) if clauses => {
                let _ = write!(sql, "\n\tJOIN {} ON {on}", from[i]);
            }
            Some(on) => {
                let and = if joined { "AND " } else { "" };
                let _ = write!(sql, "\n\t{and}{on}");
                joined = true;
            }
            None => {
                let _ = write!(
                    sql,
                    "\n-- Can't determine condition to join table {}",
                    tables[i].name
                );
            }
        }
    }
    sql.trim().to_owned()
}

/// Rows of a result which come from one table.
#[derive(Clone, Debug)]
pub struct Rows {
    pub table: String,
    /// The columns of the table that the result shows.
    pub columns: Vec<String>,
    /// Positions in `columns`; empty without a key.
    pub key: Vec<usize>,
    /// A literal for each column, `None` for `NULL`.
    pub rows: Vec<Vec<Option<String>>>,
}

impl Rows {
    /// The key, or every column without one.
    fn identity(&self) -> Vec<usize> {
        match self.key.is_empty() {
            true => (0..self.columns.len()).collect(),
            false => self.key.clone(),
        }
    }

    fn value(row: &[Option<String>], column: usize) -> &str {
        row[column].as_deref().unwrap_or("NULL")
    }

    fn condition(&self, row: &[Option<String>]) -> String {
        self.identity()
            .into_iter()
            .map(|i| match &row[i] {
                Some(value) => format!("{}={value}", self.columns[i]),
                None => format!("{} IS NULL", self.columns[i]),
            })
            .collect::<Vec<_>>()
            .join(" AND ")
    }

    fn each(&self, write: impl Fn(&[Option<String>], &mut String)) -> String {
        let mut sql = String::new();
        for row in &self.rows {
            write(row, &mut sql);
        }
        sql.trim().to_owned()
    }

    pub fn select(&self) -> String {
        let columns = self.columns.join(", ");
        self.each(|row, sql| {
            let _ = write!(
                sql,
                "SELECT {columns}\nFROM {}\nWHERE {};\n",
                self.table,
                self.condition(row)
            );
        })
    }

    /// One statement for all the rows.
    pub fn select_many(&self) -> String {
        let key = self.identity();
        let many = key.len() > 1;
        let wrap = |list: String| if many { format!("({list})") } else { list };
        let names: Vec<&str> = key.iter().map(|&i| self.columns[i].as_str()).collect();
        let values: Vec<String> = self
            .rows
            .iter()
            .map(|row| {
                let values: Vec<&str> = key.iter().map(|&i| Self::value(row, i)).collect();
                wrap(values.join(","))
            })
            .collect();
        let (between, end) = if many { (",\n", "\n") } else { (",", "") };
        let start = if many { "\n" } else { "" };
        format!(
            "SELECT {}\nFROM {}\nWHERE {} IN ({start}{}{end});",
            self.columns.join(", "),
            self.table,
            wrap(names.join(",")),
            values.join(between)
        )
    }

    pub fn insert(&self) -> String {
        let columns = self.columns.join(", ");
        self.each(|row, sql| {
            let values: Vec<&str> = (0..row.len()).map(|i| Self::value(row, i)).collect();
            let _ = write!(
                sql,
                "INSERT INTO {}\n({columns})\nVALUES({});\n",
                self.table,
                values.join(", ")
            );
        })
    }

    pub fn update(&self) -> String {
        let mut set: Vec<usize> = (0..self.columns.len())
            .filter(|i| !self.key.contains(i))
            .collect();
        if set.is_empty() {
            set = self.key.clone();
        }
        self.each(|row, sql| {
            let set: Vec<String> = set
                .iter()
                .map(|&i| format!("{}={}", self.columns[i], Self::value(row, i)))
                .collect();
            let _ = write!(sql, "UPDATE {}\nSET {}", self.table, set.join(", "));
            if !self.key.is_empty() {
                let _ = write!(sql, "\nWHERE {}", self.condition(row));
            }
            sql.push_str(";\n");
        })
    }

    pub fn delete(&self) -> String {
        self.each(|row, sql| {
            let _ = write!(
                sql,
                "DELETE FROM {}\nWHERE {};\n",
                self.table,
                self.condition(row)
            );
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str, kind: Kind) -> Column {
        Column {
            name: name.into(),
            kind,
            default: None,
            auto: false,
        }
    }

    fn orders() -> Table {
        let mut id = column("id", Kind::Number);
        id.auto = true;
        id.default = Some("nextval('s')".into());
        Table {
            name: "public.orders".into(),
            bare: "orders".into(),
            columns: vec![
                id,
                column("client", Kind::Number),
                column("note", Kind::Text),
            ],
            key: vec![0],
            foreign_keys: vec![ForeignKey {
                columns: vec!["client".into()],
                table: "public.clients".into(),
                referred: vec!["id".into()],
            }],
        }
    }

    fn clients() -> Table {
        Table {
            name: "public.clients".into(),
            bare: "clients".into(),
            columns: vec![column("id", Kind::Number), column("paid", Kind::Boolean)],
            key: vec![0],
            foreign_keys: vec![],
        }
    }

    #[test]
    fn statements_of_a_table() {
        let tables = [orders()];
        assert_eq!(
            select(&tables),
            "SELECT id, client, note\nFROM public.orders;"
        );
        assert_eq!(
            insert(&tables),
            "INSERT INTO public.orders\n(id, client, note)\nVALUES(nextval('s'), 0, '');"
        );
        assert_eq!(
            update(&tables),
            "UPDATE public.orders\nSET client=0, note=''\nWHERE id=nextval('s');"
        );
        assert_eq!(
            delete(&tables),
            "DELETE FROM public.orders\nWHERE id=nextval('s');"
        );
        assert_eq!(
            merge(&tables),
            "MERGE INTO public.orders AS tgt\nUSING SOURCE_TABLE AS src\nON (tgt.id=src.id)\n\
             WHEN MATCHED\nTHEN UPDATE SET\nclient=src.client, note=src.note\n\
             WHEN NOT MATCHED\nTHEN INSERT (client, note)\nVALUES (src.client, src.note);"
        );
    }

    #[test]
    fn joins_follow_foreign_keys() {
        let tables = [clients(), orders()];
        let none = |_: &str| false;
        assert_eq!(
            join(&tables, true, none),
            "SELECT c.*, o.*\nFROM public.clients c\n\tJOIN public.orders o ON o.client = c.id"
        );
        assert_eq!(
            join(&tables, false, none),
            "SELECT c.*, o.*\nFROM public.clients c, public.orders o\nWHERE \n\to.client = c.id"
        );
    }

    #[test]
    fn statements_of_rows() {
        let some = |v: &str| Some(v.to_owned());
        let rows = Rows {
            table: "s.t".into(),
            columns: vec!["a".into(), "b".into(), "c".into()],
            key: vec![0, 1],
            rows: vec![
                vec![some("1"), some("2"), some("'x'")],
                vec![some("3"), None, None],
            ],
        };
        assert_eq!(
            rows.update(),
            "UPDATE s.t\nSET c='x'\nWHERE a=1 AND b=2;\nUPDATE s.t\nSET c=NULL\nWHERE a=3 AND b IS NULL;"
        );
        assert_eq!(
            rows.select_many(),
            "SELECT a, b, c\nFROM s.t\nWHERE (a,b) IN (\n(1,2),\n(3,NULL)\n);"
        );
        assert_eq!(
            Rows {
                key: vec![],
                rows: rows.rows[1..].to_vec(),
                ..rows
            }
            .delete(),
            "DELETE FROM s.t\nWHERE a=3 AND b IS NULL AND c IS NULL;"
        );
    }
}
