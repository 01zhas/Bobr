use std::path::{Path, PathBuf};
use std::sync::Arc;

use bobr_providers::maven::{Artifact, CENTRAL, Metadata, install};
use bobr_providers::{Driver, DriverRegistry, save_user_drivers, user_drivers};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Selectable as _, Sizable as _, WindowExt as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Entity, SharedString, Task, Window, div, px};

use crate::connection::Java;
use crate::connection::model::POSTGRESQL;
use crate::i18n::tr;

/// Reads an HTTPS address; tests give their own answers.
pub type Fetch = Arc<dyn Fn(&str) -> Result<Vec<u8>, bobr_core::Error> + Send + Sync>;

/// The Java version of the worker, by which profiles of a POM are chosen.
const JAVA: &str = "21";

/// The newest versions which the list offers.
const OFFERED: usize = 20;

const FIELDS: [&str; 6] = ["label", "class", "url", "port", "database", "user"];

pub fn show(root: &Path, window: &mut Window, cx: &mut App) {
    let java = Java::from_environment(root);
    let fetch: Fetch = Arc::new(bobr_providers::maven::curl);
    let view = cx.new(|cx| DriverManager::new(java.drivers, fetch, window, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(tr("drivers.title"))
            .w(px(760.))
            .child(view.clone())
    });
}

pub struct DriverManager {
    directory: PathBuf,
    fetch: Fetch,
    drivers: DriverRegistry,
    selected: String,
    inputs: Vec<Entity<InputState>>,
    properties: Entity<TextareaState>,
    artifacts: Entity<TextareaState>,
    jar: Entity<InputState>,
    version: Entity<InputState>,
    versions: Vec<String>,
    message: Option<(String, bool)>,
    task: Option<Task<()>>,
}

impl DriverManager {
    pub fn new(
        directory: PathBuf,
        fetch: Fetch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let inputs = FIELDS
            .iter()
            .map(|_| cx.new(|cx| InputState::new(window, cx)))
            .collect();
        let area = |window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| TextareaState::new(window, cx).rows(3))
        };
        let properties = area(window, cx);
        let artifacts = area(window, cx);
        let jar = cx.new(|cx| InputState::new(window, cx).placeholder(tr("connection.jar_path")));
        let version = cx.new(|cx| InputState::new(window, cx).placeholder("RELEASE"));
        let drivers = DriverRegistry::with_user(&directory);
        let mut this = Self {
            directory,
            fetch,
            drivers,
            selected: String::new(),
            inputs,
            properties,
            artifacts,
            jar,
            version,
            versions: Vec::new(),
            message: None,
            task: None,
        };
        this.select(POSTGRESQL, window, cx);
        this
    }

    pub fn selected(&self) -> &str {
        &self.selected
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_ref().map(|(text, _)| text.as_str())
    }

    pub fn drivers(&self) -> &DriverRegistry {
        &self.drivers
    }

    /// Whether the user made the selected driver and may change it.
    fn own(&self) -> bool {
        self.selected != POSTGRESQL
    }

    /// Where the files of the selected driver are.
    fn folder(&self) -> PathBuf {
        if self.own() {
            self.directory.join(&self.selected)
        } else {
            self.directory.clone()
        }
    }

    fn files(&self) -> Vec<String> {
        let entries = std::fs::read_dir(self.folder()).into_iter().flatten();
        let mut names: Vec<String> = entries
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".jar"))
            .collect();
        names.sort();
        names
    }

    pub fn select(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(driver) = self.drivers.get(id).cloned() else {
            return;
        };
        self.selected = driver.id.clone();
        let values = [
            Some(driver.label),
            Some(driver.class),
            Some(driver.url_template),
            driver.default_port,
            driver.default_database,
            driver.default_user,
        ];
        for (input, value) in self.inputs.iter().zip(values) {
            input.update(cx, |input, cx| {
                input.set_value(value.unwrap_or_default(), window, cx)
            });
        }
        let properties: Vec<String> = driver
            .properties
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        self.properties.update(cx, |area, cx| {
            area.set_value(properties.join("\n"), window, cx)
        });
        self.artifacts.update(cx, |area, cx| {
            area.set_value(driver.artifacts.join("\n"), window, cx)
        });
        self.versions.clear();
        self.message = None;
        cx.notify();
    }

    fn say(&mut self, text: String, failed: bool, cx: &mut Context<Self>) {
        self.message = Some((text, failed));
        cx.notify();
    }

    /// The selected driver as the fields hold it.
    fn edited(&self, id: &str, cx: &App) -> Option<Driver> {
        let mut value = self.drivers.get(&self.selected)?.to_value();
        for (key, input) in FIELDS.iter().zip(&self.inputs) {
            value[*key] = input.read(cx).value().trim().into();
        }
        value["id"] = id.into();
        value["properties"] = self
            .properties
            .read(cx)
            .value()
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned().into()))
            .filter(|(name, _)| !name.is_empty())
            .collect::<serde_json::Map<String, serde_json::Value>>()
            .into();
        value["artifacts"] = self
            .artifacts
            .read(cx)
            .value()
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .into();
        Driver::from_value(&value)
    }

    fn store(&mut self, own: Vec<Driver>, cx: &mut Context<Self>) -> bool {
        if let Err(error) = save_user_drivers(&self.directory, &own) {
            self.say(error.to_string(), true, cx);
            return false;
        }
        self.drivers = DriverRegistry::with_user(&self.directory);
        true
    }

    /// A new driver of the user, as a copy of the selected one.
    pub fn copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = (1..)
            .map(|n| format!("custom-{n}"))
            .find(|id| self.drivers.get(id).is_none() && !self.directory.join(id).exists())
            .expect("there are more numbers than drivers");
        let Some(mut driver) = self.edited(&id, cx) else {
            return self.say(tr("drivers.incomplete"), true, cx);
        };
        driver.label = format!("{} ({})", driver.label, tr("drivers.copy"));
        let mut own = user_drivers(&self.directory);
        own.push(driver);
        if self.store(own, cx) {
            self.select(&id, window, cx);
        }
    }

    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.selected.clone();
        let Some(driver) = self.own().then(|| self.edited(&id, cx)).flatten() else {
            return self.say(tr("drivers.incomplete"), true, cx);
        };
        let mut own = user_drivers(&self.directory);
        own.retain(|other| other.id != id);
        own.push(driver);
        if self.store(own, cx) {
            self.select(&id, window, cx);
            self.say(tr("drivers.saved"), false, cx);
        }
    }

    pub fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.own() {
            return;
        }
        let id = self.selected.clone();
        let mut own = user_drivers(&self.directory);
        own.retain(|other| other.id != id);
        // the files stay: they may be the only copy the user has
        if self.store(own, cx) {
            self.select(POSTGRESQL, window, cx);
        }
    }

    pub fn add_file(&mut self, path: &str, cx: &mut Context<Self>) {
        let path = Path::new(path.trim());
        let name = path.file_name().filter(|_| path.is_file());
        let Some(name) = name.filter(|_| path.extension().is_some_and(|e| e == "jar")) else {
            let message = format!("{}: {}", tr("connection.no_file"), path.display());
            return self.say(message, true, cx);
        };
        let folder = self.folder();
        let target = folder.join(name);
        let copied = std::fs::create_dir_all(&folder).and_then(|()| {
            if target == path {
                Ok(())
            } else {
                std::fs::copy(path, &target).map(drop)
            }
        });
        match copied {
            Ok(()) => {
                self.message = None;
                cx.notify();
            }
            Err(error) => self.say(format!("{}: {error}", target.display()), true, cx),
        }
    }

    fn remove_file(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Err(error) = std::fs::remove_file(self.folder().join(name)) {
            return self.say(error.to_string(), true, cx);
        }
        cx.notify();
    }

    /// The libraries of the driver as the field names them, with the typed version in place of
    /// the one of the first.
    fn wanted(&self, cx: &App) -> Result<Vec<Artifact>, bobr_core::Error> {
        let mut wanted = self
            .artifacts
            .read(cx)
            .value()
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| Artifact::parse(line.trim()))
            .collect::<Result<Vec<_>, _>>()?;
        let version = self.version.read(cx).value().trim().to_owned();
        if let Some(first) = wanted.first_mut().filter(|_| !version.is_empty()) {
            first.version = version;
        }
        Ok(wanted)
    }

    /// Downloads the libraries and what they need from Maven Central.
    pub fn download(&mut self, cx: &mut Context<Self>) {
        let wanted = match self.wanted(cx) {
            Ok(wanted) if !wanted.is_empty() => wanted,
            Ok(_) => return self.say(tr("drivers.no_artifacts"), true, cx),
            Err(error) => return self.say(error.to_string(), true, cx),
        };
        let (folder, fetch) = (self.folder(), self.fetch.clone());
        let result = cx.background_executor().spawn(async move {
            let mut files = Vec::new();
            for artifact in wanted {
                let found = install(&artifact, JAVA, CENTRAL, &folder, |url| fetch(url))?;
                files.extend(found);
            }
            Ok::<_, bobr_core::Error>(files)
        });
        self.say(tr("drivers.downloading"), false, cx);
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = result.await;
            _ = this.update(cx, |this, cx| {
                this.task = None;
                match result {
                    Ok(files) => {
                        let names: Vec<_> = files
                            .iter()
                            .filter_map(|file| file.file_name())
                            .map(|name| name.to_string_lossy())
                            .collect();
                        let text = format!("{}: {}", tr("drivers.downloaded"), names.join(", "));
                        this.say(text, false, cx);
                    }
                    Err(error) => this.say(error.to_string(), true, cx),
                }
            });
        }));
    }

    /// Asks Maven for the versions of the first library.
    pub fn list_versions(&mut self, cx: &mut Context<Self>) {
        let artifact = match self.wanted(cx).map(|all| all.into_iter().next()) {
            Ok(Some(artifact)) => artifact,
            Ok(None) => return self.say(tr("drivers.no_artifacts"), true, cx),
            Err(error) => return self.say(error.to_string(), true, cx),
        };
        let fetch = self.fetch.clone();
        let result = cx.background_executor().spawn(async move {
            let xml = fetch(&artifact.metadata_url(CENTRAL))?;
            Metadata::parse(&String::from_utf8_lossy(&xml))
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = result.await;
            _ = this.update(cx, |this, cx| {
                this.task = None;
                match result {
                    Ok(metadata) => {
                        let mut versions = metadata.versions;
                        versions.sort_by(|a, b| bobr_providers::maven::compare(b, a));
                        versions.truncate(OFFERED);
                        this.versions = versions;
                        this.message = None;
                        cx.notify();
                    }
                    Err(error) => this.say(error.to_string(), true, cx),
                }
            });
        }));
    }

    fn browse(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            _ = this.update(cx, |this, cx| {
                for path in paths {
                    this.add_file(&path.to_string_lossy(), cx);
                }
            });
        })
        .detach();
    }

    fn row(label: &str, control: impl IntoElement) -> gpui_kit::Div {
        h_flex()
            .gap_2()
            .child(div().w(px(110.)).child(tr(label)))
            .child(div().flex_1().child(control))
    }
}

impl Render for DriverManager {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let own = self.own();
        let list = v_flex()
            .id("drivers")
            .w(px(180.))
            .gap_1()
            .children(self.drivers.iter().map(|driver| {
                let id = driver.id.clone();
                Button::new(SharedString::from(id.clone()))
                    .label(driver.label.clone())
                    .ghost()
                    .selected(id == self.selected)
                    .on_click(cx.listener(move |this, _, window, cx| this.select(&id, window, cx)))
            }))
            .child(
                Button::new("copy-driver")
                    .label(tr("drivers.new"))
                    .on_click(cx.listener(|this, _, window, cx| this.copy(window, cx))),
            );
        let mut form = v_flex().flex_1().gap_2();
        for (key, input) in FIELDS.iter().zip(&self.inputs) {
            let label = format!("drivers.field.{key}");
            form = form.child(Self::row(&label, Input::new(input).disabled(!own)));
        }
        form = form
            .child(Self::row(
                "drivers.field.properties",
                Textarea::new(&self.properties).h(px(70.)).disabled(!own),
            ))
            .child(Self::row(
                "drivers.field.artifacts",
                Textarea::new(&self.artifacts).h(px(50.)).disabled(!own),
            ));
        let mut files = v_flex()
            .gap_1()
            .child(div().text_xs().child(self.folder().display().to_string()));
        for name in self.files() {
            let removed = name.clone();
            files = files.child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().text_xs().child(name.clone()))
                    .child(
                        Button::new(SharedString::from(format!("remove-{name}")))
                            .icon(IconName::Close)
                            .ghost()
                            .xsmall()
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.remove_file(&removed, cx)),
                            ),
                    ),
            );
        }
        files = files.child(
            h_flex()
                .gap_2()
                .child(div().flex_1().child(Input::new(&self.jar)))
                .child(
                    Button::new("add-file")
                        .label(tr("connection.add_file"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            let path = this.jar.read(cx).value().to_string();
                            this.add_file(&path, cx);
                            this.jar.update(cx, |jar, cx| jar.set_value("", window, cx));
                        })),
                )
                .child(
                    Button::new("browse-file")
                        .label(tr("connection.browse"))
                        .on_click(cx.listener(|this, _, _, cx| this.browse(cx))),
                ),
        );
        let versions = self.versions.clone();
        let version = self.version.clone();
        let mut fetching = h_flex()
            .gap_2()
            .child(div().w(px(140.)).child(Input::new(&self.version)))
            .child(
                Button::new("versions")
                    .label(tr("drivers.versions"))
                    .disabled(self.task.is_some())
                    .on_click(cx.listener(|this, _, _, cx| this.list_versions(cx))),
            );
        if !versions.is_empty() {
            fetching = fetching.child(
                Button::new("choose-version")
                    .label(tr("drivers.choose"))
                    .dropdown_menu(move |mut menu, _, _| {
                        for value in &versions {
                            let (value, version) = (value.clone(), version.clone());
                            menu = menu.item(PopupMenuItem::new(value.clone()).on_click(
                                move |_, window, cx| {
                                    version.update(cx, |input, cx| {
                                        input.set_value(value.clone(), window, cx)
                                    });
                                },
                            ));
                        }
                        menu
                    }),
            );
        }
        fetching = fetching.child(
            Button::new("download")
                .label(tr("drivers.download"))
                .primary()
                .disabled(self.task.is_some())
                .on_click(cx.listener(|this, _, _, cx| this.download(cx))),
        );
        form = form
            .child(Self::row("connection.files", files))
            .child(Self::row("drivers.maven", fetching));
        if let Some((text, failed)) = &self.message {
            let color = if *failed {
                cx.theme().danger
            } else {
                cx.theme().muted_foreground
            };
            form = form.child(div().text_color(color).child(text.clone()));
        }
        if own {
            form = form.child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("delete-driver")
                            .label(tr("menu.delete"))
                            .on_click(cx.listener(|this, _, window, cx| this.remove(window, cx))),
                    )
                    .child(
                        Button::new("save-driver")
                            .label(tr("connection.save"))
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    ),
            );
        }
        h_flex().items_start().gap_3().child(list).child(form)
    }
}
