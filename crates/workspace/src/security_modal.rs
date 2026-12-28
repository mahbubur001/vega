//! A UI interface for managing the [`TrustedWorktrees`] data.

use std::{
    borrow::Cow,
    path::{Path, PathBuf},
    sync::Arc,
};

use collections::{HashMap, HashSet};
use gpui::{
    DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, ScrollHandle, Task,
    WeakEntity,
};

use project::{
    WorktreeId,
    trusted_worktrees::{PathTrust, TrustedWorktrees},
    worktree_store::WorktreeStore,
};
use remote::RemoteConnectionIdentity;
use smallvec::SmallVec;
use theme::ActiveTheme;
use ui::{AlertModal, Checkbox, FluentBuilder, KeyBinding, ToggleState, WithScrollbar, prelude::*};
use ui_input::InputField;

use util::{ResultExt, paths::PathStyle};

use crate::{
    DismissDecision, ModalView, ToggleWorktreeSecurity, WorkspaceDb,
    vega_trust::{self, Finding, Scan},
};

pub struct SecurityModal {
    restricted_paths: HashMap<WorktreeId, RestrictedPath>,
    home_dir: Option<PathBuf>,
    _home_dir_task: Task<()>,
    trust_parents: bool,
    worktree_store: WeakEntity<WorktreeStore>,
    remote_host: Option<RemoteConnectionIdentity<'static>>,
    focus_handle: FocusHandle,
    project_list_scroll_handle: ScrollHandle,
    trusted: Option<bool>,
    restriction_inherited: bool,
    /// Editable trust scope shown inline with the checkbox when a single
    /// project is being prompted for; read-only until the checkbox is ticked.
    trust_path_input: Entity<InputField>,
    /// What the projects set up, listed in the window.
    scan: Scan,
    _scan_task: Task<()>,
}

#[derive(Debug, PartialEq, Eq)]
struct RestrictedPath {
    abs_path: Arc<Path>,
    is_file: bool,
    host: Option<RemoteConnectionIdentity<'static>>,
}

impl Focusable for SecurityModal {
    fn focus_handle(&self, _: &ui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<DismissEvent> for SecurityModal {}

impl ModalView for SecurityModal {
    fn fade_out_background(&self) -> bool {
        true
    }

    fn on_before_dismiss(&mut self, _: &mut Window, cx: &mut Context<Self>) -> DismissDecision {
        if self.restriction_inherited {
            return DismissDecision::Dismiss(true);
        }
        match self.trusted {
            Some(false) => {
                telemetry::event!("Open in Restricted", source = "Worktree Trust Modal");
                let abs_paths = self
                    .restricted_paths
                    .values()
                    .map(|restricted_path| restricted_path.abs_path.clone())
                    .collect::<Vec<_>>();
                WorkspaceDb::global(cx)
                    .keep_worktrees_restricted(abs_paths, self.remote_host.clone());
                DismissDecision::Dismiss(true)
            }
            Some(true) => {
                telemetry::event!("Trust and Continue", source = "Worktree Trust Modal");
                DismissDecision::Dismiss(true)
            }
            // Block dismiss via escape or clicking outside; user must pick an action
            None => DismissDecision::Dismiss(false),
        }
    }
}

impl Render for SecurityModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.restricted_paths.is_empty() {
            self.dismiss(cx);
            return v_flex().into_any_element();
        }

        let path_style = self.path_style(cx);
        let trust_label = self.build_trust_label(path_style);
        let count = self.restricted_paths.len();
        let files = self
            .restricted_paths
            .values()
            .filter(|restricted_path| restricted_path.is_file)
            .count();
        let (one, many) = match files {
            0 => ("project", "projects"),
            _ if files == count => ("file", "files"),
            _ => ("project", "projects and files"),
        };
        let (title, them, trust_button) = if count == 1 {
            (
                format!("Do you trust this {one}?"),
                "it",
                if files == 0 {
                    "Trust Project".to_string()
                } else {
                    "Trust File".to_string()
                },
            )
        } else {
            (
                format!("Do you trust these {count} {many}?"),
                "them",
                format!("Trust All {count}"),
            )
        };

        // The editable trust-scope field is shown only when a single project is
        // being prompted for (Delta opens one worktree per thread).
        let trust_input = self
            .single_trustable_path()
            .filter(|_| self.trust_parents)
            .map(|_| self.trust_path_input.clone());

        let mut restricted_paths = self.restricted_paths.values().collect::<Vec<_>>();
        restricted_paths.sort_by(|a, b| a.abs_path.cmp(&b.abs_path));
        let projects = restricted_paths
            .into_iter()
            .map(|restricted_path| {
                let abs_path = restricted_path.abs_path.as_ref();
                let name = path_style
                    .file_name(abs_path)
                    .map_or_else(|| abs_path.to_string_lossy(), |name| name.to_string_lossy())
                    .into_owned();
                let shown_path = if restricted_path.is_file {
                    path_style.parent(abs_path).unwrap_or(abs_path)
                } else {
                    abs_path
                };
                let shown_path = self.shorten_path(shown_path, path_style);
                let label = match &restricted_path.host {
                    Some(remote_host) => format!(
                        "{} ({})",
                        shown_path.display(),
                        remote_host_label(remote_host),
                    ),
                    None => shown_path.display().to_string(),
                };
                let icon = if restricted_path.is_file {
                    Icon::new(IconName::File)
                        .color(Color::Muted)
                        .into_any_element()
                } else {
                    vega_trust::project_icon(&name, abs_path, restricted_path.host.is_none(), cx)
                };
                h_flex().gap_2p5().child(icon).child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(Label::new(name).weight(FontWeight::SEMIBOLD))
                        .child(Label::new(label).size(LabelSize::Small).color(Color::Muted)),
                )
            })
            .collect::<Vec<_>>();

        AlertModal::new("security-modal")
            .width(rems(35.))
            .key_context("SecurityModal")
            .track_focus(&self.focus_handle(cx))
            .on_action(cx.listener(|this, _: &menu::Confirm, _window, cx| {
                this.trust_and_dismiss(cx);
            }))
            .on_action(cx.listener(|security_modal, _: &ToggleWorktreeSecurity, _window, cx| {
                security_modal.stay_restricted_and_dismiss(cx);
            }))
            .header(
                v_flex()
                    .p_4()
                    .gap_3()
                    .rounded_t_md()
                    .bg(cx.theme().colors().editor_background.opacity(0.5))
                    .border_b_1()
                    .border_color(cx.theme().colors().border_variant)
                    .child(Headline::new(title).size(HeadlineSize::Small))
                    .child(
                        div()
                            .size_full()
                            .vertical_scrollbar_for(&self.project_list_scroll_handle, window, cx)
                            .child(
                                v_flex()
                                    .id("paths_container")
                                    .max_h_40()
                                    .gap_2()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.project_list_scroll_handle)
                                    .children(projects),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .p_1()
                    .gap_4()
                    .child(Label::new(format!(
                        "VEGA can run programs that a project asks for. \
                         Trust {them} only if you know where the files come from."
                    )))
                    .when(files < count, |this| {
                        this.child(
                            v_flex()
                                .gap_1p5()
                                .child(vega_trust::section_title(if count == 1 {
                                    "Set up by this project"
                                } else {
                                    "Set up by these projects"
                                }))
                                .child(vega_trust::render_scan(&self.scan, cx)),
                        )
                    })
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(vega_trust::section_title(format!(
                                "Off until you trust {them}"
                            )))
                            .child(vega_trust::render_restrictions())
                            .child(vega_trust::section_title(format!(
                                "Not sure? Stay restricted, and trust {them} later from the title bar."
                            ))),
                    )
                    .when_some(trust_label, |this, trust_label| {
                        this.child(
                            v_flex()
                                .pt_3()
                                .gap_2()
                                .border_t_1()
                                .border_color(cx.theme().colors().border_variant)
                                .child(
                                    Checkbox::new(
                                        "trust-parents",
                                        ToggleState::from(self.trust_parents),
                                    )
                                    .label(if trust_input.is_some() {
                                        "Also trust every project in this folder:".into()
                                    } else {
                                        trust_label
                                    })
                                    .on_click(cx.listener(
                                        |security_modal, state: &ToggleState, window, cx| {
                                            security_modal.set_trust_parents(
                                                state.selected(),
                                                window,
                                                cx,
                                            );
                                            cx.stop_propagation();
                                        },
                                    )),
                                )
                                .when_some(trust_input, |this, input| {
                                    this.child(
                                        v_flex().pl_6().gap_1().child(input).child(
                                            Label::new(
                                                "This includes projects you add to this folder later.",
                                            )
                                            .size(LabelSize::Small)
                                            .color(Color::Warning),
                                        ),
                                    )
                                }),
                        )
                    }),
            )
            .footer(
                h_flex()
                    .px_4()
                    .py_3()
                    .gap_2()
                    .justify_end()
                    .border_t_1()
                    .border_color(cx.theme().colors().border_variant)
                    .child(
                        Button::new("rm", "Stay Restricted")
                            .style(ButtonStyle::Outlined)
                            .size(ButtonSize::Medium)
                            .key_binding(
                                KeyBinding::for_action(
                                    &ToggleWorktreeSecurity,
                                    cx,
                                )
                                .map(|kb| kb.size(rems_from_px(12_f32))),
                            )
                            .on_click(cx.listener(move |security_modal, _, _, cx| {
                                security_modal.stay_restricted_and_dismiss(cx);
                                cx.stop_propagation();
                            })),
                    )
                    .child(
                        vega_trust::primary_button(
                            "tc",
                            trust_button,
                            KeyBinding::for_action(&menu::Confirm, cx),
                            cx,
                        )
                        .on_click(cx.listener(move |security_modal, _, _, cx| {
                            security_modal.trust_and_dismiss(cx);
                            cx.stop_propagation();
                        })),
                    ),
            )
            .into_any_element()
    }
}

impl SecurityModal {
    pub fn new(
        worktree_store: WeakEntity<WorktreeStore>,
        remote_host: Option<RemoteConnectionIdentity<'static>>,
        home_dir_task: Task<Option<PathBuf>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let trust_path_input = cx.new(|cx| InputField::new(window, cx, "Folder to trust"));
        let task = cx.spawn(async |this, cx| {
            let home_dir = home_dir_task.await;
            this.update(cx, |this, cx| {
                this.home_dir = home_dir;
                cx.notify();
            })
            .log_err();
        });
        let mut this = Self {
            worktree_store,
            remote_host,
            restricted_paths: HashMap::default(),
            focus_handle: cx.focus_handle(),
            project_list_scroll_handle: ScrollHandle::new(),
            trust_parents: false,
            home_dir: None,
            _home_dir_task: task,
            trusted: None,
            restriction_inherited: false,
            trust_path_input,
            scan: Scan::default(),
            _scan_task: Task::ready(()),
        };
        this.refresh_restricted_paths(cx);

        // Pre-fill with the single project's parent folder (today's static
        // scope), read-only until the checkbox is ticked.
        if let Some(project) = this.single_trustable_path() {
            let path_style = this.path_style(cx);
            let default_scope = path_style
                .parent(&project)
                .unwrap_or(&project)
                .to_path_buf();
            this.trust_path_input.update(cx, |field, cx| {
                field.set_text(&default_scope.to_string_lossy(), window, cx);
            });
        }
        let editor = this.trust_path_input.read(cx).editor().clone();
        editor.set_read_only(!this.trust_parents, cx);

        this
    }

    fn build_trust_label(&self, path_style: PathStyle) -> Option<Cow<'static, str>> {
        let mut has_restricted_files = false;
        let available_parents = self
            .restricted_paths
            .values()
            .filter(|restricted_path| {
                has_restricted_files |= restricted_path.is_file;
                !restricted_path.is_file
            })
            .filter_map(|restricted_path| path_style.parent(&restricted_path.abs_path))
            .collect::<SmallVec<[_; 2]>>();
        match available_parents.len() {
            0 => {
                if has_restricted_files {
                    Some(Cow::Borrowed("Trust all single files"))
                } else {
                    None
                }
            }
            1 => {
                let folder = self.shorten_path(available_parents[0], path_style);
                Some(Cow::Owned(format!(
                    "Also trust every project in {}",
                    vega_trust::short_folder(&folder)
                )))
            }
            _ => Some(Cow::Borrowed(
                "Also trust every project in their parent folders",
            )),
        }
    }

    fn path_style(&self, cx: &App) -> PathStyle {
        self.worktree_store
            .upgrade()
            .map(|store| store.read(cx).path_style())
            .unwrap_or_else(PathStyle::local)
    }

    fn shorten_path<'a>(&self, path: &'a Path, path_style: PathStyle) -> Cow<'a, Path> {
        match &self.home_dir {
            Some(home_dir) => path_style
                .strip_prefix(path, home_dir)
                .ok()
                .map(|stripped| path_style.join(Path::new("~"), stripped))
                .map(Cow::Owned)
                .unwrap_or(Cow::Borrowed(path)),
            None => Cow::Borrowed(path),
        }
    }

    /// The user-edited trust scope, when an editable field is shown. `Ok(None)`
    /// means fall back to the default per-parent behavior; `Err` is a validation
    /// message to surface on the field.
    fn edited_trust_scope(&self, cx: &App) -> Result<Option<PathBuf>, SharedString> {
        if !self.trust_parents {
            return Ok(None);
        }
        let Some(project) = self.single_trustable_path() else {
            return Ok(None);
        };
        let typed = self.trust_path_input.read(cx).text(cx);
        let path_style = self.path_style(cx);
        validate_trust_scope(&typed, &project, self.home_dir.as_deref(), path_style).map(Some)
    }

    fn set_trust_parents(
        &mut self,
        trust_parents: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.trust_parents = trust_parents;
        let input = self.trust_path_input.clone();
        let editor = input.read(cx).editor().clone();
        editor.set_read_only(!trust_parents, cx);
        if !trust_parents {
            input.update(cx, |input, cx| input.set_error(None::<SharedString>, cx));
            // The field is hidden now and can't keep the focus: Enter has to
            // reach the window.
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    /// Looks for the files that set something up in the restricted projects.
    fn start_scan(&mut self, cx: &mut Context<Self>) {
        self.scan = Scan::default();
        self._scan_task = Task::ready(());
        let Some(worktree_store) = self.worktree_store.upgrade() else {
            self.scan.incomplete = true;
            return;
        };
        let several = self.restricted_paths.len() > 1;
        let mut projects = Vec::new();
        for (worktree_id, restricted_path) in &self.restricted_paths {
            if restricted_path.is_file {
                continue;
            }
            let worktree = worktree_store.read(cx).worktree_for_id(*worktree_id, cx);
            let local = worktree.as_ref().and_then(|worktree| {
                let local = worktree.read(cx).as_local()?;
                Some((local.fs().clone(), local.scan_complete()))
            });
            // Files on another computer aren't checked.
            let Some((worktree, (fs, scan_complete))) = worktree.zip(local) else {
                self.scan.incomplete = true;
                continue;
            };
            let prefix = several
                .then(|| format!("{}/", worktree.read(cx).root_name_str()))
                .unwrap_or_default();
            let root = restricted_path.abs_path.to_path_buf();
            projects.push((prefix, root, fs, scan_complete, worktree.downgrade()));
        }
        if projects.is_empty() {
            return;
        }
        projects.sort_by(|a, b| a.1.cmp(&b.1));
        self.scan.checking = true;
        self._scan_task = cx.spawn(async move |this, cx| {
            for (prefix, root, fs, ..) in &projects {
                let found = cx
                    .background_spawn(vega_trust::root_findings(fs.clone(), root.clone()))
                    .await;
                this.update(cx, |this, cx| this.add_findings(prefix, found, cx))
                    .ok();
            }
            for (prefix, root, fs, scan_complete, worktree) in projects {
                scan_complete.await;
                let Ok(snapshot) = worktree.read_with(cx, |worktree, _| worktree.snapshot()) else {
                    continue;
                };
                let found = cx
                    .background_spawn(vega_trust::nested_findings(fs, root, snapshot))
                    .await;
                this.update(cx, |this, cx| this.add_findings(&prefix, found, cx))
                    .ok();
            }
            this.update(cx, |this, cx| {
                this.scan.checking = false;
                cx.notify();
            })
            .ok();
        });
    }

    fn add_findings(
        &mut self,
        prefix: &str,
        found: anyhow::Result<Vec<Finding>>,
        cx: &mut Context<Self>,
    ) {
        match found {
            Ok(found) => self
                .scan
                .findings
                .extend(found.into_iter().map(|finding| Finding {
                    path: format!("{prefix}{}", finding.path),
                    ..finding
                })),
            Err(error) => {
                log::warn!("checking a restricted project's files: {error:#}");
                self.scan.incomplete = true;
            }
        }
        cx.notify();
    }

    fn trust_and_dismiss(&mut self, cx: &mut Context<Self>) {
        let scope_override = match self.edited_trust_scope(cx) {
            Ok(scope) => scope,
            Err(error) => {
                // Invalid path: flag the field and keep the modal open.
                self.trust_path_input
                    .update(cx, |input, cx| input.set_error(Some(error), cx));
                return;
            }
        };

        if let Some((trusted_worktrees, worktree_store)) =
            TrustedWorktrees::try_get_global(cx).zip(self.worktree_store.upgrade())
        {
            trusted_worktrees.update(cx, |trusted_worktrees, cx| {
                let mut paths_to_trust = self
                    .restricted_paths
                    .keys()
                    .copied()
                    .map(PathTrust::Worktree)
                    .collect::<HashSet<_>>();
                if self.trust_parents {
                    if let Some(scope) = scope_override {
                        paths_to_trust.insert(PathTrust::AbsPath(scope));
                    } else {
                        let path_style = self.path_style(cx);
                        paths_to_trust.extend(self.restricted_paths.values().filter_map(
                            |restricted_paths| {
                                if restricted_paths.is_file {
                                    None
                                } else {
                                    let parent_abs_path =
                                        path_style.parent(&restricted_paths.abs_path)?.to_owned();
                                    Some(PathTrust::AbsPath(parent_abs_path))
                                }
                            },
                        ));
                    }
                }
                trusted_worktrees.trust(&worktree_store, paths_to_trust, cx);
            });
        }

        self.trusted = Some(true);
        self.dismiss(cx);
    }

    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    pub(crate) fn dismiss_inherited_restriction(&mut self, cx: &mut Context<Self>) {
        self.restriction_inherited = true;
        self.dismiss(cx);
    }

    fn stay_restricted_and_dismiss(&mut self, cx: &mut Context<Self>) {
        self.trusted = Some(false);
        self.dismiss(cx);
    }

    /// The sole untrusted, non-file project, when exactly one is being prompted
    /// for. This is the case where the trust scope can be edited (Delta opens
    /// one worktree per thread); with zero or several we keep the static label.
    fn single_trustable_path(&self) -> Option<Arc<Path>> {
        let mut projects = self
            .restricted_paths
            .values()
            .filter(|restricted_path| !restricted_path.is_file)
            .map(|restricted_path| restricted_path.abs_path.clone());
        let only = projects.next()?;
        projects.next().is_none().then_some(only)
    }

    pub fn refresh_restricted_paths(&mut self, cx: &mut Context<Self>) {
        if let Some(trusted_worktrees) = TrustedWorktrees::try_get_global(cx) {
            if let Some(worktree_store) = self.worktree_store.upgrade() {
                let new_restricted_worktrees = trusted_worktrees
                    .read(cx)
                    .restricted_worktrees(&worktree_store, cx)
                    .into_iter()
                    .filter_map(|(worktree_id, abs_path)| {
                        let worktree = worktree_store.read(cx).worktree_for_id(worktree_id, cx)?;
                        Some((
                            worktree_id,
                            RestrictedPath {
                                abs_path,
                                is_file: worktree.read(cx).is_single_file(),
                                host: self.remote_host.clone(),
                            },
                        ))
                    })
                    .collect::<HashMap<_, _>>();

                if self.restricted_paths != new_restricted_worktrees {
                    self.trust_parents = false;
                    self.restricted_paths = new_restricted_worktrees;
                    self.start_scan(cx);
                    if self.restricted_paths.is_empty() {
                        self.trusted = Some(true);
                        self.dismiss(cx);
                    } else {
                        cx.notify();
                    }
                }
            }
        } else if !self.restricted_paths.is_empty() {
            self.restricted_paths.clear();
            cx.notify();
        }
    }
}

/// Validates a user-edited trust-scope path. Returns the absolute folder to
/// trust when `typed` is an ancestor of (or equal to) `project`; otherwise an
/// error message suitable for display. A leading `~` is expanded via `home_dir`.
fn validate_trust_scope(
    typed: &str,
    project: &Path,
    home_dir: Option<&Path>,
    path_style: PathStyle,
) -> Result<PathBuf, SharedString> {
    let trimmed = typed.trim();
    if trimmed.is_empty() {
        return Err("Enter a folder to trust".into());
    }
    if home_dir.is_none() && trimmed.starts_with('~') {
        return Err("Home directory not available".into());
    }
    let expanded = match (trimmed.strip_prefix('~'), home_dir) {
        (Some(rest), Some(home_dir)) => {
            let rest = rest.trim_start_matches(path_style.separators_ch());
            if path_style.has_root(Path::new(rest)) {
                return Err("Path must be relative to the home directory".into());
            }
            path_style.join(home_dir, Path::new(rest))
        }
        _ => PathBuf::from(trimmed),
    };
    if !path_style.is_absolute(&expanded) {
        return Err("Enter an absolute folder path".into());
    }

    if !path_style.starts_with(project, expanded.as_path()) {
        return Err("Must be a parent folder of the project".into());
    }
    Ok(expanded)
}

fn remote_host_label(remote_host: &RemoteConnectionIdentity<'_>) -> String {
    let (user, host) = match remote_host {
        RemoteConnectionIdentity::Ssh {
            host,
            username,
            port,
        } => (
            username.as_deref(),
            match port {
                Some(port) if host.contains(':') => format!("[{host}]:{port}"),
                Some(port) => format!("{host}:{port}"),
                None => host.to_string(),
            },
        ),
        RemoteConnectionIdentity::Wsl { distro_name, user } => {
            (user.as_deref(), distro_name.to_string())
        }
        RemoteConnectionIdentity::Docker {
            container_id,
            remote_user,
        } => (Some(remote_user.as_ref()), container_id.to_string()),
        #[cfg(any(test, feature = "test-support"))]
        RemoteConnectionIdentity::Mock { id } => (None, format!("mock-{id}")),
    };
    match user {
        Some(user) => format!("{user}@{host}"),
        None => host,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use remote::{RemoteConnectionOptions, SshConnectionOptions};

    #[test]
    fn accepts_ancestor_or_equal() {
        let project = Path::new("/Users/me/dev/delta/wt/t1");
        let style = PathStyle::Unix;
        assert_eq!(
            validate_trust_scope("/Users/me/dev/delta/wt", project, None, style).unwrap(),
            PathBuf::from("/Users/me/dev/delta/wt"),
        );
        // Equal to the project itself is allowed.
        assert_eq!(
            validate_trust_scope("/Users/me/dev/delta/wt/t1", project, None, style).unwrap(),
            PathBuf::from("/Users/me/dev/delta/wt/t1"),
        );
        // A distant ancestor is allowed.
        assert!(validate_trust_scope("/Users/me/dev", project, None, style).is_ok());
    }

    #[test]
    fn rejects_non_ancestor_relative_or_empty() {
        let project = Path::new("/Users/me/dev/delta/wt/t1");
        let style = PathStyle::Unix;
        assert!(validate_trust_scope("/Users/other", project, None, style).is_err());
        assert!(validate_trust_scope("relative/path", project, None, style).is_err());
        assert!(validate_trust_scope("   ", project, None, style).is_err());
        // Deeper than the project is not an ancestor.
        assert!(
            validate_trust_scope("/Users/me/dev/delta/wt/t1/sub", project, None, style).is_err()
        );
    }

    #[test]
    fn accepts_windows_style_ancestor() {
        let project = Path::new(r"C:\Users\me\dev\wt\t1");
        let style = PathStyle::Windows;

        assert_eq!(
            validate_trust_scope(r"C:\Users\me\dev\wt", project, None, style).unwrap(),
            PathBuf::from(r"C:\Users\me\dev\wt"),
        );

        assert!(validate_trust_scope(r"C:\Users\me", project, None, style).is_ok());

        assert_eq!(
            validate_trust_scope(r"C:\Users\me\dev\wt\t1", project, None, style).unwrap(),
            PathBuf::from(r"C:\Users\me\dev\wt\t1")
        );

        // Drive letters are matched case-insensitively.
        assert_eq!(
            validate_trust_scope(r"c:\Users\me\dev\wt", project, None, style).unwrap(),
            PathBuf::from(r"c:\Users\me\dev\wt")
        );
    }

    #[test]
    fn rejects_windows_style_non_ancestor() {
        let project = Path::new(r"C:\Users\me\dev\wt\t1");
        let style = PathStyle::Windows;
        assert!(validate_trust_scope(r"C:\Users\other", project, None, style).is_err());
        // Relative paths are not absolute.
        assert!(validate_trust_scope(r"dev\wt", project, None, style).is_err());
        // Deeper than the project is not an ancestor.
        assert!(validate_trust_scope(r"C:\Users\me\dev\wt\t1\sub", project, None, style).is_err());
        // A prefix that is not a component boundary is not an ancestor.
        assert!(
            validate_trust_scope(
                r"C:\Users\me\dev\wt",
                Path::new(r"C:\Users\me\dev\wt2"),
                None,
                style,
            )
            .is_err()
        );

        assert!(
            validate_trust_scope(
                r"\\server",
                Path::new(r"\\server\share\project"),
                None,
                style
            )
            .is_err()
        );
    }

    #[test]
    fn rejects_rooted_tilde_suffix() {
        let home = Path::new(r"C:\Users\me");
        let project = Path::new(r"C:\Users\me\dev\project");
        let style = PathStyle::Windows;

        assert!(validate_trust_scope(r"~/C:\", project, Some(home), style).is_err());
        assert!(validate_trust_scope(r"~\C:\Users\me\dev", project, Some(home), style).is_err());
        assert!(validate_trust_scope(r"~C:\Users\me\dev", project, Some(home), style).is_err());
        assert_eq!(
            validate_trust_scope(r"~/dev", project, Some(home), style).unwrap(),
            PathBuf::from(r"C:\Users\me\dev")
        );
    }

    #[test]
    fn expands_leading_tilde() {
        let home = Path::new("/Users/me");
        let project = Path::new("/Users/me/dev/wt/t1");
        let style = PathStyle::Unix;
        assert_eq!(
            validate_trust_scope("~/dev/wt", project, Some(home), style).unwrap(),
            PathBuf::from("/Users/me/dev/wt"),
        );
        assert_eq!(
            validate_trust_scope("~", project, Some(home), style).unwrap(),
            PathBuf::from("/Users/me"),
        );
    }

    #[test]
    fn remote_host_label_matches_ssh_connection_string() {
        for (host, username, port) in [
            ("server", Some("user"), Some(2222)),
            ("server", Some("user"), None),
            ("server", None, Some(2222)),
            ("server", None, None),
            ("::1", Some("user"), Some(2222)),
            ("::1", None, None),
            ("127.0.0.1", None, Some(2222)),
        ] {
            let options = RemoteConnectionOptions::Ssh(SshConnectionOptions {
                host: host.into(),
                username: username.map(String::from),
                port,
                ..SshConnectionOptions::default()
            });
            let RemoteConnectionOptions::Ssh(ssh_options) = &options else {
                unreachable!();
            };
            assert_eq!(
                remote_host_label(&options.identity()),
                ssh_options.connection_string(),
            );
        }
    }
}
