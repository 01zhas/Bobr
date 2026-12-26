//! The trees on the left: Database Navigator, Projects and Files, and the search for database
//! objects. [`model`] has no UI, [`backend`] talks to databases, [`view`] draws.

pub mod backend;
pub mod filtering;
pub mod find;
pub mod model;
mod search;
mod view;

pub use view::{TreePanel, panel, set_backend, set_connected};

use gpui_kit::{App, KeyBinding, actions};

actions!(
    navigator,
    [
        SelectUp,
        SelectDown,
        CollapseRow,
        ExpandRow,
        OpenRow,
        OpenProperties,
        ShowDiagram,
        ShowDiagrams,
        NewObject,
        ImportRows,
        ExportRows,
        ShowSessions,
        ShowDashboard,
        DebugFunction,
        ShowTasks,
        ShowTools,
        BackupDatabase,
        RestoreDatabase,
        RenameRow,
        MoveRow,
        DeleteRows,
        RefreshRow,
        ToggleFavorite,
        DisconnectRow,
        EditConnection,
        NewFolder,
        FilterObjects,
        CopyName,
        CompareObjects,
        SearchObjects,
        SearchDatabase,
        SearchData,
        GenerateSelect,
        GenerateInsert,
        GenerateUpdate,
        GenerateDelete,
        GenerateMerge,
        GenerateJoin,
        GenerateInnerJoin,
        GenerateCall,
        GenerateCheck,
        GenerateDdl,
        NewProject,
        LinkFile,
        LinkFolder,
        ToggleConnected,
        ToggleFilter,
        ExpandAll,
        SimpleView,
        AdvancedView,
        PasteRows,
        FilterAll,
        FilterConnections,
        FilterContainers,
        FilterNames,
        CopyQualifiedName,
        HideSelected,
        ShowSelected,
        ClearFilter,
        IndexFromColumns,
        ConstraintFromColumns,
        RunNative,
        SetActiveProject,
        NewFile,
        LoadFiles,
        SaveFileAs,
        RevealFile,
        BindConnection,
    ]
);

/// Key context of the trees.
pub const CONTEXT: &str = "Navigator";

pub(crate) fn init(cx: &mut App) {
    let context = Some(CONTEXT);
    let window = Some(crate::layout::commands::CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", SelectUp, context),
        KeyBinding::new("down", SelectDown, context),
        KeyBinding::new("left", CollapseRow, context),
        KeyBinding::new("right", ExpandRow, context),
        KeyBinding::new("enter", OpenRow, context),
        KeyBinding::new("f2", RenameRow, context),
        KeyBinding::new(crate::primary!("c"), CopyName, context),
        KeyBinding::new(crate::primary!("v"), PasteRows, context),
        KeyBinding::new("delete", DeleteRows, context),
        KeyBinding::new("f5", RefreshRow, context),
        KeyBinding::new(crate::primary!("shift-d"), SearchObjects, window),
        KeyBinding::new("ctrl-h", SearchDatabase, window),
    ]);
    cx.on_action(|_: &SearchObjects, cx| search::open(cx));
}
