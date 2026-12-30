//! The Live Templates window, like PhpStorm's Settings › Live Templates.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use editor::{Editor, EditorEvent};
use fs::Fs;
use futures::StreamExt as _;
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, PromptLevel, Render, Size,
    TitlebarOptions, UniformListScrollHandle, Window, WindowBounds, WindowKind, WindowOptions,
    point, px, uniform_list,
};
use platform_title_bar::PlatformTitleBar;
use release_channel::ReleaseChannel;
use settings::Settings as _;
use ui::{Checkbox, Tooltip, prelude::*};
use ui_input::InputField;
use util::ResultExt as _;
use vega_dialog::dialog;
use workspace::WorkspaceSettings;

use crate::templates::{
    Applies, Template, TemplateStore, blanks, built_in, newest_templates_folder, parse_templates,
};

const DEFAULT_SIZE: Size<Pixels> = Size {
    width: px(960.),
    height: px(640.),
};
const MIN_SIZE: Size<Pixels> = Size {
    width: px(760.),
    height: px(480.),
};
const LIST_WIDTH: Pixels = px(330.);

pub fn open(cx: &mut App) {
    let existing = cx
        .windows()
        .into_iter()
        .find_map(|window| window.downcast::<TemplatesWindow>());
    if let Some(existing) = existing
        && existing
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    cx.defer(|cx| {
        let display_id = cx.active_display().map(|display| display.id());
        let window_decorations = match WorkspaceSettings::get_global(cx).window_decorations {
            settings::WindowDecorations::Server => gpui::WindowDecorations::Server,
            settings::WindowDecorations::Client => gpui::WindowDecorations::Client,
        };
        cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("VEGA — Live Templates".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(12.), px(12.))),
                }),
                focus: true,
                show: true,
                is_movable: true,
                is_resizable: true,
                is_minimizable: true,
                kind: WindowKind::Normal,
                window_background: cx.theme().window_background_appearance(),
                app_id: Some(ReleaseChannel::global(cx).app_id().to_owned()),
                window_decorations: Some(window_decorations),
                window_min_size: Some(MIN_SIZE),
                window_bounds: Some(WindowBounds::centered(display_id, DEFAULT_SIZE, cx)),
                display_id,
                ..Default::default()
            },
            |window, cx| cx.new(|cx| TemplatesWindow::new(window, cx)),
        )
        .detach_and_log_err(cx);
    });
}

#[derive(Clone, Copy)]
enum Row {
    /// The group of the template with this index.
    Group(usize),
    Template(usize),
}

pub(crate) struct TemplatesWindow {
    store: Entity<TemplateStore>,
    pub(crate) draft: Vec<Template>,
    saved: Arc<Vec<Template>>,
    pub(crate) selected: Option<usize>,
    abbreviation: Entity<InputField>,
    description: Entity<InputField>,
    group: Entity<InputField>,
    pub(crate) text: Entity<Editor>,
    /// While the fields are filled in, not typed in.
    is_filling: bool,
    message: Option<(SharedString, Color)>,
    title_bar: Option<Entity<PlatformTitleBar>>,
    scroll_handle: UniformListScrollHandle,
    focus_handle: FocusHandle,
}

impl TemplatesWindow {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = TemplateStore::global(cx);
        let saved = store.read(cx).templates();
        let mut field = |label: &'static str, placeholder: &str, cx: &mut Context<Self>| {
            let input = cx.new(|cx| InputField::new(window, cx, placeholder).label(label));
            let editor = input.read(cx).editor().clone();
            let this = cx.weak_entity();
            editor
                .subscribe(
                    Box::new(move |event, _, cx| {
                        if matches!(event, ui_input::ErasedEditorEvent::BufferEdited) {
                            this.update(cx, |this, cx| this.read_fields(cx)).ok();
                        }
                    }),
                    window,
                    cx,
                )
                .detach();
            input
        };
        let abbreviation = field("Abbreviation", "fore", cx);
        let description = field("Description", "What it writes", cx);
        let group = field("Group", "PHP", cx);
        let text = cx.new(|cx| {
            let mut editor = Editor::multi_line(window, cx);
            editor.set_show_gutter(false, cx);
            editor
        });
        cx.subscribe(&text, |this, _, event: &EditorEvent, cx| {
            if matches!(event, EditorEvent::BufferEdited) {
                this.read_fields(cx);
            }
        })
        .detach();
        // The file can change outside of the window, or still be loading.
        cx.observe_in(&store, window, |this, store, window, cx| {
            let templates = store.read(cx).templates();
            if *this.saved == this.draft && templates != this.saved {
                this.draft = templates.to_vec();
                this.saved = templates;
                let first = (!this.draft.is_empty()).then_some(0);
                this.select(first, window, cx);
            }
            cx.notify();
        })
        .detach();
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let mut this = Self {
            store,
            draft: saved.to_vec(),
            saved,
            selected: None,
            abbreviation,
            description,
            group,
            text,
            is_filling: false,
            message: None,
            title_bar: (!cfg!(target_os = "macos"))
                .then(|| cx.new(|cx| PlatformTitleBar::new("live-templates-title-bar", cx))),
            scroll_handle: UniformListScrollHandle::new(),
            focus_handle,
        };
        let first = (!this.draft.is_empty()).then_some(0);
        this.select(first, window, cx);
        this
    }

    pub(crate) fn select(
        &mut self,
        selected: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected = selected;
        let (abbreviation, description, group, text) = selected
            .and_then(|ix| self.draft.get(ix))
            .map(|template| {
                (
                    template.abbreviation.clone(),
                    template.description.clone(),
                    template.group.clone(),
                    template.text.clone(),
                )
            })
            .unwrap_or_default();
        self.is_filling = true;
        for (input, value) in [
            (&self.abbreviation, abbreviation),
            (&self.description, description),
            (&self.group, group),
        ] {
            input.update(cx, |input, cx| input.set_text(&value, window, cx));
        }
        self.text
            .update(cx, |editor, cx| editor.set_text(text, window, cx));
        // The editors tell of it after this.
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            this.update(cx, |this, _| this.is_filling = false).ok();
        });
        cx.notify();
    }

    fn read_fields(&mut self, cx: &mut Context<Self>) {
        if self.is_filling {
            return;
        }
        let abbreviation = self.abbreviation.read(cx).text(cx).trim().to_string();
        let description = self.description.read(cx).text(cx);
        let group = self.group.read(cx).text(cx).trim().to_string();
        let text = self.text.read(cx).text(cx);
        if let Some(template) = self.selected.and_then(|ix| self.draft.get_mut(ix)) {
            template.abbreviation = abbreviation;
            template.description = description;
            template.group = group;
            template.text = text;
            self.message = None;
            cx.notify();
        }
    }

    pub(crate) fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (group, applies) = self
            .selected
            .and_then(|ix| self.draft.get(ix))
            .map(|template| (template.group.clone(), template.applies.clone()))
            .unwrap_or_else(|| ("PHP".into(), vec![Applies::Php]));
        self.draft.push(Template {
            group,
            abbreviation: String::new(),
            description: String::new(),
            text: String::new(),
            applies,
            variables: Default::default(),
            enabled: true,
        });
        self.select(Some(self.draft.len() - 1), window, cx);
        window.focus(&self.abbreviation.focus_handle(cx), cx);
        self.show_selected();
    }

    fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.selected.filter(|ix| *ix < self.draft.len()) else {
            return;
        };
        self.draft.remove(ix);
        let next = (!self.draft.is_empty()).then(|| ix.min(self.draft.len() - 1));
        self.select(next, window, cx);
    }

    /// Those that come with VEGA as they were; the user's own stay.
    fn restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.draft
            .retain(|template| !built_in().iter().any(|own| own.key() == template.key()));
        self.draft.extend(built_in().iter().cloned());
        self.select(Some(0), window, cx);
        self.message = Some((
            "VEGA's own templates are as they were. Press OK to save.".into(),
            Color::Muted,
        ));
    }

    fn import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fs = <dyn Fs>::global(cx);
        cx.spawn_in(window, async move |this, cx| {
            let imported = cx
                .background_spawn(async move { read_phpstorm(fs).await })
                .await;
            this.update_in(cx, |this, window, cx| {
                match imported {
                    Ok(imported) => this.take(imported, window, cx),
                    Err(error) => {
                        this.message = Some((error.to_string().into(), Color::Error));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn take(&mut self, imported: Vec<Template>, window: &mut Window, cx: &mut Context<Self>) {
        let all = imported.len();
        let new: Vec<Template> = imported
            .into_iter()
            .filter(|template| !self.draft.iter().any(|have| have.key() == template.key()))
            .collect();
        let count = new.len();
        let first = self.draft.len();
        self.draft.extend(new);
        if count > 0 {
            self.select(Some(first), window, cx);
            self.show_selected();
        }
        let text = match (count, all - count) {
            (0, _) => "Nothing new in PhpStorm.".to_string(),
            (count, 0) => format!("{count} from PhpStorm. Look through them, then press OK."),
            (count, had) => format!(
                "{count} from PhpStorm, {had} were here already. Look through them, then press OK."
            ),
        };
        self.message = Some((text.into(), Color::Muted));
    }

    /// Why the draft can't be saved, and the template that is wrong.
    fn problem(&self) -> Option<(usize, String)> {
        for (ix, template) in self.draft.iter().enumerate() {
            let name = &template.abbreviation;
            if name.is_empty() {
                return Some((ix, "A template needs an abbreviation.".into()));
            }
            if !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                return Some((
                    ix,
                    format!("“{name}”: only letters, numbers and _ can be expanded."),
                ));
            }
            if template.text.trim().is_empty() {
                return Some((ix, format!("“{name}” has no text.")));
            }
            if template.applies.is_empty() {
                return Some((ix, format!("“{name}”: choose where it applies.")));
            }
            let is_double = self.draft[..ix]
                .iter()
                .any(|other| other.key() == template.key());
            if is_double {
                return Some((ix, format!("“{name}” is in {} twice.", template.group)));
            }
        }
        None
    }

    pub(crate) fn apply(&mut self, close: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.read_fields(cx);
        if let Some((ix, problem)) = self.problem() {
            self.select(Some(ix), window, cx);
            self.show_selected();
            self.message = Some((problem.into(), Color::Error));
            cx.notify();
            return;
        }
        if *self.saved == self.draft {
            if close {
                window.remove_window();
            }
            return;
        }
        let draft = self.draft.clone();
        let saving = self
            .store
            .update(cx, |store, cx| store.save(draft.clone(), cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = saving.await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(()) => {
                        this.saved = Arc::new(draft);
                        this.message = Some(("Saved.".into(), Color::Muted));
                        if close {
                            window.remove_window();
                        }
                    }
                    Err(error) => {
                        this.message = Some((format!("Not saved: {error}").into(), Color::Error));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.read_fields(cx);
        if *self.saved == self.draft {
            window.remove_window();
            return;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            "Close without saving?",
            Some("Your changes to the Live Templates will be lost."),
            &["Close", "Keep Editing"],
            cx,
        );
        cx.spawn_in(window, async move |_, cx| {
            if answer.await == Ok(0) {
                cx.update(|window, _| window.remove_window()).ok();
            }
        })
        .detach();
    }

    fn rows(&self) -> Vec<Row> {
        let mut order: Vec<usize> = (0..self.draft.len()).collect();
        order.sort_by_key(|ix| {
            let template = &self.draft[*ix];
            (
                template.group.to_lowercase(),
                // A new one is at the top of its group.
                template.abbreviation.to_lowercase(),
                *ix,
            )
        });
        let mut rows = Vec::with_capacity(order.len() + 8);
        let mut group = None;
        for ix in order {
            let name = self.draft[ix].group.to_lowercase();
            if group.as_ref() != Some(&name) {
                rows.push(Row::Group(ix));
                group = Some(name);
            }
            rows.push(Row::Template(ix));
        }
        rows
    }

    fn show_selected(&self) {
        let at = self
            .rows()
            .iter()
            .position(|row| matches!(row, Row::Template(ix) if Some(*ix) == self.selected));
        if let Some(at) = at {
            self.scroll_handle
                .scroll_to_item(at, gpui::ScrollStrategy::Center);
        }
    }

    fn render_row(&self, row: Row, cx: &mut Context<Self>) -> AnyElement {
        match row {
            Row::Group(ix) => h_flex()
                .h(px(26.))
                .px_2()
                .child(
                    Label::new(self.draft[ix].group.clone())
                        .size(LabelSize::Small)
                        .weight(gpui::FontWeight::SEMIBOLD)
                        .color(Color::Muted)
                        .truncate(),
                )
                .into_any_element(),
            Row::Template(ix) => {
                let template = &self.draft[ix];
                let is_selected = self.selected == Some(ix);
                let name = if template.abbreviation.is_empty() {
                    "New template".to_string()
                } else {
                    template.abbreviation.clone()
                };
                h_flex()
                    .id(("live-template", ix))
                    .h(px(26.))
                    .w_full()
                    .px_2()
                    .gap_2()
                    .overflow_hidden()
                    .cursor_pointer()
                    .when(is_selected, |row| {
                        row.bg(cx.theme().colors().element_selected)
                    })
                    .child(
                        Checkbox::new(("live-template-on", ix), template.enabled.into()).on_click(
                            cx.listener(move |this, state: &ToggleState, _, cx| {
                                cx.stop_propagation();
                                if let Some(template) = this.draft.get_mut(ix) {
                                    template.enabled = *state == ToggleState::Selected;
                                }
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .child(Label::new(name).color(if template.enabled {
                                Color::Default
                            } else {
                                Color::Disabled
                            })),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Label::new(template.description.clone())
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                                .truncate(),
                        ),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.read_fields(cx);
                        this.select(Some(ix), window, cx);
                    }))
                    .into_any_element()
            }
        }
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors();
        let (border, background) = (colors.border_variant, colors.panel_background);
        let count = self.rows().len();
        v_flex()
            .w(LIST_WIDTH)
            .flex_none()
            .h_full()
            .border_r_1()
            .border_color(border)
            .bg(background)
            .child(
                h_flex()
                    .px_1()
                    .py_0p5()
                    .gap_0p5()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        IconButton::new("template-add", IconName::Plus)
                            .icon_size(IconSize::Small)
                            .tooltip(Tooltip::text("New template"))
                            .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                    )
                    .child(
                        IconButton::new("template-remove", IconName::Dash)
                            .icon_size(IconSize::Small)
                            .disabled(self.selected.is_none())
                            .tooltip(Tooltip::text("Remove"))
                            .on_click(cx.listener(|this, _, window, cx| this.remove(window, cx))),
                    )
                    .child(
                        IconButton::new("template-restore", IconName::Undo)
                            .icon_size(IconSize::Small)
                            .tooltip(Tooltip::text("Reset VEGA's own templates"))
                            .on_click(cx.listener(|this, _, window, cx| this.restore(window, cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        dialog::secondary_button("template-import", "Import from PhpStorm", cx)
                            .on_click(cx.listener(|this, _, window, cx| this.import(window, cx))),
                    ),
            )
            .child(
                uniform_list(
                    "live-templates",
                    count,
                    cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                        let rows = this.rows();
                        range
                            .filter_map(|at| rows.get(at).copied())
                            .map(|row| this.render_row(row, cx))
                            .collect()
                    }),
                )
                .flex_1()
                .min_h_0()
                .w_full()
                .py_1()
                .track_scroll(&self.scroll_handle),
            )
    }

    fn render_form(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(template) = self.selected.and_then(|ix| self.draft.get(ix)) else {
            return div()
                .flex_1()
                .p_6()
                .child(Label::new("Choose a template, or add one with +.").color(Color::Muted))
                .into_any_element();
        };
        let colors = cx.theme().colors();
        let blanks = blanks(&template.text);
        let hint = if blanks.is_empty() {
            "Write $NAME$ for a blank to fill in, and $END$ where the cursor should end."
                .to_string()
        } else {
            format!("Tab goes through: {}", blanks.join(", "))
        };
        let applies = Applies::ALL.into_iter().enumerate().map(|(ix, place)| {
            let is_on = template.applies.contains(&place);
            Checkbox::new(("template-applies", ix), is_on.into())
                .label(place.title())
                .on_click(cx.listener(move |this, state: &ToggleState, _, cx| {
                    if let Some(template) = this.selected.and_then(|ix| this.draft.get_mut(ix)) {
                        template.applies.retain(|have| *have != place);
                        if *state == ToggleState::Selected {
                            template.applies.push(place);
                        }
                        this.message = None;
                        cx.notify();
                    }
                }))
        });
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .p_4()
            .gap_3()
            .child(
                h_flex()
                    .w_full()
                    .gap_3()
                    .items_start()
                    .child(div().flex_1().min_w_0().child(self.abbreviation.clone()))
                    .child(div().flex_1().min_w_0().child(self.group.clone())),
            )
            .child(self.description.clone())
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_1()
                    .child(Label::new("Code").size(LabelSize::Small))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .p_2()
                            .rounded_md()
                            .border_1()
                            .border_color(colors.border)
                            .bg(colors.editor_background)
                            .overflow_hidden()
                            .child(self.text.clone()),
                    )
                    .child(
                        Label::new(hint)
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                            .truncate(),
                    ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(Label::new("Offered in").size(LabelSize::Small))
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .gap_x_4()
                            .gap_y_1()
                            .children(applies),
                    ),
            )
            .into_any_element()
    }
}

/// Every `templates/*.xml` of the newest PhpStorm.
async fn read_phpstorm(fs: Arc<dyn Fs>) -> Result<Vec<Template>> {
    let folder = newest_templates_folder(fs.clone())
        .await
        .context("No Live Templates of your own were found in PhpStorm.")?;
    let mut entries = fs.read_dir(&folder).await?;
    let mut files = Vec::new();
    while let Some(entry) = entries.next().await {
        if let Some(path) = entry.log_err()
            && path.extension().is_some_and(|extension| extension == "xml")
        {
            files.push(path);
        }
    }
    files.sort();
    let mut templates = Vec::new();
    for path in files {
        let text = fs.load(&path).await?;
        let read =
            parse_templates(&text).with_context(|| format!("{} can't be read", path.display()))?;
        templates.extend(read);
    }
    Ok(templates)
}

impl Focusable for TemplatesWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TemplatesWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui_font = theme_settings::setup_ui_font(window, cx);
        let colors = cx.theme().colors();
        let (rule, panel_background, editor_background, text) = (
            colors.border_variant,
            colors.panel_background,
            colors.editor_background,
            colors.text,
        );
        let focus = self.focus_handle.clone();
        let message = self
            .store
            .read(cx)
            .error()
            .map(|error| (error, Color::Error))
            .or_else(|| self.message.clone());
        let content = v_flex()
            .size_full()
            .key_context("LiveTemplates")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &menu::Cancel, window, cx| this.cancel(window, cx)))
            .bg(panel_background)
            .child(
                h_flex()
                    .px_3()
                    .border_b_1()
                    .border_color(rule)
                    .map(|header| {
                        if cfg!(target_os = "macos") {
                            header.h(px(38.)).justify_center()
                        } else {
                            header.py_2()
                        }
                    })
                    .child(Label::new("Live Templates").weight(gpui::FontWeight::SEMIBOLD)),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_start()
                    .bg(editor_background)
                    .child(self.render_list(cx))
                    .child(self.render_form(cx)),
            )
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .border_t_1()
                    .border_color(rule)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when_some(message, |row, (text, color)| {
                                row.child(Label::new(text).color(color).truncate())
                            }),
                    )
                    .child(
                        dialog::cancel_button("templates-cancel", &focus, cx)
                            .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx))),
                    )
                    .child(
                        dialog::secondary_button("templates-apply", "Apply", cx).on_click(
                            cx.listener(|this, _, window, cx| this.apply(false, window, cx)),
                        ),
                    )
                    .child(
                        dialog::primary_button("templates-ok", "OK", &focus, cx).on_click(
                            cx.listener(|this, _, window, cx| this.apply(true, window, cx)),
                        ),
                    ),
            );
        workspace::client_side_decorations(
            v_flex()
                .size_full()
                .font(ui_font)
                .text_color(text)
                .children(self.title_bar.clone())
                .child(content),
            window,
            cx,
        )
    }
}
