//! Goes through the project's PHP files and collects what every check finds.

use std::{cell::Cell, path::PathBuf, rc::Rc, time::Duration};

use anyhow::Result;
use gpui::{AppContext as _, AsyncApp, Entity, SharedString, WeakEntity};
use language::{Buffer, BufferEvent, ParseStatus, Point, ToPoint as _};
use lsp::{DiagnosticSeverity, LanguageServerId};
use php_settings::{PhpConfig, config_for_project, linters::find_linters};
use project::{Project, ProjectPath, vega_php_problems::INTELEPHENSE};
use util::ResultExt as _;

use crate::{
    linters::{Report, code_sniffer, phpstan},
    live::{is_library, is_project_php, own_problems},
    view::InspectionsView,
};

/// Intelephense answers in less than a tenth of this.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(3);
const START_TIMEOUT: Duration = Duration::from_secs(20);
/// It has to know the whole project before it can say that something is
/// missing.
const INDEXING_TIME: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Group {
    Error,
    Warning,
    Style,
    Typo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    /// VEGA's checks and spelling, which take a moment.
    Own,
    Intelephense,
    /// PHPStan and PHP_CodeSniffer, which run on the whole project.
    Linter,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Item {
    pub path: ProjectPath,
    pub point: Point,
    pub message: SharedString,
    pub group: Group,
    pub origin: Origin,
}

pub(crate) async fn inspect(
    view: WeakEntity<InspectionsView>,
    project: Entity<Project>,
    root: PathBuf,
    config: PhpConfig,
    cx: &mut AsyncApp,
) -> Result<()> {
    let fs = project.read_with(cx, |project, _| project.fs().clone());
    let paths = project.read_with(cx, |project, cx| {
        let mut paths = Vec::new();
        for worktree in project.visible_worktrees(cx) {
            let worktree = worktree.read(cx);
            let id = worktree.id();
            paths.extend(
                worktree
                    .files(false, 0)
                    .filter(|entry| {
                        entry.path.extension() == Some("php") && !is_library(&entry.path)
                    })
                    .map(|entry| ProjectPath {
                        worktree_id: id,
                        path: entry.path.clone(),
                    }),
            );
        }
        paths
    });

    let count = paths.len();
    for (ix, path) in paths.iter().enumerate() {
        if ix % 10 == 0 {
            say(&view, format!("Checking file {} of {count}…", ix + 1), cx)?;
        }
        let open = project.update(cx, |project, cx| project.open_buffer(path.clone(), cx));
        // One that can't be read, such as a file in another encoding.
        let Some(buffer) = open.await.log_err() else {
            continue;
        };
        let found = check_file(&project, &buffer, path, &config, cx).await;
        view.update(cx, |view, cx| view.add(found, cx))?;
    }

    if config.phpstan || config.code_sniffer {
        let linters = find_linters(&root, fs.as_ref()).await;
        if config.phpstan {
            say(&view, "Running PHPStan…".into(), cx)?;
            // A report can have 200,000 problems, so it isn't read on the main thread.
            let found = cx
                .background_spawn({
                    let (root, config) = (root.clone(), config.clone());
                    let (linters, fs) = (linters.clone(), fs.clone());
                    async move { phpstan(&root, &config, &linters, fs.as_ref()).await }
                })
                .await;
            add_findings(&view, &project, "PHPStan", found, cx)?;
        }
        if config.code_sniffer {
            say(&view, "Running PHP_CodeSniffer…".into(), cx)?;
            let found = cx
                .background_spawn({
                    let (root, config) = (root.clone(), config.clone());
                    async move { code_sniffer(&root, &config, &linters, fs.as_ref()).await }
                })
                .await;
            add_findings(&view, &project, "PHP_CodeSniffer", found, cx)?;
        }
    }

    if config.intelephense && count > 0 {
        ask_intelephense(&view, &project, &paths, cx).await?;
    }
    Ok(())
}

fn say(view: &WeakEntity<InspectionsView>, text: String, cx: &mut AsyncApp) -> Result<()> {
    view.update(cx, |view, cx| view.set_progress(text, cx))
}

pub(crate) async fn check_file(
    project: &Entity<Project>,
    buffer: &Entity<Buffer>,
    path: &ProjectPath,
    config: &PhpConfig,
    cx: &mut AsyncApp,
) -> Vec<Item> {
    let mut parsed = buffer.read_with(cx, |buffer, _| buffer.parse_status());
    while *parsed.borrow() != ParseStatus::Idle {
        if parsed.changed().await.is_err() {
            return Vec::new();
        }
    }
    let is_php = cx.update(|cx| is_project_php(buffer, project, cx));
    if !is_php {
        return Vec::new();
    }
    let snapshot = buffer.read_with(cx, |buffer, _| buffer.snapshot());
    let mut found = Vec::new();
    if config.own_checks {
        let has_intelephense = config.intelephense;
        let snapshot = snapshot.clone();
        let path = path.clone();
        found = cx
            .background_spawn(async move {
                own_problems(&snapshot, has_intelephense)
                    .into_iter()
                    .map(|problem| Item {
                        path: path.clone(),
                        point: problem.range.start.to_point(&snapshot),
                        message: problem.message.into(),
                        group: Group::Warning,
                        origin: Origin::Own,
                    })
                    .collect()
            })
            .await;
    }
    let typos = cx.update(|cx| spelling::typos(project, buffer, cx));
    found.extend(typos.await.into_iter().map(|(offset, word)| Item {
        path: path.clone(),
        point: offset.to_point(&snapshot),
        message: word.into(),
        group: Group::Typo,
        origin: Origin::Own,
    }));
    found
}

fn add_findings(
    view: &WeakEntity<InspectionsView>,
    project: &Entity<Project>,
    name: &str,
    report: Result<Report>,
    cx: &mut AsyncApp,
) -> Result<()> {
    let report = match report {
        Ok(report) => report,
        Err(error) => {
            let message = error.to_string();
            let message = if message.starts_with(name) {
                message
            } else {
                format!("{name}: {message}")
            };
            return view.update(cx, |view, cx| view.add_failure(message, cx));
        }
    };
    let items = project.read_with(cx, |project, cx| {
        // The problems of a file follow each other.
        let mut last: Option<(PathBuf, Option<ProjectPath>)> = None;
        report
            .findings
            .into_iter()
            .filter_map(|finding| {
                if last.as_ref().is_none_or(|(path, _)| *path != finding.path) {
                    let path = project
                        .project_path_for_absolute_path(&finding.path, cx)
                        .filter(|path| !is_library(&path.path));
                    last = Some((finding.path, path));
                }
                Some(Item {
                    path: last.as_ref()?.1.clone()?,
                    point: Point::new(finding.row, finding.column),
                    message: finding.message.into(),
                    group: finding.group,
                    origin: Origin::Linter,
                })
            })
            .collect()
    });
    view.update(cx, |view, cx| {
        for failure in report.failures {
            view.add_failure(format!("{name}: {failure}"), cx);
        }
        view.add(items, cx)
    })
}

/// What Intelephense says about a file that is open.
fn intelephense_items(buffer: &Buffer, path: &ProjectPath, server: LanguageServerId) -> Vec<Item> {
    buffer
        .buffer_diagnostics(Some(server))
        .into_iter()
        .filter(|entry| entry.diagnostic.is_primary)
        .filter_map(|entry| {
            let group = match entry.diagnostic.severity {
                DiagnosticSeverity::ERROR => Group::Error,
                DiagnosticSeverity::WARNING => Group::Warning,
                // Unused code is only a hint for Intelephense.
                _ if entry.diagnostic.is_unnecessary => Group::Warning,
                _ => return None,
            };
            Some(Item {
                path: path.clone(),
                point: entry.range.start.to_point(buffer),
                message: entry.diagnostic.message.as_str().to_string().into(),
                group,
                origin: Origin::Intelephense,
            })
        })
        .collect()
}

/// A file again, after it was changed: all but what the linters say.
pub(crate) async fn check_again(
    project: &Entity<Project>,
    buffer: &Entity<Buffer>,
    path: &ProjectPath,
    cx: &mut AsyncApp,
) -> Vec<Item> {
    let config = cx.update(|cx| config_for_project(project, cx));
    let mut found = check_file(project, buffer, path, &config, cx).await;
    if config.intelephense
        && let Some(server) = intelephense_id(project, cx)
    {
        found.extend(buffer.read_with(cx, |buffer, _| intelephense_items(buffer, path, server)));
    }
    found
}

fn intelephense_id(project: &Entity<Project>, cx: &AsyncApp) -> Option<LanguageServerId> {
    project.read_with(cx, |project, cx| {
        let lsp_store = project.lsp_store();
        let lsp_store = lsp_store.read(cx);
        lsp_store
            .language_server_statuses()
            .find(|(id, status)| {
                status.name == INTELEPHENSE && lsp_store.language_server_for_id(*id).is_some()
            })
            .map(|(id, _)| id)
    })
}

/// It only checks files that are open, so each is opened for a moment.
async fn ask_intelephense(
    view: &WeakEntity<InspectionsView>,
    project: &Entity<Project>,
    paths: &[ProjectPath],
    cx: &mut AsyncApp,
) -> Result<()> {
    let executor = cx.background_executor().clone();
    let mut server = intelephense_id(project, cx);
    let mut first_file = None;
    if server.is_none() {
        say(view, "Starting Intelephense…".into(), cx)?;
        // A PHP file that is open starts it.
        let open = project.update(cx, |project, cx| project.open_buffer(paths[0].clone(), cx));
        first_file = open.await.log_err().map(|buffer| {
            let handle = project.update(cx, |project, cx| {
                project.register_buffer_with_language_servers(&buffer, cx)
            });
            (buffer, handle)
        });
        let started = executor.now();
        while server.is_none() && executor.now() - started < START_TIMEOUT {
            executor.timer(POLL * 10).await;
            server = intelephense_id(project, cx);
        }
        if server.is_some() {
            executor.timer(INDEXING_TIME).await;
        }
    }
    let Some(server) = server else {
        let message = "Intelephense didn't start. Open a PHP file and try again.".to_string();
        return view.update(cx, |view, cx| view.add_failure(message, cx));
    };
    let count = paths.len();
    for (ix, path) in paths.iter().enumerate() {
        if ix % 10 == 0 {
            say(
                view,
                format!("Intelephense: file {} of {count}…", ix + 1),
                cx,
            )?;
        }
        let open = project.update(cx, |project, cx| project.open_buffer(path.clone(), cx));
        let Some(buffer) = open.await.log_err() else {
            continue;
        };
        // An answer without problems shows only as an update. phpactor takes
        // a second, so the first one is from Intelephense.
        let has_answered = Rc::new(Cell::new(false));
        let _updates = cx.update(|cx| {
            let has_answered = has_answered.clone();
            cx.subscribe(&buffer, move |_, event, _| {
                if matches!(event, BufferEvent::DiagnosticsUpdated) {
                    has_answered.set(true);
                }
            })
        });
        let _open = project.update(cx, |project, cx| {
            project.register_buffer_with_language_servers(&buffer, cx)
        });
        // One that was open has its problems already.
        let has_problems = |cx: &AsyncApp| {
            buffer.read_with(cx, |buffer, _| {
                !buffer.buffer_diagnostics(Some(server)).is_empty()
            })
        };
        let started = executor.now();
        while !has_answered.get() && !has_problems(cx) && executor.now() - started < ANSWER_TIMEOUT
        {
            executor.timer(POLL).await;
        }
        let items = buffer.read_with(cx, |buffer, _| intelephense_items(buffer, path, server));
        view.update(cx, |view, cx| view.add(items, cx))?;
    }
    drop(first_file);
    Ok(())
}
