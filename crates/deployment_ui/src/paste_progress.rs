//! Progress of pastes between Remote Host and the project, both ways: a card
//! in the notification area (with Cancel and Retry Failed), a spinner and
//! file count on the pasted item's row, and the count in the status bar.
//! Mock-up: `vega/mockups/paste-progress.html`.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use deployment::engine::{Engine, PasteProgress, PasteState};
use deployment::mapper::remote_name;
use deployment::queue::TaskStatus;
use gpui::{
    AnyElement, App, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Global,
    Task, WeakEntity, Window,
};
use gpui_tokio::Tokio;
use project_panel::{ForeignRowStatus, ProjectPanel};
use ui::{CommonAnimationExt as _, ProgressBar, Tooltip, prelude::*};
use workspace::Workspace;
use workspace::notifications::{Notification, NotificationId, SuppressEvent};

use crate::remote_host_panel::format_size;

/// Which way a paste copies.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Direction {
    /// From the server into a local folder.
    Download,
    /// From local files onto the server.
    Upload,
}

/// One paste: what it copies where, and its live progress.
pub(crate) struct PasteJob {
    id: usize,
    pub progress: Arc<PasteProgress>,
    engine: Arc<Engine>,
    server_id: String,
    direction: Direction,
    moving: bool,
    /// "api", or "3 items".
    name: String,
    /// The local folder's or the server's name.
    destination: String,
    /// Where the pasted items go: local paths (downloads) or server paths
    /// (uploads), for the row indicators.
    local_targets: Vec<PathBuf>,
    remote_targets: Vec<String>,
    started: Instant,
    finished_at: Mutex<Option<Instant>>,
    card_closed: AtomicBool,
}

impl PasteJob {
    fn is_clean(state: &PasteState) -> bool {
        state.failed.is_empty() && state.error.is_none()
    }

    /// Bytes of the paste's running transfers, and the file being copied now.
    fn live(&self) -> (u64, Option<String>) {
        let state = self.progress.state();
        let mut bytes = 0;
        let mut current = None;
        for task in self.engine.queue.tasks() {
            if task.status == TaskStatus::Running && state.task_ids.contains(&task.id) {
                bytes += task.bytes;
                current = Some(match self.direction {
                    Direction::Download => task.source,
                    Direction::Upload => task.target,
                });
            }
        }
        (bytes, current)
    }
}

/// Every paste still shown somewhere.
pub(crate) struct PasteJobs {
    jobs: Vec<Arc<PasteJob>>,
    next_id: usize,
    ticker: Option<Task<()>>,
}

struct GlobalPasteJobs(Entity<PasteJobs>);

impl Global for GlobalPasteJobs {}

impl PasteJobs {
    pub(crate) fn entity(cx: &App) -> Entity<PasteJobs> {
        cx.global::<GlobalPasteJobs>().0.clone()
    }

    pub(crate) fn active(cx: &App) -> Vec<Arc<PasteJob>> {
        Self::entity(cx)
            .read(cx)
            .jobs
            .iter()
            .filter(|job| !job.progress.state().finished)
            .cloned()
            .collect()
    }

    fn jobs(cx: &App) -> Vec<Arc<PasteJob>> {
        Self::entity(cx).read(cx).jobs.clone()
    }

    /// Refreshes the views showing pastes while any is shown, and forgets
    /// finished ones: clean ones after a moment, failed ones once their card
    /// is closed.
    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.ticker.is_some() {
            return;
        }
        self.ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let more = this.update(cx, |this, cx| {
                    let now = Instant::now();
                    this.jobs.retain(|job| {
                        let state = job.progress.state();
                        if !state.finished {
                            return true;
                        }
                        let mut finished_at =
                            job.finished_at.lock().unwrap_or_else(|e| e.into_inner());
                        let finished_at = *finished_at.get_or_insert(now);
                        let shown_long_enough = now - finished_at < Duration::from_secs(5);
                        shown_long_enough
                            || (!PasteJob::is_clean(&state)
                                && !job.card_closed.load(Ordering::SeqCst))
                    });
                    cx.notify();
                    let more = !this.jobs.is_empty();
                    if !more {
                        this.ticker = None;
                    }
                    more
                });
                if !matches!(more, Ok(true)) {
                    break;
                }
            }
        }));
    }
}

pub(crate) fn init(cx: &mut App) {
    let jobs = cx.new(|_| PasteJobs {
        jobs: Vec::new(),
        next_id: 0,
        ticker: None,
    });
    cx.set_global(GlobalPasteJobs(jobs));
    project_panel::set_foreign_row_status(
        ForeignRowStatus {
            status: Rc::new(local_row_status),
        },
        cx,
    );
    cx.observe_new(|_: &mut ProjectPanel, _, cx| {
        let jobs = PasteJobs::entity(cx);
        cx.observe(&jobs, |_, _, cx| cx.notify()).detach();
    })
    .detach();
}

/// What a paste copies, before it starts.
struct NewPaste {
    engine: Arc<Engine>,
    server_id: String,
    direction: Direction,
    moving: bool,
    names: Vec<String>,
    destination: String,
    local_targets: Vec<PathBuf>,
    remote_targets: Vec<String>,
}

fn start(paste: NewPaste, workspace: Option<Entity<Workspace>>, cx: &mut App) -> Arc<PasteJob> {
    let name = match paste.names.as_slice() {
        [name] => name.clone(),
        names => format!("{} items", names.len()),
    };
    let jobs = PasteJobs::entity(cx);
    let job = jobs.update(cx, |jobs, cx| {
        let job = Arc::new(PasteJob {
            id: jobs.next_id,
            progress: PasteProgress::new(),
            engine: paste.engine,
            server_id: paste.server_id,
            direction: paste.direction,
            moving: paste.moving,
            name,
            destination: paste.destination,
            local_targets: paste.local_targets,
            remote_targets: paste.remote_targets,
            started: Instant::now(),
            finished_at: Mutex::new(None),
            card_closed: AtomicBool::new(false),
        });
        jobs.next_id += 1;
        jobs.jobs.push(job.clone());
        jobs.tick(cx);
        cx.notify();
        job
    });
    if let Some(workspace) = workspace {
        workspace.update(cx, |workspace, cx| {
            let weak = cx.weak_entity();
            let card_job = job.clone();
            workspace.show_notification(
                NotificationId::composite::<PasteCard>(job.id),
                cx,
                move |cx| cx.new(|cx| PasteCard::new(card_job, weak, cx)),
            );
        });
    }
    job
}

/// Downloads `copies` (server path, local destination) with progress. The
/// task ends when the paste does.
pub(crate) fn download(
    engine: Arc<Engine>,
    server_id: String,
    copies: Vec<(String, PathBuf)>,
    moving: bool,
    destination: String,
    workspace: Option<Entity<Workspace>>,
    cx: &mut App,
) -> Task<()> {
    let job = start(
        NewPaste {
            engine: engine.clone(),
            server_id: server_id.clone(),
            direction: Direction::Download,
            moving,
            names: copies
                .iter()
                .map(|(source, _)| remote_name(source).to_string())
                .collect(),
            destination,
            local_targets: copies.iter().map(|(_, target)| target.clone()).collect(),
            remote_targets: Vec::new(),
        },
        workspace,
        cx,
    );
    let progress = job.progress.clone();
    let task = Tokio::spawn(cx, async move {
        engine
            .remote_download_to(&server_id, &copies, moving, &progress)
            .await
    });
    cx.spawn(async move |_| {
        task.await.ok();
    })
}

/// Uploads `copies` (local path, server destination) with progress. The task
/// ends when the paste does.
pub(crate) fn upload(
    engine: Arc<Engine>,
    server_id: String,
    copies: Vec<(PathBuf, String)>,
    moving: bool,
    destination: String,
    workspace: Option<Entity<Workspace>>,
    cx: &mut App,
) -> Task<()> {
    let job = start(
        NewPaste {
            engine: engine.clone(),
            server_id: server_id.clone(),
            direction: Direction::Upload,
            moving,
            names: copies
                .iter()
                .map(|(source, _)| {
                    source
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default()
                })
                .collect(),
            destination,
            local_targets: Vec::new(),
            remote_targets: copies.iter().map(|(_, target)| target.clone()).collect(),
        },
        workspace,
        cx,
    );
    let progress = job.progress.clone();
    let task = Tokio::spawn(cx, async move {
        engine
            .remote_upload_to(&server_id, &copies, moving, &progress)
            .await
    });
    cx.spawn(async move |_| {
        task.await.ok();
    })
}

// ---- row indicators ---------------------------------------------------------------------------

fn local_row_status(path: &Path, cx: &App) -> Option<AnyElement> {
    let job = PasteJobs::jobs(cx).into_iter().find(|job| {
        job.direction == Direction::Download && job.local_targets.iter().any(|t| t == path)
    })?;
    row_status(&job)
}

/// The indicator for a Remote Host row that a paste is uploading into.
pub(crate) fn remote_row_status(
    engine: &Arc<Engine>,
    server_id: &str,
    path: &str,
    cx: &App,
) -> Option<AnyElement> {
    let job = PasteJobs::jobs(cx).into_iter().find(|job| {
        job.direction == Direction::Upload
            && job.engine.root() == engine.root()
            && job.server_id == server_id
            && job.remote_targets.iter().any(|t| t == path)
    })?;
    row_status(&job)
}

/// Spinner and "done / found" while copying; "N failed" afterwards; nothing
/// once a clean paste is done.
fn row_status(job: &PasteJob) -> Option<AnyElement> {
    let state = job.progress.state();
    if state.finished && (PasteJob::is_clean(&state) || state.cancelled) {
        return None;
    }
    let failed = state.failed.len();
    let count = if state.listing {
        format!("{} / {}…", state.done, state.files)
    } else {
        format!("{} / {}", state.done, state.files)
    };
    Some(
        h_flex()
            .gap_1()
            .flex_none()
            .pr_3()
            .when(!state.finished, |row| {
                row.child(
                    Icon::new(IconName::ArrowCircle)
                        .size(IconSize::XSmall)
                        .color(Color::Accent)
                        .with_rotate_animation(2),
                )
            })
            .when(failed > 0, |row| {
                row.child(
                    Label::new(format!("{failed} failed"))
                        .size(LabelSize::Small)
                        .color(Color::Error),
                )
            })
            .when(state.error.is_some(), |row| {
                row.child(
                    Label::new("failed")
                        .size(LabelSize::Small)
                        .color(Color::Error),
                )
            })
            .child(Label::new(count).size(LabelSize::Small).color(Color::Muted))
            .into_any_element(),
    )
}

/// Status bar text for running pastes: "↓ 34 / 120", and how far along they
/// are (0 to 1).
pub(crate) fn status_bar_summary(cx: &App) -> Option<(String, f32)> {
    let jobs = PasteJobs::active(cx);
    let first = jobs.first()?;
    let (mut done, mut files, mut bytes, mut total) = (0, 0, 0, 0);
    for job in &jobs {
        let state = job.progress.state();
        let (live, _) = job.live();
        done += state.done;
        files += state.files;
        bytes += state.done_bytes + live;
        total += state.bytes;
    }
    let arrow = match first.direction {
        Direction::Download => "↓",
        Direction::Upload => "↑",
    };
    let fraction = if total > 0 {
        bytes as f32 / total as f32
    } else if files > 0 {
        done as f32 / files as f32
    } else {
        0.
    };
    Some((format!("{arrow} {done} / {files}"), fraction.clamp(0., 1.)))
}

// ---- the card ---------------------------------------------------------------------------------

pub(crate) struct PasteCard {
    job: Arc<PasteJob>,
    workspace: WeakEntity<Workspace>,
    focus_handle: FocusHandle,
    _refresh: Task<()>,
}

impl PasteCard {
    fn new(job: Arc<PasteJob>, workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        let progress = job.progress.clone();
        let refresh = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let state = progress.state();
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
                if state.finished {
                    // A clean paste says so for a moment; failures stay until closed.
                    if PasteJob::is_clean(&state) {
                        let pause = if state.cancelled { 2 } else { 4 };
                        cx.background_executor()
                            .timer(Duration::from_secs(pause))
                            .await;
                        this.update(cx, |_, cx| cx.emit(DismissEvent)).ok();
                    }
                    return;
                }
            }
        });
        Self {
            job,
            workspace,
            focus_handle: cx.focus_handle(),
            _refresh: refresh,
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.job.card_closed.store(true, Ordering::SeqCst);
        cx.emit(DismissEvent);
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        self.job.engine.cancel_paste(&self.job.progress);
        cx.notify();
    }

    fn show_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.focus_panel::<crate::transfers_panel::TransfersPanel>(window, cx);
            })
            .ok();
    }

    /// Pastes the files that failed again (as a copy, even after a cut).
    fn retry_failed(&mut self, cx: &mut Context<Self>) {
        let state = self.job.progress.state();
        let workspace = self.workspace.upgrade();
        let job = &self.job;
        let failed = state
            .failed
            .iter()
            .filter(|failure| !failure.destination.is_empty());
        match job.direction {
            Direction::Download => {
                let copies = failed
                    .map(|failure| (failure.source.clone(), PathBuf::from(&failure.destination)))
                    .collect::<Vec<_>>();
                if !copies.is_empty() {
                    download(
                        job.engine.clone(),
                        job.server_id.clone(),
                        copies,
                        false,
                        job.destination.clone(),
                        workspace,
                        cx,
                    )
                    .detach();
                }
            }
            Direction::Upload => {
                let copies = failed
                    .map(|failure| (PathBuf::from(&failure.source), failure.destination.clone()))
                    .collect::<Vec<_>>();
                if !copies.is_empty() {
                    upload(
                        job.engine.clone(),
                        job.server_id.clone(),
                        copies,
                        false,
                        job.destination.clone(),
                        workspace,
                        cx,
                    )
                    .detach();
                }
            }
        }
        self.close(cx);
    }

    fn title(&self, state: &PasteState) -> String {
        let job = &self.job;
        let over = state.finished && !state.cancelled;
        let verb = match (job.moving, job.direction, over) {
            (true, _, false) => "Moving",
            (true, _, true) => "Moved",
            (false, Direction::Download, false) => "Downloading",
            (false, Direction::Download, true) => "Downloaded",
            (false, Direction::Upload, false) => "Uploading",
            (false, Direction::Upload, true) => "Uploaded",
        };
        format!("{verb} {} to {}", job.name, job.destination)
    }

    /// The line under the title.
    fn summary(&self, state: &PasteState, live_bytes: u64) -> (String, Color) {
        let files = |n: u32| {
            if n == 1 {
                "1 file".to_string()
            } else {
                format!("{n} files")
            }
        };
        if let Some(error) = &state.error {
            return (format!("Couldn't paste: {error}"), Color::Error);
        }
        if state.finished && state.cancelled {
            return (
                format!("Cancelled after {} of {}", state.done, files(state.files)),
                Color::Muted,
            );
        }
        if state.finished {
            return match state.failed.as_slice() {
                [] => (
                    format!(
                        "{} in {} s",
                        files(state.done),
                        self.job.started.elapsed().as_secs().max(1)
                    ),
                    Color::Muted,
                ),
                [first, ..] => (
                    format!(
                        "{} done, {} failed: {}",
                        state.done,
                        state.failed.len(),
                        first.error
                    ),
                    Color::Error,
                ),
            };
        }
        if state.listing {
            return (
                format!("Finding files… {} found, {} done", state.files, state.done),
                Color::Muted,
            );
        }
        let copied = state.done_bytes + live_bytes;
        let mut line = format!(
            "{} of {} · {} of {}",
            state.done,
            files(state.files),
            format_size(copied),
            format_size(state.bytes)
        );
        let elapsed = self.job.started.elapsed().as_secs_f64();
        if elapsed > 2. && copied > 0 && state.bytes > copied {
            let left = (state.bytes - copied) as f64 / (copied as f64 / elapsed);
            line.push_str(&format!(" · about {} left", format_duration(left)));
        }
        (line, Color::Muted)
    }
}

fn format_duration(seconds: f64) -> String {
    let seconds = seconds.ceil() as u64;
    if seconds < 60 {
        format!("{seconds} s")
    } else {
        format!("{} min", seconds.div_ceil(60))
    }
}

/// The last two parts of a path, e.g. "src/Client.php".
fn short_path(path: &str) -> String {
    let parts: Vec<&str> = path
        .split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .collect();
    parts[parts.len().saturating_sub(2)..].join("/")
}

impl EventEmitter<DismissEvent> for PasteCard {}
impl EventEmitter<SuppressEvent> for PasteCard {}

impl Focusable for PasteCard {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Notification for PasteCard {}

impl Render for PasteCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.job.progress.state();
        let (live_bytes, current) = self.job.live();
        let (summary, summary_color) = self.summary(&state, live_bytes);
        let failed = !PasteJob::is_clean(&state);
        let status = cx.theme().status();
        let (value, max) = if state.bytes > 0 {
            ((state.done_bytes + live_bytes) as f32, state.bytes as f32)
        } else {
            (state.done as f32, state.files.max(1) as f32)
        };
        let (value, bar_color) = if state.finished && !failed && !state.cancelled {
            (max, status.success)
        } else if failed {
            (value, status.error)
        } else {
            (value, cx.theme().colors().text_accent)
        };
        let icon = if !state.finished {
            Icon::new(IconName::ArrowCircle)
                .size(IconSize::Small)
                .color(Color::Accent)
                .with_rotate_animation(2)
                .into_any_element()
        } else if failed {
            Icon::new(IconName::Warning)
                .size(IconSize::Small)
                .color(Color::Error)
                .into_any_element()
        } else if state.cancelled {
            Icon::new(IconName::Close)
                .size(IconSize::Small)
                .color(Color::Muted)
                .into_any_element()
        } else {
            Icon::new(IconName::Check)
                .size(IconSize::Small)
                .color(Color::Success)
                .into_any_element()
        };
        let can_retry = state
            .failed
            .iter()
            .any(|failure| !failure.destination.is_empty());

        v_flex()
            .id(("paste-card", self.job.id))
            .occlude()
            .w(px(360.))
            .p_3()
            .gap_1()
            .elevation_3(cx)
            .child(
                h_flex()
                    .gap_2()
                    .child(icon)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Label::new(self.title(&state)).truncate()),
                    )
                    .child(
                        IconButton::new("close", IconName::Close)
                            .icon_size(IconSize::Small)
                            .tooltip(Tooltip::text(if state.finished {
                                "Close"
                            } else {
                                "Hide (keeps copying)"
                            }))
                            .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                    ),
            )
            .child(
                Label::new(summary)
                    .size(LabelSize::Small)
                    .color(summary_color),
            )
            .when_some(current.filter(|_| !state.finished), |card, current| {
                card.child(
                    Label::new(short_path(&current))
                        .size(LabelSize::XSmall)
                        .color(Color::Muted)
                        .buffer_font(cx)
                        .truncate(),
                )
            })
            .child(div().pt_1().child(
                ProgressBar::new(("paste-bar", self.job.id), value, max, cx).fg_color(bar_color),
            ))
            .child(
                h_flex()
                    .pt_1()
                    .gap_1()
                    .justify_end()
                    .when(!state.finished, |row| {
                        row.child(
                            Button::new("cancel", "Cancel")
                                .label_size(LabelSize::Small)
                                .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                        )
                    })
                    .when(state.finished && failed, |row| {
                        row.child(
                            Button::new("details", "Show Details")
                                .label_size(LabelSize::Small)
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.show_details(window, cx)
                                    }),
                                ),
                        )
                        .when(can_retry, |row| {
                            row.child(
                                Button::new("retry", "Retry Failed")
                                    .label_size(LabelSize::Small)
                                    .style(ButtonStyle::Filled)
                                    .on_click(cx.listener(|this, _, _, cx| this.retry_failed(cx))),
                            )
                        })
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_the_end_of_paths() {
        assert_eq!(
            short_path("/var/www/api/vendor/Client.php"),
            "vendor/Client.php"
        );
        assert_eq!(short_path("C:\\site\\img\\hero.png"), "img/hero.png");
        assert_eq!(short_path("index.html"), "index.html");
    }

    #[test]
    fn rounds_time_left_up() {
        assert_eq!(format_duration(0.2), "1 s");
        assert_eq!(format_duration(59.), "59 s");
        assert_eq!(format_duration(61.), "2 min");
    }
}
