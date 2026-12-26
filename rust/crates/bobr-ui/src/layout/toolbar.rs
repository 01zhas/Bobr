//! The main toolbar, in the order of DBeaver CE: connection, SQL, transaction, the connection and
//! schema of the editor, search. The buttons dispatch the commands of [`super::commands`].

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IconName, Sizable as _, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Action, App, Context, Div, Img, Window, div, rems, rgb};

use super::commands::*;
use super::window::MainWindow;
use crate::components::icon;
use crate::i18n::tr;
use crate::theme::FONT_SIZE;

const HEIGHT: f32 = 30.;

/// What the toolbar knows of the connection of the active editor. The part of the client which
/// opens connections sets it with [`MainWindow::set_session`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// The profile chosen in the toolbar.
    pub connection: Option<String>,
    /// The type of an open connection which is not a development one, and its colour.
    pub mark: Option<(String, u32)>,
    pub connected: bool,
    pub auto_commit: bool,
    /// The `java.sql.Connection` isolation level; `None` is the level of the server.
    pub isolation: Option<i32>,
    /// Statements of the open transaction, 0 when there is none.
    pub pending: usize,
    pub schema: Option<String>,
    pub schemas: Vec<String>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            connection: None,
            mark: None,
            connected: false,
            auto_commit: true,
            isolation: None,
            pending: 0,
            schema: None,
            schemas: Vec::new(),
        }
    }
}

/// Which commands the state allows. Without it a button is shown disabled, as in CE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Enabled {
    pub connect: bool,
    /// Reconnect and disconnect.
    pub connected: bool,
    /// Commit and rollback.
    pub transaction: bool,
}

impl Session {
    pub fn enabled(&self) -> Enabled {
        Enabled {
            connect: self.connection.is_some() && !self.connected,
            connected: self.connected,
            transaction: self.connected && !self.auto_commit && self.pending > 0,
        }
    }
}

/// `image` is an icon of CE, which keeps its colours.
fn button(id: &'static str, image: &str, tooltip: &str) -> Button {
    drawn(id, icon(image), tooltip)
}

fn drawn(id: &'static str, image: Img, tooltip: &str) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .compact()
        .child(image)
        .tooltip(tr(tooltip))
}

/// A button which dispatches `action`.
fn command(
    id: &'static str,
    image: &str,
    tooltip: &str,
    action: impl Action,
    enabled: bool,
) -> Button {
    // The colours of an icon do not follow the button, so it is dimmed here
    let image = icon(image).when(!enabled, |image| image.opacity(0.4));
    drawn(id, image, tooltip).disabled(!enabled).on_click(
        move |_, window: &mut Window, cx: &mut App| {
            window.dispatch_action(action.boxed_clone(), cx);
        },
    )
}

fn separator(cx: &App) -> Div {
    div().w_px().h_4().mx_1().bg(cx.theme().border)
}

fn entry(menu: PopupMenu, key: &str, action: impl Action) -> PopupMenu {
    menu.menu(tr(key), Box::new(action))
}

/// A list which sets one field of the session.
fn selector(
    button: Button,
    values: Vec<String>,
    current: Option<String>,
    main: gpui_kit::Entity<MainWindow>,
    set: fn(&mut Session, String),
) -> impl IntoElement {
    button.dropdown_menu(move |mut menu, _, _| {
        for value in values.clone() {
            let main = main.clone();
            let checked = current.as_ref() == Some(&value);
            menu = menu.item(PopupMenuItem::new(value.clone()).checked(checked).on_click(
                move |_, _, cx| {
                    main.update(cx, |main, cx| {
                        let mut session = main.session().clone();
                        set(&mut session, value.clone());
                        main.set_session(session, cx);
                    });
                },
            ));
        }
        menu
    })
}

/// `connections` are the profiles of the project of the active editor. Without an editor the
/// transaction and selector parts are hidden, as in CE.
pub(super) fn toolbar(
    session: &Session,
    connections: Vec<String>,
    editor: bool,
    cx: &mut Context<MainWindow>,
) -> impl IntoElement {
    let main = cx.entity();
    let can = session.enabled();
    let auto = session.auto_commit;
    let isolation = session.isolation;
    h_flex()
        .id("toolbar")
        .w_full()
        .h(rems(HEIGHT / FONT_SIZE))
        .flex_none()
        .px_1()
        .gap_0p5()
        .child(
            button("new-connection", "database", "command.new_connection")
                .dropdown_caret(true)
                .dropdown_menu(|menu, _, _| menu.menu("PostgreSQL", Box::new(NewConnection))),
        )
        .child(separator(cx))
        .child(command(
            "connect",
            "connect",
            "command.connect",
            Connect,
            can.connect,
        ))
        .child(command(
            "reconnect",
            "reconnect",
            "command.reconnect",
            Reconnect,
            can.connected,
        ))
        .child(command(
            "disconnect",
            "disconnect",
            "command.disconnect",
            Disconnect,
            can.connected,
        ))
        .child(separator(cx))
        .child(
            button("sql", "script", "toolbar.sql")
                .label("SQL")
                .dropdown_caret(true)
                .dropdown_menu(|menu, _, _| {
                    let menu = entry(menu, "command.new_script", NewScript);
                    entry(menu, "command.open_file", OpenFile)
                }),
        )
        .when(editor, |bar| {
            bar.child(separator(cx))
                .child(
                    command(
                        "commit",
                        "commit",
                        "command.commit",
                        Commit,
                        can.transaction,
                    )
                    .label(tr("command.commit")),
                )
                .child(
                    command(
                        "rollback",
                        "rollback",
                        "command.rollback",
                        Rollback,
                        can.transaction,
                    )
                    .label(tr("command.rollback")),
                )
                .child(
                    button("transaction-mode", "txn_auto", "toolbar.transaction_mode")
                        .label(if auto {
                            "Auto".to_owned()
                        } else {
                            tr("toolbar.manual")
                        })
                        .dropdown_caret(true)
                        .dropdown_menu(move |menu, _, _| {
                            menu.menu_with_check(
                                tr("command.auto_commit"),
                                auto,
                                AutoCommit.boxed_clone(),
                            )
                            .menu_with_check(
                                tr("command.manual_commit"),
                                !auto,
                                ManualCommit.boxed_clone(),
                            )
                            .separator()
                            .menu_with_check(
                                tr("command.read_committed"),
                                matches!(isolation, None | Some(1 | 2)),
                                ReadCommitted.boxed_clone(),
                            )
                            .menu_with_check(
                                tr("command.repeatable_read"),
                                isolation == Some(4),
                                RepeatableRead.boxed_clone(),
                            )
                            .menu_with_check(
                                tr("command.serializable"),
                                isolation == Some(8),
                                Serializable.boxed_clone(),
                            )
                        }),
                )
                .child(
                    command(
                        "transaction-log",
                        "txn_log",
                        "command.transaction_log",
                        TransactionLog,
                        session.connected,
                    )
                    .when(session.pending > 0, |button| {
                        button.label(session.pending.to_string())
                    }),
                )
                .child(separator(cx))
                .child(selector(
                    button("connection", "database", "toolbar.connection")
                        .label(
                            session
                                .connection
                                .clone()
                                .unwrap_or_else(|| tr("toolbar.no_connection")),
                        )
                        .dropdown_caret(true),
                    connections,
                    session.connection.clone(),
                    main.clone(),
                    // Another profile has another session
                    |session, name| {
                        *session = Session {
                            connection: Some(name),
                            ..Session::default()
                        }
                    },
                ))
                .children(session.mark.clone().map(|(name, color)| {
                    div()
                        .id("connection-type")
                        .px_1()
                        .rounded_sm()
                        .text_xs()
                        .bg(rgb(color))
                        .text_color(rgb(0x1f1f1f))
                        .child(name)
                }))
                .child(selector(
                    button("schema", "folder", "toolbar.schema")
                        .label(session.schema.clone().unwrap_or_else(|| "N/A".to_owned()))
                        .dropdown_caret(true)
                        .disabled(!session.connected),
                    session.schemas.clone(),
                    session.schema.clone(),
                    main,
                    |session, name| session.schema = Some(name),
                ))
        })
        .child(div().flex_1())
        .child(
            Button::new("search")
                .ghost()
                .small()
                .icon(IconName::Search)
                .tooltip(tr("command.palette"))
                .on_click(|_, window, cx| window.dispatch_action(CommandPalette.boxed_clone(), cx)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_state_decides_which_commands_work() {
        let mut session = Session::default();
        let off = |connect, connected, transaction| Enabled {
            connect,
            connected,
            transaction,
        };
        assert_eq!(session.enabled(), off(false, false, false));
        session.connection = Some("local".to_owned());
        assert_eq!(session.enabled(), off(true, false, false));
        session.connected = true;
        session.pending = 1;
        // With auto-commit there is nothing to commit
        assert_eq!(session.enabled(), off(false, true, false));
        session.auto_commit = false;
        assert_eq!(session.enabled(), off(false, true, true));
    }
}
