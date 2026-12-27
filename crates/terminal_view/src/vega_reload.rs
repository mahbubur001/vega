//! VEGA: keeps terminals running across Reload Window (`workspace::vega_reload`).
//!
//! Before the window is rebuilt, every terminal shown in it is parked here under
//! the id its view was saved with. When the new window restores its terminal
//! panel and panes, [`TerminalView`]'s deserialize takes the parked terminal
//! instead of starting a new shell, so the session, its scrollback and any
//! running command carry on.

use std::time::{Duration, Instant};

use collections::HashMap;
use gpui::{App, Entity, Global, Task};
use terminal::Terminal;
use workspace::{ItemHandle as _, Workspace, WorkspaceId};

use crate::TerminalView;
use crate::terminal_panel::TerminalPanel;

/// Parked terminals older than this were never picked up (the reload failed).
const KEEP_FOR: Duration = Duration::from_secs(60);

#[derive(Default)]
struct ParkedTerminals(HashMap<(WorkspaceId, u64), (Entity<Terminal>, Instant)>);

impl Global for ParkedTerminals {}

pub(crate) fn init(cx: &mut App) {
    workspace::vega_reload::on_before_reload(
        |workspace, _window, cx| park_terminals(workspace, cx),
        cx,
    );
}

/// The terminal parked for this saved view, if a reload left one.
pub(crate) fn take_parked(
    workspace_id: WorkspaceId,
    item_id: u64,
    cx: &mut App,
) -> Option<Entity<Terminal>> {
    if !cx.has_global::<ParkedTerminals>() {
        return None;
    }
    let parked = &mut cx.global_mut::<ParkedTerminals>().0;
    parked.retain(|_, (_, at)| at.elapsed() < KEEP_FOR);
    parked
        .remove(&(workspace_id, item_id))
        .map(|(terminal, _)| terminal)
}

fn park_terminals(workspace: &Entity<Workspace>, cx: &mut App) -> Task<()> {
    let workspace = workspace.read(cx);
    let Some(workspace_id) = workspace.database_id() else {
        return Task::ready(());
    };
    let panel = workspace.panel::<TerminalPanel>(cx);
    let mut views: Vec<Entity<TerminalView>> = workspace
        .panes()
        .iter()
        .flat_map(|pane| {
            pane.read(cx)
                .items_of_type::<TerminalView>()
                .collect::<Vec<_>>()
        })
        .collect();
    if let Some(panel) = &panel {
        for pane in panel.read(cx).panes() {
            views.extend(pane.read(cx).items_of_type::<TerminalView>());
        }
    }
    let now = Instant::now();
    let terminals: Vec<_> = views
        .iter()
        .map(|view| (view.item_id().as_u64(), view.read(cx).terminal().clone()))
        .collect();
    let parked = &mut cx.default_global::<ParkedTerminals>().0;
    for (item_id, terminal) in terminals {
        parked.insert((workspace_id, item_id), (terminal, now));
    }
    match panel {
        Some(panel) => panel.update(cx, |panel, cx| panel.save_now(cx)),
        None => Task::ready(()),
    }
}
