//! VEGA: PhpStorm's hover box: the typo or problem at the top with its fix
//! and "More actions…", and documentation arranged by the language's crate.

use std::{cell::Cell, ops::Range, rc::Rc};

use gpui::{
    AnyElement, App, AsyncWindowContext, Bounds, Context, Entity, FocusHandle, Global, MouseButton,
    Pixels, SharedString, Task, TaskExt as _, WeakEntity, Window, canvas,
};
use language::{Buffer, BufferSnapshot};
use multi_buffer::Anchor;
use project::Hover;
use theme::ActiveTheme as _;
use ui::{KeyBinding, prelude::*};
use util::ResultExt as _;

use crate::{
    ApplyHoverFix, Editor, ToggleCodeActions,
    code_context_menus::AvailableCodeAction,
    hover_popover::hide_hover,
    vega_code_action_menu::{fixes_something, sort_into_groups},
};

/// How a language wants its documentation shown.
pub trait HoverDocumentation: 'static {
    /// Where to ask the language server instead of at `position`: for an
    /// argument, the function that is called.
    fn documented_at(
        &self,
        snapshot: &BufferSnapshot,
        position: text::Anchor,
    ) -> Option<text::Anchor>;

    /// The language server's answer in another form.
    fn arranged(&self, snapshot: &BufferSnapshot, hovers: Vec<Hover>, cx: &App)
    -> Task<Vec<Hover>>;
}

struct GlobalHoverDocumentation(Rc<dyn HoverDocumentation>);

impl Global for GlobalHoverDocumentation {}

pub fn set_hover_documentation(documentation: Rc<dyn HoverDocumentation>, cx: &mut App) {
    cx.set_global(GlobalHoverDocumentation(documentation));
}

pub(crate) fn documented_at(
    buffer: &Entity<Buffer>,
    position: text::Anchor,
    cx: &App,
) -> Option<text::Anchor> {
    cx.try_global::<GlobalHoverDocumentation>()?
        .0
        .documented_at(&buffer.read(cx).snapshot(), position)
}

pub(crate) fn arranged(buffer: &Entity<Buffer>, hovers: Vec<Hover>, cx: &App) -> Task<Vec<Hover>> {
    match cx.try_global::<GlobalHoverDocumentation>() {
        Some(documentation) => documentation
            .0
            .arranged(&buffer.read(cx).snapshot(), hovers, cx),
        None => Task::ready(hovers),
    }
}

/// The typo or problem under the mouse, and its first fix.
#[derive(Clone)]
pub struct HoverFix {
    /// What is wrong, unless a diagnostic already says it.
    title: Option<SharedString>,
    pub(crate) range: Range<Anchor>,
    buffer: Entity<Buffer>,
    fix: Option<AvailableCodeAction>,
    pub(crate) last_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl HoverFix {
    pub(crate) fn is_typo(&self) -> bool {
        self.title.is_some()
    }
}

/// A problem a provider knows of itself, such as a typo.
pub(crate) async fn find_typo(
    editor: &WeakEntity<Editor>,
    buffer: &Entity<Buffer>,
    position: text::Anchor,
    cx: &mut AsyncWindowContext,
) -> Option<HoverFix> {
    let (title, range, provider, actions) = editor
        .update_in(cx, |editor, window, cx| {
            let snapshot = editor.buffer.read(cx).snapshot(cx);
            editor.code_action_providers.iter().find_map(|provider| {
                let (title, range) = provider.problem_at(buffer, position, cx)?;
                let actions = provider.code_actions(buffer, range.clone(), window, cx);
                let range = snapshot.buffer_anchor_range_to_anchor_range(range)?;
                Some((title, range, provider.clone(), actions))
            })
        })
        .ok()
        .flatten()?;
    let action = actions.await.log_err()?.into_iter().next();
    Some(HoverFix {
        title: Some(title),
        range,
        buffer: buffer.clone(),
        fix: action.map(|action| AvailableCodeAction { action, provider }),
        last_bounds: Rc::default(),
    })
}

/// The first quick fix for the diagnostic at `position`.
pub(crate) async fn find_fix(
    editor: &WeakEntity<Editor>,
    buffer: &Entity<Buffer>,
    position: text::Anchor,
    range: Range<Anchor>,
    cx: &mut AsyncWindowContext,
) -> Option<HoverFix> {
    let requests = editor
        .update_in(cx, |editor, window, cx| {
            editor
                .code_action_providers
                .iter()
                .map(|provider| {
                    let actions = provider.code_actions(buffer, position..position, window, cx);
                    (provider.clone(), actions)
                })
                .collect::<Vec<_>>()
        })
        .ok()?;
    let mut found = Vec::new();
    for (provider, actions) in requests {
        let actions = actions.await.log_err().unwrap_or_default();
        found.extend(actions.into_iter().map(|action| AvailableCodeAction {
            action,
            provider: provider.clone(),
        }));
    }
    if found.is_empty() {
        return None;
    }
    sort_into_groups(&mut found);
    Some(HoverFix {
        title: None,
        range,
        buffer: buffer.clone(),
        fix: found.into_iter().find(fixes_something),
        last_bounds: Rc::default(),
    })
}

/// The title, the fix and "More actions…". `is_alone`: not the top of a box
/// with documentation, but a box of its own.
pub(crate) fn render_fix(
    fix: &HoverFix,
    is_alone: bool,
    window: &mut Window,
    cx: &mut Context<Editor>,
) -> AnyElement {
    let focus = window.focused(cx);
    let key = |action: &dyn gpui::Action, focus: &Option<FocusHandle>, cx: &App| {
        focus
            .as_ref()
            .map(|focus| KeyBinding::for_action_in(action, focus, cx).size(rems_from_px(11_f32)))
    };
    let show_actions = ToggleCodeActions {
        deployed_from: None,
        quick_launch: false,
    };
    let bounds = fix.last_bounds.clone();
    let border = cx.theme().colors().border_variant;
    let editor = cx.entity().downgrade();
    v_flex()
        .id("hover_fix")
        .debug_selector(|| "hover-fix".into())
        .occlude()
        .px_2()
        .py_1()
        .gap_0p5()
        .map(|this| {
            if is_alone {
                this.elevation_2(cx)
            } else {
                this.border_b_1().border_color(border)
            }
        })
        .child(
            canvas(
                move |new_bounds, _, _| bounds.set(Some(new_bounds)),
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
        // Otherwise the editor would take the mouse and close the box.
        .on_mouse_move(move |_, _, cx| {
            editor
                .update(cx, |editor, _| {
                    editor.hover_state.closest_mouse_distance = Some(px(0.0));
                    editor.hover_state.hiding_delay_task = None;
                    editor.hover_state.hint_hover_task = None;
                })
                .ok();
            cx.stop_propagation()
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .children(fix.title.clone().map(Label::new))
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .children(fix.fix.as_ref().map(|available| {
                    let title = available.action.lsp_action.title().replace('\n', "");
                    Button::new("apply-hover-fix", title)
                        .label_size(LabelSize::Small)
                        .color(Color::Accent)
                        .key_binding(key(&ApplyHoverFix, &focus, cx))
                        .on_click(cx.listener(|editor, _, window, cx| {
                            editor.apply_hover_fix(&ApplyHoverFix, window, cx)
                        }))
                }))
                .child(
                    Button::new("hover-more-actions", "More actions…")
                        .label_size(LabelSize::Small)
                        .color(Color::Accent)
                        .key_binding(key(&show_actions, &focus, cx))
                        .on_click(cx.listener(|editor, _, window, cx| {
                            editor.show_hovered_actions(window, cx)
                        })),
                ),
        )
        .into_any_element()
}

impl Editor {
    /// Applies the fix in the hover box, or else the first one at the cursor.
    pub(crate) fn apply_hover_fix(
        &mut self,
        _: &ApplyHoverFix,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hovered = self
            .hover_state
            .fix
            .as_ref()
            .and_then(|hovered| Some((hovered.buffer.clone(), hovered.fix.clone()?)));
        let Some((buffer, available)) = hovered.or_else(|| self.first_fix_at_cursor()) else {
            cx.propagate();
            return;
        };
        let Some(workspace) = self.workspace().filter(|_| !self.read_only(cx)) else {
            return;
        };
        hide_hover(self, cx);
        let AvailableCodeAction { action, provider } = available;
        let title = action.lsp_action.title().to_string();
        let applied = provider.apply_code_action(buffer, action, true, window, cx);
        let workspace = workspace.downgrade();
        cx.spawn_in(window, async move |editor, cx| {
            let transaction = applied.await?;
            Self::open_project_transaction(&editor, workspace, transaction, title, cx).await
        })
        .detach_and_log_err(cx);
    }

    /// Opens the code action menu for what the mouse is on.
    pub(crate) fn show_hovered_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hovered) = self.hover_state.fix.clone() else {
            return;
        };
        hide_hover(self, cx);
        window.focus(&self.focus_handle.clone(), cx);
        let at = hovered.range.start;
        self.change_selections(Default::default(), window, cx, |selections| {
            selections.select_anchor_ranges([at..at])
        });
        let toggle = ToggleCodeActions {
            deployed_from: None,
            quick_launch: false,
        };
        self.toggle_code_actions(&toggle, window, cx);
    }
}
