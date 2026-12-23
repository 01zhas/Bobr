//! The Extensions dialog: installing a folder, enabling and disabling, removing and running the
//! commands. What an extension is, is `bobr_extensions::Store`; see `docs/bobr/extensions.md`.
//!
//! A new or updated extension is off. Enabling it first shows what it starts and what it reads.

use std::path::{Path, PathBuf};

use bobr_extensions::{ConnectionInfo, Extension as _, Host, Installed, Permission, Secret, Store};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Context, PathPromptOptions, Task, Window, div};

use crate::i18n::tr;

/// What an extension is told, as it was when its command was started.
#[derive(Default)]
pub struct Snapshot {
    pub connection: Option<ConnectionInfo>,
    pub script: Option<String>,
}

impl Host for Snapshot {
    fn connection(&self) -> Option<ConnectionInfo> {
        self.connection.clone()
    }

    // folder extensions cannot ask for secrets
    fn secret(&self, _: &str, _: &str) -> Option<Secret> {
        None
    }

    fn script(&self) -> Option<String> {
        self.script.clone()
    }
}

/// An enabled command for the command palette: extension, command and title.
pub fn commands(root: &Path) -> Vec<(String, String, String)> {
    Store::new(root)
        .list()
        .into_iter()
        .filter(|installed| installed.enabled)
        .filter_map(|installed| Some((installed.id, installed.extension.ok()?)))
        .flat_map(|(id, extension)| {
            let commands = extension.commands().to_vec();
            commands
                .into_iter()
                .map(move |(command, title)| (id.clone(), command, title))
        })
        .collect()
}

pub struct ExtensionsView {
    root: PathBuf,
    installed: Vec<Installed>,
    /// Takes the snapshot of the window when a command is started.
    host: Box<dyn Fn(&gpui_kit::App) -> Snapshot>,
    /// The extension which waits for the user to confirm that it is enabled.
    asking: Option<String>,
    message: Option<String>,
    failed: bool,
    running: Option<Task<()>>,
}

impl ExtensionsView {
    pub fn new(root: PathBuf, host: impl Fn(&gpui_kit::App) -> Snapshot + 'static) -> Self {
        Self {
            installed: Store::new(&root).list(),
            root,
            host: Box::new(host),
            asking: None,
            message: None,
            failed: false,
            running: None,
        }
    }

    pub fn installed(&self) -> &[Installed] {
        &self.installed
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    fn show(&mut self, result: Result<Option<String>, bobr_core::Error>, cx: &mut Context<Self>) {
        self.failed = result.is_err();
        self.message = result.unwrap_or_else(|error| {
            // the cause says what the program wrote
            let mut text = error.to_string();
            let mut source = std::error::Error::source(&error);
            while let Some(cause) = source {
                text = format!("{text}: {cause}");
                source = cause.source();
            }
            Some(text)
        });
        self.installed = Store::new(&self.root).list();
        self.asking = None;
        cx.notify();
    }

    pub fn install(&mut self, folder: &Path, cx: &mut Context<Self>) {
        let done = Store::new(&self.root).install(folder);
        self.show(done.map(|_| Some(tr("extensions.installed"))), cx);
    }

    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await
                && let Some(folder) = paths.first()
            {
                _ = this.update(cx, |this, cx| this.install(folder, cx));
            }
        })
        .detach();
    }

    /// Asks first; [`Self::confirm`] enables.
    pub fn ask_enable(&mut self, id: &str, cx: &mut Context<Self>) {
        self.asking = Some(id.to_owned());
        cx.notify();
    }

    pub fn confirm(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.asking.take() {
            let done = Store::new(&self.root).set_enabled(&id, true);
            self.show(done.map(|()| None), cx);
        }
    }

    pub fn disable(&mut self, id: &str, cx: &mut Context<Self>) {
        let done = Store::new(&self.root).set_enabled(id, false);
        self.show(done.map(|()| None), cx);
    }

    pub fn remove(&mut self, id: &str, cx: &mut Context<Self>) {
        let done = Store::new(&self.root).remove(id);
        self.show(done.map(|()| None), cx);
    }

    pub fn run(&mut self, id: &str, command: &str, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        let host = (self.host)(cx);
        let store = Store::new(&self.root);
        let (id, command) = (id.to_owned(), command.to_owned());
        let work = cx.background_spawn(async move { store.run(&id, &command, &host) });
        self.running = Some(cx.spawn(async move |this, cx| {
            let done = work.await;
            _ = this.update(cx, |this, cx| {
                this.running = None;
                this.show(done.map(Some), cx);
            });
        }));
        self.message = None;
        cx.notify();
    }

    fn row(&self, index: usize, installed: &Installed, cx: &mut Context<Self>) -> gpui_kit::Div {
        let id = installed.id.clone();
        let button =
            |name: &'static str, key: &str| Button::new((name, index)).small().label(tr(key));
        let mut actions = h_flex().gap_1().flex_wrap();
        let mut details = v_flex();
        match &installed.extension {
            Ok(extension) => {
                let manifest = extension.manifest();
                details = details.child(format!("{id} {}", manifest.version));
                if installed.enabled {
                    for (number, (command, title)) in extension.commands().iter().enumerate() {
                        let (id, command) = (id.clone(), command.clone());
                        actions = actions.child(
                            Button::new(("extension-run", index * 100 + number))
                                .small()
                                .primary()
                                .label(title.clone())
                                .disabled(self.running.is_some())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.run(&id, &command, cx);
                                })),
                        );
                    }
                    let id = id.clone();
                    actions =
                        actions
                            .child(button("extension-disable", "extensions.disable").on_click(
                                cx.listener(move |this, _, _, cx| this.disable(&id, cx)),
                            ));
                } else if self.asking.as_ref() == Some(&id) {
                    let program = extension.program();
                    let mut start = program.interpreter.clone();
                    start.push(program.file.display().to_string());
                    details = details
                        .child(format!("{}: {}", tr("extensions.starts"), start.join(" ")))
                        .children(manifest.permissions.iter().map(|permission| {
                            tr(match permission {
                                Permission::Connection => "extensions.reads_connection",
                                Permission::Script => "extensions.reads_script",
                                Permission::Secrets => "extensions.reads_secrets",
                            })
                        }))
                        .child(
                            div()
                                .text_color(cx.theme().danger)
                                .child(tr("extensions.trust")),
                        );
                    actions = actions.child(
                        button("extension-confirm", "extensions.confirm")
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| this.confirm(cx))),
                    );
                } else {
                    let id = id.clone();
                    actions = actions.child(
                        button("extension-enable", "extensions.enable")
                            .on_click(cx.listener(move |this, _, _, cx| this.ask_enable(&id, cx))),
                    );
                }
            }
            Err(error) => {
                details = details
                    .child(id.clone())
                    .child(div().text_color(cx.theme().danger).child(error.to_string()));
            }
        }
        actions = actions.child(
            button("extension-remove", "extensions.remove")
                .on_click(cx.listener(move |this, _, _, cx| this.remove(&id, cx))),
        );
        v_flex().gap_1().child(details).child(actions)
    }
}

impl Render for ExtensionsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<_> = self
            .installed
            .iter()
            .enumerate()
            .map(|(index, installed)| self.row(index, installed, cx))
            .collect();
        let empty = rows.is_empty();
        let color = if self.failed {
            cx.theme().danger
        } else {
            cx.theme().foreground
        };
        v_flex()
            .gap_3()
            .children(empty.then(|| tr("extensions.none")))
            .children(rows)
            .child(
                h_flex().child(
                    Button::new("extension-install")
                        .label(tr("extensions.install"))
                        .on_click(cx.listener(|this, _, window, cx| this.choose(window, cx))),
                ),
            )
            .children(self.running.is_some().then(|| tr("extensions.running")))
            .children(
                self.message
                    .clone()
                    .map(|message| div().text_color(color).child(message)),
            )
    }
}
