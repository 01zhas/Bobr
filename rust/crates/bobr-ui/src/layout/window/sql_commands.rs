/*
 * DBeaver - Universal Database Manager
 * Copyright (C) 2010-2026 DBeaver Corp and others
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

//! The commands of the SQL editor which work on its text, its script file and its connection.

use std::fs;
use std::path::PathBuf;
use std::time::SystemTime;

use gpui_kit::base::actions::Confirm;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::panel_handle;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    ClipboardItem, Context, Entity, Focusable, InteractiveElement, PathPromptOptions, SharedString,
    Window, div,
};
use serde_json::json;

use super::super::commands::*;
use super::super::panels::{EditorPanel, SCRIPTS, Source};
use super::MainWindow;
use crate::editor::text::{Morph, Trim};
use crate::editor::view::SqlEditor;
use crate::i18n::tr;
use crate::navigator::model::View;
use crate::navigator::{self, TreePanel};

/// The options of "Morph to delimited list", kept between runs.
const MORPH: &str = "morph.json";

/// Where "Search in web" asks, as in DBeaver.
const SEARCH: &str = "https://www.google.com/search?q=";

/// The text as a value of a query string.
fn encoded(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'-' | b'_' | b'.' | b'*' => {
                char::from(b).to_string()
            }
            b' ' => "+".to_owned(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// `\n`, `\r` and `\t` as they are typed into a field.
fn unescaped(text: &str) -> String {
    text.replace("\\n", "\n")
        .replace("\\r", "\r")
        .replace("\\t", "\t")
}

fn escaped(text: &str) -> String {
    text.replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

/// The button which does what Enter does in the dialog.
fn ok_button(id: &'static str) -> Button {
    Button::new(id)
        .label(tr("button.ok"))
        .primary()
        .on_click(|_, window, cx| {
            window.dispatch_action(Box::new(Confirm { secondary: false }), cx)
        })
}

/// Runs `command` on the editor of the active tab.
fn on_editor(
    cx: &mut Context<MainWindow>,
    window: &mut Window,
    command: impl FnOnce(&mut SqlEditor, &mut Window, &mut Context<SqlEditor>),
) {
    let Some(panel) = MainWindow::active_editor(cx) else {
        return;
    };
    let editor = panel.read(cx).sql_editor();
    editor.update(cx, |editor, cx| command(editor, window, cx));
}

macro_rules! editor_commands {
    ($element:ident, $cx:ident, $($action:ident => |$editor:ident, $window:ident, $inner:ident| $body:expr,)*) => {
        $element$(.on_action($cx.listener(|_, _: &$action, window, cx| {
            on_editor(cx, window, |$editor, $window, $inner| $body)
        })))*
    };
}

impl MainWindow {
    /// The handlers of the commands which need a script.
    pub(super) fn sql_commands<E: InteractiveElement>(element: E, cx: &mut Context<Self>) -> E {
        let element = editor_commands!(element, cx,
            ToggleLineComment => |e, w, cx| e.toggle_line_comment(w, cx),
            ToggleBlockComment => |e, w, cx| e.toggle_block_comment(w, cx),
            GoToBracket => |e, _w, cx| e.matching_bracket(false, cx),
            SelectToBracket => |e, _w, cx| e.matching_bracket(true, cx),
            TrimSpaces => |e, w, cx| e.trim(Trim::Both, w, cx),
            TrimLeadingSpaces => |e, w, cx| e.trim(Trim::Leading, w, cx),
            TrimTrailingSpaces => |e, w, cx| e.trim(Trim::Trailing, w, cx),
            UpperCase => |e, w, cx| e.change_case(true, w, cx),
            LowerCase => |e, w, cx| e.change_case(false, w, cx),
            WordWrap => |e, w, cx| e.toggle_word_wrap(w, cx),
            Folding => |e, w, cx| e.toggle_folding(w, cx),
            FoldAll => |e, _w, cx| e.fold_all(true, cx),
            UnfoldAll => |e, _w, cx| e.fold_all(false, cx),
            SqlParser => |e, _w, cx| e.toggle_parsing(cx),
        );
        element
            .on_action(cx.listener(Self::delimited_list))
            .on_action(
                cx.listener(|this, _: &NextQuery, window, cx| this.go_to_query(true, window, cx)),
            )
            .on_action(cx.listener(|this, _: &PreviousQuery, window, cx| {
                this.go_to_query(false, window, cx)
            }))
            .on_action(cx.listener(Self::execute_from_position))
            .on_action(cx.listener(Self::evaluate_expression))
            .on_action(cx.listener(Self::select_all_rows))
            .on_action(cx.listener(Self::copy_query))
            .on_action(cx.listener(Self::search_web))
            .on_action(cx.listener(Self::refresh_schema))
            .on_action(cx.listener(|_, _: &MaximizeResults, _, cx| {
                if let Some(editor) = Self::active_editor(cx) {
                    editor.update(cx, |editor, cx| editor.maximize_results(cx));
                }
            }))
            .on_action(cx.listener(|_, _: &PinResult, _, cx| {
                if let Some(editor) = Self::active_editor(cx) {
                    editor.update(cx, |editor, cx| editor.pin_result(cx));
                }
            }))
            .on_action(cx.listener(|_, _: &MultipleResults, _, cx| {
                if let Some(editor) = Self::active_editor(cx) {
                    editor.update(cx, |editor, cx| editor.stack_results(cx));
                }
            }))
            .on_action(cx.listener(Self::rename_script))
            .on_action(cx.listener(Self::delete_script))
            .on_action(cx.listener(Self::import_script))
            .on_action(cx.listener(Self::export_script))
            .on_action(cx.listener(Self::connection_from_navigator))
            .on_action(cx.listener(Self::sync_connection))
    }

    fn delimited_list(&mut self, _: &DelimitedList, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = Self::active_editor(cx) else {
            return;
        };
        if panel.read(cx).state.read(cx).selected_range().is_empty() {
            self.report(tr("console.no_selection"), window, cx);
            return;
        }
        let kept = Self::data(cx).read_json(MORPH).unwrap_or_default();
        let base = Morph::default();
        let text = |key: &str, other: &str| kept[key].as_str().unwrap_or(other).to_owned();
        let values = [
            ("morph.source", escaped(&text("source", &base.source))),
            ("morph.target", escaped(&text("target", &base.target))),
            ("morph.quote", text("quote", &base.quote)),
            (
                "morph.wrap",
                kept["wrap"]
                    .as_u64()
                    .unwrap_or(base.wrap as u64)
                    .to_string(),
            ),
            ("morph.leading", escaped(&text("leading", &base.leading))),
            ("morph.trailing", escaped(&text("trailing", &base.trailing))),
        ];
        let fields = values.map(|(label, value)| {
            let input = cx.new(|cx| InputState::new(window, cx).default_value(value));
            (label, input)
        });
        let first = fields[0].1.clone();
        let this = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (this, fields, panel) = (this.clone(), fields.clone(), panel.clone());
            let rows = fields.iter().map(|(label, input)| {
                v_flex()
                    .gap_1()
                    .child(div().child(tr(label)))
                    .child(Input::new(input))
            });
            let form = v_flex().gap_2().children(rows.collect::<Vec<_>>());
            let apply = {
                let (this, fields, panel) = (this.clone(), fields.clone(), panel.clone());
                move |window: &mut Window, cx: &mut gpui_kit::App| {
                    let typed = fields.clone().map(|(_, input)| input.read(cx).value());
                    let [source, target, quote, wrap, leading, trailing] = typed;
                    let options = Morph {
                        source: unescaped(&source),
                        target: unescaped(&target),
                        quote: quote.to_string(),
                        wrap: wrap.trim().parse().unwrap_or(0),
                        leading: unescaped(&leading),
                        trailing: unescaped(&trailing),
                    };
                    let editor = panel.read(cx).sql_editor();
                    editor.update(cx, |editor, cx| editor.morph(&options, window, cx));
                    _ = this.update(cx, |this, cx| this.keep_morph(&options, window, cx));
                }
            };
            dialog
                .title(SharedString::from(tr("morph.title")))
                .child(form)
                .on_ok(move |_, window, cx| {
                    apply(window, cx);
                    true
                })
                .footer(h_flex().justify_end().child(ok_button("morph-ok")))
        });
        // after the dialog remembers where the keyboard was
        first.focus_handle(cx).focus(window, cx);
    }

    fn keep_morph(&mut self, options: &Morph, window: &mut Window, cx: &mut Context<Self>) {
        let kept = json!({
            "source": options.source,
            "target": options.target,
            "quote": options.quote,
            "wrap": options.wrap,
            "leading": options.leading,
            "trailing": options.trailing,
        });
        if let Err(error) = Self::data(cx).write_json(MORPH, &kept) {
            self.report(error.to_string(), window, cx);
        }
    }

    fn copy_query(&mut self, _: &CopyQuery, window: &mut Window, cx: &mut Context<Self>) {
        match self.statement(cx) {
            Some(statement) => cx.write_to_clipboard(ClipboardItem::new_string(statement)),
            None => self.report(tr("console.one_statement"), window, cx),
        }
    }

    fn search_web(&mut self, _: &SearchWeb, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = Self::active_editor(cx) else {
            return;
        };
        let state = panel.read(cx).state.read(cx);
        let selected = state.value()[state.selected_range()].trim().to_owned();
        if selected.is_empty() {
            self.report(tr("console.no_selection"), window, cx);
            return;
        }
        cx.open_url(&format!("{SEARCH}{}", encoded(&selected)));
    }

    fn refresh_schema(&mut self, _: &RefreshSchema, _: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = Self::active_editor(cx) else {
            return;
        };
        let active = self.open_for(Some(&panel), cx);
        panel.update(cx, |panel, cx| panel.metadata_changed(cx));
        if let (Some(active), Some(tree)) = (active, TreePanel::of(View::Connections, cx)) {
            tree.update(cx, |tree, cx| {
                tree.refresh_connection(&active.project, &active.id, cx)
            });
        }
    }

    /// Opens the script of the project which was written last.
    pub(super) fn recent_script(
        &mut self,
        _: &RecentScript,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let data = Self::data(cx);
        let project = Self::current_project(cx);
        let folder = data.root().join("workspace/projects").join(&project);
        let written = |path: &String| {
            let modified = fs::metadata(folder.join(path)).and_then(|m| m.modified());
            modified.unwrap_or(SystemTime::UNIX_EPOCH)
        };
        let scripts = data.scripts(&project).into_iter();
        match scripts
            .filter(|path| path.starts_with("Scripts/"))
            .max_by_key(written)
        {
            Some(path) => self.open(Source::Script { project, path }, window, cx),
            None => self.report(tr("script.none"), window, cx),
        }
    }

    pub(super) fn show_scripts(
        &mut self,
        _: &ShowScripts,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = TreePanel::of(View::Files, cx);
        let view = match panel {
            Some(panel) => panel_handle(panel),
            None => navigator::panel(SCRIPTS, window, cx),
        };
        self.select_panel(view, window, cx);
    }

    fn rename_script(&mut self, _: &RenameScript, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = Self::active_editor(cx) else {
            return;
        };
        let source = panel.read(cx).source.clone();
        let name = match &source {
            Source::New(_) => return self.report(tr("script.none"), window, cx),
            source => source.name(),
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let field = input.clone();
        let this = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (this, input_value) = (this.clone(), input.clone());
            let (panel, source) = (panel.clone(), source.clone());
            dialog
                .title(SharedString::from(tr("command.rename_script")))
                .child(Input::new(&input))
                .on_ok(move |_, window, cx| {
                    let name = input_value.read(cx).value().trim().to_owned();
                    if name.is_empty() || name.contains(['/', '\\']) {
                        return false;
                    }
                    _ = this.update(cx, |this, cx| {
                        if let Err(error) = this.rename_to(&panel, &source, &name, cx) {
                            this.report(error, window, cx);
                        }
                    });
                    true
                })
                .footer(h_flex().justify_end().child(ok_button("rename-ok")))
        });
        field.focus_handle(cx).focus(window, cx);
    }

    fn rename_to(
        &mut self,
        panel: &Entity<EditorPanel>,
        source: &Source,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        match source {
            Source::Script { project, path } => {
                let folder = path.rsplit_once('/').map(|(folder, _)| folder);
                let to = folder.map_or_else(|| name.to_owned(), |f| format!("{f}/{name}"));
                let tree = TreePanel::of(View::Files, cx)
                    .or_else(|| TreePanel::of(View::Connections, cx))
                    .ok_or_else(|| tr("script.none"))?;
                tree.update(cx, |tree, cx| tree.move_file(project, path, &to, cx))?;
            }
            Source::File(path) => {
                let to = path.with_file_name(name);
                if to.exists() {
                    return Err(tr("script.exists"));
                }
                fs::rename(path, &to).map_err(|error| error.to_string())?;
                panel.update(cx, |panel, cx| panel.file_moved(to, cx));
            }
            Source::New(_) => {}
        }
        self.layout_changed(cx);
        Ok(())
    }

    /// Deletes the file of the script and closes its tab, after asking.
    fn delete_script(&mut self, _: &DeleteScript, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = Self::active_editor(cx) else {
            return;
        };
        let source = panel.read(cx).source.clone();
        if matches!(source, Source::New(_)) {
            return self.report(tr("script.none"), window, cx);
        }
        let this = cx.weak_entity();
        let text = format!("{} {}", tr("script.delete_text"), source.location());
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, panel, source) = (this.clone(), panel.clone(), source.clone());
            alert
                .title(tr("command.delete_script"))
                .description(text.clone())
                .ok_text(tr("menu.delete"))
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    let (this, panel, source) = (this.clone(), panel.clone(), source.clone());
                    window.defer(cx, move |window, cx| {
                        _ = this.update(cx, |this, cx| {
                            let data = Self::data(cx);
                            let deleted = match &source {
                                Source::Script { project, path } => data
                                    .store
                                    .delete(project, path, true)
                                    .map_err(|error| error.to_string()),
                                Source::File(path) => {
                                    fs::remove_file(path).map_err(|error| error.to_string())
                                }
                                Source::New(_) => Ok(()),
                            };
                            match deleted {
                                Ok(()) => this.remove(panel, window, cx),
                                Err(error) => this.report(error, window, cx),
                            }
                        });
                    });
                    true
                })
        });
    }

    /// Puts the text of chosen files in place of that of the editor.
    fn import_script(&mut self, _: &ImportScript, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = Self::active_editor(cx) else {
            return;
        };
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            _ = this.update_in(cx, |this, window, cx| {
                this.load_script(&panel, &paths, window, cx)
            });
        })
        .detach();
    }

    pub fn load_script(
        &mut self,
        panel: &Entity<EditorPanel>,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut text = String::new();
        for path in paths {
            match fs::read_to_string(path) {
                Ok(content) => {
                    text += &content;
                    text.push('\n');
                }
                Err(error) => {
                    self.report(format!("{}: {error}", path.display()), window, cx);
                }
            }
        }
        if !text.is_empty() {
            let state = panel.read(cx).state.clone();
            state.update(cx, |state, cx| {
                state.set_selected_range(0..state.text().len(), cx);
                state.replace(text, window, cx);
            });
        }
    }

    fn export_script(&mut self, _: &ExportScript, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = Self::active_editor(cx) else {
            return;
        };
        let name = panel.read(cx).source.name();
        let name = match name.ends_with(".sql") {
            true => name,
            false => format!("{name}.sql"),
        };
        let folder = std::env::home_dir().unwrap_or_default();
        let path = cx.prompt_for_new_path(&folder, Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else {
                return;
            };
            _ = this.update_in(cx, |this, window, cx| {
                let text = panel.read(cx).text(cx);
                if let Err(error) = fs::write(&path, text) {
                    this.report(format!("{}: {error}", path.display()), window, cx);
                }
            });
        })
        .detach();
    }

    /// Takes the connection of the node under the cursor of the navigator for the script.
    fn connection_from_navigator(
        &mut self,
        _: &ConnectionFromNavigator,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.take_navigator_connection(cx) {
            self.report(tr("console.no_navigator_connection"), window, cx);
        }
    }

    fn take_navigator_connection(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(panel) = Self::active_editor(cx) else {
            return false;
        };
        let Some(tree) = TreePanel::of(View::Connections, cx) else {
            return false;
        };
        let node = tree.read(cx).tree().cursor.clone();
        let Some((project, id)) = node.as_ref().and_then(|node| node.connection()) else {
            return false;
        };
        let mut profiles = Self::data(cx).profiles().into_iter();
        let Some(profile) = profiles.find(|p| p.project == project && p.id == id) else {
            return false;
        };
        if panel.read(cx).chosen.as_deref() != Some(&profile.name) {
            panel.update(cx, |panel, cx| {
                panel.chosen = Some(profile.name);
                panel.follow(cx);
                cx.notify();
            });
            self.layout_changed(cx);
        }
        true
    }

    /// Turns on and off that the script goes with what is chosen in the navigator.
    fn sync_connection(&mut self, _: &SyncConnection, _: &mut Window, cx: &mut Context<Self>) {
        if self.navigator_sync.take().is_some() {
            return;
        }
        let Some(tree) = TreePanel::of(View::Connections, cx) else {
            return;
        };
        self.take_navigator_connection(cx);
        self.navigator_sync = Some(cx.observe(&tree, |this, _, cx| {
            this.take_navigator_connection(cx);
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_text_is_encoded() {
        assert_eq!(encoded("a b&ы"), "a+b%26%D1%8B");
        assert_eq!(unescaped(&escaped("\t\n,")), "\t\n,");
    }
}
