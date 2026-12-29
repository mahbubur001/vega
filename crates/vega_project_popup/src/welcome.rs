//! The screen of a window without a project, like PhpStorm's "Welcome to
//! PhpStorm": places on the left, and all projects with a search field and
//! "New File", "Open" and "Clone Repository" on the right.

use editor::{Editor, EditorEvent};
use gpui::{
    Action, AnyView, App, Context, Entity, FocusHandle, Focusable, PathPromptOptions, Render,
    ScrollHandle, SharedString, Subscription, WeakEntity, Window, prelude::*, rems,
};
use release_channel::{AppVersion, ReleaseChannel};
use ui::{
    Button, ButtonStyle, Icon, IconButton, IconName, IconSize, Label, LabelSize, ListItem,
    ListItemSpacing, Tooltip, Vector, VectorName, WithScrollbar as _, prelude::*, rems_from_px,
};
use workspace::notifications::DetachAndPromptErr as _;
use workspace::{MultiWorkspace, OpenOptions, WelcomeScreen, Workspace, WorkspaceDb};

use crate::{
    OpenProject, Project, RecentProject, activate, matches, open_projects, open_recent,
    opens_in_new_window, project_row, recent_projects,
};

const SIDE_WIDTH: f32 = 215.;

pub(crate) fn init(cx: &mut App) {
    cx.set_global(WelcomeScreen(|workspace, window, cx| {
        let welcome = cx.new(|cx| Welcome::new(workspace, window, cx));
        let focus_handle = welcome.read(cx).search.focus_handle(cx);
        (AnyView::from(welcome), focus_handle)
    }));
}

enum Entry {
    Open(OpenProject),
    Recent(RecentProject),
}

impl Entry {
    fn project(&self) -> &Project {
        match self {
            Entry::Open(open) => &open.project,
            Entry::Recent(recent) => &recent.project,
        }
    }
}

struct Welcome {
    workspace: WeakEntity<Workspace>,
    search: Entity<Editor>,
    entries: Vec<Entry>,
    /// The entries that match the search, with the matching letters.
    shown: Vec<(usize, Vec<usize>)>,
    selected: usize,
    loaded: bool,
    scroll: ScrollHandle,
    _subscriptions: [Subscription; 2],
}

impl Welcome {
    fn new(workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Search projects", window, cx);
            editor
        });
        let subscriptions = [
            cx.subscribe(&search, |this, _, event: &EditorEvent, cx| {
                if let EditorEvent::BufferEdited = event {
                    this.selected = 0;
                    this.filter(cx);
                }
            }),
            // Projects may have been opened or closed in other windows.
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.load(window, cx);
                }
            }),
        ];
        let mut this = Self {
            workspace,
            search,
            entries: Vec::new(),
            shown: Vec::new(),
            selected: 0,
            loaded: false,
            scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        this.load(window, cx);
        this
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let db = WorkspaceDb::global(cx);
        cx.spawn_in(window, async move |this, cx| {
            let (open, fs) = cx.update(|window, cx| {
                let fs = workspace.read(cx).app_state().fs.clone();
                (open_projects(window, cx), fs)
            })?;
            let open_keys = open.iter().map(|open| open.project.key.clone()).collect();
            let recent = recent_projects(db, fs, open_keys).await;
            this.update(cx, |this, cx| {
                this.entries = open
                    .into_iter()
                    .map(Entry::Open)
                    .chain(recent.into_iter().map(Entry::Recent))
                    .collect();
                this.loaded = true;
                this.filter(cx);
            })
        })
        .detach_and_log_err(cx);
    }

    fn filter(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).text(cx);
        let query = query.trim();
        self.shown = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(ix, entry)| {
                let project = entry.project();
                Some((ix, matches(query, &project.name, &project.path_label)?))
            })
            .collect();
        self.selected = self.selected.min(self.shown.len().saturating_sub(1));
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    fn select(&mut self, forward: bool, cx: &mut Context<Self>) {
        let count = self.shown.len();
        if count == 0 {
            return;
        }
        self.selected = if forward {
            (self.selected + 1) % count
        } else {
            (self.selected + count - 1) % count
        };
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    fn open(&self, ix: usize, secondary: bool, window: &mut Window, cx: &mut App) {
        let entry = self
            .shown
            .get(ix)
            .and_then(|(entry, _)| self.entries.get(*entry));
        match entry {
            Some(Entry::Open(open)) => activate(open, cx),
            Some(Entry::Recent(recent)) => {
                let new_window = opens_in_new_window(false, false, secondary);
                open_recent(&self.workspace, &recent.recent, new_window, window, cx);
            }
            None => {}
        }
    }

    /// Without a project, there is no folder to take the container's files from.
    fn open_in_dev_container(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let app_state = workspace.read(cx).app_state().clone();
        let requesting_window = window.window_handle().downcast::<MultiWorkspace>();
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open in Dev Container".into()),
        });
        cx.spawn_in(window, async move |_, cx| {
            let Some(paths) = chosen.await?? else {
                return Ok(());
            };
            let options = OpenOptions {
                requesting_window,
                open_in_dev_container: true,
                ..Default::default()
            };
            cx.update(|_, cx| workspace::open_paths(&paths, app_state, options, cx))?
                .await?;
            anyhow::Ok(())
        })
        .detach_and_prompt_err("Failed to open project", window, cx, |_, _, _| None);
    }

    fn render_side(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors();
        // Without the commit that a build adds.
        let version = AppVersion::global(cx);
        let version = format!("{}.{}.{}", version.major, version.minor, version.patch);
        let place =
            |id: &'static str, label: &'static str, icon: Option<IconName>| {
                ListItem::new(id)
                    .inset(true)
                    .spacing(ListItemSpacing::Sparse)
                    .child(
                        h_flex()
                            .gap_2()
                            .when(icon.is_some(), |this| this.pl_4())
                            .children(icon.map(|icon| {
                                Icon::new(icon).size(IconSize::Small).color(Color::Muted)
                            }))
                            .child(Label::new(label)),
                    )
            };
        v_flex()
            .flex_none()
            .w(rems_from_px(SIDE_WIDTH))
            .h_full()
            .py_4()
            .px_1()
            .bg(colors.panel_background)
            .border_r_1()
            .border_color(colors.border)
            .child(
                h_flex()
                    .px_3()
                    .pb_4()
                    .gap_2p5()
                    .child(Vector::square(VectorName::ZedLogo, rems_from_px(28_f32)))
                    .child(
                        v_flex()
                            .child(Label::new(ReleaseChannel::global(cx).display_name()))
                            .child(
                                Label::new(version)
                                    .size(LabelSize::XSmall)
                                    .color(Color::Muted),
                            ),
                    ),
            )
            .child(place("projects", "Projects", None).toggle_state(true))
            .child(
                div()
                    .px_3()
                    .pt_2()
                    .pb_1()
                    .child(Label::new("Remote Projects").color(Color::Muted)),
            )
            .child(
                place("ssh", "SSH", Some(IconName::TerminalAlt))
                    .on_click(dispatch(zed_actions::OpenRemote::default())),
            )
            .child(
                place("dev-containers", "Dev Containers", Some(IconName::Box)).on_click(
                    cx.listener(|this, _, window, cx| this.open_in_dev_container(window, cx)),
                ),
            )
            .child(
                div().pt_2().child(
                    place("customize", "Customize", None)
                        .on_click(dispatch(zed_actions::OpenOnboarding)),
                ),
            )
            .child(
                place("extensions", "Extensions", None)
                    .on_click(dispatch(zed_actions::Extensions::default())),
            )
            .child(div().flex_1())
            .child(
                div().px_2().child(
                    IconButton::new("settings", IconName::Settings)
                        .icon_size(IconSize::Small)
                        .icon_color(Color::Muted)
                        .aria_label("Settings")
                        .tooltip(Tooltip::text("Settings"))
                        .on_click(dispatch(zed_actions::OpenSettings)),
                ),
            )
    }

    fn render_tools(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let button = |id: &'static str, label: &'static str| {
            Button::new(id, label).style(ButtonStyle::Outlined)
        };
        h_flex()
            .flex_none()
            .w_full()
            .px_4()
            .py_2p5()
            .gap_2()
            .flex_wrap()
            .border_b_1()
            .border_color(cx.theme().colors().border)
            .child(
                h_flex()
                    .flex_1()
                    .min_w(rems(10.))
                    .gap_2()
                    .child(
                        Icon::new(IconName::MagnifyingGlass)
                            .size(IconSize::Small)
                            .color(Color::Muted),
                    )
                    .child(div().flex_1().min_w_0().child(self.search.clone())),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(button("new-file", "New File").on_click(dispatch(workspace::NewFile)))
                    .child(button("open", "Open").on_click(dispatch(workspace::Open {
                        create_new_window: None,
                    })))
                    .child(button("clone", "Clone Repository").on_click(dispatch(git::Clone))),
            )
    }

    fn render_projects(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let message: Option<SharedString> = if !self.loaded || !self.shown.is_empty() {
            None
        } else if self.entries.is_empty() {
            Some("Projects you open are listed here".into())
        } else {
            Some("Nothing found".into())
        };
        let rows: Vec<_> = self
            .shown
            .iter()
            .enumerate()
            .filter_map(|(ix, (entry, positions))| {
                let project = self.entries.get(*entry)?.project();
                Some(
                    ListItem::new(("project", ix))
                        .inset(true)
                        .spacing(ListItemSpacing::Sparse)
                        .toggle_state(ix == self.selected)
                        .child(project_row(project, positions, cx).py_1())
                        .on_click(cx.listener(
                            move |this, event: &gpui::ClickEvent, window, cx| {
                                this.selected = ix;
                                this.open(ix, event.modifiers().secondary(cx), window, cx);
                            },
                        )),
                )
            })
            .collect();
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .vertical_scrollbar_for(&self.scroll, window, cx)
            .child(
                v_flex()
                    .id("projects")
                    .size_full()
                    .py_2()
                    .px_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(rows)
                    .children(message.map(|message| {
                        div()
                            .px_3()
                            .py_2()
                            .child(Label::new(message).color(Color::Muted))
                    })),
            )
    }
}

fn dispatch<E>(action: impl Action) -> impl Fn(&E, &mut Window, &mut App) + 'static {
    move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx)
}

impl Focusable for Welcome {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search.focus_handle(cx)
    }
}

impl Render for Welcome {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            // The list keys (arrows, Enter) are bound for pickers.
            .key_context("VegaWelcome Picker")
            .on_action(cx.listener(|this, _: &menu::SelectNext, _, cx| this.select(true, cx)))
            .on_action(cx.listener(|this, _: &menu::SelectPrevious, _, cx| this.select(false, cx)))
            .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| {
                this.open(this.selected, false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &menu::SecondaryConfirm, window, cx| {
                this.open(this.selected, true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &menu::Cancel, window, cx| {
                this.search
                    .update(cx, |search, cx| search.set_text("", window, cx))
            }))
            .size_full()
            .items_start()
            .bg(cx.theme().colors().editor_background)
            .child(self.render_side(cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(self.render_tools(cx))
                    .child(self.render_projects(window, cx)),
            )
    }
}
