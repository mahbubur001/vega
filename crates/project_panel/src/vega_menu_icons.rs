//! VEGA: icons in the project panel's context menu, like Remote Host's.

use gpui::Action;
use ui::{Color, IconName};

use crate::*;

/// The icon (and its color) shown next to a project panel menu entry for
/// `action`. Most are muted; a few are colored, as in PhpStorm.
pub(crate) fn icon_for_action(action: &dyn Action) -> Option<(IconName, Color)> {
    let action = action.as_any();
    let icon = if action.is::<NewFile>() {
        IconName::Plus
    } else if action.is::<NewDirectory>() || action.is::<workspace::AddFolderToProject>() {
        IconName::FolderAdd
    } else if action.is::<RevealInFileManager>() {
        IconName::FolderOpen
    } else if action.is::<OpenWithSystem>() || action.is::<git::OpenFilePermalink>() {
        IconName::ArrowUpRight
    } else if action.is::<QuickLook>() {
        IconName::Eye
    } else if action.is::<OpenInTerminal>() {
        IconName::Terminal
    } else if action.is::<OpenMarkdownPreview>() {
        IconName::FileMarkdown
    } else if action.is::<OpenSvgPreview>() {
        IconName::Image
    } else if action.is::<NewSearchInDirectory>() {
        IconName::FolderSearch
    } else if action.is::<UnfoldDirectory>() {
        IconName::ExpandVertical
    } else if action.is::<FoldDirectory>() {
        IconName::FoldVertical
    } else if action.is::<CompareMarkedFiles>() {
        IconName::Diff
    } else if action.is::<Cut>() {
        IconName::Scissors
    } else if action.is::<Copy>() {
        IconName::Copy
    } else if action.is::<Duplicate>() {
        IconName::FileMultiple
    } else if action.is::<Paste>() {
        IconName::Paperclip
    } else if action.is::<Undo>() || action.is::<git::RestoreFile>() {
        IconName::Undo
    } else if action.is::<Redo>() {
        IconName::RotateCw
    } else if action.is::<DownloadFromRemote>() {
        IconName::Download
    } else if action.is::<zed_actions::workspace::CopyPath>()
        || action.is::<zed_actions::workspace::CopyRelativePath>()
        || action.is::<git::CopyFilePermalink>()
    {
        IconName::Link
    } else if action.is::<git::AddToGitignore>() || action.is::<git::AddToGitInfoExclude>() {
        IconName::FileIgnored
    } else if action.is::<git::FileHistory>() {
        IconName::Clock
    } else if action.is::<Rename>() {
        IconName::CursorIBeam
    } else if action.is::<Trash>() {
        IconName::Trash
    } else if action.is::<Delete>() {
        IconName::Delete
    } else if action.is::<RemoveFromProject>() {
        IconName::SquareMinus
    } else if action.is::<ExpandSelectedEntryAndChildren>() || action.is::<ExpandAllEntries>() {
        IconName::ChevronUpDown
    } else if action.is::<CollapseSelectedEntryAndChildren>() || action.is::<CollapseAllEntries>() {
        IconName::ChevronDownUp
    } else {
        return None;
    };
    let color = match icon {
        IconName::Scissors | IconName::Diff | IconName::Link => Color::Accent,
        IconName::Paperclip | IconName::FolderAdd | IconName::FolderOpen => Color::Warning,
        IconName::Trash | IconName::Delete => Color::Error,
        IconName::Terminal | IconName::Undo | IconName::Download => Color::Success,
        _ => Color::Muted,
    };
    Some((icon, color))
}
