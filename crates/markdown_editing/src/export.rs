//! PhpStorm's Export Markdown File To: HTML, which is written here, and PDF and
//! Word, which need a browser and Pandoc.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail, ensure};
use collections::HashMap;
use editor::Editor;
use gpui::{App, AppContext as _, Context, Window};
use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, TagEnd, html};
use settings::Settings as _;
use util::command::{Command, new_command};
use workspace::{
    Toast,
    notifications::{NotificationId, NotifyTaskExt as _},
};

use crate::{
    MarkdownEditingSettings,
    insert_image::{directory, path_from},
    inspections::{PARSE_OPTIONS, is_local},
    link_targets::{decode, encode},
    structure_edits::heading_anchor,
};

const STYLE: &str = include_str!("export.css");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    Html,
    Pdf,
    Word,
}

impl Format {
    fn extension(self) -> &'static str {
        match self {
            Self::Html => "html",
            Self::Pdf => "pdf",
            Self::Word => "docx",
        }
    }
}

struct Document {
    text: String,
    title: String,
    /// The folder its relative links start from.
    directory: Option<PathBuf>,
}

/// Points an address that is relative to `from` at the same file from `to`.
fn rebase(address: &str, from: Option<&Path>, to: &Path) -> Option<String> {
    let from = from.filter(|from| *from != to)?;
    if !is_local(address) || address.starts_with(['#', '/']) {
        return None;
    }
    let end = address.find(['#', '?']).unwrap_or(address.len());
    let mut target = from.to_path_buf();
    for part in decode(&address[..end]).split('/') {
        match part {
            "" | "." => {}
            ".." => {
                target.pop();
            }
            part => target.push(part),
        }
    }
    Some(format!(
        "{}{}",
        encode(&path_from(Some(to), &target)),
        &address[end..]
    ))
}

/// The page, with links that work from the folder `to`.
fn to_html(document: &Document, to: &Path, style: &str, allow_scripts: bool) -> String {
    let options = PARSE_OPTIONS | Options::ENABLE_TASKLISTS | Options::ENABLE_GFM;
    let mut events: Vec<Event> = Parser::new_ext(&document.text, options).collect();

    let mut anchors: HashMap<String, usize> = HashMap::default();
    // The heading the loop is in: where it starts, and its text so far.
    let mut heading: Option<(usize, String)> = None;
    let mut ids = Vec::new();
    for (index, event) in events.iter_mut().enumerate() {
        match event {
            Event::Start(Tag::Heading { .. }) => heading = Some((index, String::new())),
            Event::Text(text) | Event::Code(text) => {
                if let Some((_, title)) = &mut heading {
                    title.push_str(text);
                }
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some((start, title)) = heading.take() {
                    let anchor = heading_anchor(&title);
                    let count = anchors.entry(anchor.clone()).or_insert(0);
                    let id = if *count == 0 {
                        anchor
                    } else {
                        format!("{anchor}-{count}")
                    };
                    *count += 1;
                    ids.push((start, id));
                }
            }
            Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
                if let Some(address) = rebase(dest_url, document.directory.as_deref(), to) {
                    *dest_url = CowStr::from(address);
                }
            }
            _ => {}
        }
    }
    for (start, anchor) in ids {
        if let Some(Event::Start(Tag::Heading { id, .. })) = events.get_mut(start)
            && id.is_none()
        {
            *id = Some(CowStr::from(anchor));
        }
    }

    let mut body = String::new();
    html::push_html(&mut body, events.into_iter());
    let title = document
        .title
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let policy = if allow_scripts {
        ""
    } else {
        "<meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'none'\">\n"
    };
    format!(
        "<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n{policy}\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{title}</title>\n<style>\n{style}</style>\n</head>\n<body>\n{body}</body>\n</html>\n"
    )
}

/// Browsers that can print a page to a PDF without showing it.
fn browsers() -> Vec<PathBuf> {
    let mut browsers: Vec<PathBuf> = Vec::new();
    if cfg!(target_os = "macos") {
        for name in [
            "Google Chrome",
            "Chromium",
            "Microsoft Edge",
            "Brave Browser",
        ] {
            browsers.push(format!("/Applications/{name}.app/Contents/MacOS/{name}").into());
        }
    } else if cfg!(target_os = "windows") {
        for folder in ["ProgramFiles", "ProgramFiles(x86)"] {
            let Some(folder) = std::env::var_os(folder) else {
                continue;
            };
            for path in [
                "Google/Chrome/Application/chrome.exe",
                "Microsoft/Edge/Application/msedge.exe",
            ] {
                browsers.push(Path::new(&folder).join(path));
            }
        }
    } else {
        for name in [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
            "microsoft-edge",
            "brave-browser",
        ] {
            browsers.push(Path::new("/usr/bin").join(name));
        }
    }
    browsers.retain(|browser| browser.is_file());
    browsers
}

async fn write_pdf(document: &Document, target: &Path, style: &str) -> Result<()> {
    let browser = browsers()
        .into_iter()
        .next()
        .context("Exporting to PDF needs Google Chrome, Chromium, Edge or Brave")?;
    let folder = tempfile::tempdir()?;
    // The system's folder for temporary files can be a link to another one.
    let folder_path = folder.path().canonicalize()?;
    let page = folder_path.join("page.html");
    std::fs::write(&page, to_html(document, &folder_path, style, false))?;
    // An earlier file would hide that the browser wrote none.
    let printed = folder_path.join("page.pdf");
    let mut print = String::from("--print-to-pdf=");
    print.push_str(&printed.to_string_lossy());
    let mut profile = String::from("--user-data-dir=");
    profile.push_str(&folder_path.join("profile").to_string_lossy());
    let output = new_command(&browser)
        .args([
            "--headless",
            "--disable-gpu",
            "--no-first-run",
            "--no-pdf-header-footer",
        ])
        .arg(profile)
        .arg(print)
        .arg(&page)
        .output()
        .await
        .with_context(|| format!("running {}", browser.display()))?;
    ensure!(
        printed.is_file(),
        "The browser could not make the PDF: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    std::fs::copy(&printed, target).with_context(|| format!("writing {}", target.display()))?;
    Ok(())
}

async fn write_word(document: &Document, target: &Path) -> Result<()> {
    let folder = tempfile::tempdir()?;
    let source = folder.path().join("page.md");
    std::fs::write(&source, &document.text)?;
    let mut command = new_command("pandoc");
    command
        .args(["--from", "gfm+yaml_metadata_block", "--to", "docx"])
        .arg("--output")
        .arg(target)
        .arg(&source);
    if let Some(directory) = &document.directory {
        command.arg("--resource-path").arg(directory);
    }
    pandoc_output(command, "Exporting to Word").await
}

pub(crate) async fn pandoc_output(mut command: Command, purpose: &str) -> Result<()> {
    let output = match command.output().await {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            bail!("{purpose} needs Pandoc, see https://pandoc.org/installing.html")
        }
        output => output.context("running pandoc")?,
    };
    ensure!(
        output.status.success(),
        "Pandoc failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

async fn write(
    document: Document,
    format: Format,
    target: PathBuf,
    css: Option<String>,
) -> Result<()> {
    let style = match css {
        Some(path) => {
            let path = expand_home(&path);
            std::fs::read_to_string(&path)
                .with_context(|| format!("reading the style sheet {}", path.display()))?
        }
        None => STYLE.to_string(),
    };
    match format {
        Format::Html => {
            let folder = target.parent().unwrap_or(Path::new("")).to_path_buf();
            std::fs::write(&target, to_html(&document, &folder, &style, true))
                .with_context(|| format!("writing {}", target.display()))
        }
        Format::Pdf => write_pdf(&document, &target, &style).await,
        Format::Word => write_word(&document, &target).await,
    }
}

fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => util::paths::home_dir().join(rest),
        None => PathBuf::from(path),
    }
}

pub(crate) fn export(
    editor: &mut Editor,
    format: Format,
    window: &mut Window,
    cx: &mut Context<Editor>,
) -> bool {
    let is_markdown = editor
        .buffer()
        .read(cx)
        .as_singleton()
        .is_some_and(|buffer| crate::link_targets::is_markdown(&buffer, cx));
    if !is_markdown {
        return false;
    }
    let Some(workspace) = editor.workspace() else {
        return false;
    };
    // The project of a remote machine keeps its folders there.
    let is_local = editor
        .project()
        .is_none_or(|project| project.read(cx).is_local());
    let directory = directory(editor, cx).filter(|_| is_local);
    let name = editor
        .buffer()
        .read(cx)
        .as_singleton()
        .and_then(|buffer| Some(buffer.read(cx).file()?.file_name(cx).to_string()))
        .unwrap_or_else(|| "untitled.md".to_string());
    let title = name
        .rsplit_once('.')
        .map_or(name.clone(), |(stem, _)| stem.to_string());
    let document = Document {
        text: editor.text(cx),
        title: title.clone(),
        directory,
    };
    let css = MarkdownEditingSettings::get_global(cx).export_css.clone();
    let suggested = format!("{title}.{}", format.extension());
    let start = document
        .directory
        .clone()
        .unwrap_or_else(|| util::paths::home_dir().clone());
    let target = cx.prompt_for_new_path(&start, Some(&suggested));
    let weak_workspace = workspace.downgrade();
    cx.spawn_in(window, {
        let workspace = weak_workspace.clone();
        async move |_, cx| {
            let Some(target) = target.await?? else {
                return Ok(());
            };
            cx.background_spawn(write(document, format, target.clone(), css))
                .await?;
            workspace.update(cx, |workspace, cx| exported(workspace, target, cx))
        }
    })
    .detach_and_notify_err(weak_workspace, window, cx);
    true
}

fn exported(
    workspace: &mut workspace::Workspace,
    target: PathBuf,
    cx: &mut Context<workspace::Workspace>,
) {
    struct Exported;
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    workspace.show_toast(
        Toast::new(
            NotificationId::unique::<Exported>(),
            format!("Exported to {name}"),
        )
        .on_click("Open", move |_, cx: &mut App| cx.open_with_system(&target))
        .autohide(),
        cx,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(text: &str) -> Document {
        Document {
            text: text.into(),
            title: "a <b>".into(),
            directory: Some("/p/docs".into()),
        }
    }

    #[test]
    fn writes_a_page_with_working_links() {
        let text = "---\nx: 1\n---\n# Set `up`\n\n## Set up\n\n[a](#set-up) [b](my%20b.md#c) \
            ![i](../i.png) [w](https://a.b/c)\n\n- [x] done\n\n| a |\n|---|\n| 1 |\n";
        let same = to_html(&document(text), Path::new("/p/docs"), "", true);
        for part in [
            "<title>a &lt;b&gt;</title>",
            "<h1 id=\"set-up\">",
            "<h2 id=\"set-up-1\">",
            "href=\"my%20b.md#c\"",
            "src=\"../i.png\"",
            "checked",
            "<table>",
        ] {
            assert!(same.contains(part), "{part} in {same}");
        }
        assert!(!same.contains("x: 1"));

        let elsewhere = to_html(&document(text), Path::new("/p/out/x"), "", false);
        for part in [
            "href=\"#set-up\"",
            "href=\"../../docs/my%20b.md#c\"",
            "src=\"../../i.png\"",
            "href=\"https://a.b/c\"",
            "script-src 'none'",
        ] {
            assert!(elsewhere.contains(part), "{part} in {elsewhere}");
        }
    }

    /// Needs a browser and Pandoc: `cargo test -p markdown_editing -- --ignored`.
    #[test]
    #[ignore]
    fn exports_with_the_installed_programs() {
        let folder = tempfile::tempdir().unwrap();
        for (format, start) in [(Format::Pdf, "%PDF"), (Format::Word, "PK")] {
            let target = folder.path().join(format.extension());
            let exported = write(document("# A\n\nb"), format, target.clone(), None);
            futures::executor::block_on(exported).unwrap();
            let written = std::fs::read(&target).unwrap();
            assert!(written.starts_with(start.as_bytes()), "{format:?}");
        }
    }
}
