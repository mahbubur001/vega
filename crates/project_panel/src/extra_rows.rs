//! VEGA: rows that add-ons show below the project tree, in the same scrolling
//! list (External Libraries, Scratches), styled like the
//! panel's own rows. Kept in its own file so the upstream panel changes stay
//! a few lines.

use std::time::Duration;

use db::kvp::KeyValueStore;
use gpui::{
    AnyElement, AnyView, App, Context, DragMoveEvent, ElementId, Empty, Entity, Hsla, Pixels,
    Render, ScrollStrategy, Stateful, Subscription, Task, Window, deferred, px, relative,
};
use settings::{ProjectPanelEntrySpacing, Settings as _};
use ui::{ListItem, ListItemSpacing, prelude::*};
use util::ResultExt as _;
use workspace::SelectedEntry;

use crate::{ProjectPanel, ProjectPanelSettings, get_item_color};

/// An add-on's rows. Indexes are local to the add-on (0 is its first row).
pub trait ProjectPanelExtraRows: 'static + Sized {
    fn row_count(&self, cx: &App) -> usize;
    /// Indentation level, used for the panel's indent guides.
    fn row_depth(&self, index: usize, cx: &App) -> usize;
    fn render_row(
        &mut self,
        index: usize,
        state: ExtraRowState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement;
    /// The selected row, if it is listed now. The panel shows and uses it only
    /// while no project entry is selected.
    fn selected_row(&self, cx: &App) -> Option<usize>;
    /// Selects a row with the keyboard; `None` clears the selection. Called
    /// while the panel is being updated.
    fn select_row(&mut self, index: Option<usize>, cx: &mut Context<Self>);
    /// Whether the arrow keys stop at the row (not at notes like "Loading…").
    fn is_row_selectable(&self, index: usize, cx: &App) -> bool;
    /// Whether the row is expanded; `None` if it can't be.
    fn is_row_expanded(&self, index: usize, cx: &App) -> Option<bool>;
    fn toggle_row(&mut self, index: usize, cx: &mut Context<Self>);
    /// Opens a row that can't be expanded.
    fn open_row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>);
}

/// What the panel tells an add-on when it renders its rows.
#[derive(Clone, Copy, Debug)]
pub struct ExtraRowState {
    /// A project entry is selected, so add-on rows shouldn't look selected.
    pub panel_has_selection: bool,
    /// The panel has keyboard focus (selected rows get the focus border).
    pub panel_focused: bool,
}

pub(crate) trait AnyExtraRows {
    fn row_count(&self, cx: &App) -> usize;
    fn row_depth(&self, index: usize, cx: &App) -> usize;
    fn render_row(
        &self,
        index: usize,
        state: ExtraRowState,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement;
    fn selected_row(&self, cx: &App) -> Option<usize>;
    fn select_row(&self, index: Option<usize>, cx: &mut App);
    fn is_row_selectable(&self, index: usize, cx: &App) -> bool;
    fn is_row_expanded(&self, index: usize, cx: &App) -> Option<bool>;
    fn toggle_row(&self, index: usize, cx: &mut App);
    fn open_row(&self, index: usize, window: &mut Window, cx: &mut App);
}

impl<T: ProjectPanelExtraRows> AnyExtraRows for Entity<T> {
    fn row_count(&self, cx: &App) -> usize {
        self.read(cx).row_count(cx)
    }

    fn row_depth(&self, index: usize, cx: &App) -> usize {
        self.read(cx).row_depth(index, cx)
    }

    fn render_row(
        &self,
        index: usize,
        state: ExtraRowState,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        self.update(cx, |rows, cx| rows.render_row(index, state, window, cx))
    }

    fn selected_row(&self, cx: &App) -> Option<usize> {
        self.read(cx).selected_row(cx)
    }

    fn select_row(&self, index: Option<usize>, cx: &mut App) {
        self.update(cx, |rows, cx| rows.select_row(index, cx))
    }

    fn is_row_selectable(&self, index: usize, cx: &App) -> bool {
        self.read(cx).is_row_selectable(index, cx)
    }

    fn is_row_expanded(&self, index: usize, cx: &App) -> Option<bool> {
        self.read(cx).is_row_expanded(index, cx)
    }

    fn toggle_row(&self, index: usize, cx: &mut App) {
        self.update(cx, |rows, cx| rows.toggle_row(index, cx))
    }

    fn open_row(&self, index: usize, window: &mut Window, cx: &mut App) {
        self.update(cx, |rows, cx| rows.open_row(index, window, cx))
    }
}

const BOTTOM_SECTION_HEIGHT_KEY: &str = "vega_project_panel_bottom_section_height";
const BOTTOM_SECTION_MIN_HEIGHT: Pixels = px(90.);
/// What the project tree keeps when the section is dragged all the way up.
const TREE_MIN_HEIGHT: Pixels = px(120.);
const RESIZE_HANDLE_HEIGHT: Pixels = px(6.);

/// An add-on's section below the project tree (Scratches).
#[derive(Default)]
pub(crate) struct BottomSection {
    view: Option<AnyView>,
    /// The height the user dragged it to; `None` is 40% of the panel.
    height: Option<Pixels>,
    _save_height: Option<Task<()>>,
}

/// Dragged to resize the bottom section.
struct DraggedBottomSectionEdge;

pub(crate) struct ExtraRows {
    rows: Box<dyn AnyExtraRows>,
    _observe: Subscription,
}

impl ProjectPanel {
    /// Shows `rows` below the project tree. The panel re-renders when they notify.
    pub fn add_extra_rows<T: ProjectPanelExtraRows>(
        &mut self,
        rows: Entity<T>,
        cx: &mut Context<Self>,
    ) {
        let observe = cx.observe(&rows, |_, _, cx| cx.notify());
        self.extra_rows.push(ExtraRows {
            rows: Box::new(rows),
            _observe: observe,
        });
        cx.notify();
    }

    /// Shows `section` below the project tree, which stays visible above it;
    /// `None` removes the section.
    pub fn set_bottom_section(&mut self, section: Option<AnyView>, cx: &mut Context<Self>) {
        if section.is_some() && self.bottom_section.height.is_none() {
            self.bottom_section.height = KeyValueStore::global(cx)
                .read_kvp(BOTTOM_SECTION_HEIGHT_KEY)
                .log_err()
                .flatten()
                .and_then(|value| value.parse::<f32>().ok())
                .map(px);
        }
        self.bottom_section.view = section;
        cx.notify();
    }

    fn resize_bottom_section(
        &mut self,
        event: &DragMoveEvent<DraggedBottomSectionEdge>,
        cx: &mut Context<Self>,
    ) {
        let panel = event.bounds;
        let largest = (panel.size.height - TREE_MIN_HEIGHT).max(BOTTOM_SECTION_MIN_HEIGHT);
        let height = (panel.bottom() - event.event.position.y)
            .max(BOTTOM_SECTION_MIN_HEIGHT)
            .min(largest);
        if self.bottom_section.height == Some(height) {
            return;
        }
        self.bottom_section.height = Some(height);
        // Saved once the dragging pauses, not on every mouse move.
        let kvp = KeyValueStore::global(cx);
        self.bottom_section._save_height = Some(cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            kvp.write_kvp(
                BOTTOM_SECTION_HEIGHT_KEY.into(),
                f32::from(height).to_string(),
            )
            .await
            .log_err();
        }));
        cx.notify();
    }

    /// Clears the project selection (an add-on row was selected instead).
    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.selection = None;
        self.marked_entries.clear();
        cx.notify();
    }

    pub fn workspace(&self) -> gpui::WeakEntity<workspace::Workspace> {
        self.workspace.clone()
    }

    pub fn project(&self) -> &Entity<project::Project> {
        &self.project
    }

    pub(crate) fn extra_row_count(&self, cx: &App) -> usize {
        self.extra_rows
            .iter()
            .map(|extra| extra.rows.row_count(cx))
            .sum()
    }

    /// The add-on row at `index` (counted from the first add-on row).
    fn extra_row_at(&self, mut index: usize, cx: &App) -> Option<(&dyn AnyExtraRows, usize)> {
        for extra in &self.extra_rows {
            let count = extra.rows.row_count(cx);
            if index < count {
                return Some((extra.rows.as_ref(), index));
            }
            index -= count;
        }
        None
    }

    fn tree_row_count(&self) -> usize {
        self.state
            .visible_entries
            .iter()
            .map(|worktree| worktree.entries.len())
            .sum()
    }

    /// The selected add-on row, unless a project entry is selected.
    pub(crate) fn selected_extra_row(&self, cx: &App) -> Option<usize> {
        if self.selection.is_some() {
            return None;
        }
        let mut offset = 0;
        for extra in &self.extra_rows {
            if let Some(index) = extra.rows.selected_row(cx) {
                return Some(offset + index);
            }
            offset += extra.rows.row_count(cx);
        }
        None
    }

    fn is_extra_row_selectable(&self, index: usize, cx: &App) -> bool {
        self.extra_row_at(index, cx)
            .is_some_and(|(rows, local)| rows.is_row_selectable(local, cx))
    }

    fn select_extra_row(&mut self, index: usize, cx: &mut Context<Self>) {
        self.clear_selection(cx);
        let mut offset = 0;
        for extra in &self.extra_rows {
            let count = extra.rows.row_count(cx);
            let local = index.checked_sub(offset).filter(|local| *local < count);
            extra.rows.select_row(local, cx);
            offset += count;
        }
        self.scroll_handle
            .scroll_to_item(self.tree_row_count() + index, ScrollStrategy::Center);
    }

    /// Down and Up: moves between add-on rows, from the last project entry to
    /// the first of them, and back. Returns whether it moved there.
    pub(crate) fn select_adjacent_extra_row(
        &mut self,
        forward: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let count = self.extra_row_count(cx);
        if let Some(current) = self.selected_extra_row(cx) {
            let target = if forward {
                (current + 1..count).find(|index| self.is_extra_row_selectable(*index, cx))
            } else {
                (0..current)
                    .rev()
                    .find(|index| self.is_extra_row_selectable(*index, cx))
            };
            if let Some(target) = target {
                self.select_extra_row(target, cx);
            } else if !forward {
                self.select_last_tree_entry(cx);
            }
            return true;
        }
        // Shift extends the selection of project entries.
        if !forward || window.modifiers().shift {
            return false;
        }
        let at_last_entry = self
            .selection
            .and_then(|selection| self.index_for_selection(selection))
            .is_some_and(|(_, _, index)| index + 1 == self.tree_row_count());
        let first = (0..count).find(|index| self.is_extra_row_selectable(*index, cx));
        match first {
            Some(first) if at_last_entry => {
                self.select_extra_row(first, cx);
                true
            }
            _ => false,
        }
    }

    fn select_last_tree_entry(&mut self, cx: &mut Context<Self>) {
        let last = self
            .state
            .visible_entries
            .iter()
            .rev()
            .find_map(|worktree| {
                let entry = worktree.entries.last()?;
                Some(SelectedEntry {
                    worktree_id: worktree.worktree_id,
                    entry_id: entry.id,
                })
            });
        if last.is_some() {
            self.selection = last;
            self.autoscroll(cx);
            cx.notify();
        }
    }

    /// End: the last add-on row. Returns false if there is none.
    pub(crate) fn select_last_extra_row(&mut self, cx: &mut Context<Self>) -> bool {
        let last = (0..self.extra_row_count(cx))
            .rev()
            .find(|index| self.is_extra_row_selectable(*index, cx));
        if let Some(last) = last {
            self.select_extra_row(last, cx);
        }
        last.is_some()
    }

    /// Right: expands the row, or goes into it if it is expanded.
    pub(crate) fn expand_selected_extra_row(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(index) = self.selected_extra_row(cx) else {
            return false;
        };
        let expanded = self
            .extra_row_at(index, cx)
            .and_then(|(rows, local)| rows.is_row_expanded(local, cx));
        match expanded {
            Some(false) => self.toggle_extra_row(index, cx),
            Some(true) => {
                if self.is_extra_row_selectable(index + 1, cx) {
                    self.select_extra_row(index + 1, cx);
                }
            }
            None => {}
        }
        true
    }

    /// Left: collapses the row, or else the row it is in, like a project entry.
    pub(crate) fn collapse_selected_extra_row(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(index) = self.selected_extra_row(cx) else {
            return false;
        };
        let Some((rows, local)) = self.extra_row_at(index, cx) else {
            return true;
        };
        if rows.is_row_expanded(local, cx) == Some(true) {
            self.toggle_extra_row(index, cx);
            return true;
        }
        let depth = rows.row_depth(local, cx);
        let parent = (0..local)
            .rev()
            .find(|row| rows.row_depth(*row, cx) < depth)
            .map(|parent| index - local + parent);
        if let Some(parent) = parent {
            self.select_extra_row(parent, cx);
            self.toggle_extra_row(parent, cx);
        }
        true
    }

    /// Enter: opens the file, or expands or collapses the row.
    pub(crate) fn open_selected_extra_row(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(index) = self.selected_extra_row(cx) else {
            return false;
        };
        if let Some((rows, local)) = self.extra_row_at(index, cx) {
            if rows.is_row_expanded(local, cx).is_some() {
                rows.toggle_row(local, cx);
            } else {
                rows.open_row(local, window, cx);
            }
        }
        true
    }

    fn toggle_extra_row(&self, index: usize, cx: &mut Context<Self>) {
        if let Some((rows, local)) = self.extra_row_at(index, cx) {
            rows.toggle_row(local, cx);
        }
    }

    /// Renders the add-on rows of the list range `range`; `tree_rows` is the
    /// number of project rows before them.
    pub(crate) fn render_extra_rows(
        &self,
        range: std::ops::Range<usize>,
        tree_rows: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let state = ExtraRowState {
            panel_has_selection: self.selection.is_some(),
            panel_focused: !self.mouse_down && self.contains_focus(window, cx),
        };
        (range.start.max(tree_rows)..range.end)
            .filter_map(|index| {
                let (rows, local) = self.extra_row_at(index - tree_rows, cx)?;
                let row = rows.render_row(local, state, window, cx);
                Some(div().id(("vega-extra-row", index)).child(row))
            })
            .collect()
    }

    /// Indent depths of the add-on rows in `range`, for the indent guides.
    pub(crate) fn extra_row_depths(
        &self,
        range: std::ops::Range<usize>,
        tree_rows: usize,
        cx: &App,
    ) -> Vec<usize> {
        (range.start.max(tree_rows)..range.end)
            .filter_map(|index| {
                let (rows, local) = self.extra_row_at(index - tree_rows, cx)?;
                Some(rows.row_depth(local, cx))
            })
            .collect()
    }
}

impl Render for ProjectPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let section = self.bottom_section.view.clone();
        let height = self.bottom_section.height;
        let tree = self.render_tree(window, cx).into_any_element();
        let Some(section) = section else {
            return tree;
        };
        let resize_handle = div()
            .id("vega-bottom-section-resize")
            .absolute()
            .top(-RESIZE_HANDLE_HEIGHT / 2.)
            .left_0()
            .w_full()
            .h(RESIZE_HANDLE_HEIGHT)
            .cursor_row_resize()
            .on_drag(DraggedBottomSectionEdge, |_, _, _, cx| {
                cx.stop_propagation();
                cx.new(|_| Empty)
            })
            .occlude();
        v_flex()
            .size_full()
            .on_drag_move(cx.listener(
                |this, event: &DragMoveEvent<DraggedBottomSectionEdge>, _, cx| {
                    this.resize_bottom_section(event, cx)
                },
            ))
            .child(div().flex_1().min_h_0().child(tree))
            .child(
                div()
                    .relative()
                    .flex_none()
                    .map(|section| match height {
                        Some(height) => section.h(height).max_h_full(),
                        None => section.h(relative(0.4)),
                    })
                    .border_t_1()
                    .border_color(cx.theme().colors().border)
                    .child(section)
                    .child(deferred(resize_handle)),
            )
            .into_any_element()
    }
}

/// The outer element of an add-on row: same background, hover and focus
/// border as a project entry.
pub fn extra_row_container(
    id: impl Into<ElementId>,
    selected: bool,
    focused: bool,
    cx: &App,
) -> Stateful<Div> {
    let colors = get_item_color(false, cx);
    let background = if selected {
        colors.marked
    } else {
        colors.default
    };
    let border: Hsla = if selected && focused {
        colors.focused
    } else {
        background
    };
    let hover = if selected {
        colors.marked
    } else {
        colors.hover
    };
    div()
        .id(id)
        .relative()
        .cursor_pointer()
        .rounded_none()
        .bg(background)
        .border_1()
        .border_r_2()
        .border_color(border)
        .hover(move |style| {
            style
                .bg(hover)
                .border_color(if selected && focused { border } else { hover })
        })
}

/// The list item inside an add-on row, indented like a project entry.
pub fn extra_row_item(id: impl Into<ElementId>, depth: usize, cx: &App) -> ListItem {
    let settings = ProjectPanelSettings::get_global(cx);
    ListItem::new(id)
        .indent_level(depth)
        .indent_step_size(px(settings.indent_size))
        .spacing(match settings.entry_spacing {
            ProjectPanelEntrySpacing::Comfortable => ListItemSpacing::Dense,
            ProjectPanelEntrySpacing::Standard => ListItemSpacing::ExtraDense,
        })
        .selectable(false)
}
