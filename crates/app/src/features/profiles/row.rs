//! What a profile row's marks and bound Claude account say.

use gentle_core::profiles::ClaudeAccounts;

/// The marks and bound Claude account a profile row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RowMarks {
    pub(super) in_session: bool,
    pub(super) active: bool,
    pub(super) pinned: bool,
    /// The repository declares this profile but a local pin wins elsewhere:
    /// show the declared marker, never the winning pin.
    pub(super) declared: bool,
    pub(super) account: Option<AccountMark>,
}

/// The Claude account a profile is bound to and how it is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AccountMark {
    pub(super) name: String,
    pub(super) tone: AccountTone,
}

/// Whether the bound account is configured or needs a warning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AccountTone {
    Muted,
    Warning,
}

impl AccountMark {
    /// The account name and, when not configured, the missing-account
    /// warning, using the given localized texts.
    pub(super) fn description(&self, label: &str, missing: &str) -> String {
        let line = label.replace("{}", &self.name);
        match self.tone {
            AccountTone::Muted => line,
            AccountTone::Warning => format!("{line} ({missing})"),
        }
    }
}

pub(super) fn row_marks(
    is_declared: bool,
    pinned: bool,
    in_session: bool,
    active: bool,
    accounts: Option<&ClaudeAccounts>,
    profile: &str,
) -> RowMarks {
    let account = accounts.and_then(|accounts| {
        accounts.account_for(profile).map(|name| AccountMark {
            name: name.to_string(),
            tone: if accounts.is_configured(name) {
                AccountTone::Muted
            } else {
                AccountTone::Warning
            },
        })
    });
    RowMarks {
        in_session,
        active,
        pinned,
        declared: is_declared && !pinned,
        account,
    }
}
