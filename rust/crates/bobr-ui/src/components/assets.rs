//! Icons of DBeaver CE from this repository, then the icons of the component library.
//! The CE icons keep their names and are compiled in from `plugins/`, Apache-2.0 like the rest of CE.

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

macro_rules! icons {
    ($($name:literal => $path:literal),* $(,)?) => {
        fn dbeaver_icon(name: &str) -> Option<&'static [u8]> {
            match name {
                $($name => Some(include_bytes!(concat!("../../../../../plugins/", $path))),)*
                _ => None,
            }
        }
    };
}

icons! {
    "back" => "org.jkiss.dbeaver.ui/icons/misc/back.svg",
    "forward" => "org.jkiss.dbeaver.ui/icons/misc/forward.svg",
    "filter_reset" => "org.jkiss.dbeaver.ui/icons/misc/filter_reset.svg",
    "filter_apply" => "org.jkiss.dbeaver.ui/icons/misc/filter_apply.svg",
    "filter_config" => "org.jkiss.dbeaver.ui/icons/misc/filter_config.svg",
    "resultset_refresh" => "org.jkiss.dbeaver.ui/icons/sql/resultset_refresh.svg",
    "save_to_database" => "org.jkiss.dbeaver.ui/icons/sql/save_to_database.svg",
    "revert" => "org.jkiss.dbeaver.ui/icons/sql/revert.svg",
    "row_edit" => "org.jkiss.dbeaver.ui/icons/sql/row_edit.svg",
    "row_add" => "org.jkiss.dbeaver.ui/icons/sql/row_add.svg",
    "row_copy" => "org.jkiss.dbeaver.ui/icons/sql/row_copy.svg",
    "row_delete" => "org.jkiss.dbeaver.ui/icons/sql/row_delete.svg",
    "resultset_first" => "org.jkiss.dbeaver.ui/icons/sql/resultset_first.svg",
    "resultset_previous" => "org.jkiss.dbeaver.ui/icons/sql/resultset_previous.svg",
    "resultset_next" => "org.jkiss.dbeaver.ui/icons/sql/resultset_next.svg",
    "resultset_last" => "org.jkiss.dbeaver.ui/icons/sql/resultset_last.svg",
    "resultset_fetch_page" => "org.jkiss.dbeaver.ui/icons/sql/resultset_fetch_page.svg",
    "resultset_fetch_all" => "org.jkiss.dbeaver.ui/icons/sql/resultset_fetch_all.svg",
    "table_export" => "org.jkiss.dbeaver.ui/icons/sql/table_export.svg",
    "panel_value" => "org.jkiss.dbeaver.ui.editors.data/icons/panel_value.svg",
    "panel_aggregate" => "org.jkiss.dbeaver.ui.editors.data/icons/panel_aggregate.svg",
    "panel_metadata" => "org.jkiss.dbeaver.ui.editors.data/icons/panel_metadata.svg",
    "panel_grouping" => "org.jkiss.dbeaver.ui.editors.data/icons/panel_grouping.svg",
    "panel_references" => "org.jkiss.dbeaver.ui.editors.data/icons/panel_references.svg",
    "panel_spatial" => "org.jkiss.dbeaver.ui/icons/browser.svg",
    "panel_chart" => "org.jkiss.dbeaver.ui/icons/chart/chart_line.svg",
    "panel_profile" => "org.jkiss.dbeaver.ui/icons/chart/chart_bar.svg",
    "column" => "org.jkiss.dbeaver.model/icons/tree/column.svg",
    "commit" => "org.jkiss.dbeaver.ui/icons/sql/commit.svg",
    "connect" => "org.jkiss.dbeaver.ui/icons/sql/connect.svg",
    "database" => "org.jkiss.dbeaver.model/icons/tree/database.svg",
    "disconnect" => "org.jkiss.dbeaver.ui/icons/sql/disconnect.svg",
    "key" => "org.jkiss.dbeaver.model/icons/tree/key.svg",
    "folder" => "org.jkiss.dbeaver.model/icons/tree/folder.svg",
    "folder_table" => "org.jkiss.dbeaver.model/icons/tree/folder_table.svg",
    "folder_view" => "org.jkiss.dbeaver.model/icons/tree/folder_view.svg",
    "grid" => "org.jkiss.dbeaver.ui/icons/sql/grid.svg",
    "reconnect" => "org.jkiss.dbeaver.ui/icons/sql/reconnect.svg",
    "rollback" => "org.jkiss.dbeaver.ui/icons/sql/rollback.svg",
    "script" => "org.jkiss.dbeaver.model/icons/tree/script.svg",
    "sql_exec" => "org.jkiss.dbeaver.ui/icons/sql/sql_exec.svg",
    "sql_exec_new" => "org.jkiss.dbeaver.ui/icons/sql/sql_exec_new.svg",
    "sql_plan" => "org.jkiss.dbeaver.ui/icons/sql/sql_plan.svg",
    "sql_script_exec" => "org.jkiss.dbeaver.ui/icons/sql/sql_script_exec.svg",
    "txn_auto" => "org.jkiss.dbeaver.ui/icons/sql/txn_auto.svg",
    "txn_log" => "org.jkiss.dbeaver.ui/icons/sql/txn_log.svg",
    "table" => "org.jkiss.dbeaver.model/icons/tree/table.svg",
    "view" => "org.jkiss.dbeaver.model/icons/tree/view.svg",
}

/// The folders of the asset source: the icons as they are, and in the colours of the dark theme.
const CE: &str = "dbeaver/";
const GRAPHITE: &str = "dbeaver-graphite/";

/// The path of an icon of CE for the theme in use.
pub fn path(name: &str) -> String {
    let folder = if crate::theme::is_graphite() {
        GRAPHITE
    } else {
        CE
    };
    format!("{folder}{name}")
}

/// The drawing stays, the colours become those of `docs/bobr/ui-style.md`.
fn graphite(name: &str, icon: &[u8]) -> Vec<u8> {
    let mut icon = String::from_utf8_lossy(icon).into_owned();
    if name.starts_with("folder") {
        // The first area is the folder itself, what lies on it keeps the colours of its kind
        icon = icon
            .replacen("fill=\"white\"", "fill=\"#CF7F2A\"", 1)
            .replace("#71717A", "#F2A550");
    }
    for (from, to) in [
        ("fill=\"white\"", "fill=\"#DFEAF6\""),
        ("#3387C5", "#58A6EE"),
        ("#ED8000", "#F4A04A"),
        ("#4FA143", "#69C274"),
        ("#F44D20", "#F4705A"),
        ("#71717A", "#8B92A0"),
    ] {
        icon = icon.replace(from, to);
    }
    icon.into_bytes()
}

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match path.strip_prefix(CE) {
            Some(name) => Ok(dbeaver_icon(name).map(Cow::Borrowed)),
            None => match path.strip_prefix(GRAPHITE) {
                Some(name) => Ok(dbeaver_icon(name).map(|icon| Cow::Owned(graphite(name, icon)))),
                None => gpui_kit::assets::Assets.load(path),
            },
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        gpui_kit::assets::Assets.list(path)
    }
}
