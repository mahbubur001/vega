//! VEGA: what the trust window (`security_modal.rs`) shows beyond upstream's:
//! which files in the project set something up (VEGA and VS Code settings,
//! tasks, debug configurations, dev containers), so nobody has to look for
//! them by hand, and the project's icon.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::Result;
use fs::Fs;
use futures::StreamExt as _;
use gpui::{AnyElement, App, Div, Global, Pixels, Role, Stateful};
use serde_json::Value;
use ui::{KeyBinding, Tooltip, prelude::*};
use util::rel_path::RelPath;
use worktree::Snapshot;

/// Larger files are listed, but not read.
const MAX_READ: u64 = 1024 * 1024;
const MAX_ROWS: usize = 5;

/// Draws a project's icon as the title bar does. Set by `vega_project_popup`,
/// which depends on this crate.
#[derive(Clone, Copy)]
pub struct ProjectIcon(pub fn(&str, &Path, bool, Pixels, &mut App) -> AnyElement);

impl Global for ProjectIcon {}

pub(crate) fn project_icon(name: &str, path: &Path, is_local: bool, cx: &mut App) -> AnyElement {
    match cx.try_global::<ProjectIcon>().copied() {
        Some(ProjectIcon(draw)) => draw(name, path, is_local, px(30.), cx),
        None => Icon::new(IconName::Folder)
            .color(Color::Muted)
            .into_any_element(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Finding {
    pub path: String,
    pub summary: String,
}

/// What is known so far about the files that set something up.
#[derive(Debug, Default)]
pub(crate) struct Scan {
    pub findings: Vec<Finding>,
    pub checking: bool,
    /// Something couldn't be read, or the files are on another computer: "none
    /// found" must not be claimed.
    pub incomplete: bool,
}

/// The files whose contents a restricted project isn't allowed to apply (see
/// `SettingsObserver` in `project_settings.rs`).
fn config_files() -> [&'static RelPath; 5] {
    [
        paths::local_settings_file_relative_path(),
        paths::local_tasks_file_relative_path(),
        paths::local_debug_file_relative_path(),
        paths::local_vscode_tasks_file_relative_path(),
        paths::local_vscode_launch_file_relative_path(),
    ]
}

/// The files directly in the project folder, read from disk: this doesn't
/// have to wait until the whole project is scanned.
pub(crate) async fn root_findings(fs: Arc<dyn Fs>, root: PathBuf) -> Result<Vec<Finding>> {
    let mut findings = Vec::new();
    for path in config_files() {
        findings.extend(inspect(fs.as_ref(), &root, path).await?);
    }
    let folder = root.join(".devcontainer");
    let mut containers = 0;
    if fs
        .metadata(&folder)
        .await?
        .is_some_and(|metadata| metadata.is_dir)
    {
        let mut entries = fs.read_dir(&folder).await?;
        while let Some(entry) = entries.next().await {
            let entry = entry?;
            let is_config = entry
                .file_name()
                .is_some_and(|name| name == "devcontainer.json");
            if is_config || fs.is_file(&entry.join("devcontainer.json")).await {
                containers += 1;
            }
        }
    }
    if containers > 0 {
        findings.push(Finding {
            path: ".devcontainer".into(),
            summary: count(containers, "dev container"),
        });
    }
    if fs
        .metadata(&root.join(".devcontainer.json"))
        .await?
        .is_some()
    {
        findings.push(Finding {
            path: ".devcontainer.json".into(),
            summary: count(1, "dev container"),
        });
    }
    Ok(findings)
}

/// The same files in subfolders, which VEGA applies too.
pub(crate) async fn nested_findings(
    fs: Arc<dyn Fs>,
    root: PathBuf,
    snapshot: Snapshot,
) -> Result<Vec<Finding>> {
    let files = config_files();
    let paths: Vec<Arc<RelPath>> = snapshot
        .entries(true, 0)
        .filter(|entry| entry.is_file())
        .filter(|entry| {
            files
                .iter()
                .any(|file| entry.path.ends_with(file) && entry.path.as_ref() != *file)
        })
        .map(|entry| entry.path.clone())
        .collect();
    let mut findings = Vec::new();
    for path in paths {
        findings.extend(inspect(fs.as_ref(), &root, &path).await?);
    }
    Ok(findings)
}

async fn inspect(fs: &dyn Fs, root: &Path, path: &RelPath) -> Result<Option<Finding>> {
    let abs_path = root.join(path.as_std_path());
    let Some(metadata) = fs.metadata(&abs_path).await? else {
        return Ok(None);
    };
    if metadata.is_dir {
        return Ok(None);
    }
    let content = if metadata.is_fifo || metadata.len > MAX_READ {
        None
    } else {
        fs.load(&abs_path).await.ok()
    };
    Ok(Some(Finding {
        path: path.as_unix_str().to_string(),
        summary: summary(path, content.as_deref()),
    }))
}

fn summary(path: &RelPath, content: Option<&str>) -> String {
    let value = content.and_then(|content| {
        if content.trim().is_empty() {
            return Some(Value::Null);
        }
        settings::parse_json_with_comments::<Value>(content).ok()
    });
    let Some(value) = value else {
        return "Couldn't be read".into();
    };
    let entries = |key: &str| {
        value.get(key).map_or(0, |value| match value {
            Value::Object(map) => map.len(),
            Value::Array(list) => list.len(),
            _ => 0,
        })
    };
    let list_or = |key: &str| value.as_array().map_or_else(|| entries(key), Vec::len);

    if path.ends_with(paths::local_settings_file_relative_path()) {
        let mut parts = vec!["Settings".to_string()];
        for (number, name) in [
            (entries("lsp"), "language server"),
            (entries("context_servers"), "MCP server"),
        ] {
            if number > 0 {
                parts.push(count(number, name));
            }
        }
        parts.join(", ")
    } else if path.ends_with(paths::local_tasks_file_relative_path())
        || path.ends_with(paths::local_vscode_tasks_file_relative_path())
    {
        count(list_or("tasks"), "task")
    } else {
        count(list_or("configurations"), "debug configuration")
    }
}

fn count(number: usize, name: &str) -> String {
    format!("{number} {name}{}", if number == 1 { "" } else { "s" })
}

/// `folder` for the checkbox's one line: a long path keeps only its last part.
/// The field below the checkbox has all of it.
pub(crate) fn short_folder(folder: &Path) -> String {
    const MAX_CHARS: usize = 40;
    let full = folder.to_string_lossy();
    match folder.file_name() {
        Some(name) if full.chars().count() > MAX_CHARS => {
            let name = util::truncate_and_trailoff(&name.to_string_lossy(), MAX_CHARS);
            format!("…{}{name}", std::path::MAIN_SEPARATOR)
        }
        _ => full.into_owned(),
    }
}

/// A button filled with the theme's accent color. The tinted `Button` is
/// nearly as dark as the window in some themes.
pub(crate) fn primary_button(
    id: &'static str,
    label: String,
    key_binding: KeyBinding,
    cx: &App,
) -> Stateful<Div> {
    let colors = cx.theme().colors();
    // The accent is readable on the background, so the reverse is too.
    let text = Color::Custom(colors.editor_background.alpha(1.));
    h_flex()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .h(rems_from_px(28_f32))
        .px_2()
        .gap_1p5()
        .rounded_sm()
        .cursor_pointer()
        .bg(colors.text_accent)
        .hover(|this| this.opacity(0.85))
        .child(
            Label::new(label)
                .color(text)
                .weight(gpui::FontWeight::SEMIBOLD),
        )
        .child(key_binding.size(rems_from_px(12_f32)).color(text))
}

pub(crate) fn section_title(title: impl Into<SharedString>) -> impl IntoElement {
    Label::new(title).size(LabelSize::Small).color(Color::Muted)
}

/// The box that lists the findings.
pub(crate) fn render_scan(scan: &Scan, cx: &App) -> impl IntoElement {
    let colors = cx.theme().colors();
    let note = |icon: IconName, color: Color, text: &'static str| {
        h_flex()
            .px_2()
            .py_1p5()
            .gap_2()
            .child(Icon::new(icon).size(IconSize::Small).color(color))
            .child(Label::new(text).color(if color == Color::Success {
                Color::Default
            } else {
                Color::Muted
            }))
            .into_any_element()
    };

    let mut rows: Vec<AnyElement> = scan
        .findings
        .iter()
        .take(MAX_ROWS)
        .enumerate()
        .map(|(ix, finding)| {
            let path = finding.path.clone();
            h_flex()
                .id(("trust-finding", ix))
                .px_2()
                .py_1p5()
                .gap_2()
                .child(
                    Icon::new(IconName::FileCode)
                        .size(IconSize::Small)
                        .color(Color::Warning),
                )
                .child(
                    div().flex_1().min_w_0().child(
                        Label::new(finding.path.clone())
                            .buffer_font(cx)
                            .size(LabelSize::Small)
                            .truncate_start(),
                    ),
                )
                .child(
                    Label::new(finding.summary.clone())
                        .size(LabelSize::Small)
                        .color(Color::Muted)
                        .flex_none(),
                )
                .tooltip(Tooltip::text(path))
                .into_any_element()
        })
        .collect();
    let more = scan.findings.len().saturating_sub(MAX_ROWS);
    if more > 0 {
        rows.push(
            div()
                .px_2()
                .py_1p5()
                .child(
                    Label::new(format!("and {}", count(more, "more file")))
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
                .into_any_element(),
        );
    }
    if scan.checking {
        rows.push(note(
            IconName::MagnifyingGlass,
            Color::Muted,
            "Checking the project's files…",
        ));
    } else if scan.incomplete {
        rows.push(note(
            IconName::Warning,
            Color::Warning,
            "Not everything could be checked. Look at .vega and .devcontainer yourself.",
        ));
    } else if rows.is_empty() {
        rows.push(note(
            IconName::Check,
            Color::Success,
            "No VEGA settings or dev container found",
        ));
    }

    v_flex()
        .rounded_md()
        .border_1()
        .border_color(colors.border_variant)
        .bg(colors.editor_background)
        .children(rows.into_iter().enumerate().map(|(ix, row)| {
            div()
                .when(ix > 0, |this| {
                    this.border_t_1().border_color(colors.border_variant)
                })
                .child(row)
        }))
}

/// What stays off in Restricted Mode, in two columns.
pub(crate) fn render_restrictions() -> impl IntoElement {
    let item = |icon: IconName, text: &'static str| {
        h_flex()
            .flex_1()
            .gap_2()
            .child(Icon::new(icon).size(IconSize::Small).color(Color::Muted))
            .child(Label::new(text))
    };
    v_flex()
        .gap_1p5()
        .child(
            h_flex()
                .child(item(IconName::Settings, "Project settings and tasks"))
                .child(item(IconName::Code, "Language servers")),
        )
        .child(
            h_flex()
                .child(item(IconName::Server, "MCP servers"))
                .child(item(IconName::Box, "Dev containers")),
        )
}

#[cfg(test)]
mod tests {
    use fs::FakeFs;
    use gpui::TestAppContext;
    use project::Project;
    use serde_json::json;
    use settings::SettingsStore;

    use super::*;

    fn found(findings: Vec<Finding>) -> Vec<(String, String)> {
        findings
            .into_iter()
            .map(|finding| (finding.path, finding.summary))
            .collect()
    }

    fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
        expected
            .iter()
            .map(|(path, summary)| (path.to_string(), summary.to_string()))
            .collect()
    }

    #[test]
    fn long_folders_are_shortened() {
        assert_eq!(short_folder(Path::new("~/dev")), "~/dev");
        assert_eq!(
            short_folder(&Path::new("/a-long-name").join("another-long-name/a-third-name/work")),
            format!("…{}work", std::path::MAIN_SEPARATOR)
        );
    }

    #[gpui::test]
    async fn finds_what_a_project_sets_up(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let settings = SettingsStore::test(cx);
            cx.set_global(settings);
        });
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree(
            "/shop",
            json!({
                ".vega": {
                    "settings.json": "{ // comment\n \"lsp\": {\"a\": {}, \"b\": {}}, \"context_servers\": {\"c\": {}}, }",
                    "tasks.json": "[{}, {}]",
                    "debug.json": "not json",
                },
                ".vscode": { "launch.json": r#"{"configurations": [{}]}"# },
                ".devcontainer": {
                    "devcontainer.json": "{}",
                    "php": { "devcontainer.json": "{}" },
                    "empty": {},
                },
                "api": { ".vega": { "settings.json": "{\"tab_size\": 2}" } },
            }),
        )
        .await;
        fs.insert_tree("/plain", json!({ "README.md": "", ".devcontainer": {} }))
            .await;

        let shop = root_findings(fs.clone(), "/shop".into()).await.unwrap();
        assert_eq!(
            found(shop),
            pairs(&[
                (
                    ".vega/settings.json",
                    "Settings, 2 language servers, 1 MCP server"
                ),
                (".vega/tasks.json", "2 tasks"),
                (".vega/debug.json", "Couldn't be read"),
                (".vscode/launch.json", "1 debug configuration"),
                (".devcontainer", "2 dev containers"),
            ])
        );
        let plain = root_findings(fs.clone(), "/plain".into()).await.unwrap();
        assert_eq!(plain, []);

        let project = Project::test(fs.clone(), ["/shop".as_ref()], cx).await;
        cx.run_until_parked();
        let snapshot = project.read_with(cx, |project, cx| {
            project.worktrees(cx).next().unwrap().read(cx).snapshot()
        });
        let nested = nested_findings(fs, "/shop".into(), snapshot).await.unwrap();
        assert_eq!(
            found(nested),
            pairs(&[("api/.vega/settings.json", "Settings")])
        );
    }
}
