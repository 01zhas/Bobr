//! What an administrator forbids, as `ApplicationPolicyProvider` of DBeaver: the properties given
//! as `-Dname=value` at the start. The Windows registry is left to the Windows stage.

use std::ffi::OsString;

use gpui_kit::{App, Global};

use crate::tasks::saved::Action;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Policy {
    pub import: bool,
    pub export: bool,
    pub copy: bool,
    pub edit: bool,
    pub sql: bool,
    /// Passwords are not saved.
    pub credentials: bool,
}

impl Global for Policy {}

impl Policy {
    /// Takes the `-Dname=value` arguments out of `args`.
    pub fn take(args: &mut Vec<OsString>) -> Self {
        let mut policy = Self::default();
        args.retain(|arg| {
            let Some(property) = arg.to_str().and_then(|arg| arg.strip_prefix("-D")) else {
                return true;
            };
            let (name, value) = property.split_once('=').unwrap_or((property, ""));
            let on = ["true", "yes", "on", "1"]
                .iter()
                .any(|yes| value.eq_ignore_ascii_case(yes));
            let field = match name {
                "policy.data.import.disabled" => &mut policy.import,
                "policy.data.export.disabled" => &mut policy.export,
                "policy.data.copy.disabled" => &mut policy.copy,
                "policy.data.edit.disabled" => &mut policy.edit,
                "policy.sql.execution.disabled" => &mut policy.sql,
                "connection.credentials.save.restricted" => &mut policy.credentials,
                _ => return false,
            };
            *field |= on;
            false
        });
        policy
    }

    pub fn forbids(&self, action: &Action) -> bool {
        match action {
            Action::Backup { .. } | Action::BackupAll { .. } | Action::Export(_) => self.export,
            Action::Restore { .. } | Action::Import(_) => self.import,
            _ => self.sql,
        }
    }

    /// What holds in this process.
    pub fn of(cx: &App) -> Self {
        cx.try_global().copied().unwrap_or_default()
    }
}
