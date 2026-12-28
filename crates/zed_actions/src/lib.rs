use gpui::{Action, actions};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Arc};

// If the zed binary doesn't use anything in this crate, it will be optimized away
// and the actions won't initialize. So we just provide an empty initialization function
// to be called from main.
//
// These may provide relevant context:
// https://github.com/rust-lang/rust/issues/47384
// https://github.com/mmastrac/rust-ctor/issues/280
pub fn init() {}

/// Opens a URL in the system's default web browser.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = zed)]
#[serde(deny_unknown_fields)]
pub struct OpenBrowser {
    pub url: Arc<str>,
}

/// Opens a zed:// URL within the application.
#[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
#[action(namespace = zed)]
#[serde(deny_unknown_fields)]
pub struct OpenZedUrl {
    pub url: Arc<str>,
}

/// Opens the keymap to either add a keybinding or change an existing one
#[derive(PartialEq, Clone, Default, Action, JsonSchema, Serialize, Deserialize)]
#[action(namespace = zed, no_json, no_register)]
pub struct ChangeKeybinding {
    pub action: String,
}

actions!(
    zed,
    [
        /// Opens the settings editor.
        #[action(deprecated_aliases = ["zed_actions::OpenSettingsEditor"])]
        OpenSettings,
        /// Opens the settings JSON file.
        #[action(deprecated_aliases = ["zed_actions::OpenSettings"])]
        OpenSettingsFile,
        /// Opens project-specific settings.
        #[action(deprecated_aliases = ["zed_actions::OpenProjectSettings"])]
        OpenProjectSettings,
        /// Opens the project tasks configuration.
        OpenProjectTasks,
        /// Opens the project tasks configuration with worktree setup guidance.
        OpenWorktreeSetupTasks,
        /// Opens the default keymap file.
        OpenDefaultKeymap,
        /// Opens the user keymap file.
        #[action(deprecated_aliases = ["zed_actions::OpenKeymap"])]
        OpenKeymapFile,
        /// Opens the keymap editor.
        #[action(deprecated_aliases = ["zed_actions::OpenKeymapEditor"])]
        OpenKeymap,
        /// Opens account settings.
        OpenAccountSettings,
        /// Opens server settings.
        OpenServerSettings,
        /// Quits the application.
        Quit,
        /// Shows information about Zed.
        About,
        /// Opens the documentation website.
        OpenDocs,
        /// Views open source licenses.
        OpenLicenses,
        /// Opens the Zed status page.
        OpenStatusPage,
        /// Opens the Zed merch store.
        GetMerch,
        /// Opens the telemetry log.
        OpenTelemetryLog,
        /// Opens the performance profiler.
        OpenPerformanceProfiler,
        /// Opens the onboarding view.
        OpenOnboarding,
        /// Shows the auto-update notification for testing.
        ShowUpdateNotification,
    ]
);

#[derive(PartialEq, Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionCategoryFilter {
    Themes,
    IconThemes,
    Languages,
    Grammars,
    LanguageServers,
    ContextServers,
    Snippets,
    DebugAdapters,
}

/// Opens the extensions management interface.
#[derive(PartialEq, Clone, Default, Debug, Deserialize, JsonSchema, Action)]
#[action(namespace = zed)]
#[serde(deny_unknown_fields)]
pub struct Extensions {
    /// Filters the extensions page down to extensions that are in the specified category.
    #[serde(default)]
    pub category_filter: Option<ExtensionCategoryFilter>,
    /// Focuses just the extension with the specified ID.
    #[serde(default)]
    pub id: Option<String>,
}

/// Opens the ACP registry.
#[derive(PartialEq, Clone, Default, Debug, Deserialize, JsonSchema, Action)]
#[action(namespace = zed)]
#[serde(deny_unknown_fields)]
pub struct AcpRegistry;

/// Show call diagnostics and connection quality statistics.
#[derive(PartialEq, Clone, Default, Debug, Deserialize, JsonSchema, Action)]
#[action(namespace = collab)]
#[serde(deny_unknown_fields)]
pub struct ShowCallStats;

/// Decreases the font size in the editor buffer.
#[derive(PartialEq, Clone, Default, Debug, Deserialize, JsonSchema, Action)]
#[action(namespace = zed)]
#[serde(deny_unknown_fields)]
pub struct DecreaseBufferFontSize {
    #[serde(default)]
    pub persist: bool,
}

/// Increases the font size in the editor buffer.
#[derive(PartialEq, Clone, Default, Debug, Deserialize, JsonSchema, Action)]
#[action(namespace = zed)]
#[serde(deny_unknown_fields)]
pub struct IncreaseBufferFontSize {
    #[serde(default)]
    pub persist: bool,
}

/// Opens the settings editor at a specific path.
#[derive(PartialEq, Clone, Debug, Deserialize, JsonSchema, Action)]
#[action(namespace = zed)]
#[serde(deny_unknown_fields)]
pub struct OpenSettingsAt {
    /// A path to a specific setting (e.g. `theme.mode`)
    pub path: String,
    /// The settings file to select before opening `path`. When omitted, the
    /// existing settings file selection is preserved.
    #[serde(default)]
    pub target: Option<OpenSettingsAtTarget>,
}

#[derive(PartialEq, Clone, Debug, Deserialize, JsonSchema, Action)]
#[action(namespace = zed)]
#[serde(deny_unknown_fields)]
pub struct OpenSettingsPage {
    /// A settings page title (e.g. `AI`).
    pub page: String,
    /// The settings file to select before opening `page`. When omitted, the
    /// existing settings file selection is preserved.
    #[serde(default)]
    pub target: Option<OpenSettingsAtTarget>,
}

/// `OpenSettingsAt` path of the agent skills page in the settings UI.
pub const AGENT_SKILLS_SETTINGS_PATH: &str = "agent.skills";

/// `OpenSettingsAt` path of the agent sandbox permissions page in the settings
/// UI.
pub const AGENT_SANDBOX_SETTINGS_PATH: &str = "agent.sandbox_permissions";

#[derive(PartialEq, Clone, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OpenSettingsAtTarget {
    User,
    Project { worktree_id: usize },
}

/// Resets the buffer font size to the default value.
#[derive(PartialEq, Clone, Default, Debug, Deserialize, JsonSchema, Action)]
#[action(namespace = zed)]
#[serde(deny_unknown_fields)]
pub struct ResetBufferFontSize {
    #[serde(default)]
    pub persist: bool,
}

/// Decreases the font size of the user interface.
#[derive(PartialEq, Clone, Default, Debug, Deserialize, JsonSchema, Action)]
#[action(namespace = zed)]
#[serde(deny_unknown_fields)]
pub struct DecreaseUiFontSize {
    #[serde(default)]
    pub persist: bool,
}

/// Increases the font size of the user interface.
#[derive(PartialEq, Clone, Default, Debug, Deserialize, JsonSchema, Action)]
#[action(namespace = zed)]
#[serde(deny_unknown_fields)]
pub struct IncreaseUiFontSize {
    #[serde(default)]
    pub persist: bool,
}

/// Resets the UI font size to the default value.
#[derive(PartialEq, Clone, Default, Debug, Deserialize, JsonSchema, Action)]
#[action(namespace = zed)]
#[serde(deny_unknown_fields)]
pub struct ResetUiFontSize {
    #[serde(default)]
    pub persist: bool,
}

/// Resets all zoom levels (UI and buffer font sizes, including in the agent panel) to their default values.
#[derive(PartialEq, Clone, Default, Debug, Deserialize, JsonSchema, Action)]
#[action(namespace = zed)]
#[serde(deny_unknown_fields)]
pub struct ResetAllZoom {
    #[serde(default)]
    pub persist: bool,
}

pub mod editor {
    use gpui::actions;
    actions!(
        editor,
        [
            /// Moves cursor up.
            MoveUp,
            /// Moves cursor down.
            MoveDown,
            /// Reveals the current file in the system file manager.
            RevealInFileManager,
        ]
    );
}

pub mod dev {
    use gpui::actions;

    actions!(
        dev,
        [
            /// Toggles the developer inspector for debugging UI elements.
            ToggleInspector,
            /// Cycles the debug frame-time overlay between hidden, current
            /// frame-time, and detailed frame-time statistics.
            ToggleFpsOverlay,
            /// Resets the debug frame-time overlay's statistics, except for the
            /// total frame count.
            ResetFrameOverlayStats,
            /// Opens the key context view for debugging keybindings.
            OpenKeyContextView
        ]
    );
}

pub mod remote_debug {
    use gpui::actions;

    actions!(
        remote_debug,
        [
            /// Simulates a disconnection from the remote server for testing purposes.
            /// This will trigger the reconnection logic.
            SimulateDisconnect,
            /// Simulates a timeout/slow connection to the remote server for testing purposes.
            /// This will cause heartbeat failures and trigger reconnection.
            SimulateTimeout,
            /// Simulates a timeout/slow connection to the remote server for testing purposes.
            /// This will cause heartbeat failures and attempting a reconnection while having exhausted all attempts.
            SimulateTimeoutExhausted,
        ]
    );
}

pub mod workspace {
    use gpui::actions;

    actions!(
        workspace,
        [
            #[action(deprecated_aliases = ["editor::CopyPath", "outline_panel::CopyPath", "project_panel::CopyPath"])]
            CopyPath,
            #[action(deprecated_aliases = ["editor::CopyRelativePath", "outline_panel::CopyRelativePath", "project_panel::CopyRelativePath"])]
            CopyRelativePath,
            /// Opens the selected file with the system's default application.
            #[action(deprecated_aliases = ["project_panel::OpenWithSystem"])]
            OpenWithSystem,
        ]
    );
}

/// Describes which ref to base a new git worktree on. The worktree is
/// always created in a detached HEAD state; users can opt into creating
/// a branch afterwards from the worktree itself.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum NewWorktreeBranchTarget {
    /// Create a detached worktree from the current HEAD.
    #[default]
    CurrentBranch,
    /// Create a detached worktree at the tip of an existing branch.
    ExistingBranch { name: String },
    /// Create a detached worktree at the tip of a remote-tracking branch.
    RemoteBranch {
        remote_name: String,
        branch_name: String,
    },
}

/// Creates a new git worktree and switches the workspace to it.
/// Dispatched by the unified worktree picker when the user selects a "Create new worktree" entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Action)]
#[action(namespace = git)]
#[serde(deny_unknown_fields)]
pub struct CreateWorktree {
    /// When this is None, Zed will randomly generate a worktree name.
    pub worktree_name: Option<String>,
    pub branch_target: NewWorktreeBranchTarget,
}

/// Switches the workspace to an existing linked worktree.
/// Dispatched by the unified worktree picker when the user selects an existing worktree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Action)]
#[action(namespace = git)]
#[serde(deny_unknown_fields)]
pub struct SwitchWorktree {
    pub path: PathBuf,
    pub display_name: String,
}

/// Opens an existing worktree in a new window.
/// Dispatched by the worktree picker's "Open in New Window" button.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Action)]
#[action(namespace = git)]
#[serde(deny_unknown_fields)]
pub struct OpenWorktreeInNewWindow {
    pub path: PathBuf,
}

pub mod git {
    use gpui::actions;

    actions!(
        git,
        [
            /// Checks out a different git branch.
            CheckoutBranch,
            /// Switches to a different git branch.
            Switch,
            /// Selects a different repository.
            SelectRepo,
            /// Create a git remote.
            CreateRemote,
            /// Opens the git branch selector.
            #[action(deprecated_aliases = ["branches::OpenRecent"])]
            Branch,
            /// Shows uncommitted changes across the project.
            ViewUncommittedChanges,
            /// Shows unstaged changes across the project.
            ViewUnstagedChanges,
            /// Shows staged changes across the project.
            ViewStagedChanges,
            /// Opens the git stash selector.
            ViewStash,
            /// Opens the git worktree selector.
            Worktree,
            /// Creates a pull request for the current branch.
            CreatePullRequest
        ]
    );
}

pub mod toast {
    use gpui::actions;

    actions!(
        toast,
        [
            /// Runs the action associated with a toast notification.
            RunAction
        ]
    );
}

pub mod command_palette {
    use gpui::actions;

    actions!(
        command_palette,
        [
            /// Toggles the command palette.
            Toggle,
        ]
    );
}

pub mod text_finder {
    use gpui::actions;

    actions!(
        text_finder,
        [
            /// Opens the Project Search Picker.
            Toggle,
        ]
    );
}

pub mod project_panel {
    use gpui::actions;

    actions!(
        project_panel,
        [
            /// Toggles the project panel.
            Toggle,
            /// Toggles focus on the project panel.
            ToggleFocus
        ]
    );
}

pub mod auto_update {
    use gpui::actions;

    actions!(
        auto_update,
        [
            /// Checks for available updates.
            Check,
        ]
    );
}

pub mod feedback {
    use gpui::actions;

    actions!(
        feedback,
        [
            /// Opens email client to send feedback to Zed support.
            EmailZed,
            /// Opens the bug report form.
            FileBugReport,
            /// Opens the feature request form.
            RequestFeature
        ]
    );
}

pub mod theme {
    use gpui::actions;

    actions!(theme, [ToggleMode]);
}

pub mod theme_selector {
    use gpui::Action;
    use schemars::JsonSchema;
    use serde::Deserialize;

    /// Toggles the theme selector interface.
    #[derive(PartialEq, Clone, Default, Debug, Deserialize, JsonSchema, Action)]
    #[action(namespace = theme_selector)]
    #[serde(deny_unknown_fields)]
    pub struct Toggle {
        /// A list of theme names to filter the theme selector down to.
        pub themes_filter: Option<Vec<String>>,
    }
}

pub mod icon_theme_selector {
    use gpui::Action;
    use schemars::JsonSchema;
    use serde::Deserialize;

    /// Toggles the icon theme selector interface.
    #[derive(PartialEq, Clone, Default, Debug, Deserialize, JsonSchema, Action)]
    #[action(namespace = icon_theme_selector)]
    #[serde(deny_unknown_fields)]
    pub struct Toggle {
        /// A list of icon theme names to filter the theme selector down to.
        pub themes_filter: Option<Vec<String>>,
    }
}

pub mod search {
    use gpui::{Action, actions};

    /// Opens a new project search filtered down to the given directory.
    ///
    /// An internal forwarding action: the user-facing, keybindable entry
    /// point is `project_panel::NewSearchInDirectory`, which resolves the
    /// selected directory and dispatches this action with it.
    #[derive(Clone, Debug, Default, PartialEq, Action)]
    #[action(namespace = search, no_json, no_register)]
    pub struct NewSearchInDirectory {
        pub directory: String,
    }

    actions!(
        search,
        [
            /// Focuses on the search input field.
            FocusSearch,
            /// Selects the next search match.
            SelectNextMatch,
            /// Selects the previous search match.
            SelectPreviousMatch,
            /// Toggles case-sensitive search.
            ToggleCaseSensitive,
            /// Toggles searching in ignored files.
            ToggleIncludeIgnored
        ]
    );
}
pub mod buffer_search {
    use gpui::{Action, actions};
    use schemars::JsonSchema;
    use serde::Deserialize;

    /// Opens the buffer search interface with the specified configuration.
    #[derive(PartialEq, Clone, Deserialize, JsonSchema, Action)]
    #[action(namespace = buffer_search)]
    #[serde(deny_unknown_fields)]
    pub struct Deploy {
        #[serde(default = "util::serde::default_true")]
        pub focus: bool,
        #[serde(default)]
        pub replace_enabled: bool,
        #[serde(default)]
        pub selection_search_enabled: bool,
    }

    impl Deploy {
        pub fn find() -> Self {
            Self {
                focus: true,
                replace_enabled: false,
                selection_search_enabled: false,
            }
        }

        pub fn replace() -> Self {
            Self {
                focus: true,
                replace_enabled: true,
                selection_search_enabled: false,
            }
        }
    }

    actions!(
        buffer_search,
        [
            /// Deploys the search and replace interface.
            DeployReplace,
            /// Dismisses the search bar.
            Dismiss,
            /// Focuses back on the editor.
            FocusEditor,
            /// Sets the search query from the selection or word under cursor.
            UseSelectionForFind,
        ]
    );
}
pub mod settings_profile_selector {
    use gpui::Action;
    use schemars::JsonSchema;
    use serde::Deserialize;

    #[derive(PartialEq, Clone, Default, Debug, Deserialize, JsonSchema, Action)]
    #[action(namespace = settings_profile_selector)]
    pub struct Toggle;
}

pub mod agent {
    use gpui::{Action, SharedString, actions};
    use schemars::JsonSchema;
    use serde::Deserialize;

    actions!(
        agent,
        [
            /// Opens the agent settings UI.
            #[action(deprecated_aliases = ["agent::OpenConfiguration"])]
            OpenSettings,
            /// Resets the agent onboarding state.
            ResetOnboarding,
            /// Starts a chat conversation with the agent.
            Chat,
            /// Toggles the language model selector dropdown.
            #[action(deprecated_aliases = ["assistant::ToggleModelSelector", "assistant2::ToggleModelSelector"])]
            ToggleModelSelector,
            /// Cycles through favorited models in the ACP model selector.
            CycleFavoriteModels,
            /// Triggers re-authentication on Gemini
            ReauthenticateAgent,
            /// Logs out of the current external agent
            LogoutAgent,
            /// Add the current selection as context for threads in the agent panel.
            #[action(deprecated_aliases = ["assistant::QuoteSelection", "agent::QuoteSelection"])]
            AddSelectionToThread,
            /// Resets the agent panel zoom levels (agent UI and buffer font sizes).
            ResetAgentZoom,
            /// Pastes clipboard content without any formatting.
            PasteRaw,
        ]
    );

    /// Selects the agent used for new threads in the agent panel, without
    /// opening the panel. The selected agent is launched the next time the
    /// panel is opened.
    #[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = agent)]
    #[serde(deny_unknown_fields)]
    pub struct SelectAgent {
        /// The id of the agent to select.
        pub agent: String,
    }

    /// Opens a new agent thread with the provided branch diff for review.
    #[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = agent)]
    #[serde(deny_unknown_fields)]
    pub struct ReviewBranchDiff {
        /// The full text of the diff to review.
        pub diff_text: SharedString,
        /// The base ref that the diff was computed against (e.g. "main").
        pub base_ref: SharedString,
    }

    /// A single merge conflict region extracted from a file.
    #[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
    pub struct ConflictContent {
        pub file_path: String,
        pub conflict_text: String,
        pub ours_branch_name: String,
        pub theirs_branch_name: String,
    }

    /// Opens a new agent thread to resolve specific merge conflicts.
    #[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = agent)]
    #[serde(deny_unknown_fields)]
    pub struct ResolveConflictsWithAgent {
        /// Individual conflicts with their full text.
        pub conflicts: Vec<ConflictContent>,
    }

    /// Opens a new agent thread to resolve merge conflicts in the given file paths.
    #[derive(Clone, PartialEq, Deserialize, JsonSchema, Action)]
    #[action(namespace = agent)]
    #[serde(deny_unknown_fields)]
    pub struct ResolveConflictedFilesWithAgent {
        /// File paths with unresolved conflicts (for project-wide resolution).
        pub conflicted_file_paths: Vec<String>,
    }
}

pub mod assistant {
    use gpui::actions;

    actions!(
        agent,
        [
            /// Toggles the agent panel.
            Toggle,
            #[action(deprecated_aliases = ["assistant::ToggleFocus"])]
            ToggleFocus,
            FocusAgent,
            /// Opens the skill creator window for creating a new skill.
            OpenSkillCreator,
            /// Opens the skill creator window to import a skill from a GitHub URL.
            CreateSkillFromUrl,
            /// Opens the user-global AGENTS.md rules file.
            #[action(name = "OpenGlobalAGENTS.mdRules")]
            OpenGlobalAgentsMdRules,
            /// Opens the project AGENTS.md rules file.
            #[action(name = "OpenProjectAGENTS.mdRules")]
            OpenProjectAgentsMdRules,
            /// Opens the skills manager in the settings window.
            #[action(deprecated_aliases = ["agent::OpenRulesLibrary", "assistant::OpenRulesLibrary", "assistant::DeployPromptLibrary"])]
            ManageSkills,
        ]
    );
}

/// Opens the recent projects interface.
#[derive(PartialEq, Clone, Deserialize, Default, JsonSchema, Action)]
#[action(namespace = projects)]
#[serde(deny_unknown_fields)]
pub struct OpenRecent {
    #[serde(default)]
    pub create_new_window: Option<bool>,
}

/// Creates a project from a selected template.
#[derive(PartialEq, Clone, Deserialize, Default, JsonSchema, Action)]
#[action(namespace = projects)]
#[serde(deny_unknown_fields)]
pub struct OpenRemote {
    #[serde(default)]
    pub from_existing_connection: bool,
    #[serde(default)]
    pub create_new_window: Option<bool>,
}

/// Opens the dev container connection modal.
#[derive(PartialEq, Clone, Deserialize, Default, JsonSchema, Action)]
#[action(namespace = projects)]
#[serde(deny_unknown_fields)]
pub struct OpenDevContainer;

/// Where to spawn the task in the UI.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RevealTarget {
    /// In the central pane group, "main" editor area.
    Center,
    /// In the terminal dock, "regular" terminal items' place.
    #[default]
    Dock,
}

/// Spawns a task with name or opens tasks modal.
#[derive(Debug, PartialEq, Clone, Deserialize, JsonSchema, Action)]
#[action(namespace = task)]
#[serde(untagged)]
pub enum Spawn {
    /// Spawns a task by the name given.
    ByName {
        task_name: String,
        #[serde(default)]
        reveal_target: Option<RevealTarget>,
    },
    /// Spawns a task by the tag given.
    ByTag {
        task_tag: String,
        #[serde(default)]
        reveal_target: Option<RevealTarget>,
    },
    /// Spawns a task via modal's selection.
    ViaModal {
        /// Selected task's `reveal_target` property override.
        #[serde(default)]
        reveal_target: Option<RevealTarget>,
    },
}

impl Spawn {
    pub fn modal() -> Self {
        Self::ViaModal {
            reveal_target: None,
        }
    }
}

/// Reruns the last task.
#[derive(PartialEq, Clone, Deserialize, Default, JsonSchema, Action)]
#[action(namespace = task)]
#[serde(deny_unknown_fields)]
pub struct Rerun {
    /// Controls whether the task context is reevaluated prior to execution of a task.
    /// If it is not, environment variables such as ZED_COLUMN, ZED_FILE are gonna be the same as in the last execution of a task
    /// If it is, these variables will be updated to reflect current state of editor at the time task::Rerun is executed.
    /// default: false
    #[serde(default)]
    pub reevaluate_context: bool,
    /// Overrides `allow_concurrent_runs` property of the task being reran.
    /// Default: null
    #[serde(default)]
    pub allow_concurrent_runs: Option<bool>,
    /// Overrides `use_new_terminal` property of the task being reran.
    /// Default: null
    #[serde(default)]
    pub use_new_terminal: Option<bool>,

    /// If present, rerun the task with this ID, otherwise rerun the last task.
    #[serde(skip)]
    pub task_id: Option<String>,
}

pub mod outline {
    use std::sync::OnceLock;

    use gpui::{AnyView, App, Window, actions};

    actions!(
        outline,
        [
            #[action(name = "Toggle")]
            ToggleOutline
        ]
    );
    /// A pointer to outline::toggle function, exposed here to sewer the breadcrumbs <-> outline dependency.
    pub static TOGGLE_OUTLINE: OnceLock<fn(AnyView, &mut Window, &mut App)> = OnceLock::new();
}

actions!(
    zed_predict_onboarding,
    [
        /// Opens the Zed Predict onboarding modal.
        OpenZedPredictOnboarding
    ]
);
actions!(
    call_hierarchy,
    [ShowIncomingCalls, ShowOutgoingCalls, ToggleDirection]
);

pub mod debug_panel {
    use gpui::actions;
    actions!(
        debug_panel,
        [
            /// Toggles the debug panel.
            Toggle,
            /// Toggles focus on the debug panel.
            ToggleFocus
        ]
    );
}

actions!(
    debugger,
    [
        /// Toggles the enabled state of a breakpoint.
        ToggleEnableBreakpoint,
        /// Removes a breakpoint.
        UnsetBreakpoint,
        /// Opens the project debug tasks configuration.
        OpenProjectDebugTasks,
    ]
);

pub mod vim {
    use gpui::actions;

    actions!(
        vim,
        [
            /// Opens the default keymap file.
            OpenDefaultKeymap
        ]
    );
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WslConnectionOptions {
    pub distro_name: String,
    pub user: Option<String>,
}

// `debug_assertions` makes the actions visible for the docs preprocessor
#[cfg(any(debug_assertions, target_os = "windows"))]
pub mod wsl_actions {
    use gpui::Action;
    use schemars::JsonSchema;
    use serde::Deserialize;

    /// Opens a folder inside Wsl.
    #[derive(PartialEq, Clone, Deserialize, Default, JsonSchema, Action)]
    #[action(namespace = projects)]
    #[serde(deny_unknown_fields)]
    pub struct OpenFolderInWsl {
        #[serde(default)]
        pub create_new_window: Option<bool>,
    }

    /// Open a wsl distro.
    #[derive(PartialEq, Clone, Deserialize, Default, JsonSchema, Action)]
    #[action(namespace = projects)]
    #[serde(deny_unknown_fields)]
    pub struct OpenWsl {
        #[serde(default)]
        pub create_new_window: Option<bool>,
    }
}

pub mod preview {
    pub mod markdown {
        use gpui::actions;

        actions!(
            markdown,
            [
                /// Opens a markdown preview for the current file.
                OpenPreview,
                /// Opens a markdown preview in a split pane.
                OpenPreviewToTheSide,
            ]
        );
    }

    pub mod svg {
        use gpui::actions;

        actions!(
            svg,
            [
                /// Opens an SVG preview for the current file.
                OpenPreview,
                /// Opens an SVG preview in a split pane.
                OpenPreviewToTheSide,
            ]
        );
    }
}

pub mod agents_sidebar {
    use gpui::{Action, actions};
    use schemars::JsonSchema;
    use serde::Deserialize;

    /// Toggles the thread switcher popup when the sidebar is focused.
    #[derive(PartialEq, Clone, Deserialize, JsonSchema, Default, Action)]
    #[action(namespace = agents_sidebar)]
    #[serde(deny_unknown_fields)]
    pub struct ToggleThreadSwitcher {
        #[serde(default)]
        pub select_last: bool,
    }

    actions!(
        agents_sidebar,
        [
            /// Moves focus to the sidebar's search/filter editor.
            FocusSidebarFilter,
            /// Opens the modal that imports threads from external agents.
            ImportThreads,
        ]
    );
}

pub mod notebook {
    use gpui::actions;

    actions!(
        notebook,
        [
            /// Opens a Jupyter notebook file.
            OpenNotebook,
            /// Runs all cells in the notebook.
            RunAll,
            /// Runs the current cell and stays on it.
            Run,
            /// Runs the current cell and advances to the next cell.
            RunAndAdvance,
            /// Clears all cell outputs.
            ClearOutputs,
            /// Moves the current cell up.
            MoveCellUp,
            /// Moves the current cell down.
            MoveCellDown,
            /// Adds a new markdown cell.
            AddMarkdownBlock,
            /// Adds a new code cell.
            AddCodeBlock,
            /// Deletes the current cell.
            DeleteCell,
            /// Restarts the kernel.
            RestartKernel,
            /// Interrupts the current execution.
            InterruptKernel,
            /// Move down in cells.
            NotebookMoveDown,
            /// Move up in cells.
            NotebookMoveUp,
            /// Enters the current cell's editor (edit mode).
            EnterEditMode,
            /// Exits the cell editor and returns to cell command mode.
            EnterCommandMode,
        ]
    );
}

pub mod git_panel {
    use gpui::actions;

    actions!(
        git_panel,
        [
            /// Toggles focus on the git panel.
            ToggleFocus,
        ]
    );
}

/// VEGA: PHP settings (PhpStorm's Settings › PHP).
pub mod php {
    use gpui::actions;

    actions!(
        php,
        [
            /// Opens the project's PHP settings: language level, CLI interpreter, include paths, stubs.
            OpenPhpSettings,
            /// Asks phpactor to rebuild its index (after adding include paths, or when symbols are missing).
            Reindex,
            /// Shows or hides External Libraries in the project panel, for this project.
            ToggleExternalLibraries,
        ]
    );
}

/// VEGA: scratch files, kept outside projects (PhpStorm's Scratches and Consoles; just "Scratches" in VEGA).
pub mod scratches {
    use gpui::actions;

    actions!(
        scratches,
        [
            /// Creates a scratch file in a language you choose (from the selection, when there is one).
            NewScratchFile,
            /// Creates a plain-text scratch buffer (buffer1.txt to buffer5.txt, then reused).
            NewScratchBuffer,
            /// Lists the scratch files, most recently changed first.
            ShowScratchFiles,
            /// Runs the scratch file in the active editor in a terminal.
            RunScratch,
            /// Shows the scratch files folder in Finder.
            RevealScratchesFolder,
            /// Shows or hides the scratch files below the project tree.
            ToggleFocus,
        ]
    );
}

pub mod deployment {
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};

    use gpui::{App, Global, actions};

    actions!(
        deployment,
        [
            /// Uploads the current file or the selected files to the default deployment server.
            UploadToDefaultServer,
            /// Downloads the current file or the selected files from the default deployment server.
            DownloadFromDefaultServer,
            /// Compares the current file with its version on the default deployment server.
            CompareWithDeployedVersion,
            /// Compares the selected folder (or the whole project) with the deployment server and
            /// lets you choose which way each file goes before synchronizing.
            SyncWithDeployed,
            /// Uploads the current file or the selected files to a server you choose.
            UploadTo,
            /// Downloads the current file or the selected files from a server you choose.
            DownloadFrom,
            /// Compares the current file with its version on a server you choose.
            CompareWithDeployedTo,
            /// Compares the selected folder with a server you choose before synchronizing.
            SyncWithDeployedTo,
            /// Opens the server's copy of the current file (default server); saving uploads it.
            EditRemoteFile,
            /// Turns automatic upload of saved files to the default server on or off.
            ToggleAutomaticUpload,
            /// Opens Deployment › Options.
            OpenDeploymentOptions,
            /// Opens this project's deployment configuration, creating it if needed.
            OpenDeploymentConfig,
            /// Opens the Deployment Servers dialog to add, edit, test and remove servers.
            OpenDeploymentServers,
            /// Shows or hides the Remote Host panel, which browses the deployment server's files.
            ToggleRemoteHost,
            /// Shows or hides the File Transfers panel: deployment transfers, Retry and the log.
            ToggleFileTransfers,
            /// Cancels running and queued deployment transfers.
            CancelTransfers,
            /// Uploads every open file to the default deployment server.
            UploadAllOpenFilesToDefaultServer,
            /// Uploads every open file to a server you choose.
            UploadAllOpenFilesTo,
            /// Uploads the server copy being edited back to its server.
            UploadCurrentRemoteFile,
            /// Opens an SSH session in the terminal on a server you choose (PhpStorm's
            /// Tools › Start SSH Session…).
            StartSshSession,
        ]
    );

    /// Project roots that have a deployment configuration. Menus use it to only
    /// show deployment entries where they apply.
    #[derive(Default)]
    pub struct ConfiguredRoots(pub HashSet<PathBuf>);

    impl Global for ConfiguredRoots {}

    /// Whether `path` is inside a project root with a deployment configuration.
    pub fn is_configured(path: &Path, cx: &App) -> bool {
        cx.try_global::<ConfiguredRoots>()
            .is_some_and(|roots| roots.0.iter().any(|root| path.starts_with(root)))
    }

    /// Looks up the name of the default server for a path, so menus can say
    /// "Upload to Production" the way PhpStorm does. Set by `deployment_ui`.
    #[derive(Clone)]
    pub struct DefaultServerName(pub std::rc::Rc<dyn Fn(&Path, &App) -> Option<String>>);

    impl Global for DefaultServerName {}

    /// The default deployment server's name for `path`, if it has one.
    pub fn default_server_name(path: &Path, cx: &App) -> Option<String> {
        cx.try_global::<DefaultServerName>()
            .and_then(|lookup| (lookup.0)(path, cx))
    }

    /// What the menu bar's Tools › Deployment shows for the active window: the
    /// default server's name and whether automatic upload is on. Set by
    /// `deployment_ui`, read when the menus are built.
    #[derive(Clone, Default, PartialEq)]
    pub struct MenuState {
        pub default_server: Option<String>,
        pub automatic_upload: bool,
        /// PhpStorm's mode label after "Automatic Upload" ("Always", "On explicit save action").
        pub automatic_upload_mode: Option<String>,
        /// An editor is open, so "Upload All Opened Files" applies.
        pub has_open_files: bool,
    }

    impl Global for MenuState {}

    pub fn menu_state(cx: &App) -> MenuState {
        cx.try_global::<MenuState>().cloned().unwrap_or_default()
    }

    /// Rebuilds the menu bar. Set by the app, which owns the menus.
    #[derive(Clone)]
    pub struct ReloadMenus(pub std::rc::Rc<dyn Fn(&mut App)>);

    impl Global for ReloadMenus {}

    /// Stores `state` and rebuilds the menu bar when it changed.
    pub fn set_menu_state(state: MenuState, cx: &mut App) {
        if cx.try_global::<MenuState>() == Some(&state) {
            return;
        }
        cx.set_global(state);
        if let Some(reload) = cx.try_global::<ReloadMenus>().cloned() {
            (reload.0)(cx);
        }
    }

    /// Called by the git panel after a commit succeeds, with the repository's
    /// folder, for "upload files after commit". Set by `deployment_ui`.
    #[derive(Clone)]
    pub struct AfterCommit(pub std::rc::Rc<dyn Fn(PathBuf, &mut App)>);

    impl Global for AfterCommit {}

    pub fn after_commit(work_directory: PathBuf, cx: &mut App) {
        if let Some(hook) = cx.try_global::<AfterCommit>().cloned() {
            (hook.0)(work_directory, cx);
        }
    }

    /// Where a project uploads the files of a new commit, for the git panel's
    /// commit options.
    #[derive(Clone, Default)]
    pub struct UploadAfterCommit {
        /// Id and name of the servers and groups files can go to.
        pub servers: Vec<(String, String)>,
        pub selected: Option<String>,
    }

    impl UploadAfterCommit {
        pub fn selected_name(&self) -> &str {
            let Some(selected) = &self.selected else {
                return "<None>";
            };
            self.servers
                .iter()
                .find(|(id, _)| id == selected)
                .map_or(selected.as_str(), |(_, name)| name.as_str())
        }
    }

    /// Reads and changes the upload after a commit. Set by `deployment_ui`.
    #[derive(Clone)]
    pub struct UploadAfterCommitHooks {
        pub get: std::rc::Rc<dyn Fn(&Path, &App) -> Option<UploadAfterCommit>>,
        pub set: std::rc::Rc<dyn Fn(&Path, Option<String>, &mut App)>,
    }

    impl Global for UploadAfterCommitHooks {}

    /// `None` when the repository's folder has no deployment servers.
    pub fn upload_after_commit(work_directory: &Path, cx: &App) -> Option<UploadAfterCommit> {
        let hooks = cx.try_global::<UploadAfterCommitHooks>()?;
        (hooks.get)(work_directory, cx)
    }

    pub fn set_upload_after_commit(work_directory: &Path, id: Option<String>, cx: &mut App) {
        if let Some(hooks) = cx.try_global::<UploadAfterCommitHooks>().cloned() {
            (hooks.set)(work_directory, id, cx);
        }
    }

    /// Label of the "Deployment" context submenu (project panel, editor, tab).
    pub const MENU_LABEL: &str = "Deployment";

    /// Entries of the "Deployment" context submenu, in order, following
    /// PhpStorm's wording. `None` is a separator. Folders can't be compared,
    /// so `is_file` leaves that entry out for them. With a default server the
    /// first entries name it ("Upload to Production").
    pub fn menu_items(
        is_file: bool,
        default_server: Option<&str>,
    ) -> Vec<Option<(String, Box<dyn gpui::Action>)>> {
        let named = |with: &str, without: &str| match default_server {
            Some(name) => format!("{with} {name}"),
            None => without.to_string(),
        };
        let mut items: Vec<Option<(String, Box<dyn gpui::Action>)>> = vec![
            Some((
                named("Upload to", "Upload to Default Server"),
                Box::new(UploadToDefaultServer),
            )),
            Some(("Upload To…".into(), Box::new(UploadTo))),
            Some((
                named("Download from", "Download from Default Server"),
                Box::new(DownloadFromDefaultServer),
            )),
            Some(("Download From…".into(), Box::new(DownloadFrom))),
            None,
        ];
        if is_file {
            items.push(Some((
                named(
                    "Compare with Deployed Version on",
                    "Compare Local File with Deployed Version",
                ),
                Box::new(CompareWithDeployedVersion),
            )));
            items.push(Some((
                "Compare with Deployed To…".into(),
                Box::new(CompareWithDeployedTo),
            )));
        }
        items.push(Some((
            match default_server {
                Some(name) => format!("Sync with Deployed to {name}…"),
                None => "Sync Local Subtree with Deployed".into(),
            },
            Box::new(SyncWithDeployed),
        )));
        items.push(Some((
            "Sync with Deployed To…".into(),
            Box::new(SyncWithDeployedTo),
        )));
        if is_file {
            items.push(Some(("Edit Remote File".into(), Box::new(EditRemoteFile))));
        }
        items
    }
}
