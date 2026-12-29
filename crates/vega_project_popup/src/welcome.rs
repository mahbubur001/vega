//! The screen of a window without a project, like PhpStorm's "Welcome to
//! PhpStorm": places on the left, and all projects with a search field and
//! "New File", "Open" and "Clone Repository" on the right.

use editor::{Editor, EditorEvent};
use gpui::{
    Action, AnyView, App, Context, Div, ElementId, Entity, FocusHandle, Focusable,
    PathPromptOptions, Render, ScrollHandle, SharedString, Stateful, Subscription, WeakEntity,
    Window, prelude::*, px, rems,
};
use release_channel::{AppVersion, ReleaseChannel};
use ui::{
    ButtonLike, ButtonSize, ButtonStyle, HighlightedLabel, Icon, IconButton, IconName, IconSize,
    Label, LabelSize, Tooltip, Vector, VectorName, WithScrollbar as _, prelude::*, rems_from_px,
};
use workspace::notifications::DetachAndPromptErr as _;
use workspace::{MultiWorkspace, OpenOptions, WelcomeScreen, Workspace, WorkspaceDb};

use crate::{
    AVATAR_SIZE, OpenProject, Project, RecentProject, activate, looks, matches, open_projects,
    open_recent, opens_in_new_window, recent_projects,
};

// Sizes measured in PhpStorm's welcome window (Compact Mode).
const SIDE_WIDTH: f32 = 224.;
const SIDE_HEADER_HEIGHT: f32 = 84.;
const PLACE_HEIGHT: f32 = 33.;
const TOOLS_HEIGHT: f32 = 63.;
/// From the edges of an area to its rows, and to the line below the search.
const EDGE: f32 = 12.;
/// A project's name, folder and branch.
const LINE_HEIGHT: f32 = 20.;
const TEXT: LabelSize = LabelSize::Custom(rems(13. / 16.));

/// A row with room around its content, more than a `ListItem` has.
fn row(id: impl Into<ElementId>, selected: bool, cx: &App) -> Stateful<Div> {
    let colors = cx.theme().colors();
    h_flex()
        .id(id)
        .w_full()
        .rounded_md()
        .cursor_pointer()
        .hover(|style| style.bg(colors.ghost_element_hover))
        .active(|style| style.bg(colors.ghost_element_active))
        .when(selected, |this| this.bg(colors.ghost_element_selected))
}

fn project_content(project: &Project, positions: &[usize], cx: &mut App) -> Div {
    let color = looks::color(&project.key, cx);
    let avatar = looks::avatar(
        &project.name,
        color,
        project.local_root.as_deref(),
        px(AVATAR_SIZE),
        cx,
    );
    let line = || h_flex().h(rems_from_px(LINE_HEIGHT)).min_w_0();
    h_flex()
        .w_full()
        .min_w_0()
        .items_start()
        .gap_3()
        .child(div().flex_none().pt_1().child(avatar))
        .child(
            v_flex()
                .min_w_0()
                .flex_1()
                .child(
                    line().child(
                        HighlightedLabel::new(project.name.clone(), positions.to_vec())
                            .size(TEXT)
                            .truncate(),
                    ),
                )
                .child(
                    line().child(
                        Label::new(project.path_label.clone())
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                            .truncate(),
                    ),
                )
                .when_some(project.branch.clone(), |this, branch| {
                    this.child(
                        line()
                            .gap_1p5()
                            .child(
                                Icon::new(IconName::GitBranch)
                                    .size(IconSize::Small)
                                    .color(Color::Muted),
                            )
                            .child(
                                Label::new(branch)
                                    .size(LabelSize::Small)
                                    .color(Color::Muted)
                                    .truncate(),
                            ),
                    )
                }),
        )
}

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
        let place = |id: &'static str, label: &'static str, icon: Option<IconName>| {
            row(id, id == "projects", cx)
                .h(rems_from_px(PLACE_HEIGHT))
                .pl(rems_from_px(if icon.is_some() { 41_f32 } else { 22_f32 }))
                .gap_1p5()
                .children(
                    icon.map(|icon| Icon::new(icon).size(IconSize::Small).color(Color::Muted)),
                )
                .child(Label::new(label).size(TEXT))
        };
        v_flex()
            .flex_none()
            .w(rems_from_px(SIDE_WIDTH))
            .h_full()
            .px(rems_from_px(EDGE))
            .pb(rems_from_px(19_f32))
            .bg(colors.panel_background)
            .border_r_1()
            .border_color(colors.border)
            .child(
                h_flex()
                    .flex_none()
                    .h(rems_from_px(SIDE_HEADER_HEIGHT))
                    .pl_2()
                    .gap_3()
                    .child(Vector::square(VectorName::ZedLogo, rems_from_px(24_f32)))
                    .child(
                        v_flex()
                            .child(Label::new(ReleaseChannel::global(cx).display_name()).size(TEXT))
                            .child(
                                Label::new(version)
                                    .size(LabelSize::XSmall)
                                    .color(Color::Muted),
                            ),
                    ),
            )
            .child(place("projects", "Projects", None))
            .child(
                h_flex()
                    .h(rems_from_px(PLACE_HEIGHT))
                    .pl(rems_from_px(22_f32))
                    .child(Label::new("Remote Projects").size(TEXT).color(Color::Muted)),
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
                place("customize", "Customize", None)
                    .on_click(dispatch(zed_actions::OpenOnboarding)),
            )
            .child(
                place("extensions", "Extensions", None)
                    .on_click(dispatch(zed_actions::Extensions::default())),
            )
            .child(div().flex_1())
            .child(
                div().pl_1().child(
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
            ButtonLike::new(id)
                .style(ButtonStyle::Outlined)
                .size(ButtonSize::Medium)
                .aria_label(label)
                .child(
                    h_flex()
                        .min_w(rems_from_px(54_f32))
                        .px_1()
                        .justify_center()
                        .child(Label::new(label).size(TEXT)),
                )
        };
        h_flex()
            .flex_none()
            .min_h(rems_from_px(TOOLS_HEIGHT))
            .mx(rems_from_px(EDGE))
            .pl_2()
            .pr_1()
            .py_2()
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
                    .gap_1p5()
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
                    row(("project", ix), ix == self.selected, cx)
                        .flex_none()
                        .px(rems_from_px(18_f32))
                        .py_1p5()
                        .child(project_content(project, positions, cx))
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
                    .p(rems_from_px(EDGE))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(rows)
                    .children(message.map(|message| {
                        div()
                            .px(rems_from_px(18_f32))
                            .py_1p5()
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
