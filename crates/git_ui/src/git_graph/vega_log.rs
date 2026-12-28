//! VEGA: PhpStorm's Git Log around the graph's data: a row of filters, the
//! commit list and the selected commit's files and message. The Git window
//! (`vega_git_log`) puts the branch tree beside it.

use std::borrow::Cow;

use db::kvp::KeyValueStore;
use editor::EditorEvent;
use git::vega_log_filter::LogFilter;
use gpui::{PathPromptOptions, PromptLevel, relative};
use serde::{Deserialize, Serialize};
use ui::{IconPosition, PopoverMenu};
use vega_dialog::NameModal;

use super::*;
use crate::vega_git_commands;

const OPTIONS_KEY: &str = "vega_git_log_options";
const ROW_HEIGHT: Pixels = px(22.);
const COLUMN_WIDTH: f32 = 15.;
const DOT_RADIUS: f32 = 3.6;
/// Wider graphs are cut off, so the subjects stay readable.
const MAX_GRAPH_COLUMNS: usize = 12;
const SEARCH_DELAY: Duration = Duration::from_millis(300);
const DAY: i64 = 24 * 60 * 60;
const MAX_USERS: usize = 40;
const MIN_DETAILS_WIDTH: Pixels = px(180.);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct LogOptions {
    highlight_current_branch: bool,
    highlight_mine: bool,
    dim_merges: bool,
    hide_merges: bool,
    compact_refs: bool,
    tag_names: bool,
    author: bool,
    date: bool,
    hash: bool,
    details: bool,
}

impl Default for LogOptions {
    fn default() -> Self {
        Self {
            highlight_current_branch: true,
            highlight_mine: false,
            dim_merges: true,
            hide_merges: false,
            compact_refs: false,
            tag_names: true,
            author: true,
            date: true,
            hash: false,
            details: true,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DateFilter {
    Any,
    LastDays(i64),
    Range,
}

/// Several selected commits. They count only while the commit clicked last is
/// still the one whose details are shown.
struct Marks {
    shown: Oid,
    /// Where a range (⇧-click) starts.
    anchor: Oid,
    commits: Vec<Oid>,
}

pub(super) struct VegaLog {
    /// Set in a file's History tab.
    file: Option<RepoPath>,
    text_editor: Entity<Editor>,
    filter: LogFilter,
    date: DateFilter,
    options: LogOptions,
    /// Name and email, the most active first.
    users: Vec<(SharedString, SharedString)>,
    my_email: Option<SharedString>,
    details_width: Pixels,
    selected_file: Option<RepoPath>,
    /// The branches that contain a commit.
    branches_of: Option<(Oid, Vec<SharedString>)>,
    search_task: Task<()>,
    users_task: Task<()>,
    branches_task: Task<()>,
    /// Several selected commits; see [`Marks`].
    marks: Option<Marks>,
    _subscriptions: Vec<Subscription>,
}

struct DraggedDetails;

/// A line's way through the rows: its color and `(row, column)` corners.
struct GraphPath {
    color_idx: usize,
    points: Vec<(usize, usize)>,
}

impl GraphPath {
    fn new(line: &CommitLine) -> Self {
        let mut points = vec![(line.full_interval.start, line.child_column)];
        for segment in &line.segments {
            let &(row, column) = points.last().unwrap_or(&(0, 0));
            match *segment {
                CommitLineSegment::Straight { to_row } => points.push((to_row, column)),
                CommitLineSegment::Curve {
                    to_column,
                    on_row,
                    curve_kind: CurveKind::Checkout,
                } => {
                    if on_row > row + 1 {
                        points.push((on_row - 1, column));
                    }
                    points.push((on_row, to_column));
                }
                CommitLineSegment::Curve {
                    to_column,
                    on_row,
                    curve_kind: CurveKind::Merge,
                } => {
                    points.push(((row + 1).min(on_row), to_column));
                    points.push((on_row, to_column));
                }
            }
        }
        Self {
            color_idx: line.color_idx,
            points,
        }
    }

    /// The parts inside `row`: columns with the height in the row, from 0 at
    /// its top to 1 at its bottom.
    fn parts_in(&self, row: usize) -> impl Iterator<Item = [(f32, f32); 2]> {
        let top = row as f32 - 0.5;
        self.points.windows(2).filter_map(move |edge| {
            let [(from_row, from_column), (to_row, to_column)] = *edge else {
                return None;
            };
            let (from, to) = (from_row as f32, to_row as f32);
            let (start, end) = (from.max(top), to.min(top + 1.));
            if start >= end {
                return None;
            }
            let column = |at: f32| {
                from_column as f32
                    + (to_column as f32 - from_column as f32) * (at - from) / (to - from)
            };
            Some([(column(start), start - top), (column(end), end - top)])
        })
    }
}

/// With filters, commits between the shown ones are missing: without parents,
/// no lines are drawn and no lanes pile up.
pub(super) fn without_missing_parents<'a>(
    source: &LogSource,
    commits: &'a [Arc<InitialGraphCommitData>],
) -> Cow<'a, [Arc<InitialGraphCommitData>]> {
    match source {
        LogSource::Filtered(filter) if filter.has_gaps() => commits
            .iter()
            .map(|commit| {
                Arc::new(InitialGraphCommitData {
                    sha: commit.sha,
                    parents: SmallVec::new(),
                    ref_names: commit.ref_names.clone(),
                })
            })
            .collect(),
        _ => Cow::Borrowed(commits),
    }
}

/// `YYYY-MM-DD` as the first second of that day in `offset`.
fn day_start(text: &str, offset: UtcOffset) -> Option<i64> {
    let mut parts = text.trim().splitn(3, '-');
    let year = parts.next()?.parse().ok()?;
    let month: u8 = parts.next()?.parse().ok()?;
    let day = parts.next()?.parse().ok()?;
    let date = time::Date::from_calendar_date(year, month.try_into().ok()?, day).ok()?;
    Some(date.midnight().assume_offset(offset).unix_timestamp())
}

/// `from..to`, where either side can be missing. `to` includes that day.
fn date_range(text: &str, offset: UtcOffset) -> Option<(Option<i64>, Option<i64>)> {
    let (from, to) = text.split_once("..").unwrap_or((text, ""));
    let side = |text: &str| match text.trim() {
        "" => Some(None),
        text => day_start(text, offset).map(Some),
    };
    let (from, to) = (side(from)?, side(to)?);
    (from.is_some() || to.is_some()).then_some((from, to.map(|day| day + DAY - 1)))
}

fn date_range_problem(text: &str) -> Option<&'static str> {
    date_range(text, UtcOffset::UTC)
        .is_none()
        .then_some("Write it like 2026-12-01..2026-12-24, or 2026-12-01..")
}

/// PhpStorm's dates: "Today 10:43 AM", "Yesterday 4:12 PM", "24/12/26, 3:53 PM".
fn log_date(timestamp: i64, now: OffsetDateTime) -> String {
    let Ok(date) = OffsetDateTime::from_unix_timestamp(timestamp) else {
        return String::new();
    };
    let date = date.to_offset(now.offset());
    let (hour, period) = match date.hour() {
        hour @ 0..12 => (hour, "AM"),
        hour => (hour - 12, "PM"),
    };
    let hour = if hour == 0 { 12 } else { hour };
    let time = format!("{hour}:{:02} {period}", date.minute());
    if date.date() == now.date() {
        format!("Today {time}")
    } else if Some(date.date()) == now.date().previous_day() {
        format!("Yesterday {time}")
    } else {
        format!(
            "{:02}/{:02}/{:02}, {time}",
            date.day(),
            u8::from(date.month()),
            date.year().rem_euclid(100)
        )
    }
}

fn now_local() -> OffsetDateTime {
    OffsetDateTime::now_utc().to_offset(UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC))
}

/// `git shortlog -sne`: "    12\tName <email>".
fn parse_users(output: &str) -> Vec<(SharedString, SharedString)> {
    output
        .lines()
        .filter_map(|line| {
            let (_, user) = line.split_once('\t')?;
            let (name, email) = user.rsplit_once(" <")?;
            let email = email.strip_suffix('>')?;
            Some((name.to_string().into(), email.to_string().into()))
        })
        .take(MAX_USERS)
        .collect()
}

/// A ref's name without `refs/heads/` and the like.
pub(crate) fn short_ref_name(name: &str) -> &str {
    ["refs/heads/", "refs/remotes/", "refs/tags/"]
        .iter()
        .find_map(|prefix| name.strip_prefix(prefix))
        .unwrap_or(name)
}

impl GitGraph {
    /// A Log tab, or with `file` that file's History tab.
    pub(crate) fn vega_new_log(
        repo_id: RepositoryId,
        git_store: Entity<GitStore>,
        workspace: WeakEntity<Workspace>,
        file: Option<RepoPath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let options = KeyValueStore::global(cx)
            .read_kvp(OPTIONS_KEY)
            .log_err()
            .flatten()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_else(LogOptions::default);
        let filter = LogFilter {
            hide_merges: options.hide_merges && file.is_none(),
            ..Default::default()
        };
        let source = match &file {
            Some(path) => LogSource::Path(path.clone()),
            None if filter == LogFilter::default() => LogSource::All,
            None => LogSource::Filtered(Arc::new(filter.clone())),
        };
        let mut this = Self::new(repo_id, git_store, workspace, Some(source), window, cx);
        let text_editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Text or hash", window, cx);
            editor
        });
        let subscriptions = vec![
            cx.subscribe(&text_editor, |this, _, event: &EditorEvent, cx| {
                if matches!(event, EditorEvent::BufferEdited) {
                    this.vega_search_later(cx);
                }
            }),
        ];
        this.vega_log = Some(VegaLog {
            file,
            text_editor,
            filter,
            date: DateFilter::Any,
            options,
            users: Vec::new(),
            my_email: None,
            details_width: px(350.),
            selected_file: None,
            branches_of: None,
            search_task: Task::ready(()),
            users_task: Task::ready(()),
            branches_task: Task::ready(()),
            marks: None,
            _subscriptions: subscriptions,
        });
        this.vega_load_users(cx);
        this
    }

    #[cfg(test)]
    pub(crate) fn vega_state_for_test(&self) -> (LogSource, usize, Option<Oid>) {
        (
            self.log_source.clone(),
            self.graph_data.commits.len(),
            self.selected_commit_sha,
        )
    }

    pub(crate) fn vega_repository_id(&self) -> RepositoryId {
        self.repo_id
    }

    pub(crate) fn vega_file(&self) -> Option<&RepoPath> {
        self.vega_log.as_ref()?.file.as_ref()
    }

    pub(crate) fn vega_list_focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    /// The branch, tag or commit the log is limited to.
    pub(crate) fn vega_revision(&self) -> Option<&SharedString> {
        self.vega_log.as_ref()?.filter.revisions.first()
    }

    pub(crate) fn vega_set_revision(
        &mut self,
        revision: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.vega_change_filter(cx, |filter| {
            filter.revisions = revision.into_iter().collect()
        });
    }

    /// Shows a commit, without filters that could hide it.
    pub(crate) fn vega_show_commit(
        &mut self,
        sha: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(log) = &mut self.vega_log {
            log.date = DateFilter::Any;
            log.text_editor
                .update(cx, |editor, cx| editor.clear(window, cx));
            log.search_task = Task::ready(());
        }
        self.vega_change_filter(cx, |filter| *filter = LogFilter::default());
        self.select_commit_by_sha(sha, cx);
    }

    pub(crate) fn vega_set_repository(&mut self, repo_id: RepositoryId, cx: &mut Context<Self>) {
        if repo_id == self.repo_id {
            return;
        }
        self.set_repo_id(repo_id, cx);
        if let Some(log) = &mut self.vega_log {
            log.users.clear();
            log.branches_of = None;
        }
        self.vega_change_filter(cx, |filter| {
            filter.revisions.clear();
            filter.authors.clear();
            filter.paths.clear();
        });
        self.vega_load_users(cx);
    }

    fn vega_change_filter(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut LogFilter)) {
        let Some(log) = &mut self.vega_log else {
            return;
        };
        if log.file.is_some() {
            return;
        }
        let before = log.filter.clone();
        change(&mut log.filter);
        if log.filter == before {
            return;
        }
        let source = if log.filter == LogFilter::default() {
            LogSource::All
        } else {
            LogSource::Filtered(Arc::new(log.filter.clone()))
        };
        let old_source = std::mem::replace(&mut self.log_source, source);
        if matches!(old_source, LogSource::Filtered(_))
            && let Some(repository) = self.get_repository(cx)
        {
            // Every typed text is another log: keep only the shown one.
            repository.update(cx, |repository, _| {
                repository.vega_forget_graph_data(old_source, self.log_order)
            });
        }
        self.vega_reload(cx);
        self.table_interaction_state
            .read(cx)
            .scroll_handle
            .scroll_to_item(0, ScrollStrategy::Top);
    }

    fn vega_reload(&mut self, cx: &mut Context<Self>) {
        self.invalidate_state(cx);
        self.fetch_initial_graph_data(cx);
        // A log that was loaded before sends no events that would select it.
        let (_, is_loading) = self.commit_count_and_loading_state(cx);
        if let Some(sha) = self.pending_select_sha {
            self.select_commit_by_sha(sha, cx);
            if self.pending_select_sha.is_some() && !is_loading {
                self.pending_selection_not_found();
            }
        }
    }

    fn vega_search_later(&mut self, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DELAY).await;
            this.update(cx, |this, cx| this.vega_search_now(cx)).ok();
        });
        if let Some(log) = &mut self.vega_log {
            log.search_task = task;
        }
    }

    fn vega_search_now(&mut self, cx: &mut Context<Self>) {
        let Some(log) = &self.vega_log else {
            return;
        };
        let text = log.text_editor.read(cx).text(cx).trim().to_string();
        self.vega_change_filter(cx, |filter| filter.text = text.into());
    }

    fn vega_local_directory(&self, cx: &App) -> Option<Arc<std::path::Path>> {
        let workspace = self.workspace.upgrade()?;
        if !workspace.read(cx).project().read(cx).is_local() {
            return None;
        }
        Some(
            self.get_repository(cx)?
                .read(cx)
                .work_directory_abs_path
                .clone(),
        )
    }

    fn vega_load_users(&mut self, cx: &mut Context<Self>) {
        // The workspace may be mid-update when a tab is created.
        let task = cx.spawn(async move |this, cx| {
            let Some(directory) = this
                .read_with(cx, |this, cx| this.vega_local_directory(cx))
                .ok()
                .flatten()
            else {
                return;
            };
            let my_email = vega_git_commands::run(&directory, &["config", "user.email"])
                .await
                .ok()
                .map(|output| {
                    SharedString::from(String::from_utf8_lossy(&output).trim().to_string())
                })
                .filter(|email| !email.is_empty());
            this.update(cx, |this, cx| {
                if let Some(log) = &mut this.vega_log {
                    log.my_email = my_email;
                    cx.notify();
                }
            })
            .ok();
            let users = vega_git_commands::run(
                &directory,
                &["shortlog", "-sne", "--branches", "--remotes"],
            )
            .await
            .map(|output| parse_users(&String::from_utf8_lossy(&output)))
            .unwrap_or_default();
            this.update(cx, |this, cx| {
                if let Some(log) = &mut this.vega_log {
                    log.users = users;
                    cx.notify();
                }
            })
            .ok();
        });
        if let Some(log) = &mut self.vega_log {
            log.users_task = task;
        }
    }

    /// Finds which branches contain the selected commit.
    fn vega_load_branches_of_selection(&mut self, cx: &mut Context<Self>) {
        let Some(sha) = self.selected_commit_sha else {
            return;
        };
        let Some(log) = &mut self.vega_log else {
            return;
        };
        if log.branches_of.as_ref().is_some_and(|(of, _)| *of == sha) {
            return;
        }
        log.branches_of = Some((sha, Vec::new()));
        log.selected_file = None;
        let Some(directory) = self.vega_local_directory(cx) else {
            return;
        };
        let task = cx.spawn(async move |this, cx| {
            let revision = sha.to_string();
            let Some(output) = vega_git_commands::run(
                &directory,
                &[
                    "for-each-ref",
                    "--format=%(refname)",
                    "--contains",
                    &revision,
                    "refs/heads",
                    "refs/remotes",
                ],
            )
            .await
            .log_err() else {
                return;
            };
            let names = String::from_utf8_lossy(&output)
                .lines()
                .filter(|name| !name.ends_with("/HEAD"))
                .map(|name| SharedString::from(short_ref_name(name).to_string()))
                .collect();
            this.update(cx, |this, cx| {
                if let Some(log) = &mut this.vega_log
                    && log.branches_of.as_ref().is_some_and(|(of, _)| *of == sha)
                {
                    log.branches_of = Some((sha, names));
                    cx.notify();
                }
            })
            .ok();
        });
        if let Some(log) = &mut self.vega_log {
            log.branches_task = task;
        }
    }

    fn vega_set_options(&mut self, change: impl FnOnce(&mut LogOptions), cx: &mut Context<Self>) {
        let Some(log) = &mut self.vega_log else {
            return;
        };
        change(&mut log.options);
        let hide_merges = log.options.hide_merges;
        if let Some(json) = serde_json::to_string(&log.options).log_err() {
            let kvp = KeyValueStore::global(cx);
            db::write_and_log(cx, move || async move {
                kvp.write_kvp(OPTIONS_KEY.into(), json).await
            });
        }
        self.vega_change_filter(cx, |filter| filter.hide_merges = hide_merges);
        cx.notify();
    }

    pub(super) fn vega_render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        self.vega_load_branches_of_selection(cx);
        self.vega_forget_old_marks();
        let Some(log) = &self.vega_log else {
            return gpui::Empty.into_any_element();
        };
        let (show_details, details_width) = (log.options.details, log.details_width);
        let is_file = log.file.is_some();
        let border = cx.theme().colors().border_variant;
        div()
            .key_context("GitGraph")
            .track_focus(&self.focus_handle)
            .size_full()
            .on_action(cx.listener(|this, _: &OpenCommitView, window, cx| {
                this.open_selected_commit_view(window, cx);
            }))
            .on_action(cx.listener(
                |this, _: &crate::vega_git_log::ShowCommitMenu, window, cx| {
                    if let Some(ix) = this.selected_entry_idx {
                        this.vega_show_commit_menu(ix, window.mouse_position(), window, cx);
                    }
                },
            ))
            .on_action(
                cx.listener(|this, _: &crate::vega_git_log::SelectPreviousToo, _, cx| {
                    this.vega_extend_selection(-1, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::vega_git_log::SelectNextToo, _, cx| {
                    this.vega_extend_selection(1, cx)
                }),
            )
            .on_action(cx.listener(Self::copy_selected_commit_sha))
            .on_action(cx.listener(Self::copy_selected_commit_tag))
            .on_action(
                cx.listener(|this, _: &FocusSearch, window, cx| this.vega_focus_search(window, cx)),
            )
            .on_action(cx.listener(|this, _: &buffer_search::Deploy, window, cx| {
                this.vega_focus_search(window, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectFirst, window, cx| {
                if !this.graph_data.commits.is_empty() {
                    this.select_first(&SelectFirst, window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &SelectPrevious, window, cx| {
                if !this.graph_data.commits.is_empty() {
                    this.select_prev(&SelectPrevious, window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &SelectNext, window, cx| {
                if !this.graph_data.commits.is_empty() {
                    this.select_next(&SelectNext, window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &SelectLast, window, cx| {
                if !this.graph_data.commits.is_empty() {
                    this.select_last(&SelectLast, window, cx)
                }
            }))
            .on_action(cx.listener(Self::confirm))
            .child(
                h_flex()
                    .size_full()
                    .items_start()
                    .on_drag_move::<DraggedDetails>(cx.listener(
                        |this, event: &DragMoveEvent<DraggedDetails>, _, cx| {
                            let width = event.bounds.right() - event.event.position.x;
                            let most = (event.bounds.size.width - px(240.)).max(MIN_DETAILS_WIDTH);
                            if let Some(log) = &mut this.vega_log {
                                log.details_width = width.clamp(MIN_DETAILS_WIDTH, most);
                                cx.notify();
                            }
                        },
                    ))
                    .on_drop::<DraggedDetails>(|_, _, _| {})
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .when(!is_file, |this| this.child(self.vega_render_filters(cx)))
                            .child(self.vega_render_list(window, cx)),
                    )
                    .when(show_details, |this| {
                        this.child(
                            div()
                                .relative()
                                .flex_none()
                                .w(px(1.))
                                .h_full()
                                .bg(border)
                                .child(
                                    div()
                                        .id("vega-log-details-handle")
                                        .absolute()
                                        .left(px(-3.))
                                        .w(px(7.))
                                        .h_full()
                                        .cursor_col_resize()
                                        .block_mouse_except_scroll()
                                        .on_drag(DraggedDetails, |_, _, _, cx| {
                                            cx.new(|_| gpui::Empty)
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .w(details_width)
                                // Leaves room for the commits in a narrow window.
                                .max_w(relative(0.5))
                                .h_full()
                                .child(self.vega_render_details(window, cx)),
                        )
                    }),
            )
            .children(self.context_menu.as_ref().map(|context_menu| {
                deferred(
                    anchored()
                        .position(context_menu.position)
                        .anchor(Anchor::TopLeft)
                        .snap_to_window_with_margin(px(8.))
                        .child(context_menu.menu.clone()),
                )
                .with_priority(1)
            }))
            .into_any_element()
    }

    fn vega_focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(log) = &self.vega_log
            && log.file.is_none()
        {
            log.text_editor.focus_handle(cx).focus(window, cx);
        }
        cx.stop_propagation();
    }

    fn vega_render_filters(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors();
        let (border, background) = (colors.border_variant, colors.editor_background);
        h_flex()
            .flex_none()
            .h(px(34.))
            .w_full()
            .px_1p5()
            .gap_1()
            .border_b_1()
            .border_color(border)
            .children(self.vega_log.as_ref().map(|log| {
                let toggle = |id, label, on: bool| {
                    Button::new(id, label)
                        .label_size(LabelSize::XSmall)
                        .size(ButtonSize::None)
                        .color(Color::Muted)
                        .toggle_state(on)
                        .selected_label_color(Color::Accent)
                };
                h_flex()
                    .id("vega-log-search")
                    .flex_shrink(1.)
                    .w(px(235.))
                    .min_w(px(90.))
                    .h(px(24.))
                    .px_1p5()
                    .gap_1()
                    .overflow_hidden()
                    .rounded_md()
                    .border_1()
                    .border_color(border)
                    .bg(background)
                    .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| {
                        this.vega_search_now(cx);
                        this.focus_handle.focus(window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &Cancel, window, cx| {
                        if let Some(log) = &this.vega_log {
                            log.text_editor
                                .update(cx, |editor, cx| editor.clear(window, cx));
                        }
                        this.vega_search_now(cx);
                        this.focus_handle.focus(window, cx);
                    }))
                    .child(
                        Icon::new(IconName::MagnifyingGlass)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    )
                    .child(div().flex_1().min_w_0().child(log.text_editor.clone()))
                    .child(
                        toggle("vega-log-regex", ".*", log.filter.regex)
                            .tooltip(Tooltip::text("Regex"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.vega_change_filter(cx, |filter| filter.regex = !filter.regex)
                            })),
                    )
                    .child(
                        toggle("vega-log-case", "Aa", log.filter.case_sensitive)
                            .tooltip(Tooltip::text("Match Case"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.vega_change_filter(cx, |filter| {
                                    filter.case_sensitive = !filter.case_sensitive
                                })
                            })),
                    )
            }))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .children(self.vega_filter_button("Branch", cx))
                    .children(self.vega_filter_button("User", cx))
                    .children(self.vega_filter_button("Date", cx))
                    .children(self.vega_filter_button("Paths", cx)),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_0p5()
                    .when(self.vega_is_local(cx), |this| {
                        this.child(
                            IconButton::new("vega-log-cherry-pick", IconName::GitCommit)
                                .icon_size(IconSize::Small)
                                .icon_color(Color::Warning)
                                .disabled(!self.vega_can_cherry_pick(cx))
                                .tooltip(Tooltip::text("Cherry-Pick"))
                                .on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.vega_cherry_pick_selected(cx)
                                    }),
                                ),
                        )
                    })
                    .child(
                        IconButton::new("vega-log-refresh", IconName::RotateCw)
                            .icon_size(IconSize::Small)
                            .icon_color(Color::Success)
                            .tooltip(Tooltip::text("Refresh"))
                            .on_click(cx.listener(|this, _, _, cx| this.vega_refresh(cx))),
                    )
                    .child({
                        let graph = cx.weak_entity();
                        PopoverMenu::new("vega-log-options")
                            .trigger_with_tooltip(
                                IconButton::new("vega-log-options-trigger", IconName::Eye)
                                    .icon_size(IconSize::Small)
                                    .icon_color(Color::Info),
                                Tooltip::text("View Options"),
                            )
                            .anchor(Anchor::TopRight)
                            .menu(move |window, cx| Self::vega_options_menu(&graph, window, cx))
                    })
                    .child(
                        IconButton::new("vega-log-go-to", IconName::Crosshair)
                            .icon_size(IconSize::Small)
                            .icon_color(Color::Muted)
                            .tooltip(Tooltip::text("Go to Hash, Branch or Tag…"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.vega_ask_where_to_go(window, cx)
                            })),
                    ),
            )
    }

    fn vega_refresh(&mut self, cx: &mut Context<Self>) {
        GitStore::rescan_after_global_config_write(cx);
        if let Some(repository) = self.get_repository(cx) {
            repository.update(cx, |repository, _| {
                repository.vega_forget_graph_data(self.log_source.clone(), self.log_order)
            });
        }
        self.vega_reload(cx);
        self.vega_load_users(cx);
    }

    /// Goes to a commit by its hash, or to the commit of a branch or tag.
    fn vega_ask_where_to_go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let graph = cx.entity();
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.toggle_modal(window, cx, |window, cx| {
                    NameModal::with_validator(
                        "Go to Hash, Branch or Tag",
                        "Hash, branch or tag",
                        "",
                        |text| {
                            (text.is_empty() || text.starts_with('-'))
                                .then_some("Enter a hash, branch or tag")
                        },
                        move |text, window, cx| {
                            graph.update(cx, |graph, cx| graph.vega_go_to(text, window, cx))
                        },
                        window,
                        cx,
                    )
                });
            })
            .ok();
    }

    fn vega_go_to(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let directory = self.vega_local_directory(cx);
        cx.spawn_in(window, async move |this, cx| {
            let sha = match directory {
                Some(directory) => vega_git_commands::run(
                    &directory,
                    &["rev-parse", "--verify", &format!("{text}^{{commit}}")],
                )
                .await
                .ok()
                .map(|output| String::from_utf8_lossy(&output).trim().to_string()),
                None => Some(text.clone()),
            };
            match sha.filter(|sha| sha.parse::<Oid>().is_ok()) {
                Some(sha) => {
                    this.update_in(cx, |this, window, cx| {
                        this.vega_show_commit(&sha, window, cx)
                    })
                    .ok();
                }
                None => {
                    let answer = cx.update(|window, cx| {
                        window.prompt(
                            PromptLevel::Info,
                            &format!("No commit, branch or tag is called “{text}”"),
                            None,
                            &["OK"],
                            cx,
                        )
                    });
                    if let Ok(answer) = answer {
                        answer.await.ok();
                    }
                }
            }
        })
        .detach();
    }

    fn vega_filter_button(
        &self,
        name: &'static str,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let log = self.vega_log.as_ref()?;
        let filter = &log.filter;
        let value: Option<String> = match name {
            "Branch" => filter
                .revisions
                .first()
                .map(|name| short_ref_name(name).to_string()),
            "User" => filter.authors.first().map(|email| {
                if Some(email) == log.my_email.as_ref() {
                    return "me".to_string();
                }
                log.users
                    .iter()
                    .find(|(_, other)| other == email)
                    .map_or_else(|| email.to_string(), |(name, _)| name.to_string())
            }),
            "Date" => match log.date {
                DateFilter::Any => None,
                DateFilter::LastDays(1) => Some("last 24 hours".into()),
                DateFilter::LastDays(days) => Some(format!("last {days} days")),
                DateFilter::Range => {
                    let day = |time: Option<i64>| {
                        time.and_then(|time| OffsetDateTime::from_unix_timestamp(time).ok())
                            .map(|time| time.to_offset(now_local().offset()).date().to_string())
                            .unwrap_or_default()
                    };
                    Some(format!("{}..{}", day(filter.since), day(filter.until)))
                }
            },
            _ => filter.paths.first().map(|path| {
                let first = path.as_unix_str();
                match filter.paths.len() {
                    1 => first.to_string(),
                    count => format!("{first} +{}", count - 1),
                }
            }),
        };
        let label = match &value {
            Some(value) => format!("{name}: {}", util::truncate_and_trailoff(value, 28)),
            None => name.to_string(),
        };
        let graph = cx.weak_entity();
        Some(
            PopoverMenu::new(SharedString::from(format!("vega-log-filter-{name}")))
                .trigger(
                    Button::new(
                        SharedString::from(format!("vega-log-filter-button-{name}")),
                        label,
                    )
                    .color(if value.is_some() {
                        Color::Accent
                    } else {
                        Color::Muted
                    })
                    .end_icon(
                        Icon::new(IconName::ChevronDown)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    ),
                )
                .anchor(Anchor::TopLeft)
                .menu(move |window, cx| Self::vega_filter_menu(name, &graph, window, cx)),
        )
    }

    fn vega_filter_menu(
        name: &'static str,
        graph: &WeakEntity<Self>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Entity<ContextMenu>> {
        let this = graph.upgrade()?;
        let this = this.read(cx);
        let log = this.vega_log.as_ref()?;
        let filter = log.filter.clone();
        let date = log.date;
        let my_email = log.my_email.clone();
        let users = log.users.clone();
        let branches = this
            .get_repository(cx)
            .map(|repository| repository.read(cx).branch_list.clone())
            .unwrap_or_default();
        let graph = graph.clone();
        // An entry that changes the filter and is ticked when it is in use.
        let entry =
            move |menu: ContextMenu,
                  label: SharedString,
                  ticked: bool,
                  change: Rc<dyn Fn(&mut Self, &mut Window, &mut Context<Self>)>| {
                let graph = graph.clone();
                menu.toggleable_entry(label, ticked, IconPosition::End, None, move |window, cx| {
                    graph.update(cx, |this, cx| change(this, window, cx)).ok();
                })
            };
        Some(ContextMenu::build(window, cx, move |mut menu, _, _| {
            match name {
                "Branch" => {
                    let set = |revision: Option<SharedString>| -> Rc<dyn Fn(&mut Self, &mut Window, &mut Context<Self>)> {
                        Rc::new(move |this, _, cx| this.vega_set_revision(revision.clone(), cx))
                    };
                    let current = filter.revisions.first().cloned();
                    menu = entry(menu, "All Branches".into(), current.is_none(), set(None));
                    menu = entry(
                        menu,
                        "HEAD (Current Branch)".into(),
                        current.as_deref() == Some("HEAD"),
                        set(Some("HEAD".into())),
                    );
                    for (remote, title) in [(false, "Local"), (true, "Remote")] {
                        let mut branches = branches
                            .iter()
                            .filter(|branch| {
                                branch.is_remote() == remote && !branch.ref_name.ends_with("/HEAD")
                            })
                            .peekable();
                        if branches.peek().is_some() {
                            menu = menu.separator().header(title);
                        }
                        for branch in branches {
                            menu = entry(
                                menu,
                                branch.name().to_string().into(),
                                current.as_ref() == Some(&branch.ref_name),
                                set(Some(branch.ref_name.clone())),
                            );
                        }
                    }
                }
                "User" => {
                    let set = |email: Option<SharedString>| -> Rc<dyn Fn(&mut Self, &mut Window, &mut Context<Self>)> {
                        Rc::new(move |this, _, cx| {
                            let authors = email.iter().cloned().collect();
                            this.vega_change_filter(cx, |filter| filter.authors = authors)
                        })
                    };
                    let current = filter.authors.first().cloned();
                    menu = entry(menu, "All Users".into(), current.is_none(), set(None));
                    if let Some(me) = &my_email {
                        menu = entry(
                            menu,
                            "Me".into(),
                            current.as_ref() == Some(me),
                            set(Some(me.clone())),
                        );
                    }
                    menu = menu.separator();
                    for (name, email) in users
                        .iter()
                        .filter(|(_, email)| Some(email) != my_email.as_ref())
                    {
                        // One person can have several addresses.
                        let same_name = users.iter().filter(|(other, _)| other == name).count() > 1;
                        let label = if same_name {
                            format!("{name} <{email}>")
                        } else {
                            name.to_string()
                        };
                        menu = entry(
                            menu,
                            label.into(),
                            current.as_ref() == Some(email),
                            set(Some(email.clone())),
                        );
                    }
                }
                "Date" => {
                    for (label, value) in [
                        ("Any Time", DateFilter::Any),
                        ("Last 24 Hours", DateFilter::LastDays(1)),
                        ("Last 7 Days", DateFilter::LastDays(7)),
                        ("Last 30 Days", DateFilter::LastDays(30)),
                    ] {
                        menu = entry(
                            menu,
                            label.into(),
                            date == value,
                            Rc::new(move |this, _, cx| {
                                let since = match value {
                                    DateFilter::LastDays(days) => {
                                        Some(now_local().unix_timestamp() - days * DAY)
                                    }
                                    _ => None,
                                };
                                if let Some(log) = &mut this.vega_log {
                                    log.date = value;
                                }
                                this.vega_change_filter(cx, |filter| {
                                    filter.since = since;
                                    filter.until = None;
                                });
                            }),
                        );
                    }
                    menu = entry(
                        menu.separator(),
                        "Select…".into(),
                        date == DateFilter::Range,
                        Rc::new(|this, window, cx| this.vega_ask_for_dates(window, cx)),
                    );
                }
                _ => {
                    menu = entry(
                        menu,
                        "All Paths".into(),
                        filter.paths.is_empty(),
                        Rc::new(|this, _, cx| {
                            this.vega_change_filter(cx, |filter| filter.paths.clear())
                        }),
                    );
                    menu = entry(
                        menu,
                        "Select Files or Folders…".into(),
                        !filter.paths.is_empty(),
                        Rc::new(|this, window, cx| this.vega_ask_for_paths(window, cx)),
                    );
                }
            }
            menu
        }))
    }

    fn vega_ask_for_dates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let graph = cx.entity();
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.toggle_modal(window, cx, |window, cx| {
                    let today = now_local().date();
                    NameModal::with_validator(
                        "Commits Between Two Days",
                        "From..to",
                        &format!("{}..{today}", today - time::Duration::days(14)),
                        date_range_problem,
                        move |text, _, cx| {
                            graph.update(cx, |graph, cx| {
                                let Some((since, until)) = date_range(&text, now_local().offset())
                                else {
                                    return;
                                };
                                if let Some(log) = &mut graph.vega_log {
                                    log.date = DateFilter::Range;
                                }
                                graph.vega_change_filter(cx, |filter| {
                                    filter.since = since;
                                    filter.until = until;
                                });
                            })
                        },
                        window,
                        cx,
                    )
                });
            })
            .ok();
    }

    fn vega_ask_for_paths(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Show Commits".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            this.update(cx, |this, cx| {
                let Some(repository) = this.get_repository(cx) else {
                    return;
                };
                let paths: Vec<RepoPath> = paths
                    .iter()
                    .filter_map(|path| repository.read(cx).abs_path_to_repo_path(path))
                    .collect();
                // The repository's own folder means every path.
                let everything = paths.iter().any(|path| path.is_empty());
                this.vega_change_filter(cx, |filter| {
                    filter.paths = if everything { Vec::new() } else { paths }
                });
            })
            .ok();
        })
        .detach();
    }

    fn vega_options_menu(
        graph: &WeakEntity<Self>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Entity<ContextMenu>> {
        let options = graph
            .read_with(cx, |this, _| Some(this.vega_log.as_ref()?.options))
            .ok()??;
        let graph = graph.clone();
        Some(ContextMenu::build(window, cx, move |menu, _, _| {
            let option =
                |menu: ContextMenu, label: &'static str, on: bool, change: fn(&mut LogOptions)| {
                    let graph = graph.clone();
                    menu.toggleable_entry(label, on, IconPosition::End, None, move |_, cx| {
                        graph
                            .update(cx, |this, cx| this.vega_set_options(change, cx))
                            .ok();
                    })
                };
            let menu = menu.header("Highlight");
            let menu = option(
                menu,
                "Current Branch",
                options.highlight_current_branch,
                |o| o.highlight_current_branch = !o.highlight_current_branch,
            );
            let menu = option(menu, "My Commits", options.highlight_mine, |o| {
                o.highlight_mine = !o.highlight_mine
            });
            let menu = option(menu, "Merge Commits", options.dim_merges, |o| {
                o.dim_merges = !o.dim_merges
            });
            let menu = menu.separator().header("Show");
            let menu = option(menu, "Hide Merge Commits", options.hide_merges, |o| {
                o.hide_merges = !o.hide_merges
            });
            let menu = option(menu, "Compact References", options.compact_refs, |o| {
                o.compact_refs = !o.compact_refs
            });
            let menu = option(menu, "Tag Names", options.tag_names, |o| {
                o.tag_names = !o.tag_names
            });
            let menu = option(menu, "Details", options.details, |o| o.details = !o.details);
            let menu = menu.separator().header("Columns");
            let menu = option(menu, "Author", options.author, |o| o.author = !o.author);
            let menu = option(menu, "Date", options.date, |o| o.date = !o.date);
            option(menu, "Hash", options.hash, |o| o.hash = !o.hash)
        }))
    }

    fn vega_forget_old_marks(&mut self) {
        let shown = self.selected_commit_sha;
        if let Some(log) = &mut self.vega_log
            && log
                .marks
                .as_ref()
                .is_some_and(|marks| Some(marks.shown) != shown)
        {
            log.marks = None;
        }
    }

    /// The selected commits, newest first.
    pub(crate) fn vega_selected_commits(&self) -> Vec<Oid> {
        let marks = self.vega_log.as_ref().and_then(|log| log.marks.as_ref());
        match (marks, self.selected_commit_sha) {
            (Some(marks), Some(shown)) if marks.shown == shown => self
                .graph_data
                .commits
                .iter()
                .map(|commit| commit.data.sha)
                .filter(|sha| marks.commits.contains(sha))
                .collect(),
            (_, shown) => shown.into_iter().collect(),
        }
    }

    /// ⌘-click adds a commit to the selection or takes it out.
    pub(crate) fn vega_toggle_mark(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(sha) = self
            .graph_data
            .commits
            .get(ix)
            .map(|commit| commit.data.sha)
        else {
            return;
        };
        let mut commits = self.vega_selected_commits();
        let shown = if !commits.contains(&sha) {
            commits.push(sha);
            sha
        } else if commits.len() == 1 {
            return;
        } else {
            commits.retain(|commit| *commit != sha);
            match self.selected_commit_sha.filter(|shown| *shown != sha) {
                Some(shown) => shown,
                None => commits[0],
            }
        };
        self.vega_mark(shown, shown, commits, cx);
    }

    /// ⇧-click selects everything from the last clicked commit to this one.
    pub(crate) fn vega_mark_range(&mut self, ix: usize, cx: &mut Context<Self>) {
        let anchor = self
            .vega_log
            .as_ref()
            .and_then(|log| log.marks.as_ref())
            .filter(|marks| Some(marks.shown) == self.selected_commit_sha)
            .map(|marks| marks.anchor)
            .or(self.selected_commit_sha);
        let commits = &self.graph_data.commits;
        let from = anchor
            .and_then(|anchor| commits.iter().position(|commit| commit.data.sha == anchor))
            .unwrap_or(ix);
        let Some(range) = commits.get(from.min(ix)..=from.max(ix)) else {
            return;
        };
        let range: Vec<Oid> = range.iter().map(|commit| commit.data.sha).collect();
        let (anchor, shown) = (commits[from].data.sha, commits[ix].data.sha);
        self.vega_mark(shown, anchor, range, cx);
    }

    /// ⇧↑ and ⇧↓.
    fn vega_extend_selection(&mut self, by: isize, cx: &mut Context<Self>) {
        let ix = match self.selected_entry_idx {
            Some(ix) => ix.saturating_add_signed(by),
            None => 0,
        };
        if ix < self.graph_data.commits.len() {
            self.vega_mark_range(ix, cx);
        }
    }

    fn vega_mark(&mut self, shown: Oid, anchor: Oid, commits: Vec<Oid>, cx: &mut Context<Self>) {
        let ix = self
            .graph_data
            .commits
            .iter()
            .position(|commit| commit.data.sha == shown);
        if let Some(ix) = ix {
            self.select_entry(ix, ScrollStrategy::Nearest, cx);
        }
        if let Some(log) = &mut self.vega_log {
            log.marks = Some(Marks {
                shown,
                anchor,
                commits,
            });
        }
        cx.notify();
    }

    fn vega_render_list(&mut self, _: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let (commit_count, is_loading) = self.commit_count_and_loading_state(cx);
        let repository = self.get_repository(cx);
        let highlight = self
            .vega_log
            .as_ref()
            .is_some_and(|log| log.options.highlight_current_branch && log.file.is_none());
        if highlight && let Some(repository) = &repository {
            // Which commits are in the current branch comes from its own log.
            repository.update(cx, |repository, cx| {
                repository.graph_data(LogSource::Branch("HEAD".into()), self.log_order, 0..0, cx);
            });
        }
        if commit_count > 0 {
            return uniform_list(
                "vega-log-commits",
                commit_count,
                cx.processor(Self::vega_render_rows),
            )
            .flex_1()
            .w_full()
            .min_h_0()
            .track_scroll(&self.table_interaction_state.read(cx).scroll_handle)
            .into_any_element();
        }
        let error = repository.and_then(|repository| {
            repository
                .read(cx)
                .get_graph_data(self.log_source.clone(), self.log_order)?
                .error
                .clone()
        });
        let is_filtered = matches!(self.log_source, LogSource::Filtered(_));
        let message: SharedString = match error {
            // Git reports a hash it doesn't know as an error.
            Some(error) if !is_filtered || !error.contains("bad object") => {
                format!("Couldn't read the log: {error}").into()
            }
            None if is_loading => "Loading…".into(),
            _ if is_filtered => "No commits match these filters.".into(),
            _ => "No commits yet.".into(),
        };
        v_flex()
            .flex_1()
            .w_full()
            .p_6()
            .items_center()
            .child(Label::new(message).color(Color::Muted))
            .into_any_element()
    }

    fn vega_render_rows(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        const FETCH_RANGE: usize = 100;
        let (Some(repository), Some(log)) = (self.get_repository(cx), self.vega_log.as_ref())
        else {
            return Vec::new();
        };
        let commits = &self.graph_data.commits;
        let options = log.options;
        let my_email = log.my_email.clone();
        let is_file = log.file.is_some();
        let flat =
            is_file || matches!(&self.log_source, LogSource::Filtered(filter) if filter.has_gaps());
        let highlight = options.highlight_current_branch && !is_file;

        let data = repository.update(cx, |repository, cx| {
            let around = range.start.saturating_sub(FETCH_RANGE)
                ..(range.end + FETCH_RANGE).min(commits.len());
            for commit in &commits[around] {
                repository.fetch_commit_data(commit.data.sha, false, cx);
            }
            range
                .clone()
                .filter_map(|ix| commits.get(ix))
                .map(
                    |commit| match repository.fetch_commit_data(commit.data.sha, false, cx) {
                        CommitDataState::Loaded(data) => Some(data.clone()),
                        CommitDataState::Loading(_) => None,
                    },
                )
                .collect::<Vec<_>>()
        });
        let repository = repository.read(cx);
        let in_branch: Vec<bool> = {
            let head = highlight
                .then(|| {
                    repository.get_graph_data(LogSource::Branch("HEAD".into()), self.log_order)
                })
                .flatten();
            range
                .clone()
                .filter_map(|ix| commits.get(ix))
                .map(|commit| {
                    head.is_some_and(|head| head.commit_oid_to_index.contains_key(&commit.data.sha))
                })
                .collect()
        };
        let remotes: collections::HashSet<String> = repository
            .branch_list
            .iter()
            .filter_map(|branch| branch.remote_name().map(ToString::to_string))
            .collect();

        let paths: Vec<GraphPath> = if flat {
            Vec::new()
        } else {
            self.graph_data
                .lines
                .iter()
                .filter(|line| {
                    line.full_interval.start < range.end && line.full_interval.end >= range.start
                })
                .map(|line| GraphPath::new(line))
                .collect()
        };
        let columns = if flat {
            1
        } else {
            let dots = range.clone().filter_map(|ix| Some(commits.get(ix)?.lane));
            let lines = paths.iter().flat_map(|path| {
                path.points.windows(2).filter_map(|edge| {
                    (edge[0].0 < range.end && edge[1].0 + 1 > range.start)
                        .then_some(edge[0].1.max(edge[1].1))
                })
            });
            (dots.chain(lines).max().unwrap_or(0) + 1).min(MAX_GRAPH_COLUMNS)
        };
        let graph_width = px(12. + columns as f32 * COLUMN_WIDTH);

        let colors = cx.theme().colors();
        let is_focused = self.focus_handle.contains_focused(window, cx);
        let selected_background = if is_focused {
            colors.element_selected
        } else {
            colors.element_hover
        };
        let hover_background = colors.element_hover.opacity(0.6);
        let branch_background = cx.theme().status().info.opacity(0.08);
        let accents = cx.theme().accents().clone();
        let now = now_local();
        let marked = self.vega_selected_commits();
        let menu_target = self
            .context_menu
            .as_ref()
            .and_then(|menu| menu.target_entry_index);

        range
            .clone()
            .filter_map(|ix| Some((ix, commits.get(ix)?)))
            .zip(data)
            .zip(in_branch)
            .map(|(((ix, commit), data), in_branch)| {
                let is_selected = self.selected_entry_idx == Some(ix)
                    || menu_target == Some(ix)
                    || marked.contains(&commit.data.sha);
                let is_merge = data.as_ref().is_some_and(|data| data.parents.len() > 1);
                let is_mine = options.highlight_mine
                    && my_email.is_some()
                    && data.as_ref().map(|data| &data.author_email) == my_email.as_ref();
                let parts: Vec<_> = paths
                    .iter()
                    .flat_map(|path| {
                        let color = accents.color_for_index(path.color_idx as u32);
                        path.parts_in(ix).map(move |part| (part, color))
                    })
                    .collect();
                let lane = if flat { 0 } else { commit.lane };
                let dot_color = accents.color_for_index(commit.color_idx as u32);
                let graph = gpui::canvas(
                    |_, _, _| {},
                    move |bounds: Bounds<Pixels>, _: (), window: &mut Window, _: &mut App| {
                        let at = |column: f32, height: f32| {
                            point(
                                bounds.origin.x + px(14. + column * COLUMN_WIDTH),
                                bounds.origin.y + bounds.size.height * height,
                            )
                        };
                        for ([from, to], color) in parts {
                            let mut line = PathBuilder::stroke(px(1.6));
                            line.move_to(at(from.0, from.1));
                            line.line_to(at(to.0, to.1));
                            if let Ok(line) = line.build() {
                                window.paint_path(line, color);
                            }
                        }
                        let center = at(lane as f32, 0.5);
                        let radius = px(DOT_RADIUS);
                        let dot = Bounds::new(
                            point(center.x - radius, center.y - radius),
                            gpui::size(radius * 2., radius * 2.),
                        );
                        window.paint_quad(gpui::fill(dot, dot_color).corner_radii(radius));
                    },
                )
                .flex_none()
                .w(graph_width)
                .h_full();

                let text = |text: SharedString| Label::new(text).color(Color::Muted).truncate();
                let (subject, author, date) = match &data {
                    Some(data) => (
                        data.subject.clone(),
                        data.author_name.clone(),
                        log_date(data.commit_timestamp, now).into(),
                    ),
                    None => ("Loading…".into(), "".into(), SharedString::default()),
                };
                h_flex()
                    .id(("vega-log-row", ix))
                    .w_full()
                    .h(ROW_HEIGHT)
                    .pr_2()
                    .when(in_branch, |row| row.bg(branch_background))
                    .when(is_selected, |row| row.bg(selected_background))
                    .when(!is_selected, |row| {
                        row.hover(move |style| style.bg(hover_background))
                    })
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        let focus_handle = this.focus_handle.clone();
                        let modifiers = event.modifiers();
                        if !event.is_right_click() && (modifiers.secondary(cx) || modifiers.shift) {
                            focus_handle.focus(window, cx);
                            if modifiers.shift {
                                this.vega_mark_range(ix, cx);
                            } else {
                                this.vega_toggle_mark(ix, cx);
                            }
                            return;
                        }
                        if !event.is_right_click()
                            && let Some(log) = &mut this.vega_log
                        {
                            log.marks = None;
                        }
                        this.handle_entry_click(
                            ix,
                            event,
                            ScrollStrategy::Nearest,
                            Some(&focus_handle),
                            window,
                            cx,
                        );
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            let clicked = this.graph_data.commits.get(ix);
                            let clicked = clicked.map(|commit| commit.data.sha);
                            // A click on one of several keeps them selected.
                            if !clicked
                                .is_some_and(|sha| this.vega_selected_commits().contains(&sha))
                            {
                                this.select_entry(ix, ScrollStrategy::Nearest, cx);
                            }
                            this.vega_show_commit_menu(ix, event.position, window, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(div().flex_none().h_full().overflow_hidden().child(graph))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1p5()
                            .overflow_hidden()
                            .child(
                                div().min_w_0().child(
                                    Label::new(subject)
                                        .when(data.is_none(), |label| label.color(Color::Muted))
                                        .when(is_merge && options.dim_merges, |label| {
                                            label.color(Color::Muted)
                                        })
                                        .when(is_mine, |label| label.weight(gpui::FontWeight::BOLD))
                                        .truncate(),
                                ),
                            )
                            .children(Self::vega_ref_chips(
                                &commit.data.ref_names,
                                &remotes,
                                options,
                                colors.panel_background,
                                cx,
                            )),
                    )
                    .when(options.author, |row| {
                        row.child(div().flex_none().w(px(120.)).pl_2().child(text(author)))
                    })
                    .when(options.date, |row| {
                        row.child(div().flex_none().w(px(140.)).pl_2().child(text(date)))
                    })
                    .when(options.hash, |row| {
                        let hash = commit.data.sha.display_short().into();
                        row.child(div().flex_none().w(px(76.)).pl_2().child(text(hash)))
                    })
                    .into_any_element()
            })
            .collect()
    }

    /// The branches and tags at a commit: yellow local branches, blue remote
    /// ones and green tags.
    fn vega_ref_chips(
        names: &[SharedString],
        remotes: &collections::HashSet<String>,
        options: LogOptions,
        background: Hsla,
        cx: &App,
    ) -> Vec<gpui::AnyElement> {
        let mut chips: Vec<(SharedString, Color)> = names
            .iter()
            .filter(|name| !name.ends_with("/HEAD"))
            .filter_map(|decoration| {
                let is_tag = decoration.starts_with("tag: ");
                if is_tag && !options.tag_names {
                    return None;
                }
                let name = Self::ref_name_from_decoration(decoration)?;
                let color = if is_tag {
                    Color::Success
                } else if name
                    .split_once('/')
                    .is_some_and(|(remote, _)| remotes.contains(remote))
                {
                    Color::Info
                } else {
                    Color::Warning
                };
                Some((name, color))
            })
            .collect();
        let hidden = if options.compact_refs {
            chips.len().saturating_sub(1)
        } else {
            0
        };
        chips.truncate(chips.len() - hidden);
        if hidden > 0 {
            chips.push((format!("+{hidden}").into(), Color::Muted));
        }
        chips
            .into_iter()
            .map(|(name, color)| {
                div()
                    .flex_none()
                    .max_w(px(220.))
                    .px_1()
                    .rounded_sm()
                    .border_1()
                    .border_color(color.color(cx).opacity(0.8))
                    .bg(background)
                    .overflow_hidden()
                    .child(
                        Label::new(name)
                            .size(LabelSize::XSmall)
                            .line_height_style(LineHeightStyle::UiLabel)
                            .color(color)
                            .truncate(),
                    )
                    .into_any_element()
            })
            .collect()
    }

    fn vega_changed_files(&self, cx: &App) -> Vec<ChangedFileEntry> {
        self.selected_commit_diff
            .as_ref()
            .map(|diff| {
                diff.files
                    .iter()
                    .map(|file| ChangedFileEntry::from_commit_file(file, cx))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn vega_selected_file(&self, cx: &App) -> Option<ChangedFileEntry> {
        let selected = self.vega_log.as_ref()?.selected_file.as_ref()?;
        self.vega_changed_files(cx)
            .into_iter()
            .find(|file| file.repo_path == *selected)
    }

    fn vega_open_file_diff(
        &self,
        file: &ChangedFileEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let (Some(sha), Some(repository)) = (self.selected_commit_sha, self.get_repository(cx)) {
            file.open_in_commit_view(
                &sha.to_string().into(),
                &repository.downgrade(),
                &self.workspace,
                window,
                cx,
            );
        }
    }

    fn vega_set_folders_expanded(&mut self, expanded: bool, cx: &mut Context<Self>) {
        let folders =
            build_changed_file_tree_entries(self.vega_changed_files(cx), &HashMap::default());
        self.changed_files_expanded_dirs = folders
            .into_iter()
            .filter_map(|entry| match entry {
                ChangedFileTreeEntry::Directory(folder) => Some((folder.path, expanded)),
                ChangedFileTreeEntry::File(_) => None,
            })
            .collect();
        cx.notify();
    }

    fn vega_render_details(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let border = cx.theme().colors().border_variant;
        let has_commit = self.selected_commit_sha.is_some();
        let is_tree = self.changed_files_view_mode.is_tree();
        let button = |id, icon, color, enabled: bool| {
            IconButton::new(id, icon)
                .icon_size(IconSize::Small)
                .icon_color(color)
                .disabled(!enabled)
        };
        let toolbar = h_flex()
            .flex_none()
            .h(px(34.))
            .w_full()
            .px_1p5()
            .gap_0p5()
            .border_b_1()
            .border_color(border)
            .child(
                button(
                    "vega-log-diff",
                    IconName::FileDiff,
                    Color::Error,
                    has_commit,
                )
                .tooltip(Tooltip::text("Show Diff"))
                .on_click(
                    cx.listener(|this, _, window, cx| match this.vega_selected_file(cx) {
                        Some(file) => this.vega_open_file_diff(&file, window, cx),
                        None => this.open_selected_commit_view(window, cx),
                    }),
                ),
            )
            .child(
                button(
                    "vega-log-group",
                    IconName::ListTree,
                    Color::Info,
                    has_commit,
                )
                .toggle_state(is_tree)
                .tooltip(Tooltip::text("Group by Folder"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.changed_files_view_mode = this.changed_files_view_mode.toggled();
                    cx.notify();
                })),
            )
            .when(self.vega_is_local(cx), |this| {
                this.child(
                    button(
                        "vega-log-revert-file",
                        IconName::Undo,
                        Color::Muted,
                        self.vega_selected_file(cx).is_some(),
                    )
                    .tooltip(Tooltip::text("Revert Changes in Selected File"))
                    .on_click(
                        cx.listener(|this, _, window, cx| {
                            this.vega_revert_selected_file(window, cx)
                        }),
                    ),
                )
            })
            .child(div().flex_1())
            .child(
                button(
                    "vega-log-expand",
                    IconName::ExpandVertical,
                    Color::Muted,
                    has_commit && is_tree,
                )
                .tooltip(Tooltip::text("Expand All"))
                .on_click(cx.listener(|this, _, _, cx| this.vega_set_folders_expanded(true, cx))),
            )
            .child(
                button(
                    "vega-log-collapse",
                    IconName::ListCollapse,
                    Color::Muted,
                    has_commit && is_tree,
                )
                .tooltip(Tooltip::text("Collapse All"))
                .on_click(cx.listener(|this, _, _, cx| this.vega_set_folders_expanded(false, cx))),
            );
        let panel = v_flex().size_full().child(toolbar);
        if !has_commit {
            return panel
                .child(
                    v_flex().flex_1().p_4().items_center().child(
                        Label::new("Select a commit to see its changes").color(Color::Muted),
                    ),
                )
                .into_any_element();
        }

        let selected_count = self.vega_selected_commits().len();
        let files = self.vega_changed_files(cx);
        let file_count = files.len();
        let is_loading = self.selected_commit_diff.is_none();
        let entries = if is_tree {
            build_changed_file_tree_entries(files.clone(), &self.changed_files_expanded_dirs)
        } else {
            let mut files = files.clone();
            files.sort_by_key(|file| file.file_name.to_lowercase());
            files
                .into_iter()
                .map(|entry| {
                    ChangedFileTreeEntry::File(ChangedFileTreeStatusEntry { entry, depth: 0 })
                })
                .collect()
        };
        let entries = Rc::new(entries);
        let files = Rc::new(files);
        let list = uniform_list(
            "vega-log-files",
            entries.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                range
                    .filter_map(|ix| entries.get(ix).map(|entry| (ix, entry)))
                    .map(|(ix, entry)| this.vega_render_changed_file(ix, entry, &files, cx))
                    .collect()
            }),
        )
        .size_full()
        .track_scroll(&self.changed_files_scroll_handle);

        panel
            .child(
                h_flex()
                    .flex_none()
                    .h(ROW_HEIGHT)
                    .px_2()
                    .gap_1p5()
                    .when(is_tree, |this| {
                        this.child(chevron(true)).child(
                            FileIcons::get_folder_icon(true, std::path::Path::new(""), cx)
                                .map(Icon::from_path)
                                .unwrap_or_else(|| Icon::new(IconName::FolderOpen))
                                .color(Color::Muted),
                        )
                    })
                    .child(
                        Label::new(if is_loading {
                            "Loading…".to_string()
                        } else {
                            count_label(file_count)
                        })
                        .color(Color::Muted),
                    )
                    .when(selected_count > 1, |this| {
                        this.child(div().flex_1()).child(
                            Label::new(format!("Last of {selected_count} selected"))
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                                .truncate(),
                        )
                    }),
            )
            .child(div().flex_1().min_h_0().child(list).vertical_scrollbar_for(
                &self.changed_files_scroll_handle,
                window,
                cx,
            ))
            .children(self.vega_render_message(cx))
            .into_any_element()
    }

    fn vega_render_changed_file(
        &self,
        ix: usize,
        entry: &ChangedFileTreeEntry,
        files: &[ChangedFileEntry],
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let colors = cx.theme().colors();
        let (hover, selected) = (colors.element_hover, colors.element_selected);
        let row = |depth: usize| {
            h_flex()
                .id(("vega-log-file", ix))
                .w_full()
                .h(ROW_HEIGHT)
                .gap_1p5()
                .pr_2()
                .pl(px(8. + 16. * depth as f32))
                .overflow_hidden()
        };
        match entry {
            ChangedFileTreeEntry::Directory(folder) => {
                let inside = files
                    .iter()
                    .filter(|file| file.repo_path.starts_with(&folder.path))
                    .count();
                let (path, expanded) = (folder.path.clone(), folder.expanded);
                row(folder.depth + 1)
                    .hover(move |style| style.bg(hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.changed_files_expanded_dirs
                            .insert(path.clone(), !expanded);
                        cx.notify();
                    }))
                    .child(chevron(expanded))
                    .child(
                        FileIcons::get_folder_icon(expanded, folder.path.as_std_path(), cx)
                            .map(Icon::from_path)
                            .unwrap_or_else(|| Icon::new(IconName::Folder))
                            .color(Color::Muted),
                    )
                    .child(Label::new(folder.name.clone()).truncate())
                    .child(
                        div()
                            .flex_none()
                            .child(Label::new(count_label(inside)).color(Color::Muted)),
                    )
                    .into_any_element()
            }
            ChangedFileTreeEntry::File(file) => {
                let is_selected = self
                    .vega_log
                    .as_ref()
                    .is_some_and(|log| log.selected_file.as_ref() == Some(&file.entry.repo_path));
                let is_tree = self.changed_files_view_mode.is_tree();
                let status = file.entry.status;
                let color = if status.is_created() {
                    Color::VersionControlAdded
                } else if status.is_deleted() {
                    Color::Muted
                } else {
                    Color::Info
                };
                let clicked = file.entry.clone();
                row(if is_tree { file.depth + 1 } else { 0 })
                    .when(is_selected, |row| row.bg(selected))
                    .when(!is_selected, |row| row.hover(move |style| style.bg(hover)))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        if let Some(log) = &mut this.vega_log {
                            log.selected_file = Some(clicked.repo_path.clone());
                        }
                        if event.click_count() >= 2 {
                            this.vega_open_file_diff(&clicked, window, cx);
                        }
                        cx.notify();
                    }))
                    .when(is_tree, |row| row.child(div().flex_none().w(px(12.))))
                    .child(
                        FileIcons::get_icon(file.entry.repo_path.as_std_path(), cx)
                            .map(Icon::from_path)
                            .unwrap_or_else(|| Icon::new(IconName::File))
                            .color(Color::Muted),
                    )
                    .child(
                        div().flex_none().child(
                            Label::new(file.entry.file_name.clone())
                                .color(color)
                                .when(status.is_deleted(), |label| label.strikethrough()),
                        ),
                    )
                    .when(!is_tree, |row| {
                        row.child(
                            div().min_w_0().child(
                                Label::new(file.entry.dir_path.clone())
                                    .color(Color::Placeholder)
                                    .truncate(),
                            ),
                        )
                    })
                    .into_any_element()
            }
        }
    }

    fn vega_render_message(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let sha = self.selected_commit_sha?;
        let data = self.get_repository(cx)?.update(cx, |repository, cx| {
            match repository.fetch_commit_data(sha, false, cx) {
                CommitDataState::Loaded(data) => Some(data.clone()),
                CommitDataState::Loading(_) => None,
            }
        })?;
        let message = self
            .selected_commit_message
            .as_ref()
            .filter(|message| message.sha == sha)
            .map(|message| message.message.read(cx).source().clone())
            .unwrap_or_else(|| data.subject.clone());
        let message = message.trim();
        let (title, body) = message.split_once('\n').unwrap_or((message, ""));
        let author = format!(
            "{} {} <{}> on {}",
            sha.display_short(),
            data.author_name,
            data.author_email,
            log_date(data.commit_timestamp, now_local())
        );
        let branches = self
            .vega_log
            .as_ref()
            .and_then(|log| log.branches_of.as_ref())
            .filter(|(of, names)| *of == sha && !names.is_empty())
            .map(|(_, names)| {
                const SHOWN: usize = 12;
                let list = names
                    .iter()
                    .take(SHOWN)
                    .map(SharedString::as_ref)
                    .collect::<Vec<_>>()
                    .join(", ");
                let more = names.len().saturating_sub(SHOWN);
                format!(
                    "In {} {}: {list}{}",
                    names.len(),
                    if names.len() == 1 {
                        "branch"
                    } else {
                        "branches"
                    },
                    if more > 0 {
                        format!(" and {more} more")
                    } else {
                        String::new()
                    }
                )
            });
        Some(
            v_flex()
                .id("vega-log-message")
                .flex_none()
                .max_h(relative(0.45))
                .w_full()
                .p_3()
                .gap_2()
                .overflow_y_scroll()
                .border_t_1()
                .border_color(cx.theme().colors().border_variant)
                .child(
                    Label::new(title.to_string())
                        .size(LabelSize::Small)
                        .buffer_font(cx)
                        .weight(gpui::FontWeight::SEMIBOLD),
                )
                .when(!body.trim().is_empty(), |this| {
                    this.child(
                        Label::new(body.trim().to_string())
                            .size(LabelSize::Small)
                            .buffer_font(cx),
                    )
                })
                .child(Label::new(author).color(Color::Muted))
                .children(branches.map(|branches| Label::new(branches).color(Color::Muted))),
        )
    }
}

fn count_label(files: usize) -> String {
    format!("{files} {}", if files == 1 { "file" } else { "files" })
}

pub(crate) fn chevron(expanded: bool) -> impl IntoElement {
    div().flex_none().w(px(12.)).child(
        Icon::new(if expanded {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        })
        .size(IconSize::XSmall)
        .color(Color::Muted),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dates() {
        let now = OffsetDateTime::from_unix_timestamp(1_798_454_600).unwrap();
        let today = now.date().midnight().assume_utc().unix_timestamp();
        assert_eq!(log_date(today + 5 * 60, now), "Today 12:05 AM");
        assert_eq!(log_date(today - 60, now), "Yesterday 11:59 PM");
        assert_eq!(log_date(1_700_000_000, now), "14/11/23, 10:13 PM");

        let range = |text| date_range(text, UtcOffset::UTC);
        assert_eq!(
            range("1970-01-02..1970-01-02"),
            Some((Some(DAY), Some(2 * DAY - 1)))
        );
        assert_eq!(range("1970-01-02.."), Some((Some(DAY), None)));
        assert_eq!(range("..1970-01-01"), Some((None, Some(DAY - 1))));
        assert_eq!(range(".."), None);
        assert_eq!(range("1970-02-30.."), None);
    }

    #[test]
    fn test_users() {
        assert_eq!(
            parse_users("    12\tA B <a@b.c>\n     1\tNo Mail\n"),
            [("A B".into(), "a@b.c".into())]
        );
    }

    #[test]
    fn test_graph_paths() {
        let path = GraphPath {
            color_idx: 0,
            points: vec![(1, 0), (3, 0), (4, 1)],
        };
        let parts = |row| path.parts_in(row).collect::<Vec<_>>();
        assert!(parts(0).is_empty());
        assert_eq!(parts(1), [[(0., 0.5), (0., 1.)]]);
        assert_eq!(parts(3), [[(0., 0.), (0., 0.5)], [(0., 0.5), (0.5, 1.)]]);
        assert_eq!(parts(4), [[(0.5, 0.), (1., 0.5)]]);
        assert!(parts(5).is_empty());
    }
}
