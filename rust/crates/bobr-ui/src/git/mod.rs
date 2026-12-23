//! The Git dialog of a project: its changed files and their differences, staging, commits,
//! branches, the history and the exchange with a server, in place of the views of
//! `org.jkiss.dbeaver.team.git.ui`.
//!
//! Git runs in the background, and everything shown is read from the repository again after each
//! command. The server is reached only by Clone, Fetch, Pull and Push.

use std::path::PathBuf;

use bobr_workspace::vcs::{Change, Entry, Failed, Repo, Side, Status};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, Task, Window, div, px};

use crate::i18n::tr;

/// Commits of the history which are shown.
const LOG: usize = 20;
/// Lines of a difference which are shown; the rest is counted.
const DIFF: usize = 500;

#[derive(Default)]
struct Snapshot {
    repo: Option<Repo>,
    status: Status,
    branches: Vec<String>,
    log: Vec<Entry>,
    remote: Option<String>,
}

fn snapshot(dir: PathBuf, file: Option<String>) -> Result<Snapshot, Failed> {
    let Some(repo) = Repo::open(dir) else {
        return Ok(Snapshot::default());
    };
    Ok(Snapshot {
        status: repo.status()?,
        branches: repo.branches()?,
        log: repo.log(LOG, file.as_deref())?,
        remote: repo.remote(),
        repo: Some(repo),
    })
}

/// What a command does with the folder of the project; a text of it is shown.
type Job = Box<dyn FnOnce(PathBuf) -> Result<Option<String>, Failed> + Send>;

fn with_repo(dir: PathBuf, job: impl FnOnce(&Repo) -> Result<(), Failed>) -> Result<(), Failed> {
    let repo = Repo::open(dir).ok_or_else(|| Failed(tr("git.no_repository")))?;
    job(&repo)
}

pub struct GitView {
    /// The folder of the projects.
    root: PathBuf,
    projects: Vec<String>,
    project: String,
    snapshot: Snapshot,
    /// The script of the editor, and its project.
    script: Option<(String, String)>,
    /// The history is that of the script only.
    script_history: bool,
    /// The path whose difference is shown, and the difference.
    diff: Option<(String, String)>,
    message: Option<String>,
    commit: Entity<InputState>,
    branch: Entity<InputState>,
    address: Entity<InputState>,
    /// The running command; the buttons wait for it.
    running: Option<Task<()>>,
}

impl GitView {
    /// `root` holds one folder for each project.
    pub fn new(
        root: PathBuf,
        projects: Vec<String>,
        project: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut input = |hint: &str| {
            let hint = tr(hint);
            cx.new(|cx| InputState::new(window, cx).placeholder(hint))
        };
        let mut view = Self {
            commit: input("git.commit_message"),
            branch: input("git.new_branch"),
            address: input("git.address"),
            root,
            projects,
            project,
            snapshot: Snapshot::default(),
            script: None,
            script_history: false,
            diff: None,
            message: None,
            running: None,
        };
        view.run(Box::new(|_| Ok(None)), window, cx);
        view
    }

    /// The script whose history can be asked for.
    pub fn set_script(&mut self, project: String, path: String) {
        self.script = Some((project, path));
    }

    /// The script of the editor, when it is one of the project shown.
    fn script(&self) -> Option<&str> {
        let (project, path) = self.script.as_ref()?;
        (*project == self.project).then_some(path)
    }

    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    pub fn status(&self) -> &Status {
        &self.snapshot.status
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    fn dir(&self) -> PathBuf {
        self.root.join(&self.project)
    }

    /// Runs `job` and reads the repository again, also after a failure.
    fn run(&mut self, job: Job, window: &mut Window, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        let dir = self.dir();
        let file = self.script().filter(|_| self.script_history);
        let file = file.map(str::to_owned);
        let work = cx.background_spawn(async move {
            let done = job(dir.clone());
            (done, snapshot(dir, file))
        });
        self.running = Some(cx.spawn_in(window, async move |this, cx| {
            let (done, read) = work.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.running = None;
                this.message = match done {
                    Ok(message) => message,
                    Err(error) => Some(error.0),
                };
                match read {
                    Ok(snapshot) => this.snapshot = snapshot,
                    Err(error) => {
                        this.snapshot = Snapshot::default();
                        this.message = Some(error.0);
                    }
                }
                this.diff = None;
                // the files of the project may have changed
                window.refresh();
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn command(
        &mut self,
        job: impl FnOnce(&Repo) -> Result<(), Failed> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let job = move |dir| with_repo(dir, job).map(|()| None);
        self.run(Box::new(job), window, cx);
    }

    pub fn init(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let job = |dir| Repo::init(dir).map(|_| None);
        self.run(Box::new(job), window, cx);
    }

    /// Clones the typed address into the folder of the project, which has to be empty.
    pub fn clone_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let address = self.address.read(cx).value().trim().to_owned();
        let job = move |dir| Repo::clone_into(&address, dir).map(|_| None);
        self.run(Box::new(job), window, cx);
    }

    pub fn stage_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.command(Repo::stage_all, window, cx);
    }

    pub fn commit(&mut self, message: &str, window: &mut Window, cx: &mut Context<Self>) {
        let message = message.to_owned();
        self.command(move |repo| repo.commit(&message), window, cx);
    }

    fn commit_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let message = self.commit.read(cx).value().to_string();
        if message.trim().is_empty() {
            self.message = Some(tr("git.no_message"));
            return cx.notify();
        }
        self.commit
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.commit(&message, window, cx);
    }

    fn pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let job = |dir: PathBuf| {
            let repo = Repo::open(dir).ok_or_else(|| Failed(tr("git.no_repository")))?;
            Ok((!repo.pull()?).then(|| tr("git.conflicts")))
        };
        self.run(Box::new(job), window, cx);
    }

    fn show_diff(&mut self, change: Change, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.snapshot.repo.clone() else {
            return;
        };
        let path = change.path.clone();
        let work = cx.background_spawn(async move {
            // what is not staged yet, else what the commit takes
            let staged = change.unstaged == '.';
            repo.diff(&change, staged)
        });
        cx.spawn_in(window, async move |this, cx| {
            let found = work.await;
            _ = this.update(cx, |this, cx| {
                match found {
                    Ok(text) => this.diff = Some((path, text)),
                    Err(error) => this.message = Some(error.0),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn button(
        &self,
        id: impl Into<gpui_kit::ElementId>,
        label: &str,
        cx: &mut Context<Self>,
        click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Button {
        Button::new(id)
            .small()
            .label(tr(label))
            .disabled(self.running.is_some())
            .on_click(cx.listener(move |this, _, window, cx| click(this, window, cx)))
    }

    fn file(&self, index: usize, change: &Change, cx: &mut Context<Self>) -> impl IntoElement {
        let mut letters = format!("{}{}", change.staged, change.unstaged);
        letters = letters.replace('.', " ");
        let mut name = change.path.clone();
        if let Some(from) = &change.from {
            name = format!("{from} → {name}");
        }
        if change.secret {
            name = format!("{name}  ({})", tr("git.secret"));
        }
        let color = match () {
            () if change.conflict => cx.theme().danger,
            () if change.unstaged == '.' => cx.theme().success,
            () => cx.theme().foreground,
        };
        let shown = change.clone();
        let mut row = h_flex().gap_2().child(
            div()
                .w(px(24.))
                .font_family(cx.theme().mono_font_family.clone())
                .child(letters),
        );
        row = row.child(
            h_flex().flex_1().text_color(color).child(
                Button::new(("git-file", index))
                    .xsmall()
                    .ghost()
                    .label(name)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show_diff(shown.clone(), window, cx)
                    })),
            ),
        );
        if change.conflict {
            for (id, label, side) in [
                ("git-ours", "git.ours", Side::Ours),
                ("git-theirs", "git.theirs", Side::Theirs),
            ] {
                let change = change.clone();
                row = row.child(
                    self.button((id, index), label, cx, move |this, window, cx| {
                        let change = change.clone();
                        this.command(move |repo| repo.resolve(&change, side), window, cx);
                    }),
                );
            }
            // the file was edited by hand
            let change = change.clone();
            return row.child(self.button(
                ("git-resolved", index),
                "git.resolved",
                cx,
                move |this, window, cx| {
                    let change = change.clone();
                    this.command(move |repo| repo.stage(&change), window, cx);
                },
            ));
        }
        if change.unstaged != '.' {
            let change = change.clone();
            row = row.child(self.button(
                ("git-stage", index),
                "git.stage",
                cx,
                move |this, window, cx| {
                    let change = change.clone();
                    this.command(move |repo| repo.stage(&change), window, cx);
                },
            ));
        }
        if change.staged != '.' {
            let change = change.clone();
            row = row.child(self.button(
                ("git-unstage", index),
                "git.unstage",
                cx,
                move |this, window, cx| {
                    let change = change.clone();
                    this.command(move |repo| repo.unstage(&change), window, cx);
                },
            ));
        }
        row
    }

    fn repository(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let status = &self.snapshot.status;
        let mut head = format!("{}: {}", tr("git.branch"), status.branch);
        if let Some((ahead, behind)) = status.upstream {
            head = format!("{head}  ↑{ahead} ↓{behind}");
        }
        let server = h_flex()
            .gap_2()
            .child(div().flex_1().child(head))
            .child(
                self.button("git-fetch", "git.fetch", cx, |this, window, cx| {
                    this.command(Repo::fetch, window, cx)
                }),
            )
            .child(self.button("git-pull", "git.pull", cx, Self::pull))
            .child(self.button("git-push", "git.push", cx, |this, window, cx| {
                this.command(Repo::push, window, cx)
            }));
        let mut branches = h_flex().gap_1().flex_wrap();
        for (index, name) in self.snapshot.branches.iter().enumerate() {
            let current = *name == status.branch;
            let target = name.clone();
            let button = Button::new(("git-branch", index))
                .xsmall()
                .label(name.clone())
                .disabled(current || self.running.is_some())
                .on_click(cx.listener(move |this, _, window, cx| {
                    let target = target.clone();
                    this.command(move |repo| repo.switch(&target, false), window, cx);
                }));
            branches = branches.child(button);
        }
        let new_branch = h_flex()
            .gap_2()
            .child(div().flex_1().child(Input::new(&self.branch).small()))
            .child(self.button(
                "git-create-branch",
                "git.create_branch",
                cx,
                |this, window, cx| {
                    let name = this.branch.read(cx).value().trim().to_owned();
                    this.command(move |repo| repo.switch(&name, true), window, cx);
                },
            ));
        let remote = h_flex()
            .gap_2()
            .child(div().flex_1().child(match &self.snapshot.remote {
                Some(address) => div().child(address.clone()),
                None => div().child(Input::new(&self.address).small()),
            }))
            .children(self.snapshot.remote.is_none().then(|| {
                self.button("git-remote", "git.set_address", cx, |this, window, cx| {
                    let address = this.address.read(cx).value().trim().to_owned();
                    this.command(move |repo| repo.set_remote(&address), window, cx);
                })
            }));

        let mut files = v_flex().id("git-files").max_h(px(200.)).overflow_y_scroll();
        if status.files.is_empty() {
            files = files.child(tr("git.clean"));
        }
        for (index, change) in status.files.iter().enumerate() {
            files = files.child(self.file(index, change, cx));
        }

        let diff = self.diff.as_ref().map(|(path, text)| {
            let mut lines = v_flex()
                .id("git-diff")
                .max_h(px(220.))
                .overflow_scroll()
                .font_family(cx.theme().mono_font_family.clone())
                .text_xs()
                .child(path.clone());
            for line in text.lines().take(DIFF) {
                let color = match line.chars().next() {
                    _ if line.starts_with("+++") || line.starts_with("---") => {
                        cx.theme().muted_foreground
                    }
                    Some('+') => cx.theme().success,
                    Some('-') => cx.theme().danger,
                    Some('@') => cx.theme().muted_foreground,
                    _ => cx.theme().foreground,
                };
                lines = lines.child(
                    div()
                        .whitespace_nowrap()
                        .text_color(color)
                        .child(line.to_owned()),
                );
            }
            let more = text.lines().count().saturating_sub(DIFF);
            lines.children((more > 0).then(|| format!("… +{more}")))
        });

        let commit = h_flex()
            .gap_2()
            .child(div().flex_1().child(Input::new(&self.commit).small()))
            .child(self.button("git-stage-all", "git.stage_all", cx, Self::stage_all))
            .child(
                self.button("git-commit", "git.commit", cx, Self::commit_typed)
                    .primary(),
            );
        let abort = status.merging.then(|| {
            self.button("git-abort", "git.abort_merge", cx, |this, window, cx| {
                this.command(Repo::abort_merge, window, cx)
            })
        });
        let mut log = v_flex()
            .id("git-log")
            .max_h(px(110.))
            .overflow_y_scroll()
            .text_xs();
        for entry in &self.snapshot.log {
            log = log.child(format!(
                "{}  {}  {}  {}",
                entry.hash, entry.date, entry.author, entry.subject
            ));
        }

        v_flex()
            .gap_2()
            .child(server)
            .child(remote)
            .child(branches)
            .child(new_branch)
            .child(files)
            .children(diff)
            .child(commit)
            .children(abort)
            .children(self.script().map(|path| {
                let button = self.button(
                    "git-file-history",
                    "git.file_history",
                    cx,
                    |this, window, cx| {
                        this.script_history = !this.script_history;
                        this.run(Box::new(|_| Ok(None)), window, cx);
                    },
                );
                let button = button.label(format!("{}: {path}", tr("git.file_history")));
                h_flex().child(if self.script_history {
                    button.primary()
                } else {
                    button
                })
            }))
            .child(log)
    }
}

impl Render for GitView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut projects = h_flex().gap_1().flex_wrap();
        for (index, name) in self.projects.iter().enumerate() {
            let chosen = *name == self.project;
            let target = name.clone();
            let button = self.button(
                ("git-project", index),
                "git.project",
                cx,
                move |this, window, cx| {
                    this.project.clone_from(&target);
                    this.snapshot = Snapshot::default();
                    this.run(Box::new(|_| Ok(None)), window, cx);
                },
            );
            let button = button.label(name.clone());
            projects = projects.child(if chosen { button.primary() } else { button });
        }
        let body = match &self.snapshot.repo {
            Some(_) => self.repository(cx).into_any_element(),
            None if self.running.is_some() => div().child(tr("git.working")).into_any_element(),
            None => v_flex()
                .gap_2()
                .child(tr("git.no_repository"))
                .child(self.button("git-init", "git.init", cx, Self::init))
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().child(Input::new(&self.address).small()))
                        .child(self.button("git-clone", "git.clone", cx, Self::clone_address)),
                )
                .into_any_element(),
        };
        v_flex()
            .gap_2()
            .child(projects)
            .child(body)
            .children(self.running.is_some().then(|| tr("git.working")))
            .children(
                self.message
                    .clone()
                    .map(|message| div().text_color(cx.theme().danger).child(message)),
            )
    }
}
