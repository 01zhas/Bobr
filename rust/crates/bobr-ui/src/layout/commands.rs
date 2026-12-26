//! The commands of the main window: one list for the menu bar, the command palette and the keys.
//! Bindings are those of DBeaver CE on Linux where it has the command.

use gpui_kit::component::global_state::GlobalState;
use gpui_kit::{Action, App, KeyBinding, Menu, MenuItem, actions};

use crate::i18n::tr;
use crate::primary;

// Commands of CE behind these: `org.jkiss.dbeaver.core.sql.editor.create` (New SQL script),
// `org.eclipse.ui.file.save`, `.file.close`, `.file.closeOthers`, `.file.closeAll`, `.file.exit`,
// `.window.pinEditor`, `.window.resetPerspective`, `.window.preferences`, `.window.quickAccess`.
actions!(
    bobr,
    [
        NewScript,
        OpenFile,
        Save,
        CloseTab,
        CloseOthers,
        CloseAll,
        PinTab,
        ToggleNavigator,
        ToggleLog,
        ToggleValue,
        ResetLayout,
        Preferences,
        DriverManager,
        About,
        ExportDiagnostics,
        DeveloperInfo,
        CommandPalette,
        Quit,
        NewConnection,
        NewConnectionFromUrl,
        ImportWorkspace,
        ExportData,
        ImportData,
        Connect,
        Reconnect,
        Disconnect,
        Commit,
        Rollback,
        AutoCommit,
        ManualCommit,
        ReadCommitted,
        RepeatableRead,
        Serializable,
        TransactionLog,
        Execute,
        ExecuteScript,
        CancelQuery,
        ExecuteNewTab,
        ExplainPlan,
        ExplainAnalyze,
        ExportQuery,
        QueryHistory,
        SqlTerminal,
        ToggleResults,
        SwitchPanel,
        TurnResults,
        Git,
        Extensions,
    ]
);

// The commands of `org.jkiss.dbeaver.ui.editors.sql` for the text, the script and the results.
actions!(
    bobr,
    [
        ToggleLineComment,
        ToggleBlockComment,
        GoToBracket,
        SelectToBracket,
        TrimSpaces,
        TrimLeadingSpaces,
        TrimTrailingSpaces,
        UpperCase,
        LowerCase,
        DelimitedList,
        WordWrap,
        FoldAll,
        UnfoldAll,
        Folding,
        SqlParser,
        NextQuery,
        PreviousQuery,
        ExecuteFromPosition,
        EvaluateExpression,
        SelectAllRows,
        CopyQuery,
        SearchWeb,
        RefreshSchema,
        MaximizeResults,
        PinResult,
        MultipleResults,
        RecentScript,
        ShowScripts,
        RenameScript,
        DeleteScript,
        ImportScript,
        ExportScript,
        ConnectionFromNavigator,
        SyncConnection,
    ]
);

/// Key context of the window.
pub const CONTEXT: &str = "Bobr";

pub(crate) fn bind_keys(cx: &mut App) {
    // The text editor has bindings of its own for some of these keys, so each one is bound in the
    // context of the editor too, which is deeper than that of the window.
    for context in [CONTEXT, "Bobr > Input"] {
        let context = Some(context);
        cx.bind_keys([
            KeyBinding::new("f3", NewScript, context),
            KeyBinding::new(primary!("/"), ToggleLineComment, context),
            KeyBinding::new(primary!("shift-/"), ToggleBlockComment, context),
            KeyBinding::new(primary!("?"), ToggleBlockComment, context),
            KeyBinding::new(primary!("shift-["), GoToBracket, context),
            KeyBinding::new(primary!("{"), GoToBracket, context),
            KeyBinding::new(primary!("shift-]"), SelectToBracket, context),
            KeyBinding::new(primary!("}"), SelectToBracket, context),
            // the keys of the text editor of Eclipse
            KeyBinding::new(primary!("shift-x"), UpperCase, context),
            KeyBinding::new(primary!("shift-y"), LowerCase, context),
            KeyBinding::new("ctrl-alt-shift-w", WordWrap, context),
            KeyBinding::new("alt-down", NextQuery, context),
            KeyBinding::new("alt-up", PreviousQuery, context),
            KeyBinding::new("alt-p", ExecuteFromPosition, context),
            KeyBinding::new("ctrl-alt-'", EvaluateExpression, context),
            KeyBinding::new("ctrl-alt-shift-a", SelectAllRows, context),
            KeyBinding::new(primary!("shift-t"), MaximizeResults, context),
            KeyBinding::new("ctrl-alt-shift-o", ImportScript, context),
            KeyBinding::new(primary!("shift-."), ConnectionFromNavigator, context),
            KeyBinding::new(primary!(">"), ConnectionFromNavigator, context),
            // The keys of `org.jkiss.dbeaver.ui.editors.sql`
            KeyBinding::new(primary!("enter"), Execute, context),
            KeyBinding::new("alt-x", ExecuteScript, context),
            KeyBinding::new(primary!("."), CancelQuery, context),
            KeyBinding::new(primary!("\\"), ExecuteNewTab, context),
            KeyBinding::new(primary!("shift-e"), ExplainPlan, context),
            KeyBinding::new("ctrl-alt-h", QueryHistory, context),
            KeyBinding::new(primary!("6"), ToggleResults, context),
            // declared with Control on every system
            KeyBinding::new("ctrl-t", ToggleResults, context),
            KeyBinding::new("alt-t", SwitchPanel, context),
            KeyBinding::new("ctrl-4", Commit, context),
            KeyBinding::new("ctrl-8", Rollback, context),
            KeyBinding::new("ctrl-shift-n", NewConnection, context),
            KeyBinding::new("ctrl-shift-p", PinTab, context),
            KeyBinding::new("f7", ToggleValue, context),
            KeyBinding::new(primary!("]"), NewScript, context),
            KeyBinding::new(primary!("o"), OpenFile, context),
            KeyBinding::new(primary!("s"), Save, context),
            KeyBinding::new(primary!("w"), CloseTab, context),
            KeyBinding::new(primary!("shift-w"), CloseAll, context),
            KeyBinding::new(primary!("3"), CommandPalette, context),
            KeyBinding::new(primary!("q"), Quit, context),
        ]);
    }
}

struct Entry {
    key: &'static str,
    action: Box<dyn Action>,
}

fn entry(key: &'static str, action: impl Action) -> Option<Entry> {
    Some(Entry {
        key,
        action: Box::new(action),
    })
}

/// `None` is a separator.
fn catalog() -> [(&'static str, Vec<Option<Entry>>); 6] {
    [
        (
            "menu.file",
            vec![
                entry("command.new_script", NewScript),
                entry("command.open_file", OpenFile),
                entry("command.import_workspace", ImportWorkspace),
                entry("command.import", ImportData),
                entry("command.export", ExportData),
                entry("command.save", Save),
                None,
                entry("command.quit", Quit),
            ],
        ),
        (
            "menu.window",
            vec![
                entry("command.close_tab", CloseTab),
                entry("command.close_others", CloseOthers),
                entry("command.close_all", CloseAll),
                entry("command.pin_tab", PinTab),
                None,
                entry("command.navigator", ToggleNavigator),
                entry("command.log", ToggleLog),
                entry("command.value", ToggleValue),
                entry("command.reset_layout", ResetLayout),
                None,
                entry("command.git", Git),
                entry("command.extensions", Extensions),
            ],
        ),
        ("menu.edit", vec![entry("command.preferences", Preferences)]),
        (
            "menu.database",
            vec![
                entry("command.new_connection", NewConnection),
                entry("command.new_connection_from_url", NewConnectionFromUrl),
                entry("command.drivers", DriverManager),
                entry("command.connect", Connect),
                entry("command.reconnect", Reconnect),
                entry("command.disconnect", Disconnect),
                None,
                entry("command.execute", Execute),
                entry("command.execute_script", ExecuteScript),
                entry("command.cancel_query", CancelQuery),
                entry("command.execute_new_tab", ExecuteNewTab),
                entry("command.explain", ExplainPlan),
                entry("command.analyze", ExplainAnalyze),
                entry("command.history", QueryHistory),
                entry("command.terminal", SqlTerminal),
                entry("command.toggle_results", ToggleResults),
                entry("command.switch_panel", SwitchPanel),
                entry("command.results_side", TurnResults),
                None,
                entry("command.commit", Commit),
                entry("command.rollback", Rollback),
                entry("command.auto_commit", AutoCommit),
                entry("command.manual_commit", ManualCommit),
                entry("command.transaction_log", TransactionLog),
            ],
        ),
        (
            "menu.sql",
            vec![
                entry("command.execute_from_position", ExecuteFromPosition),
                entry("command.evaluate", EvaluateExpression),
                entry("command.all_rows", SelectAllRows),
                entry("command.next_query", NextQuery),
                entry("command.previous_query", PreviousQuery),
                entry("command.copy_query", CopyQuery),
                entry("command.export_query", ExportQuery),
                entry("command.search_web", SearchWeb),
                entry("command.refresh_schema", RefreshSchema),
                None,
                entry("command.line_comment", ToggleLineComment),
                entry("command.block_comment", ToggleBlockComment),
                entry("command.upper_case", UpperCase),
                entry("command.lower_case", LowerCase),
                entry("command.trim", TrimSpaces),
                entry("command.trim_leading", TrimLeadingSpaces),
                entry("command.trim_trailing", TrimTrailingSpaces),
                entry("command.delimited_list", DelimitedList),
                entry("command.go_to_bracket", GoToBracket),
                entry("command.select_to_bracket", SelectToBracket),
                None,
                entry("command.word_wrap", WordWrap),
                entry("command.folding", Folding),
                entry("command.fold_all", FoldAll),
                entry("command.unfold_all", UnfoldAll),
                entry("command.sql_parser", SqlParser),
                entry("command.maximize_results", MaximizeResults),
                entry("command.pin_result", PinResult),
                entry("command.multiple_results", MultipleResults),
                None,
                entry("command.recent_script", RecentScript),
                entry("command.show_scripts", ShowScripts),
                entry("command.rename_script", RenameScript),
                entry("command.delete_script", DeleteScript),
                entry("command.import_script", ImportScript),
                entry("command.export_script", ExportScript),
                entry("command.connection_from_navigator", ConnectionFromNavigator),
                entry("command.sync_connection", SyncConnection),
            ],
        ),
        (
            "menu.help",
            vec![
                entry("command.palette", CommandPalette),
                None,
                entry("command.diagnostics", ExportDiagnostics),
                entry("command.developer_info", DeveloperInfo),
                entry("command.about", About),
            ],
        ),
    ]
}

/// Every command with its title, for the palette.
pub(crate) fn all() -> Vec<(String, Box<dyn Action>)> {
    catalog()
        .into_iter()
        .flat_map(|(_, entries)| entries)
        .flatten()
        .filter(|entry| entry.key != "command.palette")
        .map(|entry| (tr(entry.key), entry.action))
        .collect()
}

/// Puts the menus into the application, in the current language. The order is that of DBeaver:
/// File, Edit, …, Window, Help.
pub(crate) fn set_menus(cx: &mut App) {
    let mut catalog = catalog();
    // To File, Edit, Database, SQL, Window, Help
    catalog.swap(1, 2);
    catalog.swap(2, 3);
    catalog[3..5].rotate_right(1);
    // macOS has its menu at the top of the screen, and names the first one after the program
    if cfg!(target_os = "macos") {
        let program = vec![entry("command.quit", Quit)];
        let mut system = vec![("app.name", program)];
        system.extend(catalog);
        cx.set_menus(system.into_iter().map(menu).collect::<Vec<_>>());
        return;
    }
    let menus = catalog.into_iter().map(|m| menu(m).owned()).collect();
    GlobalState::global_mut(cx).set_app_menus(menus);
}

fn menu((title, entries): (&'static str, Vec<Option<Entry>>)) -> Menu {
    let items = entries.into_iter().map(|entry| match entry {
        Some(entry) => MenuItem::Action {
            name: tr(entry.key).into(),
            action: entry.action,
            os_action: None,
            checked: false,
            disabled: false,
        },
        None => MenuItem::separator(),
    });
    Menu::new(tr(title)).items(items)
}
