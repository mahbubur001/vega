//! VEGA: the PhpStorm-style "Deployment" context submenu, shared by the project
//! panel, editor and tab context menus so each upstream menu only needs one line.

use std::path::Path;

use gpui::{Action, App, FocusHandle};
use ui::{Color, ContextMenu, FluentBuilder as _, IconName};
use zed_actions::deployment;

pub trait DeploymentMenuExt: Sized {
    /// Appends a separator and the "Deployment" submenu when `path` is inside a
    /// project root that has a deployment configuration. `focus` is where the
    /// submenu's actions are dispatched, like the parent menu's `context`.
    fn deployment_submenu(
        self,
        path: Option<&Path>,
        is_file: bool,
        focus: Option<FocusHandle>,
        cx: &App,
    ) -> Self;
}

impl DeploymentMenuExt for ContextMenu {
    fn deployment_submenu(
        self,
        path: Option<&Path>,
        is_file: bool,
        focus: Option<FocusHandle>,
        cx: &App,
    ) -> Self {
        let configured = path.is_some_and(|path| deployment::is_configured(path, cx));
        let default_server = path.and_then(|path| deployment::default_server_name(path, cx));
        self.when(configured, |menu| {
            menu.separator().submenu_with_colored_icon(
                deployment::MENU_LABEL,
                IconName::Server,
                Color::Accent,
                move |menu, _, _| {
                    let menu = match &focus {
                        Some(focus) => menu.context(focus.clone()),
                        None => menu,
                    };
                    deployment::menu_items(is_file, default_server.as_deref())
                        .into_iter()
                        .fold(menu, |menu, item| match item {
                            Some((label, action)) => menu.action(label, action),
                            None => menu.separator(),
                        })
                        .with_action_icons(deployment_icon)
                },
            )
        })
    }
}

/// The icon shown next to a "Deployment" submenu entry for `action`. Like
/// PhpStorm, only the four default-server entries have one.
fn deployment_icon(action: &dyn Action) -> Option<(IconName, Color)> {
    let action = action.as_any();
    if action.is::<deployment::UploadToDefaultServer>() {
        Some((IconName::ArrowUp, Color::Accent))
    } else if action.is::<deployment::DownloadFromDefaultServer>() {
        Some((IconName::Download, Color::Warning))
    } else if action.is::<deployment::CompareWithDeployedVersion>() {
        Some((IconName::Diff, Color::Error))
    } else if action.is::<deployment::SyncWithDeployed>() {
        Some((
            IconName::RotateCw,
            Color::Custom(gpui::rgb(0x3fb7a9).into()),
        ))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(is_file: bool, default_server: Option<&str>) -> Vec<String> {
        deployment::menu_items(is_file, default_server)
            .into_iter()
            .map(|item| item.map_or("---".to_string(), |(label, _)| label))
            .collect()
    }

    #[test]
    fn menu_items_follow_phpstorm_order() {
        assert_eq!(
            labels(true, None),
            [
                "Upload to Default Server",
                "Upload To…",
                "Download from Default Server",
                "Download From…",
                "---",
                "Compare Local File with Deployed Version",
                "Compare with Deployed To…",
                "Sync Local Subtree with Deployed",
                "Sync with Deployed To…",
                "Edit Remote File",
            ]
        );
    }

    #[test]
    fn menu_items_name_the_default_server() {
        let labels = labels(true, Some("Production"));
        assert_eq!(labels[0], "Upload to Production");
        assert_eq!(labels[2], "Download from Production");
        assert_eq!(labels[5], "Compare with Deployed Version on Production");
        assert_eq!(labels[7], "Sync with Deployed to Production…");
    }

    #[test]
    fn folders_cannot_be_compared() {
        assert!(
            !labels(false, None)
                .iter()
                .any(|label| label.starts_with("Compare"))
        );
    }

    #[gpui::test]
    fn is_configured_matches_whole_root_paths(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            cx.set_global(deployment::ConfiguredRoots(
                [std::path::PathBuf::from("/project")].into_iter().collect(),
            ));
            assert!(deployment::is_configured(
                Path::new("/project/src/main.rs"),
                cx
            ));
            assert!(!deployment::is_configured(Path::new("/other/main.rs"), cx));
            assert!(!deployment::is_configured(
                Path::new("/project-two/a.rs"),
                cx
            ));
        });
    }
}
