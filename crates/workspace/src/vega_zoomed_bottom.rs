//! VEGA: a zoomed panel at the bottom (the terminal) stays visible next to the
//! side panels. A file still hides it, and it comes back when the last file is
//! closed.

use std::sync::Arc;

use gpui::{App, Context, Focusable as _, Window};

use crate::{
    Event, Workspace,
    dock::{DockPosition, PanelHandle},
};

impl Workspace {
    pub(crate) fn zoomed_bottom_panel(
        &self,
        window: &Window,
        cx: &App,
    ) -> Option<Arc<dyn PanelHandle>> {
        let dock = self.bottom_dock.read(cx);
        if !dock.is_open() {
            return None;
        }
        dock.active_panel()
            .filter(|panel| panel.is_zoomed(window, cx))
            .cloned()
    }

    /// Not when the side panel is zoomed itself: it covers everything.
    pub(crate) fn keeps_zoomed_bottom(
        &self,
        dock_to_reveal: Option<DockPosition>,
        window: &Window,
        cx: &App,
    ) -> bool {
        let side = match dock_to_reveal {
            Some(DockPosition::Left) => &self.left_dock,
            Some(DockPosition::Right) => &self.right_dock,
            Some(DockPosition::Bottom) | None => return false,
        };
        let is_side_zoomed = side
            .read(cx)
            .active_panel()
            .is_some_and(|panel| panel.is_zoomed(window, cx));
        !is_side_zoomed && self.zoomed_bottom_panel(window, cx).is_some()
    }

    pub(crate) fn show_zoomed_bottom(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(panel) = self.zoomed_bottom_panel(window, cx) {
            self.zoomed = Some(panel.to_any().downgrade());
            self.zoomed_position = Some(DockPosition::Bottom);
            cx.emit(Event::ZoomChanged);
        }
    }

    pub(crate) fn can_resize_docks(&self) -> bool {
        self.zoomed.is_none() || self.zoomed_position == Some(DockPosition::Bottom)
    }

    /// After leaving the panel at `position`. Focus in the center would hide
    /// the zoomed bottom panel.
    pub(crate) fn focus_center_or_zoomed_bottom(
        &self,
        position: DockPosition,
        window: &mut Window,
        cx: &mut App,
    ) {
        let bottom = (position != DockPosition::Bottom)
            .then(|| self.zoomed_bottom_panel(window, cx))
            .flatten();
        let focus_handle = match bottom {
            Some(panel) => panel.activation_focus_handle(cx),
            None => self.active_pane.focus_handle(cx),
        };
        window.focus(&focus_handle, cx);
    }

    /// For a file that opens while the focus stays in a side panel, such as
    /// with one click in the project panel.
    pub(crate) fn hide_zoomed_bottom_for_item(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = self.zoomed_bottom_panel(window, cx) else {
            return;
        };
        if panel.panel_focus_handle(cx).contains_focused(window, cx) {
            return;
        }
        self.zoomed_bottom_waits = true;
        self.bottom_dock
            .update(cx, |dock, cx| dock.set_open(false, window, cx));
        cx.notify();
    }

    pub(crate) fn bring_zoomed_bottom_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.zoomed_bottom_waits {
            return;
        }
        // Later, because an item can be on its way to another pane.
        cx.defer_in(window, |this, window, cx| {
            let has_items = this.panes.iter().any(|pane| pane.read(cx).items_len() > 0);
            if has_items || !std::mem::take(&mut this.zoomed_bottom_waits) {
                return;
            }
            let is_in_side = [&this.left_dock, &this.right_dock].into_iter().any(|dock| {
                let dock = dock.read(cx);
                dock.is_open() && dock.focus_handle(cx).contains_focused(window, cx)
            });
            this.bottom_dock
                .update(cx, |dock, cx| dock.set_open(true, window, cx));
            this.show_zoomed_bottom(window, cx);
            if !is_in_side && let Some(panel) = this.zoomed_bottom_panel(window, cx) {
                window.focus(&panel.activation_focus_handle(cx), cx);
            }
            this.serialize_workspace(window, cx);
            cx.notify();
        });
    }
}

#[cfg(test)]
mod tests {
    use fs::FakeFs;
    use gpui::{
        AppContext as _, Entity, EntityId, EventEmitter, FocusHandle, Focusable,
        InteractiveElement as _, IntoElement, Render, SharedString, Task, TestAppContext,
        VisualTestContext, div, px,
    };
    use project::{Project, ProjectEntryId, ProjectPath};
    use serde_json::json;
    use util::{path, rel_path::rel_path};

    use super::*;
    use crate::{
        Item, Pane,
        dock::{PanelEvent, test::TestPanel},
        item::ItemBufferKind,
    };

    struct File(ProjectPath);

    impl project::ProjectItem for File {
        fn try_open(
            _: &Entity<Project>,
            path: &ProjectPath,
            cx: &mut App,
        ) -> Option<Task<anyhow::Result<Entity<Self>>>> {
            Some(Task::ready(Ok(cx.new(|_| Self(path.clone())))))
        }

        fn entry_id(&self, _: &App) -> Option<ProjectEntryId> {
            None
        }

        fn project_path(&self, _: &App) -> Option<ProjectPath> {
            Some(self.0.clone())
        }

        fn is_dirty(&self) -> bool {
            false
        }
    }

    struct FileView {
        file: Entity<File>,
        focus_handle: FocusHandle,
    }

    impl EventEmitter<()> for FileView {}

    impl Focusable for FileView {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl Render for FileView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().track_focus(&self.focus_handle)
        }
    }

    impl Item for FileView {
        type Event = ();

        fn tab_content_text(&self, _: usize, _: &App) -> SharedString {
            "a.txt".into()
        }

        fn for_each_project_item(
            &self,
            cx: &App,
            f: &mut dyn FnMut(EntityId, &dyn project::ProjectItem),
        ) {
            f(self.file.entity_id(), self.file.read(cx))
        }

        fn buffer_kind(&self, _: &App) -> ItemBufferKind {
            ItemBufferKind::Singleton
        }
    }

    impl crate::ProjectItem for FileView {
        type Item = File;

        fn for_project_item(
            _: Entity<Project>,
            _: Option<&Pane>,
            file: Entity<File>,
            _: &mut Window,
            cx: &mut Context<Self>,
        ) -> Self {
            Self {
                file,
                focus_handle: cx.focus_handle(),
            }
        }
    }

    struct Setup {
        workspace: Entity<Workspace>,
        terminal: Entity<TestPanel>,
        files: Entity<TestPanel>,
    }

    async fn setup(side: DockPosition, cx: &mut TestAppContext) -> (Setup, VisualTestContext) {
        crate::tests::init_test(cx);
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(path!("/root"), json!({ "a.txt": "a" }))
            .await;
        let project = Project::test(fs, [path!("/root").as_ref()], cx).await;
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));
        let (terminal, files) = workspace.update_in(cx, |workspace, window, cx| {
            let terminal = cx.new(|cx| TestPanel::new(DockPosition::Bottom, 100, cx));
            let files = cx.new(|cx| TestPanel::new(side, 101, cx));
            workspace.add_panel(terminal.clone(), window, cx);
            workspace.add_panel(files.clone(), window, cx);
            workspace.toggle_dock(DockPosition::Bottom, window, cx);
            (terminal, files)
        });
        cx.run_until_parked();
        terminal.update(cx, |_, cx| cx.emit(PanelEvent::ZoomIn));
        cx.run_until_parked();
        let setup = Setup {
            workspace,
            terminal,
            files,
        };
        (setup, cx.clone())
    }

    impl Setup {
        fn toggle(&self, position: DockPosition, cx: &mut VisualTestContext) {
            self.workspace.update_in(cx, |workspace, window, cx| {
                workspace.toggle_dock(position, window, cx)
            });
            cx.run_until_parked();
        }

        fn is_zoomed(&self, cx: &mut VisualTestContext) -> bool {
            self.workspace.read_with(cx, |workspace, cx| {
                let is_shown = workspace.zoomed_position == Some(DockPosition::Bottom);
                assert_eq!(is_shown, workspace.bottom_dock.read(cx).is_open());
                is_shown
            })
        }

        fn has_focus(&self, panel: &Entity<TestPanel>, cx: &mut VisualTestContext) -> bool {
            panel.update_in(cx, |panel, window, cx| {
                panel.focus_handle(cx).contains_focused(window, cx)
            })
        }
    }

    #[gpui::test]
    async fn stays_next_to_side_panels(cx: &mut TestAppContext) {
        for side in [DockPosition::Left, DockPosition::Right] {
            let (setup, mut cx) = setup(side, cx).await;
            let cx = &mut cx;
            let full = cx.debug_bounds("zoomed-item").unwrap();

            setup.toggle(side, cx);
            assert!(setup.is_zoomed(cx));
            assert!(setup.has_focus(&setup.files, cx));
            let beside = cx.debug_bounds("zoomed-item").unwrap();
            assert!(beside.size.width < full.size.width - px(50.));
            assert_eq!(beside.size.height, full.size.height);
            assert_eq!(beside.left() == full.left(), side == DockPosition::Right);
            setup.workspace.read_with(cx, |workspace, _| {
                assert!(workspace.can_resize_docks());
            });

            // Back to the terminal, and to the side panel again.
            for panel in [&setup.terminal, &setup.files] {
                panel.update_in(cx, |panel, window, cx| {
                    window.focus(&panel.focus_handle(cx), cx)
                });
                cx.run_until_parked();
                assert!(setup.is_zoomed(cx));
            }

            setup.toggle(side, cx);
            assert!(setup.is_zoomed(cx));
            assert!(setup.has_focus(&setup.terminal, cx));
            assert_eq!(cx.debug_bounds("zoomed-item").unwrap(), full);

            // Closed by the user, so it stays closed.
            setup.toggle(DockPosition::Bottom, cx);
            setup.toggle(side, cx);
            setup.toggle(side, cx);
            assert!(!setup.is_zoomed(cx));
        }
    }

    #[gpui::test]
    async fn a_zoomed_side_panel_covers_it(cx: &mut TestAppContext) {
        let (setup, mut cx) = setup(DockPosition::Left, cx).await;
        let cx = &mut cx;
        setup.toggle(DockPosition::Left, cx);
        setup.files.update(cx, |_, cx| cx.emit(PanelEvent::ZoomIn));
        cx.run_until_parked();
        setup.workspace.read_with(cx, |workspace, _| {
            assert_eq!(workspace.zoomed_position, Some(DockPosition::Left));
            assert!(!workspace.can_resize_docks());
        });
        setup.files.update(cx, |_, cx| cx.emit(PanelEvent::ZoomOut));
        cx.run_until_parked();
        assert!(setup.is_zoomed(cx));
    }

    #[gpui::test]
    async fn waits_behind_a_file(cx: &mut TestAppContext) {
        let (setup, mut cx) = setup(DockPosition::Right, cx).await;
        let cx = &mut cx;
        cx.update(|_, cx| crate::register_project_item::<FileView>(cx));
        setup.toggle(DockPosition::Right, cx);
        // One click in the project panel: the focus stays there.
        for focus_item in [false, true] {
            let worktree_id = setup.workspace.read_with(cx, |workspace, cx| {
                workspace.worktrees(cx).next().unwrap().read(cx).id()
            });
            setup
                .workspace
                .update_in(cx, |workspace, window, cx| {
                    workspace.open_path_preview(
                        (worktree_id, rel_path("a.txt")),
                        None,
                        focus_item,
                        true,
                        true,
                        window,
                        cx,
                    )
                })
                .await
                .unwrap();
            cx.run_until_parked();
            assert!(!setup.is_zoomed(cx));
            assert_eq!(setup.has_focus(&setup.files, cx), !focus_item);

            let pane = setup
                .workspace
                .read_with(cx, |workspace, _| workspace.active_pane().clone());
            pane.update_in(cx, |pane, window, cx| {
                let id = pane.active_item().unwrap().item_id();
                pane.close_item_by_id(id, crate::SaveIntent::Skip, window, cx)
            })
            .await
            .unwrap();
            cx.run_until_parked();
            assert!(setup.is_zoomed(cx));
            assert_eq!(setup.has_focus(&setup.files, cx), !focus_item);
            assert_eq!(setup.has_focus(&setup.terminal, cx), focus_item);
        }
    }
}
