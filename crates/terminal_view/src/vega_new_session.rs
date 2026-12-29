//! PhpStorm's "New Predefined Session": the arrow next to + in the terminal
//! panel. It lists the shells and AI agents found on this computer, and the
//! servers in the SSH config file.

use std::path::Path;

use gpui::{Action, App, Entity, FocusHandle, SharedString, WeakEntity, Window, rgb};
use task::{RevealStrategy, Shell};
use terminal::terminal_settings::TerminalSettings;
use ui::{ButtonLike, ContextMenu, PopoverMenu, PopoverMenuHandle, Tooltip, prelude::*};
use util::ResultExt as _;
use vega_dialog::NameModal;
use workspace::Workspace;

use crate::{default_working_directory, terminal_panel::TerminalPanel};

/// Shells worth offering, in the menu's order. `/etc/shells` also names old
/// ones (csh, dash, ksh); those are only shown when they are the default.
const SHELLS: &[&str] = if cfg!(windows) {
    &["pwsh", "powershell", "cmd", "bash", "nu"]
} else {
    &["zsh", "bash", "fish", "nu", "pwsh", "sh"]
};

/// Program, name and icon.
const AGENTS: &[(&str, &str, IconName)] = &[
    ("claude", "Claude Code", IconName::AiClaude),
    ("codex", "Codex", IconName::AiOpenAi),
    ("opencode", "OpenCode", IconName::AiOpenCode),
    ("gemini", "Gemini CLI", IconName::AiGemini),
    ("junie", "Junie", IconName::Sparkle),
];

/// Their hosts are for Git, not for a terminal.
const GIT_HOSTS: &[&str] = &[
    "github.com",
    "gist.github.com",
    "gitlab.com",
    "bitbucket.org",
    "codeberg.org",
    "ssh.dev.azure.com",
];

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct SessionIcon(IconName);

impl SessionIcon {
    pub(crate) fn parts(self) -> (IconName, Color) {
        let color = match self.0 {
            IconName::AiClaude => Color::Custom(rgb(0xd97757).into()),
            _ => Color::Muted,
        };
        (self.0, color)
    }
}

#[derive(Debug, PartialEq)]
struct SshHost {
    name: String,
    address: Option<String>,
}

fn file_name(program: &str) -> &str {
    Path::new(program)
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or(program)
}

/// Name and program of the shells other than the default one.
fn other_shells(default: &str, etc_shells: &str) -> Vec<(&'static str, String)> {
    SHELLS
        .iter()
        .filter(|name| **name != file_name(default))
        .filter_map(|name| {
            let listed = etc_shells
                .lines()
                .map(str::trim)
                .find(|line| line.starts_with('/') && file_name(line) == *name)
                .filter(|path| Path::new(path).exists())
                .map(str::to_string);
            let program = listed.or_else(|| {
                // Shells from Homebrew are often missing in `/etc/shells`.
                let path = which::which(name).ok()?;
                Some(path.to_string_lossy().into_owned())
            })?;
            Some((*name, program))
        })
        .collect()
}

/// The named hosts of an SSH config file, in its order.
fn ssh_hosts(config: &str) -> Vec<SshHost> {
    struct Block {
        names: Vec<String>,
        host_name: Option<String>,
        user: Option<String>,
    }
    let mut blocks: Vec<Block> = Vec::new();
    let mut in_host = false;
    for line in config.lines() {
        let line = line.trim();
        let Some((keyword, value)) = line.split_once(|c: char| c.is_whitespace() || c == '=')
        else {
            continue;
        };
        let value = value.trim_start_matches(|c: char| c.is_whitespace() || c == '=');
        let first = || value.split_whitespace().next().map(str::to_string);
        match keyword.to_ascii_lowercase().as_str() {
            "host" => {
                in_host = true;
                blocks.push(Block {
                    names: value
                        .split_whitespace()
                        .map(|name| name.trim_matches('"'))
                        .filter(|name| !name.is_empty() && !name.starts_with(['!', '-', '#']))
                        .filter(|name| !name.contains(['*', '?']))
                        .map(str::to_string)
                        .collect(),
                    host_name: None,
                    user: None,
                });
            }
            "match" => in_host = false,
            // SSH uses the first value it finds.
            "hostname" if in_host => {
                if let Some(block) = blocks.last_mut() {
                    block.host_name = block.host_name.take().or_else(first);
                }
            }
            "user" if in_host => {
                if let Some(block) = blocks.last_mut() {
                    block.user = block.user.take().or_else(first);
                }
            }
            _ => {}
        }
    }

    let mut hosts: Vec<SshHost> = Vec::new();
    for block in blocks {
        for name in block.names {
            let host = block.host_name.as_deref().unwrap_or(&name);
            if GIT_HOSTS.contains(&host.to_ascii_lowercase().as_str())
                || hosts.iter().any(|host| host.name == name)
            {
                continue;
            }
            let address = match (&block.user, &block.host_name) {
                (Some(user), _) => Some(format!("{user}@{host}")),
                (None, Some(host_name)) => Some(host_name.clone()),
                (None, None) => None,
            };
            hosts.push(SshHost { name, address });
        }
    }
    hosts
}

/// What was typed in "New SSH Session": `user@host`, with SSH's options if
/// needed, or a whole `ssh …` command.
fn ssh_arguments(text: &str) -> Option<Vec<String>> {
    let mut arguments = shlex::split(text)?;
    if arguments.first().is_some_and(|first| first == "ssh") {
        arguments.remove(0);
    }
    arguments
        .iter()
        .any(|argument| !argument.starts_with('-'))
        .then_some(arguments)
}

fn ssh_problem(text: &str) -> Option<&'static str> {
    ssh_arguments(text)
        .is_none()
        .then_some("Enter a server, such as user@example.com.")
}

fn ssh_title(arguments: &[String]) -> String {
    arguments
        .iter()
        .find(|argument| !argument.starts_with('-') && argument.contains('@'))
        .or(arguments.last())
        .cloned()
        .unwrap_or_default()
}

/// Runs `command` in the user's shell, and leaves them at its prompt when the
/// command ends. Run on its own, a failed connection would close the tab before
/// its message can be read.
fn run_in_shell(command: Vec<String>, title: String, shell: &str) -> Shell {
    let quoted = shlex::try_join(command.iter().map(String::as_str)).ok();
    let quoted_shell = shlex::try_quote(shell).ok();
    let (program, args) = match (quoted, quoted_shell, file_name(shell)) {
        (Some(command), Some(quoted_shell), "zsh" | "bash" | "fish" | "ksh" | "dash" | "sh")
            if cfg!(unix) =>
        {
            let script = format!("{command}; exec {quoted_shell} -l");
            let args = ["-l", "-i", "-c", &script].map(str::to_string).to_vec();
            (shell.to_string(), args)
        }
        (Some(command), Some(quoted_shell), _) if cfg!(unix) => {
            let script = format!("{command}; exec {quoted_shell}");
            ("/bin/sh".to_string(), vec!["-c".to_string(), script])
        }
        _ => {
            let mut command = command.into_iter();
            (command.next().unwrap_or_default(), command.collect())
        }
    };
    Shell::WithArguments {
        program,
        args,
        title_override: Some(title),
    }
}

impl TerminalPanel {
    fn start_session(
        &mut self,
        shell: Shell,
        icon: Option<SessionIcon>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace().upgrade() else {
            return;
        };
        let workspace = workspace.read(cx);
        // The session runs on this computer, where a remote folder doesn't exist.
        let directory = workspace
            .project()
            .read(cx)
            .is_local()
            .then(|| default_working_directory(workspace, cx))
            .flatten();
        self.add_terminal(
            move |project, cx| project.create_local_terminal_with_shell(directory, shell, cx),
            icon,
            RevealStrategy::Always,
            window,
            cx,
        )
        .detach_and_log_err(cx);
    }

    fn start_command(
        &mut self,
        command: Vec<String>,
        title: String,
        icon: IconName,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shell = run_in_shell(command, title, &default_shell(cx));
        self.start_session(shell, Some(SessionIcon(icon)), window, cx);
    }

    fn start_ssh(&mut self, arguments: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let title = ssh_title(&arguments);
        let command = std::iter::once("ssh".to_string())
            .chain(arguments)
            .collect();
        self.start_command(command, title, IconName::Server, window, cx);
    }
}

fn default_shell(cx: &App) -> String {
    use settings::Settings as _;
    TerminalSettings::get_global(cx).shell.program()
}

fn ask_for_ssh(
    panel: WeakEntity<TerminalPanel>,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    workspace
        .update(cx, |workspace, cx| {
            workspace.toggle_modal(window, cx, |window, cx| {
                NameModal::with_validator(
                    "New SSH Session",
                    "user@host",
                    "",
                    ssh_problem,
                    move |text, window, cx| {
                        let Some(arguments) = ssh_arguments(&text) else {
                            return;
                        };
                        // The dialog has to close first, or it keeps the focus.
                        window.defer(cx, move |window, cx| {
                            panel
                                .update(cx, |panel, cx| panel.start_ssh(arguments, window, cx))
                                .log_err();
                        });
                    },
                    window,
                    cx,
                )
            });
        })
        .log_err();
}

/// The menu's rows: icon, name, and a muted note at the right.
fn row(
    menu: ContextMenu,
    icon: Option<SessionIcon>,
    name: impl Into<SharedString>,
    note: Option<SharedString>,
    handler: impl Fn(&mut Window, &mut App) + 'static,
) -> ContextMenu {
    let name = name.into();
    menu.custom_entry(
        move |_, _| {
            let icon = icon.map(SessionIcon::parts);
            h_flex()
                .w_full()
                .min_w_0()
                .gap_2()
                .child(div().flex_none().size(IconSize::Small.rems()).when_some(
                    icon,
                    |this, (icon, color)| {
                        this.child(Icon::new(icon).size(IconSize::Small).color(color))
                    },
                ))
                .child(div().flex_none().child(Label::new(name.clone())))
                .when_some(note.clone(), |this, note| {
                    this.child(
                        h_flex().flex_1().min_w_0().justify_end().child(
                            Label::new(note)
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                                .truncate(),
                        ),
                    )
                })
                .into_any_element()
        },
        handler,
    )
}

fn new_session_menu(
    panel: WeakEntity<TerminalPanel>,
    focus_handle: FocusHandle,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<ContextMenu>> {
    let workspace = panel.upgrade()?.read(cx).workspace().clone();
    let is_local = workspace.upgrade()?.read(cx).project().read(cx).is_local();
    let default = default_shell(cx);
    // Read when the menu opens, so that new servers and agents show up. These are
    // a few small local files.
    let shells = if is_local {
        let etc_shells = std::fs::read_to_string("/etc/shells").unwrap_or_default();
        other_shells(&default, &etc_shells)
    } else {
        Vec::new()
    };
    let hosts = std::fs::read_to_string(paths::user_ssh_config_file())
        .map(|config| ssh_hosts(&config))
        .unwrap_or_default();
    // On a remote project they would work in the wrong folder, on this computer.
    let agents = AGENTS
        .iter()
        .filter(|(program, ..)| is_local && which::which(program).is_ok())
        .collect::<Vec<_>>();

    Some(ContextMenu::build(window, cx, move |menu, _, _| {
        let dispatch = |action: Box<dyn Action>| {
            let focus_handle = focus_handle.clone();
            move |window: &mut Window, cx: &mut App| {
                window.focus(&focus_handle, cx);
                focus_handle.dispatch_action(action.as_ref(), window, cx);
            }
        };
        let terminal = Some(SessionIcon(IconName::Terminal));
        let mut menu = menu
            .context(focus_handle.clone())
            .fixed_width(rems(20.).into())
            .header("Shells");
        let default_name = if is_local {
            file_name(&default).to_string()
        } else {
            "Remote Shell".to_string()
        };
        menu = row(
            menu,
            terminal,
            default_name,
            Some("Default".into()),
            dispatch(workspace::NewTerminal::default().boxed_clone()),
        );
        for (name, program) in shells {
            let panel = panel.clone();
            menu = row(menu, terminal, name, None, move |window, cx| {
                let shell = Shell::Program(program.clone());
                panel
                    .update(cx, |panel, cx| panel.start_session(shell, None, window, cx))
                    .log_err();
            });
        }

        let server = Some(SessionIcon(IconName::Server));
        menu = menu.separator().header("SSH Servers");
        for SshHost { name, address } in hosts {
            let panel = panel.clone();
            let arguments = vec![name.clone()];
            menu = row(
                menu,
                server,
                name,
                address.map(Into::into),
                move |window, cx| {
                    panel
                        .update(cx, |panel, cx| {
                            panel.start_ssh(arguments.clone(), window, cx)
                        })
                        .log_err();
                },
            );
        }
        menu = row(menu, server, "New SSH Session…", None, {
            let panel = panel.clone();
            move |window, cx| ask_for_ssh(panel.clone(), workspace.clone(), window, cx)
        });

        if !agents.is_empty() {
            menu = menu.separator().header("AI Agents");
        }
        for (program, name, icon) in agents {
            let panel = panel.clone();
            menu = row(
                menu,
                Some(SessionIcon(*icon)),
                *name,
                None,
                move |window, cx| {
                    let command = vec![program.to_string()];
                    panel
                        .update(cx, |panel, cx| {
                            panel.start_command(command, name.to_string(), *icon, window, cx)
                        })
                        .log_err();
                },
            );
        }

        menu = row(
            menu.separator(),
            None,
            "Spawn Task…",
            None,
            dispatch(zed_actions::Spawn::modal().boxed_clone()),
        );
        row(
            menu,
            Some(SessionIcon(IconName::Settings)),
            "Terminal Settings",
            None,
            dispatch(Box::new(zed_actions::OpenSettingsPage {
                page: "Terminal".to_string(),
                target: None,
            })),
        )
    }))
}

/// + opens a terminal, the arrow joined to it opens the menu.
pub(crate) fn new_session_buttons(
    panel: WeakEntity<TerminalPanel>,
    focus_handle: FocusHandle,
    menu_handle: PopoverMenuHandle<ContextMenu>,
    cx: &App,
) -> impl IntoElement {
    let icon = |name| Icon::new(name).size(IconSize::Small).color(Color::Muted);
    let menu_focus = focus_handle.clone();
    h_flex()
        .id("terminal-new-session")
        .rounded_sm()
        .hover(|style| style.bg(cx.theme().colors().ghost_element_hover.opacity(0.5)))
        .child(
            ButtonLike::new_rounded_left("terminal-new")
                .size(ButtonSize::Compact)
                .child(icon(IconName::Plus))
                .tooltip(Tooltip::text("New Terminal"))
                .on_click(move |_, window, cx| {
                    window.focus(&focus_handle, cx);
                    focus_handle.dispatch_action(&workspace::NewTerminal::default(), window, cx);
                }),
        )
        .child(
            PopoverMenu::new("terminal-new-session-menu")
                .trigger_with_tooltip(
                    ButtonLike::new_rounded_right("terminal-new-session-arrow")
                        .size(ButtonSize::Compact)
                        .child(
                            Icon::new(IconName::ChevronDown)
                                .size(IconSize::XSmall)
                                .color(Color::Muted),
                        ),
                    Tooltip::text("New Session…"),
                )
                .anchor(gpui::Anchor::TopRight)
                .with_handle(menu_handle)
                .menu(move |window, cx| {
                    new_session_menu(panel.clone(), menu_focus.clone(), window, cx)
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(name: &str, address: Option<&str>) -> SshHost {
        SshHost {
            name: name.to_string(),
            address: address.map(str::to_string),
        }
    }

    #[test]
    fn hosts_come_from_the_ssh_config() {
        let config = "\
# servers
Host staging stage-*
    HostName staging.example.com
    User deploy
Host=plain
Host only-address
  hostname 192.0.2.7
Host github.com
  User git
Host work-git
  HostName github.com
Host *
  User everyone
Match host staging
  User other
Host staging
  User second";
        assert_eq!(
            ssh_hosts(config),
            [
                host("staging", Some("deploy@staging.example.com")),
                host("plain", None),
                host("only-address", Some("192.0.2.7")),
            ]
        );
        assert!(ssh_hosts("Host -oProxyCommand=bad\nHost !no").is_empty());
    }

    #[test]
    fn typed_servers_may_have_options() {
        let arguments = |text| ssh_arguments(text).unwrap_or_default();
        assert_eq!(arguments("deploy@example.com"), ["deploy@example.com"]);
        let with_port = arguments("ssh -p 2222 deploy@example.com");
        assert_eq!(with_port, ["-p", "2222", "deploy@example.com"]);
        assert_eq!(ssh_title(&with_port), "deploy@example.com");
        assert_eq!(ssh_title(&arguments("staging")), "staging");
        assert!(ssh_problem("staging").is_none());
        for wrong in ["", "ssh", "-v", "\"open"] {
            assert!(ssh_problem(wrong).is_some(), "{wrong}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn commands_end_at_a_prompt_and_are_quoted() {
        let command = vec!["ssh".to_string(), "a; rm b".to_string()];
        let Shell::WithArguments {
            program,
            args,
            title_override,
        } = run_in_shell(command.clone(), "a".to_string(), "/bin/zsh")
        else {
            panic!("expected arguments");
        };
        assert_eq!(program, "/bin/zsh");
        assert_eq!(args, ["-l", "-i", "-c", "ssh 'a; rm b'; exec /bin/zsh -l"]);
        assert_eq!(title_override.as_deref(), Some("a"));

        let Shell::WithArguments { program, args, .. } =
            run_in_shell(command, "a".to_string(), "/opt/bin/nu")
        else {
            panic!("expected arguments");
        };
        assert_eq!(program, "/bin/sh");
        assert_eq!(args, ["-c", "ssh 'a; rm b'; exec /opt/bin/nu"]);
    }

    #[cfg(unix)]
    #[test]
    fn the_default_shell_is_not_listed_twice() {
        let shells = other_shells(
            "/opt/homebrew/bin/zsh",
            "# list\n/bin/sh\n/bin/csh\n/bin/zsh\n",
        );
        assert!(shells.contains(&("sh", "/bin/sh".to_string())));
        assert!(
            shells
                .iter()
                .all(|(name, _)| *name != "zsh" && *name != "csh")
        );
    }
}
