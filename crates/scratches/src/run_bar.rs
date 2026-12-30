//! The bar above a scratch that VEGA can run: a Run button, and for PHP the
//! interpreter that runs it.

use std::path::{Path, PathBuf};

use collections::HashMap;
use fs::Fs;
use gpui::{
    App, Context, Entity, EventEmitter, Global, Render, SharedString, Task, WeakEntity, Window,
};
use php_settings::interpreters::{find_interpreters, short_version};
use project::Project;
use ui::{ContextMenu, Tooltip, prelude::*};
use vega_dialog::dialog::combo_box;
use workspace::{ItemHandle, ToolbarItemEvent, ToolbarItemLocation, ToolbarItemView, Workspace};
use zed_actions::scratches::RunScratch;

use crate::{
    naming::{extension_of, run_command},
    run_scratch, scratches_dir,
};

/// Chosen in the bar, for as long as VEGA runs. The others use the project's.
#[derive(Default)]
struct ChosenPhp(HashMap<PathBuf, PathBuf>);

impl Global for ChosenPhp {}

pub(crate) fn chosen_php(scratch: &Path, cx: &App) -> Option<String> {
    let chosen = cx.try_global::<ChosenPhp>()?.0.get(scratch)?;
    Some(chosen.to_string_lossy().into_owned())
}

pub(crate) struct RunBar {
    workspace: WeakEntity<Workspace>,
    /// Not from the workspace, which may be in the middle of an update.
    project: Entity<Project>,
    scratch: Option<PathBuf>,
    interpreters: Vec<(PathBuf, String)>,
    /// Looks for the interpreters once, for the first PHP scratch.
    search: Option<Task<()>>,
}

impl RunBar {
    pub(crate) fn new(workspace: WeakEntity<Workspace>, project: Entity<Project>) -> Self {
        Self {
            workspace,
            project,
            scratch: None,
            interpreters: Vec::new(),
            search: None,
        }
    }

    fn find_interpreters(&mut self, cx: &mut Context<Self>) {
        if self.search.is_some() {
            return;
        }
        let fs = <dyn Fs>::global(cx);
        self.search = Some(cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move { find_interpreters(fs.as_ref()).await })
                .await;
            this.update(cx, |this, cx| {
                this.interpreters = found;
                cx.notify();
            })
            .ok();
        }));
    }

    fn php_menu(&self, scratch: PathBuf, cx: &mut Context<Self>) -> AnyElement {
        let chosen = cx
            .try_global::<ChosenPhp>()
            .and_then(|chosen| chosen.0.get(&scratch).cloned());
        let label: SharedString = match &chosen {
            None => "Project's PHP".into(),
            Some(path) => self
                .interpreters
                .iter()
                .find(|(interpreter, _)| interpreter == path)
                .map(|(_, version)| format!("PHP {}", short_version(version)))
                .unwrap_or_else(|| path.to_string_lossy().into_owned())
                .into(),
        };
        let interpreters = self.interpreters.clone();
        let this = cx.weak_entity();
        let menu = move |window: &mut Window, cx: &mut App| {
            let (interpreters, scratch, this) =
                (interpreters.clone(), scratch.clone(), this.clone());
            let choose = move |path: Option<PathBuf>| {
                let (scratch, this) = (scratch.clone(), this.clone());
                move |_: &mut Window, cx: &mut App| {
                    let chosen = &mut cx.default_global::<ChosenPhp>().0;
                    match &path {
                        Some(path) => chosen.insert(scratch.clone(), path.clone()),
                        None => chosen.remove(&scratch),
                    };
                    this.update(cx, |_, cx| cx.notify()).ok();
                }
            };
            ContextMenu::build(window, cx, move |menu, _, _| {
                let menu = menu.entry("Project's PHP", None, choose(None));
                let menu = if interpreters.is_empty() {
                    menu
                } else {
                    menu.separator()
                };
                interpreters.iter().fold(menu, |menu, (path, version)| {
                    menu.entry(
                        format!("PHP {version}   {}", path.display()),
                        None,
                        choose(Some(path.clone())),
                    )
                })
            })
        };
        combo_box("scratch-php", None, label, None, menu, cx).into_any_element()
    }
}

/// The scratch at `path`, if VEGA knows how to run it.
fn runnable(path: PathBuf, scratches: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?;
    (path.starts_with(scratches) && run_command(extension_of(name), "php").is_some())
        .then_some(path)
}

impl EventEmitter<ToolbarItemEvent> for RunBar {}

impl ToolbarItemView for RunBar {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        self.scratch = active_pane_item
            .and_then(|item| item.project_path(cx))
            .and_then(|path| self.project.read(cx).absolute_path(&path, cx))
            .and_then(|path| runnable(path, &scratches_dir()));
        cx.notify();
        match &self.scratch {
            Some(path) => {
                if path.extension().is_some_and(|extension| extension == "php") {
                    self.find_interpreters(cx);
                }
                ToolbarItemLocation::Secondary
            }
            None => ToolbarItemLocation::Hidden,
        }
    }
}

impl Render for RunBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(scratch) = self.scratch.clone() else {
            return gpui::Empty.into_any_element();
        };
        let is_php = scratch
            .extension()
            .is_some_and(|extension| extension == "php");
        let run = scratch.clone();
        h_flex()
            .w_full()
            .px_2()
            .py_1()
            .gap_2()
            .child(
                IconButton::new("run-scratch", IconName::PlayFilled)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Success)
                    .aria_label("Run")
                    .tooltip(|_, cx| Tooltip::for_action("Run", &RunScratch, cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let path = run.clone();
                        this.workspace
                            .update(cx, |workspace, cx| run_scratch(workspace, path, window, cx))
                            .ok();
                    })),
            )
            .when(is_php, |bar| bar.child(self.php_menu(scratch, cx)))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_scratches_that_run_have_the_bar() {
        let folder = Path::new("/config/scratches");
        let is_shown = |path: &str| runnable(path.into(), folder).is_some();
        assert!(is_shown("/config/scratches/scratch_1.php"));
        assert!(is_shown("/config/scratches/more/a.js"));
        assert!(!is_shown("/config/scratches/scratch.md"));
        assert!(!is_shown("/project/a.php"));
    }
}
