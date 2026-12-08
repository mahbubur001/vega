//! VEGA: settings for Claude Code run in VEGA's terminal.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use settings_macros::{MergeFrom, with_fallible_options};

#[with_fallible_options]
#[derive(Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema, MergeFrom, Debug)]
pub struct ClaudeCodeSettingsContent {
    /// Whether Claude Code, run in VEGA's terminal, can connect to VEGA: it
    /// then sees the open file and selection, shows its edits as a diff in
    /// the editor and reads diagnostics. Applies to terminals opened after
    /// the change.
    ///
    /// Default: true
    pub ide_integration: Option<bool>,
}
