//! A new object of the server or of a table: its fields, the statement
//! they make, and the dialog which runs it after the user has seen it.

use std::sync::Arc;

use bobr_catalog::ObjectKind;
use bobr_providers::pg::{literal, quote_identifier as quote};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, SharedString, Subscription, Window, div};

use super::Source;
use super::changes::{Refusal, attributes};
use crate::connection::Profile;
use crate::i18n::tr;
use bobr_providers::Settings;

/// The kinds which can be made here.
pub fn creatable(kind: ObjectKind) -> bool {
    !fields(kind).is_empty()
}

/// The catalog keys of the fields of a new object of `kind`; the first one is its name.
pub fn fields(kind: ObjectKind) -> &'static [&'static str] {
    use ObjectKind::*;
    const NAME: &str = "objects.field.name";
    const FUNCTION: &str = "objects.field.function";
    const OPTIONS: &str = "objects.field.options";
    match kind {
        Schema | Database => &[NAME, "objects.field.owner"],
        Role => &[
            NAME,
            "objects.field.password",
            "objects.field.attributes",
            "objects.field.member_of",
        ],
        Table => &[NAME, "objects.field.columns"],
        View => &[NAME, "objects.field.query"],
        Sequence | Extension => &[NAME],
        Index => &[
            NAME,
            "objects.field.index_columns",
            "objects.field.unique",
            "objects.field.method",
        ],
        Key => &[NAME, "objects.field.constraint"],
        Trigger => &[
            NAME,
            "objects.field.event",
            "objects.field.for_each",
            FUNCTION,
        ],
        Policy => &[
            NAME,
            "objects.field.command",
            "objects.field.role",
            "objects.field.using",
            "objects.field.check",
        ],
        Partition => &[NAME, "objects.field.bound"],
        Procedure => &[
            NAME,
            "objects.field.arguments",
            "objects.field.returns",
            "objects.field.language",
        ],
        DataType => &[NAME, "objects.field.definition"],
        Publication => &[NAME, "objects.field.tables"],
        Subscription => &[
            NAME,
            "objects.field.connection",
            "objects.field.publications",
        ],
        EventTrigger => &[NAME, "objects.field.ddl_event", FUNCTION],
        Tablespace => &[NAME, "objects.field.location"],
        ForeignServer => &[NAME, OPTIONS],
        ForeignTable => &[
            NAME,
            "objects.field.columns",
            "objects.field.server",
            OPTIONS,
        ],
        _ => &[],
    }
}

/// Fields whose text is not shown: it may hold a password.
fn secret(label: &str) -> bool {
    matches!(label, "objects.field.password" | "objects.field.connection")
}

/// The options which a server of a known wrapper starts with, as the wrapper templates of
/// DBeaver name them.
fn server_options(wrapper: &str) -> Option<&'static str> {
    match wrapper {
        "postgres_fdw" => Some("host 'localhost', port '5432', dbname 'postgres'"),
        "mysql_fdw" => Some("host 'localhost', port '3306'"),
        "clickhousedb_fdw" => Some("host 'localhost', port '8123', dbname 'default'"),
        "oracle_fdw" => Some("dbserver '//localhost:1521/XE'"),
        "odbc_fdw" => Some("dsn ''"),
        _ => None,
    }
}

/// The options which point a server of `wrapper` to the database of a saved connection.
/// `None` when the connection names no host, or the wrapper takes none of this.
fn options_of(wrapper: &str, settings: &Settings) -> Option<String> {
    let quoted = |text: &str| format!("'{}'", text.replace('\'', "''"));
    let host = settings.host.as_deref().filter(|host| !host.is_empty())?;
    let port = settings.port.as_deref().filter(|port| !port.is_empty());
    let database = settings.database.as_deref().filter(|name| !name.is_empty());
    let mut options = vec![("host", host)];
    options.extend(port.map(|port| ("port", port)));
    match wrapper {
        "postgres_fdw" | "clickhousedb_fdw" => {
            options.extend(database.map(|name| ("dbname", name)));
        }
        "mysql_fdw" => {}
        "oracle_fdw" => {
            let port = port.unwrap_or("1521");
            let address = format!("//{host}:{port}/{}", database.unwrap_or_default());
            return Some(format!("dbserver {}", quoted(&address)));
        }
        _ => return None,
    }
    let options: Vec<String> = options
        .into_iter()
        .map(|(key, value)| format!("{key} {}", quoted(value)))
        .collect();
    Some(options.join(", "))
}

/// What a new function does until its source is edited.
const BODY: &str = "$function$\nBEGIN\n    -- to be written\nEND\n$function$";

/// SQL of the user's own must not end the statement it is put into.
fn inside(text: &str) -> Result<&str, Refusal> {
    let text = text.trim();
    if text.is_empty() {
        Err("objects.refused.empty")
    } else if text.contains(';') || text.contains("--") || text.contains("/*") {
        Err("objects.refused.sql")
    } else {
        Ok(text)
    }
}

/// The statement which makes the object. `schema` is where it goes, for what belongs to one; a
/// foreign server has its wrapper there. `relation` is the table of what hangs on a table.
pub fn statement(
    kind: ObjectKind,
    schema: &str,
    relation: &str,
    values: &[String],
) -> Result<String, Refusal> {
    let value = |at: usize| values.get(at).map_or("", |text| text.as_str());
    let name = value(0);
    if name.trim().is_empty() {
        return Err("objects.refused.empty");
    }
    let target = if schema.is_empty() {
        quote(name)
    } else {
        format!("{}.{}", quote(schema), quote(name))
    };
    let owned = |word: &str| match value(1) {
        "" => String::new(),
        owner => format!(" {word} {}", quote(owner)),
    };
    let table = format!("{}.{}", quote(schema), quote(relation));
    // empty leaves the word of the database
    let optional = |at: usize, word: &str| -> Result<String, Refusal> {
        match value(at).trim() {
            "" => Ok(String::new()),
            text => Ok(format!(" {word} {}", inside(text)?)),
        }
    };
    let bracketed = |at: usize, word: &str| -> Result<String, Refusal> {
        match value(at).trim() {
            "" => Ok(String::new()),
            text => Ok(format!(" {word} ({})", inside(text)?)),
        }
    };
    Ok(match kind {
        ObjectKind::Schema => format!("CREATE SCHEMA {}{}", quote(name), owned("AUTHORIZATION")),
        ObjectKind::Database => format!("CREATE DATABASE {}{}", quote(name), owned("OWNER")),
        ObjectKind::Role => {
            let mut sql = format!("CREATE ROLE {}", quote(name));
            if !value(1).is_empty() {
                sql.push_str(&format!(" PASSWORD {}", literal(value(1))));
            }
            if !value(2).trim().is_empty() {
                sql.push_str(&format!(" {}", attributes(value(2))?));
            }
            let groups: Vec<String> = value(3)
                .split(',')
                .map(str::trim)
                .filter(|group| !group.is_empty())
                .map(quote)
                .collect();
            if !groups.is_empty() {
                sql.push_str(&format!(" IN ROLE {}", groups.join(", ")));
            }
            sql
        }
        ObjectKind::Table => format!("CREATE TABLE {target} ({})", inside(value(1))?),
        ObjectKind::View => {
            let query = inside(value(1))?;
            let first = query.split_whitespace().next().unwrap_or_default();
            if !first.eq_ignore_ascii_case("select") && !first.eq_ignore_ascii_case("with") {
                return Err("objects.refused.query");
            }
            format!("CREATE VIEW {target} AS {query}")
        }
        ObjectKind::Sequence => format!("CREATE SEQUENCE {target}"),
        ObjectKind::Extension => format!("CREATE EXTENSION {}", quote(name)),
        ObjectKind::Index => {
            let unique = match value(2).trim() {
                "" => "",
                word if word.eq_ignore_ascii_case("unique") => "UNIQUE ",
                _ => return Err("objects.refused.unique"),
            };
            format!(
                "CREATE {unique}INDEX {} ON {table}{} ({})",
                quote(name),
                optional(3, "USING")?,
                inside(value(1))?
            )
        }
        ObjectKind::Key => format!(
            "ALTER TABLE {table} ADD CONSTRAINT {} {}",
            quote(name),
            inside(value(1))?
        ),
        ObjectKind::Trigger => {
            let each = match value(2).trim() {
                "" => "ROW",
                word => inside(word)?,
            };
            format!(
                "CREATE TRIGGER {} {} ON {table} FOR EACH {each} EXECUTE FUNCTION {}()",
                quote(name),
                inside(value(1))?,
                inside(value(3))?
            )
        }
        ObjectKind::Policy => format!(
            "CREATE POLICY {} ON {table}{}{}{}{}",
            quote(name),
            optional(1, "FOR")?,
            optional(2, "TO")?,
            bracketed(3, "USING")?,
            bracketed(4, "WITH CHECK")?
        ),
        ObjectKind::Partition => {
            format!(
                "CREATE TABLE {target} PARTITION OF {table} {}",
                inside(value(1))?
            )
        }
        // without a result type it is a procedure
        ObjectKind::Procedure => {
            let arguments = match value(1).trim() {
                "" => "",
                text => inside(text)?,
            };
            let language = match value(3).trim() {
                "" => "plpgsql",
                word => inside(word)?,
            };
            let returns = value(2).trim();
            let (word, returns) = match returns {
                "" => ("PROCEDURE", String::new()),
                result => ("FUNCTION", format!(" RETURNS {}", inside(result)?)),
            };
            // the server checks that a SQL body gives the type the function promises
            let body = if !language.eq_ignore_ascii_case("sql") {
                BODY.to_owned()
            } else {
                let result = value(2).trim();
                let result = match result.split_at_checked(6) {
                    Some((word, one)) if word.eq_ignore_ascii_case("setof ") => one.trim(),
                    _ => result,
                };
                let cast = match result {
                    "" => String::new(),
                    result => format!("::{result}"),
                };
                format!("$function$\nSELECT NULL{cast}\n$function$")
            };
            format!("CREATE {word} {target}({arguments}){returns} LANGUAGE {language} AS {body}")
        }
        ObjectKind::DataType => {
            let definition = inside(value(1))?;
            match definition.split_at_checked(7) {
                Some((word, base)) if word.eq_ignore_ascii_case("domain ") => {
                    format!("CREATE DOMAIN {target} AS {}", base.trim())
                }
                _ => format!("CREATE TYPE {target} AS {definition}"),
            }
        }
        ObjectKind::Publication => {
            let tables = match value(1).trim() {
                "" => "ALL TABLES".to_owned(),
                tables => format!("TABLE {}", inside(tables)?),
            };
            format!("CREATE PUBLICATION {} FOR {tables}", quote(name))
        }
        ObjectKind::Subscription => {
            let publications: Vec<String> = value(2)
                .split(',')
                .map(str::trim)
                .filter(|publication| !publication.is_empty())
                .map(quote)
                .collect();
            if value(1).trim().is_empty() || publications.is_empty() {
                return Err("objects.refused.empty");
            }
            format!(
                "CREATE SUBSCRIPTION {} CONNECTION {} PUBLICATION {}",
                quote(name),
                literal(value(1)),
                publications.join(", ")
            )
        }
        ObjectKind::EventTrigger => format!(
            "CREATE EVENT TRIGGER {} ON {} EXECUTE FUNCTION {}()",
            quote(name),
            inside(value(1))?,
            inside(value(2))?
        ),
        ObjectKind::Tablespace => {
            if value(1).trim().is_empty() {
                return Err("objects.refused.empty");
            }
            format!(
                "CREATE TABLESPACE {} LOCATION {}",
                quote(name),
                literal(value(1))
            )
        }
        ObjectKind::ForeignServer => format!(
            "CREATE SERVER {} FOREIGN DATA WRAPPER {}{}",
            quote(name),
            quote(schema),
            bracketed(1, "OPTIONS")?
        ),
        ObjectKind::ForeignTable => {
            if value(2).trim().is_empty() {
                return Err("objects.refused.empty");
            }
            format!(
                "CREATE FOREIGN TABLE {target} ({}) SERVER {}{}",
                inside(value(1))?,
                quote(value(2).trim()),
                bracketed(3, "OPTIONS")?
            )
        }
        _ => return Err("objects.refused.unread"),
    })
}

/// Called after the statement ran.
pub type Done = Box<dyn Fn(&mut Window, &mut App)>;

/// The form of a new object.
pub struct CreateView {
    kind: ObjectKind,
    schema: String,
    relation: String,
    source: Arc<dyn Source>,
    fields: Vec<Entity<InputState>>,
    /// The names of saved connections and the server options each one gives.
    saved: Vec<(String, String)>,
    /// The place in `saved` which the next click takes.
    next: usize,
    running: bool,
    error: Option<SharedString>,
    done: Done,
    _subscriptions: Vec<Subscription>,
}

impl CreateView {
    pub fn new(
        kind: ObjectKind,
        schema: String,
        relation: String,
        source: Arc<dyn Source>,
        done: Done,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = Vec::new();
        let fields: Vec<Entity<InputState>> = fields(kind)
            .iter()
            .map(|label| {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder(tr(label)));
                if secret(label) {
                    input.update(cx, |input, cx| input.set_masked(true, window, cx));
                }
                subscriptions.push(cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                }));
                input
            })
            .collect();
        // the options follow the name of the server
        if let (ObjectKind::ForeignServer, Some(options), Some(input)) =
            (kind, server_options(&schema), fields.get(1))
        {
            input.update(cx, |input, cx| input.set_value(options, window, cx));
        }
        Self {
            kind,
            schema,
            relation,
            source,
            fields,
            saved: Vec::new(),
            next: 0,
            running: false,
            error: None,
            done,
            _subscriptions: subscriptions,
        }
    }

    /// Lets a new foreign server take its options from one of these connections.
    pub fn offer(&mut self, profiles: &[Profile]) {
        if self.kind == ObjectKind::ForeignServer {
            self.saved = profiles
                .iter()
                .filter_map(|profile| {
                    let options = options_of(&self.schema, &profile.settings)?;
                    Some((profile.name.clone(), options))
                })
                .collect();
        }
    }

    /// Fills the options from the next saved connection.
    pub fn take_saved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, options)) = self.saved.get(self.next) else {
            return;
        };
        let options = options.clone();
        self.next = (self.next + 1) % self.saved.len();
        self.fill(1, &options, window, cx);
    }

    pub fn fill(&mut self, field: usize, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.fields.get(field) {
            input.update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
            cx.notify();
        }
    }

    fn texts(&self, cx: &App) -> Vec<String> {
        self.fields
            .iter()
            .map(|field| field.read(cx).value().to_string())
            .collect()
    }

    /// The statement the form would run, or why there is none. A password is not shown.
    pub fn preview(&self, cx: &App) -> Result<String, String> {
        let mut texts = self.texts(cx);
        for (text, label) in texts.iter_mut().zip(fields(self.kind)) {
            if secret(label) && !text.is_empty() {
                *text = "***".to_owned();
            }
        }
        statement(self.kind, &self.schema, &self.relation, &texts).map_err(tr)
    }

    /// What the database said about the last try.
    pub fn problem(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Runs the statement of the preview.
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(sql) = statement(self.kind, &self.schema, &self.relation, &self.texts(cx)) else {
            return;
        };
        if self.running {
            return;
        }
        self.running = true;
        self.error = None;
        cx.notify();
        let source = self.source.clone();
        let run = cx.background_spawn(async move { source.apply(&sql) });
        cx.spawn_in(window, async move |this, cx| {
            let result = run.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.running = false;
                match result {
                    Ok(()) => {
                        window.close_dialog(cx);
                        (this.done)(window, cx);
                    }
                    Err(error) => this.error = Some(error.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for CreateView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let preview = self.preview(cx);
        let ready = preview.is_ok() && !self.running;
        v_flex()
            .gap_2()
            .children(self.fields.iter().map(|field| Input::new(field).small()))
            .when_some(self.saved.get(self.next), |view, (name, _)| {
                view.child(
                    Button::new("from-connection")
                        .small()
                        .label(format!("{} {name}", tr("objects.from_connection")))
                        .on_click(cx.listener(|this, _, window, cx| this.take_saved(window, cx))),
                )
            })
            .child(
                div()
                    .font_family(cx.theme().mono_font_family.clone())
                    .child(preview.unwrap_or_else(|why| why)),
            )
            .when_some(self.error.clone(), |view, error| {
                view.child(div().text_color(cx.theme().danger).child(error))
            })
            .child(
                Button::new("execute")
                    .small()
                    .primary()
                    .disabled(!ready)
                    .label(tr("objects.execute"))
                    .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))),
            )
    }
}
