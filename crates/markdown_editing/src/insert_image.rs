//! PhpStorm's Insert Image dialog (⌘U), and links to the files that are
//! dropped on a Markdown editor.

use std::{
    any::Any,
    path::{Path, PathBuf},
    rc::Rc,
};

use editor::{Anchor, Editor, ToOffset as _};
use gpui::{
    App, Context, DismissEvent, Entity, EventEmitter, ExternalPaths, FocusHandle, Focusable,
    PathPromptOptions, Render, WeakEntity, Window,
};
use ui::{Checkbox, Modal, ModalHeader, Section, Tooltip, prelude::*};
use ui_input::InputField;
use util::ResultExt as _;
use vega_dialog::dialog;
use workspace::{DraggedSelection, ModalView};

use crate::{
    apply,
    link_targets::{decode, encode, is_markdown},
    markdown_text,
    moved_files::relative,
    text_edits::{self, Replacement},
};

const IMAGE_EXTENSIONS: [&str; 11] = [
    "png", "jpg", "jpeg", "gif", "svg", "webp", "bmp", "ico", "avif", "tif", "tiff",
];

fn is_image(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, extension)| {
        IMAGE_EXTENSIONS
            .iter()
            .any(|image| image.eq_ignore_ascii_case(extension))
    })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Image {
    /// As typed: with or without `%20` for spaces.
    path: String,
    width: String,
    height: String,
    alt: String,
    title: String,
    as_html: bool,
}

impl Image {
    /// Markdown has no way to write a size.
    fn needs_html(&self) -> bool {
        !self.width.is_empty() || !self.height.is_empty()
    }

    fn to_source(&self) -> String {
        let address = if text_edits::is_url(&self.path) {
            self.path.clone()
        } else {
            encode(&decode(&self.path))
        };
        if !self.as_html && !self.needs_html() {
            let title = if self.title.is_empty() {
                String::new()
            } else {
                format!(
                    " \"{}\"",
                    self.title.replace('\\', "\\\\").replace('"', "\\\"")
                )
            };
            return format!("![{}]({address}{title})", escape_label(&self.alt));
        }
        let mut html = format!(
            "<img src=\"{}\" alt=\"{}\"",
            escape_attribute(&address),
            escape_attribute(&self.alt)
        );
        for (name, value) in [
            ("title", &self.title),
            ("width", &self.width),
            ("height", &self.height),
        ] {
            if !value.is_empty() {
                html.push_str(&format!(" {name}=\"{}\"", escape_attribute(value)));
            }
        }
        html.push_str("/>");
        html
    }
}

fn escape_label(label: &str) -> String {
    label
        .replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]")
}

fn escape_attribute(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Why `size` can't be a width or a height, if it can't.
fn size_problem(size: &str) -> Option<&'static str> {
    let number = size.strip_suffix('%').unwrap_or(size);
    let is_number = !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit());
    (!size.is_empty() && !is_number).then_some("Pixels or %, such as 200 or 50%.")
}

/// How a file in `directory` refers to `path`, both absolute.
pub(crate) fn path_from(directory: Option<&Path>, path: &Path) -> String {
    let unix = |path: &Path| path.to_string_lossy().replace('\\', "/");
    match directory {
        Some(directory) => relative(
            unix(directory).trim_start_matches('/'),
            unix(path).trim_start_matches('/'),
        ),
        None => unix(path),
    }
}

/// The folder of the edited file, on the machine the project is on.
pub(crate) fn directory(editor: &Editor, cx: &App) -> Option<PathBuf> {
    let buffer = editor.buffer().read(cx).as_singleton()?;
    let file = project::File::from_dyn(buffer.read(cx).file())?;
    let path = file.worktree.read(cx).absolutize(&file.path);
    path.parent().map(Path::to_path_buf)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Opens the dialog; the selected text becomes the alt text.
pub(crate) fn insert_image(
    editor: &mut Editor,
    window: &mut Window,
    cx: &mut Context<Editor>,
) -> bool {
    let Some(markdown) = markdown_text(editor, cx) else {
        return false;
    };
    let Some(workspace) = editor.workspace() else {
        return false;
    };
    let alt = markdown
        .selections
        .first()
        .map(|selection| markdown.text[selection.clone()].to_string())
        .filter(|selected| !selected.contains('\n'))
        .unwrap_or_default();
    let directory = directory(editor, cx);
    let can_browse = editor
        .project()
        .is_none_or(|project| project.read(cx).is_local());
    let editor = cx.weak_entity();
    window.defer(cx, move |window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.toggle_modal(window, cx, |window, cx| {
                InsertImageModal::new(editor, directory, can_browse, &alt, window, cx)
            })
        })
    });
    true
}

struct InsertImageModal {
    editor: WeakEntity<Editor>,
    directory: Option<PathBuf>,
    can_browse: bool,
    path: Entity<InputField>,
    width: Entity<InputField>,
    height: Entity<InputField>,
    alt: Entity<InputField>,
    title: Entity<InputField>,
    as_html: bool,
}

impl InsertImageModal {
    fn new(
        editor: WeakEntity<Editor>,
        directory: Option<PathBuf>,
        can_browse: bool,
        alt: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut field = |label: &'static str, placeholder: &str, index: isize| {
            cx.new(|cx| {
                InputField::new(window, cx, placeholder)
                    .label(label)
                    .label_min_width(rems(4.))
                    .tab_index(index)
            })
        };
        let path = field("Path", "Path or web address of the image", 1);
        let width = field("Width", "Automatic width", 2);
        let height = field("Height", "Automatic height", 3);
        let alt_field = field("Alternate text", "Shown when the image can't be", 4);
        let title = field("Title", "Shown when the mouse is over the image", 5);
        alt_field.update(cx, |field, cx| field.set_text(alt, window, cx));
        Self {
            editor,
            directory,
            can_browse,
            path,
            width,
            height,
            alt: alt_field,
            title,
            as_html: false,
        }
    }

    fn image(&self, cx: &App) -> Image {
        let text = |field: &Entity<InputField>| field.read(cx).text(cx).trim().to_string();
        Image {
            path: text(&self.path),
            width: text(&self.width),
            height: text(&self.height),
            alt: text(&self.alt),
            title: text(&self.title),
            as_html: self.as_html,
        }
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Select".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = paths.await??.and_then(|paths| paths.into_iter().next()) else {
                return anyhow::Ok(());
            };
            this.update_in(cx, |this, window, cx| {
                let shown = path_from(this.directory.as_deref(), &path);
                this.path.update(cx, |field, cx| {
                    field.set_text(&shown, window, cx);
                    field.set_error(None::<SharedString>, cx);
                });
                if this.alt.read(cx).is_empty(cx) {
                    let name = file_stem(&path);
                    this.alt
                        .update(cx, |field, cx| field.set_text(&name, window, cx));
                }
                let focus = this.path.focus_handle(cx);
                window.focus(&focus, cx);
            })
        })
        .detach_and_log_err(cx);
    }

    fn confirm(&mut self, _: &menu::Confirm, window: &mut Window, cx: &mut Context<Self>) {
        let image = self.image(cx);
        let problems = [
            (&self.path, image.path.is_empty().then_some("Enter a path.")),
            (&self.width, size_problem(&image.width)),
            (&self.height, size_problem(&image.height)),
        ];
        let mut is_valid = true;
        for (field, problem) in problems {
            is_valid &= problem.is_none();
            field.update(cx, |field, cx| field.set_error(problem, cx));
        }
        if !is_valid {
            return;
        }
        self.editor
            .update(cx, |editor, cx| {
                let Some(markdown) = markdown_text(editor, cx) else {
                    return;
                };
                let text = image.to_source();
                let range = markdown.selections.first().cloned().unwrap_or(0..0);
                let replacement = Replacement {
                    range,
                    selection: text.len()..text.len(),
                    text,
                };
                apply(editor, vec![replacement], window, cx);
            })
            .log_err();
        cx.emit(DismissEvent);
    }
}

impl Focusable for InsertImageModal {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.path.focus_handle(cx)
    }
}

impl EventEmitter<DismissEvent> for InsertImageModal {}
impl ModalView for InsertImageModal {}

impl Render for InsertImageModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.path.focus_handle(cx);
        let needs_html = self.image(cx).needs_html();
        let as_html = self.as_html || needs_html;
        let checkbox = Checkbox::new("insert-image-html", as_html.into())
            .label("Convert to HTML")
            .disabled(needs_html)
            .on_click(cx.listener(|this, state: &ToggleState, _, cx| {
                this.as_html = state.selected();
                cx.notify();
            }));
        let checkbox = if needs_html {
            checkbox.tooltip(Tooltip::text("Only HTML can set the size of an image"))
        } else {
            checkbox
        };
        v_flex()
            .key_context("MarkdownInsertImage")
            .w(rems(32.))
            .elevation_3(cx)
            .tab_group()
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(|_, _: &menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .on_action(|_: &menu::SelectNext, window, cx| window.focus_next(cx))
            .on_action(|_: &menu::SelectPrevious, window, cx| window.focus_prev(cx))
            .child(
                Modal::new("markdown-insert-image", None)
                    .header(ModalHeader::new().headline("Insert Image"))
                    .section(
                        Section::new().child(
                            v_flex()
                                .gap_3()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_end()
                                        .child(div().flex_1().min_w_0().child(self.path.clone()))
                                        .when(self.can_browse, |row| {
                                            row.child(
                                                dialog::secondary_button(
                                                    "insert-image-browse",
                                                    "Browse…",
                                                    cx,
                                                )
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.browse(window, cx)
                                                })),
                                            )
                                        }),
                                )
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_start()
                                        .child(div().flex_1().min_w_0().child(self.width.clone()))
                                        .child(div().flex_1().min_w_0().child(self.height.clone())),
                                )
                                .child(self.alt.clone())
                                .child(self.title.clone())
                                .child(checkbox),
                        ),
                    )
                    .footer(dialog::footer(
                        dialog::cancel_button("insert-image-cancel", &focus, cx)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
                        dialog::primary_button("insert-image-ok", "Insert", &focus, cx).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.confirm(&menu::Confirm, window, cx)
                            }),
                        ),
                    )),
            )
    }
}

/// What is written for `paths` dropped on a line, `alone` when it is empty.
fn dropped_links(directory: Option<&Path>, paths: &[PathBuf], alone: bool) -> String {
    let links: Vec<String> = paths
        .iter()
        .map(|path| {
            let address = encode(&path_from(directory, path));
            let name = file_name(path);
            if is_image(&name) {
                format!("![{}]({address})", escape_label(&file_stem(path)))
            } else {
                format!("[{}]({address})", escape_label(&name))
            }
        })
        .collect();
    links.join(if alone { "\n" } else { " " })
}

fn dropped_paths(editor: &Editor, dropped: &dyn Any, cx: &App) -> Vec<PathBuf> {
    if let Some(external) = dropped.downcast_ref::<ExternalPaths>() {
        return external.paths().to_vec();
    }
    let (Some(selection), Some(project)) =
        (dropped.downcast_ref::<DraggedSelection>(), editor.project())
    else {
        return Vec::new();
    };
    let project = project.read(cx);
    selection
        .items()
        .filter_map(|item| project.path_for_entry(item.entry_id, cx))
        .filter_map(|path| project.absolute_path(&path, cx))
        .collect()
}

/// Makes files dropped on the text links to them. Dropped on the tabs or near
/// an edge, they open as in any other editor.
pub(crate) fn accept_drops(editor: &mut Editor, cx: &mut Context<Editor>) {
    let handle = cx.weak_entity();
    editor.set_drop_handler(Rc::new(move |editor, dropped, position, window, cx| {
        let accepts = !editor.read_only(cx)
            && editor
                .buffer()
                .read(cx)
                .as_singleton()
                .is_some_and(|buffer| is_markdown(&buffer, cx));
        if !accepts {
            return false;
        }
        let paths = dropped_paths(editor, dropped, cx);
        if paths.is_empty() {
            return false;
        }
        let handle = handle.clone();
        window.defer(cx, move |window, cx| {
            handle
                .update(cx, |editor, cx| {
                    insert_dropped(editor, &paths, position, window, cx)
                })
                .log_err();
        });
        true
    }));
}

fn insert_dropped(
    editor: &mut Editor,
    paths: &[PathBuf],
    position: Anchor,
    window: &mut Window,
    cx: &mut Context<Editor>,
) {
    let Some(markdown) = markdown_text(editor, cx) else {
        return;
    };
    let offset = position.to_offset(&editor.buffer().read(cx).snapshot(cx)).0;
    let line = crate::structure_edits::line_range(&markdown.text, offset);
    let alone = markdown.text[line].trim().is_empty();
    let text = dropped_links(directory(editor, cx).as_deref(), paths, alone);
    let replacement = Replacement {
        range: offset..offset,
        selection: text.len()..text.len(),
        text,
    };
    apply(editor, vec![replacement], window, cx);
    let focus = editor.focus_handle(cx);
    window.focus(&focus, cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use editor::MultiBufferOffset;
    use gpui::{TestAppContext, VisualTestContext};
    use language::{Language, LanguageConfig};
    use project::Project;
    use serde_json::json;
    use std::sync::Arc;
    use util::path;
    use workspace::{AppState, Workspace};

    async fn open_guide(
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, Entity<Editor>, &mut VisualTestContext) {
        cx.update(|cx| {
            let app_state = AppState::test(cx);
            theme_settings::init(theme::LoadThemes::JustBase, cx);
            editor::init(cx);
            workspace::init(app_state, cx);
            crate::init(cx);
        });
        let fs = fs::FakeFs::new(cx.executor());
        fs.insert_tree(
            path!("/root"),
            json!({ "docs": { "guide.md": "see  here" }, "pics": { "my a.png": "" } }),
        )
        .await;
        let project = Project::test(fs, [path!("/root").as_ref()], cx).await;
        let buffer = project
            .update(cx, |project, cx| {
                project.open_local_buffer(path!("/root/docs/guide.md"), cx)
            })
            .await
            .unwrap();
        buffer.update(cx, |buffer, cx| {
            let config = LanguageConfig {
                name: "Markdown".into(),
                ..Default::default()
            };
            buffer.set_language(Some(Arc::new(Language::new(config, None))), cx);
        });
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
        let editor = workspace.update_in(cx, |workspace, window, cx| {
            let editor = cx.new(|cx| Editor::for_buffer(buffer, Some(project.clone()), window, cx));
            workspace.add_item_to_active_pane(Box::new(editor.clone()), None, true, window, cx);
            editor
        });
        cx.run_until_parked();
        (workspace, editor, cx)
    }

    #[gpui::test]
    async fn the_dialog_inserts_an_image(cx: &mut TestAppContext) {
        let (workspace, editor, cx) = open_guide(cx).await;
        assert!(editor.update_in(cx, insert_image));
        cx.run_until_parked();
        let modal = workspace
            .read_with(cx, |workspace, cx| {
                workspace.active_modal::<InsertImageModal>(cx)
            })
            .unwrap();
        modal.update_in(cx, |modal, window, cx| {
            modal.confirm(&menu::Confirm, window, cx)
        });
        assert_eq!(
            editor.read_with(cx, |editor, cx| editor.text(cx)),
            "see  here"
        );
        modal.update_in(cx, |modal, window, cx| {
            for (field, text) in [(&modal.path, "a.png"), (&modal.width, "20")] {
                field.update(cx, |field, cx| field.set_text(text, window, cx));
            }
            modal.confirm(&menu::Confirm, window, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            editor.read_with(cx, |editor, cx| editor.text(cx)),
            "<img src=\"a.png\" alt=\"\" width=\"20\"/>see  here"
        );
        assert!(workspace.read_with(cx, |workspace, cx| {
            workspace.active_modal::<InsertImageModal>(cx).is_none()
        }));
    }

    #[gpui::test]
    async fn dropped_files_become_links_where_they_are_dropped(cx: &mut TestAppContext) {
        let (_, editor, cx) = open_guide(cx).await;
        editor.update_in(cx, |editor, window, cx| {
            let position = editor
                .buffer()
                .read(cx)
                .snapshot(cx)
                .anchor_after(MultiBufferOffset(4));
            let paths = [PathBuf::from(path!("/root/pics/my a.png"))];
            insert_dropped(editor, &paths, position, window, cx);
        });
        assert_eq!(
            editor.read_with(cx, |editor, cx| editor.text(cx)),
            "see ![my a](../pics/my%20a.png) here"
        );
    }

    fn image(path: &str) -> Image {
        Image {
            path: path.into(),
            alt: "A [b] \"c\"".into(),
            ..Default::default()
        }
    }

    #[test]
    fn writes_markdown_or_html() {
        let mut picture = image("my pics/a (1).png");
        assert_eq!(
            picture.to_source(),
            "![A \\[b\\] \"c\"](my%20pics/a%20%281%29.png)"
        );
        picture.title = "The \"best\"".into();
        assert!(
            picture
                .to_source()
                .ends_with("%281%29.png \"The \\\"best\\\"\")")
        );
        picture.width = "50%".into();
        assert_eq!(
            picture.to_source(),
            "<img src=\"my%20pics/a%20%281%29.png\" alt=\"A [b] &quot;c&quot;\" \
             title=\"The &quot;best&quot;\" width=\"50%\"/>"
        );
        // An address that is escaped already stays as it is.
        assert!(image("a%20b.png").to_source().ends_with("(a%20b.png)"));
        assert!(
            image("https://a.b/c%2Fd?e=1&f")
                .to_source()
                .ends_with("(https://a.b/c%2Fd?e=1&f)")
        );
    }

    #[test]
    fn sizes() {
        for fine in ["", "20", "50%"] {
            assert_eq!(size_problem(fine), None, "{fine}");
        }
        for wrong in ["a", "%", "20px", "-1"] {
            assert!(size_problem(wrong).is_some(), "{wrong}");
        }
    }

    #[test]
    fn links_to_dropped_files() {
        let paths = [
            PathBuf::from("/p/docs/My pic.PNG"),
            PathBuf::from("/p/src/a.rs"),
        ];
        assert_eq!(
            dropped_links(Some(Path::new("/p/docs")), &paths, true),
            "![My pic](My%20pic.PNG)\n[a.rs](../src/a.rs)"
        );
        assert_eq!(
            dropped_links(None, &paths[1..], false),
            "[a.rs](/p/src/a.rs)"
        );
    }
}
