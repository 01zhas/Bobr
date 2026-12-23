//! "Compare objects" of the navigator, as the wizard of DBeaver: what to compare and where the
//! report goes. The objects are read through [`Source`], the comparison and the report are
//! `bobr_catalog::compare::objects`.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use bobr_catalog::compare::objects::{Node, Options, Property, compare};
use bobr_catalog::{Answer, Object, ObjectKind, Request, Segment};
use bobr_providers::pg;
use bobr_workspace::write_atomic;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{Context, SharedString, Window, div};

use super::model::ObjectRef;
use super::{Source, group_label};
use crate::i18n::tr;

/// The choices of the last comparison, with the names DBeaver gives them.
const SETTINGS: &str = "compare.json";

/// One comparison reads at most this many objects, so that it ends and fits in memory.
const LIMIT: usize = 20_000;

/// One selected row of the navigator.
pub struct Target {
    /// Opens the reader of its connection. It blocks.
    pub open: Box<dyn Fn() -> Result<Arc<dyn Source>, String> + Send + Sync>,
    /// The path of the object, or of the object which holds the folder.
    pub path: Vec<Segment>,
    /// The kind of the objects when a folder such as "Tables" is selected.
    pub folder: Option<ObjectKind>,
    /// The path from the connection, as the head of the report shows it.
    pub full_name: String,
}

/// Two targets are the same row of the navigator.
impl PartialEq for Target {
    fn eq(&self, other: &Self) -> bool {
        (&self.path, self.folder, &self.full_name) == (&other.path, other.folder, &other.full_name)
    }
}

impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.full_name)
    }
}

#[derive(Clone, Copy, Default)]
struct Settings {
    options: Options,
    to_file: bool,
}

impl Settings {
    fn read(path: &Path) -> Self {
        let stored: serde_json::Value = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let flag = |key: &str, default: bool| stored[key].as_bool().unwrap_or(default);
        let default = Options::default();
        Self {
            options: Options {
                skip_system: flag("skipSystem", default.skip_system),
                lazy_properties: flag("compareLazy", default.lazy_properties),
                only_structure: flag("compareStructure", default.only_structure),
                only_differences: flag("showDifference", default.only_differences),
                scripts: flag("compareScripts", default.scripts),
            },
            to_file: stored["outputType"] == "FILE",
        }
    }

    fn write(&self, path: &Path) -> std::io::Result<()> {
        let stored = serde_json::json!({
            "skipSystem": self.options.skip_system,
            "compareLazy": self.options.lazy_properties,
            "compareStructure": self.options.only_structure,
            "showDifference": self.options.only_differences,
            "compareScripts": self.options.scripts,
            "outputType": if self.to_file { "FILE" } else { "BROWSER" },
        });
        write_atomic(path, stored.to_string().as_bytes()).map_err(std::io::Error::other)
    }
}

struct Loader<'a> {
    source: &'a dyn Source,
    options: Options,
    cancel: &'a AtomicBool,
    left: usize,
}

impl Loader<'_> {
    /// The objects of one list. What the role may not see is not there, as in DBeaver.
    fn list(&mut self, path: Vec<Segment>, request: Request) -> Result<Vec<Object>, String> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(tr("objects.compare.cancelled").to_string());
        }
        let objects = match self.source.load(path, request) {
            Answer::Complete(objects) => objects,
            Answer::Denied(_) => Vec::new(),
            Answer::Failed(error) => return Err(error.to_string()),
            // a part of a list would show the rest as missing
            Answer::Partial(_) | Answer::Stale => {
                return Err(tr("objects.compare.partial").to_string());
            }
        };
        self.left = self
            .left
            .checked_sub(objects.len())
            .ok_or_else(|| tr("objects.compare.too_big").to_string())?;
        Ok(objects)
    }

    /// The object at `path` with everything below it.
    fn object(&mut self, path: &[Segment], object: &Object) -> Result<Node, String> {
        let kind = object.kind;
        let name = object.name.to_string();
        let mut node = Node {
            name: name.clone(),
            display_name: name.clone(),
            kind: format!("{kind:?}"),
            properties: vec![property("name", name.clone())],
            ..Node::default()
        };
        for (key, value) in &object.properties {
            if **key == *"system" {
                node.system = **value == *"true";
            } else {
                node.properties.push(property(key, value.to_string()));
            }
        }
        if has_ddl(path) {
            let value = if self.options.scripts || self.options.lazy_properties {
                let (database, inside) = pg::within(path);
                let schema = match inside {
                    [above, _, ..] => above.name.as_ref(),
                    _ => "",
                };
                let object = ObjectRef::new(kind, schema, name.as_str()).in_database(database);
                Some(
                    self.source
                        .ddl(&object)
                        .map_err(|error| error.to_string())?,
                )
            } else {
                None
            };
            node.properties.push(Property {
                id: "objectDefinitionText".to_owned(),
                title: tr("objects.page.ddl").to_string(),
                lazy: true,
                hidden: true,
                value,
            });
        }
        // what is skipped is not read either
        if !(node.system && self.options.skip_system) {
            for &kind in pg::children(path) {
                if compared(kind) {
                    node.children.push(self.folder(path, kind)?);
                }
            }
        }
        Ok(node)
    }

    /// A folder such as "Tables" below the object at `path`.
    fn folder(&mut self, path: &[Segment], kind: ObjectKind) -> Result<Node, String> {
        let name = group_label(kind).to_string();
        let mut node = Node {
            name: name.clone(),
            display_name: name,
            kind: "Folder".to_owned(),
            folder: true,
            ..Node::default()
        };
        for object in self.list(path.to_vec(), Request::List(kind))? {
            let mut below = path.to_vec();
            below.push(Segment::new(kind, &*object.name));
            node.children.push(self.object(&below, &object)?);
        }
        Ok(node)
    }

    fn target(&mut self, target: &Target) -> Result<Node, String> {
        let mut node = match target.folder {
            Some(kind) => self.folder(&target.path, kind)?,
            None => {
                let Some((last, above)) = target.path.split_last() else {
                    return Err(tr("objects.compare.gone").to_string());
                };
                let named = Request::Named(last.kind, last.name.clone());
                let found = self.list(above.to_vec(), named)?;
                let Some(object) = found.first() else {
                    return Err(tr("objects.compare.gone").to_string());
                };
                self.object(&target.path, object)?
            }
        };
        node.full_name = target.full_name.clone();
        Ok(node)
    }
}

/// Rights and dependencies are pages of an object in DBeaver, not folders of the navigator, and
/// the running sessions and locks are not parts of a database.
fn compared(kind: ObjectKind) -> bool {
    !matches!(
        kind,
        ObjectKind::Privilege
            | ObjectKind::Dependency
            | ObjectKind::Reference
            | ObjectKind::ServerSession
            | ObjectKind::Lock
    )
}

/// The objects whose script [`Source::ddl`] makes.
fn has_ddl(path: &[Segment]) -> bool {
    use ObjectKind::*;
    path.last().is_some_and(|last| {
        matches!(
            last.kind,
            Table
                | ForeignTable
                | View
                | Procedure
                | Schema
                | Sequence
                | DataType
                | Database
                | Role
                | Tablespace
                | Extension
                | EventTrigger
                | Publication
                | ForeignWrapper
                | ForeignServer
        )
    })
}

fn property(key: &str, value: String) -> Property {
    let label = format!("objects.property.{key}");
    let title = tr(&label);
    Property {
        id: key.to_owned(),
        // a property which has no translation keeps its name
        title: if title == label {
            key.to_owned()
        } else {
            title
        },
        value: Some(value),
        ..Property::default()
    }
}

/// Reads the selected objects and writes the report. It blocks.
pub fn report(targets: &[Target], options: Options, cancel: &AtomicBool) -> Result<String, String> {
    let mut left = LIMIT;
    let mut roots = Vec::new();
    for target in targets {
        let source = (target.open)()?;
        let mut loader = Loader {
            source: &*source,
            options,
            cancel,
            left,
        };
        roots.push(loader.target(target)?);
        left = loader.left;
    }
    Ok(compare(&roots, &options).html(options.only_differences))
}

/// A new file which only this user reads: the report names objects and may quote their code.
fn temporary(report: &str) -> std::io::Result<PathBuf> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());
    let name = format!("bobr-compare-{}-{now}-{next}.html", std::process::id());
    let path = std::env::temp_dir().join(name);
    let mut file = std::fs::OpenOptions::new();
    file.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
    file.open(&path)?.write_all(report.as_bytes())?;
    Ok(path)
}

fn file_url(path: &Path) -> String {
    let mut url = "file://".to_owned();
    for byte in path.to_string_lossy().bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~:".contains(&byte) {
            url.push(char::from(byte));
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

/// Shows the dialog which compares `targets`.
pub fn show(targets: Arc<Vec<Target>>, data: PathBuf, window: &mut Window, cx: &mut gpui_kit::App) {
    let settings = data.join(SETTINGS);
    let view = cx.new(|_| CompareView {
        chosen: Settings::read(&settings),
        settings,
        targets,
        cancel: Arc::default(),
        running: false,
        message: None,
    });
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(tr("objects.compare.title"))
            .child(view.clone())
    });
}

struct CompareView {
    targets: Arc<Vec<Target>>,
    chosen: Settings,
    settings: PathBuf,
    cancel: Arc<AtomicBool>,
    running: bool,
    message: Option<String>,
}

/// Closing the dialog stops the reading.
impl Drop for CompareView {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl CompareView {
    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.running = true;
        self.message = self
            .chosen
            .write(&self.settings)
            .err()
            .map(|error| error.to_string());
        let (targets, options) = (self.targets.clone(), self.chosen.options);
        let cancel = self.cancel.clone();
        let made = cx.background_spawn(async move { report(&targets, options, &cancel) });
        cx.spawn_in(window, async move |this, cx| {
            let made = made.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.running = false;
                match made {
                    Ok(report) => this.deliver(report, window, cx),
                    Err(error) => this.message = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn deliver(&mut self, report: String, window: &mut Window, cx: &mut Context<Self>) {
        if !self.chosen.to_file {
            match temporary(&report) {
                Ok(path) => {
                    cx.open_url(&file_url(&path));
                    window.close_dialog(cx);
                }
                Err(error) => self.message = Some(error.to_string()),
            }
            return;
        }
        let start = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        let path = cx.prompt_for_new_path(&start, Some("compare-report.html"));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            let written = write_atomic(&path, report.as_bytes());
            _ = this.update_in(cx, |this, window, cx| match written {
                Ok(()) => window.close_dialog(cx),
                Err(error) => {
                    this.message = Some(error.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn check(
        &self,
        id: &'static str,
        label: &'static str,
        on: bool,
        set: fn(&mut Settings, bool),
        cx: &mut Context<Self>,
    ) -> Checkbox {
        Checkbox::new(id)
            .label(tr(label))
            .checked(on)
            .disabled(self.running)
            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                set(&mut this.chosen, *on);
                cx.notify();
            }))
    }
}

impl Render for CompareView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Settings { options, to_file } = self.chosen;
        let names: Vec<SharedString> = self
            .targets
            .iter()
            .map(|target| target.full_name.clone().into())
            .collect();
        v_flex()
            .gap_2()
            .children(names.into_iter().map(|name| div().child(name)))
            .child(self.check(
                "skip-system",
                "objects.compare.skip_system",
                options.skip_system,
                |s, on| s.options.skip_system = on,
                cx,
            ))
            .child(self.check(
                "lazy",
                "objects.compare.lazy",
                options.lazy_properties,
                |s, on| s.options.lazy_properties = on,
                cx,
            ))
            .child(self.check(
                "structure",
                "objects.compare.structure",
                options.only_structure,
                |s, on| s.options.only_structure = on,
                cx,
            ))
            .child(self.check(
                "scripts",
                "objects.compare.scripts",
                options.scripts,
                |s, on| s.options.scripts = on,
                cx,
            ))
            .child(self.check(
                "differences",
                "objects.compare.differences",
                options.only_differences,
                |s, on| s.options.only_differences = on,
                cx,
            ))
            .child(self.check(
                "to-file",
                "objects.compare.to_file",
                to_file,
                |s, on| s.to_file = on,
                cx,
            ))
            .when(self.running, |view| view.child(tr("objects.loading")))
            .when_some(self.message.clone(), |view, message| {
                view.child(div().text_color(cx.theme().danger).child(message))
            })
            .child(
                h_flex().justify_end().child(
                    Button::new("compare")
                        .small()
                        .primary()
                        .disabled(self.running)
                        .label(tr("objects.page.compare"))
                        .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
                ),
            )
    }
}
