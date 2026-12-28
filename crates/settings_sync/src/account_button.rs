//! The GitHub account in the title bar: a Sign In button while signed out,
//! and entries for the title bar's user menu while signed in.

use gpui::{
    Action, Animation, AnimationExt as _, AnyElement, App, Div, Entity, FontWeight, Subscription,
    pulsating_between,
};
use std::time::Duration;
use ui::{
    Avatar, CommonAnimationExt as _, ContextMenu, Indicator, ListItemSpacing, Tooltip, prelude::*,
};

use crate::account::{AccountStatus, GitHubAccount};
use crate::engine::{SettingsSync, SyncStatus};
use crate::{
    ShowHistory, SignIn, SignOut, SyncNow, TurnOffSync, TurnOnSync, UseLocalSettings,
    UseSyncedSettings,
};

/// Shows Sign In, or progress while signing in. Renders nothing once signed
/// in; the account then lives in the user menu.
pub struct AccountButton {
    account: Option<Entity<GitHubAccount>>,
    _subscription: Option<Subscription>,
}

impl AccountButton {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let account = GitHubAccount::global(cx);
        let subscription = account
            .as_ref()
            .map(|account| cx.observe(account, |_, _, cx| cx.notify()));
        Self {
            account,
            _subscription: subscription,
        }
    }
}

impl Render for AccountButton {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(account) = &self.account else {
            return div().into_any_element();
        };

        match account.read(cx).status() {
            AccountStatus::Starting | AccountStatus::SignedIn(_) => div().into_any_element(),
            AccountStatus::SignedOut | AccountStatus::Error(_) => {
                Button::new("github-sign-in", "Sign In")
                    .label_size(LabelSize::Small)
                    .start_icon(Icon::new(IconName::Github).size(IconSize::Small))
                    .tooltip(Tooltip::text("Sign in with GitHub to sync settings"))
                    .on_click(|_, window, cx| window.dispatch_action(SignIn.boxed_clone(), cx))
                    .into_any_element()
            }
            AccountStatus::SigningIn { .. } => Label::new("Signing in…")
                .size(LabelSize::Small)
                .color(Color::Muted)
                .with_animation(
                    "github-signing-in",
                    Animation::new(Duration::from_secs(2))
                        .repeat()
                        .with_easing(pulsating_between(0.4, 0.8)),
                    |label, delta| label.alpha(delta),
                )
                .into_any_element(),
        }
    }
}

/// Re-renders the observing view when the account or sync status changes.
pub fn observe_account<T: 'static>(cx: &mut Context<T>) -> Vec<Subscription> {
    let mut subscriptions = Vec::new();
    if let Some(account) = GitHubAccount::global(cx) {
        subscriptions.push(cx.observe(&account, |_, _, cx| cx.notify()));
    }
    if let Some(sync) = SettingsSync::global(cx) {
        subscriptions.push(cx.observe(&sync, |_, _, cx| cx.notify()));
    }
    subscriptions
}

/// The signed-in user's avatar, with a dot when sync needs attention.
pub fn account_avatar(cx: &App) -> Option<Avatar> {
    let user = GitHubAccount::global(cx)?.read(cx).user()?.clone();
    let indicator_color = match sync_state(cx).0 {
        SyncStatus::Conflict(_) => Some(Color::Warning),
        SyncStatus::Error(_) => Some(Color::Error),
        _ => None,
    };
    Some(
        Avatar::new(user.avatar_url).when_some(indicator_color, |avatar, color| {
            avatar.indicator(
                div()
                    .absolute()
                    .bottom_0()
                    .right_0()
                    .child(Indicator::dot().color(color)),
            )
        }),
    )
}

/// Adds the GitHub account and Settings Sync entries to the top of the user
/// menu. Adds nothing while signed out.
pub fn add_account_entries(menu: ContextMenu, cx: &App) -> ContextMenu {
    let Some(user) = GitHubAccount::global(cx).and_then(|account| account.read(cx).user().cloned())
    else {
        return menu;
    };
    let (sync_status, sync_enabled, _) = sync_state(cx);
    let profile_url = format!("https://github.com/{}", user.login);

    let menu = menu
        .fixed_width(rems(18.).into())
        .spacing(ListItemSpacing::Sparse)
        .custom_entry(
            move |_, _| {
                h_flex()
                    .w_full()
                    .py_1()
                    .gap_2()
                    .child(Avatar::new(user.avatar_url.clone()).size(px(32.)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                Label::new(user.login.clone())
                                    .weight(FontWeight::SEMIBOLD)
                                    .truncate(),
                            )
                            .child(
                                Label::new("GitHub account")
                                    .size(LabelSize::Small)
                                    .color(Color::Muted),
                            ),
                    )
                    .child(
                        Icon::new(IconName::ArrowUpRight)
                            .size(IconSize::Small)
                            .color(Color::Muted),
                    )
                    .into_any_element()
            },
            move |_, cx| cx.open_url(&profile_url),
        )
        .separator();

    let menu = match status_action(&sync_status, sync_enabled) {
        Some((label, action)) => menu.custom_entry(
            move |_, cx| status_row(Some(label), cx),
            move |window, cx| window.dispatch_action(action.boxed_clone(), cx),
        ),
        None => menu.custom_row(|_, cx| status_row(None, cx)),
    };
    let menu = if matches!(sync_status, SyncStatus::Conflict(_)) {
        menu.custom_entry(
            |_, cx| choice("Keep This Machine's Settings", cx),
            |window, cx| window.dispatch_action(UseLocalSettings.boxed_clone(), cx),
        )
        .custom_entry(
            |_, cx| choice("Use Settings from GitHub", cx),
            |window, cx| window.dispatch_action(UseSyncedSettings.boxed_clone(), cx),
        )
    } else {
        menu
    };
    let menu = if sync_enabled {
        menu.submenu_with_colored_icon(
            "Settings Sync",
            IconName::ArrowCircle,
            Color::Muted,
            |menu, _, _| {
                menu.action("Sync History…", ShowHistory.boxed_clone())
                    .action("Turn Off Settings Sync", TurnOffSync.boxed_clone())
                    .with_action_icons(menu_icon)
            },
        )
    } else {
        menu
    };
    menu.separator()
}

/// Adds "Sign Out" at the bottom of the user menu while signed in.
pub fn add_sign_out_entry(menu: ContextMenu, cx: &App) -> ContextMenu {
    let is_signed_in =
        GitHubAccount::global(cx).is_some_and(|account| account.read(cx).user().is_some());
    if is_signed_in {
        menu.separator()
            .action("Sign Out", SignOut.boxed_clone())
            .with_action_icons(menu_icon)
    } else {
        menu
    }
}

fn menu_icon(action: &dyn Action) -> Option<(IconName, Color)> {
    let action = action.as_any();
    let icon = if action.is::<ShowHistory>() {
        IconName::Clock
    } else if action.is::<TurnOffSync>() {
        IconName::Power
    } else if action.is::<SignOut>() {
        IconName::Exit
    } else {
        return None;
    };
    Some((icon, Color::Muted))
}

/// The button of the sync row and what it does; `None` while there is nothing
/// to do.
fn status_action(status: &SyncStatus, enabled: bool) -> Option<(&'static str, Box<dyn Action>)> {
    match status {
        SyncStatus::Conflict(_) => None,
        _ if !enabled => Some(("Turn On", TurnOnSync.boxed_clone())),
        SyncStatus::Syncing => None,
        SyncStatus::Error(_) => Some(("Try Again", SyncNow.boxed_clone())),
        SyncStatus::Off | SyncStatus::Idle => Some(("Sync Now", SyncNow.boxed_clone())),
    }
}

/// The state of Settings Sync, read again whenever the menu is drawn. The
/// whole row is the menu entry, so `button` only looks like one.
fn status_row(button: Option<&'static str>, cx: &App) -> AnyElement {
    let (status, _, last_synced) = sync_state(cx);
    let (title, detail) = status_text(&status, last_synced);
    let (icon, color) = match &status {
        SyncStatus::Off => (IconName::CloudDownload, Color::Muted),
        SyncStatus::Idle => (IconName::Check, Color::Success),
        SyncStatus::Syncing => (IconName::LoadCircle, Color::Accent),
        SyncStatus::Conflict(_) => (IconName::Warning, Color::Warning),
        SyncStatus::Error(_) => (IconName::XCircle, Color::Error),
    };
    let icon = Icon::new(icon).size(IconSize::Small).color(color);
    h_flex()
        .w_full()
        .py_0p5()
        .gap_1p5()
        .child(if status == SyncStatus::Syncing {
            icon.with_rotate_animation(2).into_any_element()
        } else {
            icon.into_any_element()
        })
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(Label::new(title))
                .when_some(detail, |this, detail| {
                    this.child(
                        Label::new(detail)
                            .size(LabelSize::Small)
                            .color(Color::Muted)
                            .line_clamp(3),
                    )
                }),
        )
        .when_some(button, |this, label| {
            this.child(button_look(label, cx).flex_none())
        })
        .into_any_element()
}

fn choice(label: &'static str, cx: &App) -> AnyElement {
    div()
        .w_full()
        .pl_6()
        .child(button_look(label, cx).w_full())
        .into_any_element()
}

fn button_look(label: &'static str, cx: &App) -> Div {
    let colors = cx.theme().colors();
    div()
        .px_2()
        .py_0p5()
        .rounded_sm()
        .border_1()
        .border_color(colors.border)
        .bg(colors.element_background)
        .child(Label::new(label).size(LabelSize::Small))
}

fn sync_state(cx: &App) -> (SyncStatus, bool, Option<std::time::SystemTime>) {
    SettingsSync::global(cx)
        .map(|sync| {
            let sync = sync.read(cx);
            (sync.status().clone(), sync.is_enabled(), sync.last_synced())
        })
        .unwrap_or((SyncStatus::Off, false, None))
}

/// "just now", "5 min ago", "3 h ago" or "2 days ago".
fn time_ago(elapsed: std::time::Duration) -> String {
    let minutes = elapsed.as_secs() / 60;
    match minutes {
        0 => "just now".into(),
        1..=59 => format!("{minutes} min ago"),
        60..=1439 => format!("{} h ago", minutes / 60),
        _ => match minutes / 1440 {
            1 => "1 day ago".into(),
            days => format!("{days} days ago"),
        },
    }
}

/// What the sync row says: a title, and a smaller line below it.
fn status_text(
    status: &SyncStatus,
    last_synced: Option<std::time::SystemTime>,
) -> (SharedString, Option<SharedString>) {
    let since = last_synced
        .and_then(|time| time.elapsed().ok())
        .map(time_ago);
    match status {
        SyncStatus::Off => (
            "Settings Sync is off".into(),
            Some("Keep settings on GitHub".into()),
        ),
        SyncStatus::Idle => ("Settings synced".into(), since.map(Into::into)),
        SyncStatus::Syncing => (
            "Syncing settings…".into(),
            since.map(|since| format!("Last synced {since}").into()),
        ),
        SyncStatus::Conflict(labels) => (
            "Choose which settings to keep".into(),
            Some(format!("Changed here and on GitHub: {}", labels.join(", ")).into()),
        ),
        SyncStatus::Error(message) => (
            "Settings didn't sync".into(),
            Some(message.to_string().into()),
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn time_ago_reads_naturally() {
        assert_eq!(time_ago(Duration::from_secs(20)), "just now");
        assert_eq!(time_ago(Duration::from_secs(5 * 60)), "5 min ago");
        assert_eq!(time_ago(Duration::from_secs(3 * 3600 + 10)), "3 h ago");
        assert_eq!(time_ago(Duration::from_secs(26 * 3600)), "1 day ago");
        assert_eq!(time_ago(Duration::from_secs(3 * 86400)), "3 days ago");
    }

    #[test]
    fn the_sync_row_fits_the_state() {
        let an_hour_ago = std::time::SystemTime::now() - Duration::from_secs(3600);
        let row = |status: SyncStatus, enabled, last_synced| {
            let (title, detail) = status_text(&status, last_synced);
            let button = status_action(&status, enabled).map(|(label, _)| label);
            (
                title.to_string(),
                detail.map(|text| text.to_string()),
                button,
            )
        };
        assert_eq!(
            row(SyncStatus::Idle, true, Some(an_hour_ago)),
            (
                "Settings synced".into(),
                Some("1 h ago".into()),
                Some("Sync Now")
            )
        );
        assert_eq!(row(SyncStatus::Idle, true, None).1, None);
        assert_eq!(row(SyncStatus::Syncing, true, None).2, None);
        assert_eq!(row(SyncStatus::Off, false, None).2, Some("Turn On"));
        assert_eq!(
            row(SyncStatus::Error("No connection".into()), true, None),
            (
                "Settings didn't sync".into(),
                Some("No connection".into()),
                Some("Try Again")
            )
        );
        // The two choices below the row are the way out of a conflict.
        assert_eq!(
            row(SyncStatus::Conflict(vec!["Keymap".into()]), true, None),
            (
                "Choose which settings to keep".into(),
                Some("Changed here and on GitHub: Keymap".into()),
                None
            )
        );
    }
}
