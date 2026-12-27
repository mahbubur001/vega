//! Import of PhpStorm's deployment setup: the IDE's server list
//! (`options/webServers.xml`, SFTP details in `options/sshConfigs.xml`) and a
//! project's mappings, excluded paths, default server and automatic upload
//! (`.idea/deployment.xml`). Passwords stay in PhpStorm's keychain entries;
//! VEGA asks for them on the first connection.

use std::path::{Path, PathBuf};

use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;
use std::collections::HashMap;

use super::model::{AutoUpload, DataProtection, Mapping, Server, ServerType, SftpAuth};

/// What PhpStorm has for one project.
#[derive(Debug, Default, PartialEq)]
pub struct PhpStormSetup {
    /// Every server in PhpStorm, with this project's mappings and excluded
    /// paths filled in for the servers the project uses.
    pub servers: Vec<ImportedServer>,
    /// Name of the project's default server.
    pub default_server: Option<String>,
    pub auto_upload: Option<AutoUpload>,
}

#[derive(Debug, PartialEq)]
pub struct ImportedServer {
    pub server: Server,
    /// The project has mappings for this server.
    pub mapped: bool,
}

/// PhpStorm's settings folders, newest version first.
pub fn options_dirs() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    let bases = [
        home.join("Library/Application Support/JetBrains"),
        home.join(".config/JetBrains"),
    ];
    let mut dirs: Vec<PathBuf> = bases
        .iter()
        .filter_map(|base| std::fs::read_dir(base).ok())
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("PhpStorm20"))
                && path.join("options/webServers.xml").is_file()
        })
        .collect();
    dirs.sort_by_key(|dir| std::cmp::Reverse(version_key(dir)));
    dirs
}

/// "PhpStorm2026.2" → (2026, 2).
fn version_key(path: &Path) -> (u32, u32) {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let version = name.trim_start_matches("PhpStorm");
    let mut parts = version.split('.').map(|part| part.parse().unwrap_or(0));
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

/// Reads PhpStorm's servers from its newest settings folder and the
/// project's `.idea` folder. `None` when PhpStorm has no servers.
pub fn load(project_root: &Path) -> Option<PhpStormSetup> {
    let options = options_dirs().into_iter().next()?.join("options");
    let web_servers = std::fs::read_to_string(options.join("webServers.xml")).ok()?;
    let ssh_configs = std::fs::read_to_string(options.join("sshConfigs.xml")).ok();
    // Servers "visible only for this project" live in the project.
    let project_servers = std::fs::read_to_string(project_root.join(".idea/webServers.xml")).ok();
    let deployment = std::fs::read_to_string(project_root.join(".idea/deployment.xml")).ok();
    let mut setup = parse(&web_servers, ssh_configs.as_deref(), deployment.as_deref());
    if let Some(project_servers) = project_servers {
        let extra = parse(
            &project_servers,
            ssh_configs.as_deref(),
            deployment.as_deref(),
        );
        for imported in extra.servers {
            if !setup
                .servers
                .iter()
                .any(|known| known.server.name == imported.server.name)
            {
                setup.servers.push(imported);
            }
        }
    }
    (!setup.servers.is_empty()).then_some(setup)
}

fn attributes(element: &BytesStart) -> HashMap<String, String> {
    element
        .attributes()
        .flatten()
        .map(|attribute| {
            let key = String::from_utf8_lossy(attribute.key.as_ref()).into_owned();
            let value = attribute
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .map(|value| value.into_owned())
                .unwrap_or_default();
            (key, value)
        })
        .collect()
}

/// Every element of `xml` with its attributes and nesting depth, in order.
fn elements(xml: &str) -> Vec<(usize, String, HashMap<String, String>)> {
    let mut reader = Reader::from_str(xml);
    let mut out = Vec::new();
    let mut depth: usize = 0;
    loop {
        match reader.read_event() {
            Ok(Event::Start(element)) => {
                let name = String::from_utf8_lossy(element.name().as_ref()).into_owned();
                out.push((depth, name, attributes(&element)));
                depth += 1;
            }
            Ok(Event::Empty(element)) => {
                let name = String::from_utf8_lossy(element.name().as_ref()).into_owned();
                out.push((depth, name, attributes(&element)));
            }
            Ok(Event::End(_)) => depth = depth.saturating_sub(1),
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => {}
        }
    }
    out
}

struct SshConfig {
    host: String,
    port: Option<u16>,
    username: String,
    auth: SftpAuth,
    key_path: Option<String>,
}

fn ssh_configs(xml: &str) -> HashMap<String, SshConfig> {
    elements(xml)
        .into_iter()
        .filter(|(_, name, _)| name == "sshConfig")
        .filter_map(|(_, _, attrs)| {
            let id = attrs.get("id")?.clone();
            let auth = if attrs.get("useOpenSSHConfig").is_some_and(|v| v == "true") {
                SftpAuth::Openssh
            } else {
                match attrs.get("authType").map(String::as_str) {
                    Some("KEY_PAIR") => SftpAuth::Key,
                    Some("OPEN_SSH") => SftpAuth::Agent,
                    _ => SftpAuth::Password,
                }
            };
            Some((
                id,
                SshConfig {
                    host: attrs.get("host").cloned().unwrap_or_default(),
                    port: attrs.get("port").and_then(|port| port.parse().ok()),
                    username: attrs.get("username").cloned().unwrap_or_default(),
                    auth,
                    key_path: attrs
                        .get("keyPath")
                        .map(|path| path.replace("$USER_HOME$", "~")),
                },
            ))
        })
        .collect()
}

/// `$PROJECT_DIR$/sub` → "sub"; the project root → "".
fn local_path(path: &str) -> String {
    path.trim_start_matches("$PROJECT_DIR$")
        .trim_start_matches('/')
        .to_string()
}

/// PhpStorm's deployment paths are relative to the root path even with a leading slash.
fn remote_path(path: &str) -> String {
    path.trim_start_matches('/').to_string()
}

#[derive(Default)]
struct ProjectData {
    mappings: Vec<Mapping>,
    excluded_local: Vec<String>,
    excluded_remote: Vec<String>,
}

/// Parses PhpStorm's XML. `deployment` is the project's `.idea/deployment.xml`.
pub fn parse(web_servers: &str, ssh: Option<&str>, deployment: Option<&str>) -> PhpStormSetup {
    let ssh = ssh.map(ssh_configs).unwrap_or_default();

    let mut setup = PhpStormSetup::default();
    let mut project: HashMap<String, ProjectData> = HashMap::default();
    if let Some(deployment) = deployment {
        let mut current: Option<String> = None;
        let mut paths_depth = 0;
        for (depth, name, attrs) in elements(deployment) {
            if current.is_some() && depth <= paths_depth {
                current = None;
            }
            match name.as_str() {
                "component" if attrs.get("name").is_some_and(|n| n == "PublishConfigData") => {
                    setup.default_server = attrs.get("serverName").cloned();
                    setup.auto_upload = match attrs.get("autoUpload").map(String::as_str) {
                        Some("Always") => Some(AutoUpload::Always),
                        Some("On explicit save action") => Some(AutoUpload::OnExplicitSave),
                        _ => None,
                    };
                }
                "option" if attrs.get("name").is_some_and(|n| n == "myAutoUpload") => {
                    setup.auto_upload = match attrs.get("value").map(String::as_str) {
                        Some("ALWAYS") => Some(AutoUpload::Always),
                        Some("ON_EXPLICIT_SAVE") => Some(AutoUpload::OnExplicitSave),
                        Some("NEVER") => Some(AutoUpload::Never),
                        _ => setup.auto_upload,
                    };
                }
                "paths" => {
                    current = attrs.get("name").cloned();
                    paths_depth = depth;
                }
                "mapping" => {
                    if let Some(server) = &current {
                        project
                            .entry(server.clone())
                            .or_default()
                            .mappings
                            .push(Mapping {
                                local: local_path(attrs.get("local").map_or("", String::as_str)),
                                remote: remote_path(attrs.get("deploy").map_or("", String::as_str)),
                                web: attrs.get("web").cloned().unwrap_or_default(),
                            });
                    }
                }
                "excludedPath" => {
                    if let (Some(server), Some(path)) = (&current, attrs.get("path")) {
                        let data = project.entry(server.clone()).or_default();
                        if attrs.get("local").is_some_and(|v| v == "true") {
                            data.excluded_local.push(local_path(path));
                        } else {
                            data.excluded_remote.push(path.clone());
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let mut current: Option<Server> = None;
    let mut finish = |server: Option<Server>, setup: &mut PhpStormSetup| {
        let Some(mut server) = server else {
            return;
        };
        let data = project.remove(&server.name);
        let mapped = data.as_ref().is_some_and(|data| !data.mappings.is_empty());
        if let Some(data) = data {
            server.mappings = data.mappings;
            server.excluded_local = data.excluded_local;
            server.excluded_remote = data.excluded_remote;
        } else {
            server.mappings.clear();
        }
        setup.servers.push(ImportedServer { server, mapped });
    };
    for (_, name, attrs) in elements(web_servers) {
        match name.as_str() {
            "webServer" => {
                finish(current.take(), &mut setup);
                let name = attrs
                    .get("name")
                    .cloned()
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                let mut server = Server::new("", name, ServerType::InPlace);
                server.web_url = attrs.get("url").cloned().unwrap_or_default();
                current = Some(server);
            }
            "fileTransfer" => {
                let Some(server) = current.as_mut() else {
                    continue;
                };
                let kind = match attrs.get("accessType").map(String::as_str) {
                    Some("SFTP") => ServerType::Sftp,
                    Some("FTPS") => ServerType::Ftps,
                    Some("WEBDAV") => ServerType::Webdav,
                    Some("LOCAL") | Some("MOUNT") => ServerType::Local,
                    // PhpStorm leaves FTP, its default, out.
                    None | Some("FTP") => ServerType::Ftp,
                    Some(_) => ServerType::Ftp,
                };
                let mut fresh = Server::new("", server.name.clone(), kind);
                fresh.web_url = std::mem::take(&mut server.web_url);
                fresh.host = attrs.get("host").cloned().unwrap_or_default();
                if let Some(port) = attrs.get("port").and_then(|port| port.parse().ok()) {
                    fresh.port = Some(port);
                }
                fresh.root_path = attrs
                    .get("rootFolder")
                    .cloned()
                    .unwrap_or_else(|| "/".to_string());
                if kind == ServerType::Sftp
                    && let Some(config) = attrs.get("sshConfigId").and_then(|id| ssh.get(id))
                {
                    if fresh.host.is_empty() {
                        fresh.host = config.host.clone();
                    }
                    if config.port.is_some() {
                        fresh.port = config.port;
                    }
                    fresh.username = config.username.clone();
                    fresh.auth = Some(config.auth);
                    fresh.private_key_path = config.key_path.clone();
                }
                *server = fresh;
            }
            "advancedOptions" => {
                let Some(server) = current.as_mut() else {
                    continue;
                };
                if let Some(passive) = attrs.get("passiveMode") {
                    server.passive = passive != "false";
                }
                if let Some(level) = attrs.get("dataProtectionLevel") {
                    server.data_protection = Some(match level.as_str() {
                        "Clear" => DataProtection::Clear,
                        _ => DataProtection::Private,
                    });
                }
                if let Some(seconds) = attrs
                    .get("keepAliveTimeout")
                    .and_then(|seconds| seconds.parse::<u32>().ok())
                    .filter(|seconds| *seconds > 0)
                {
                    server.keep_alive_seconds = Some(seconds);
                }
                if attrs.get("hiddenFiles").is_some_and(|v| v == "false") {
                    server.show_hidden_files = false;
                }
                if attrs.get("listCommand").is_some_and(|v| v == "true") {
                    server.use_list = true;
                }
            }
            _ => {}
        }
    }
    finish(current.take(), &mut setup);
    setup
}

#[cfg(test)]
mod tests {
    use super::*;

    const WEB_SERVERS: &str = r#"<application>
  <component name="WebServers">
    <option name="servers">
      <webServer id="a" name="RT - radiustheme.net" url="http://ftp.radiustheme.net">
        <fileTransfer host="ftp.radiustheme.net" port="21">
          <advancedOptions>
            <advancedOptions dataProtectionLevel="Private" passiveMode="true" shareSSLContext="true" />
          </advancedOptions>
        </fileTransfer>
      </webServer>
      <webServer id="b" name="map Harmony" url="http://199.167.202.14">
        <fileTransfer rootFolder="/home/harmony" accessType="SFTP" host="199.167.202.14" port="2200" sshConfigId="s1" sshConfig="harmony@199.167.202.14:2200 password">
          <advancedOptions>
            <advancedOptions dataProtectionLevel="Private" keepAliveTimeout="0" passiveMode="false" shareSSLContext="true" />
          </advancedOptions>
        </fileTransfer>
      </webServer>
    </option>
  </component>
</application>"#;

    const SSH: &str = r#"<application><component name="SshConfigs"><configs>
      <sshConfig authType="PASSWORD" host="199.167.202.14" id="s1" port="2200" nameFormat="DESCRIPTIVE" username="harmony" useOpenSSHConfig="false" />
    </configs></component></application>"#;

    const DEPLOYMENT: &str = r#"<project version="4">
  <component name="PublishConfigData" autoUpload="Always" serverName="RT - radiustheme.net">
    <serverData>
      <paths name="RT - radiustheme.net">
        <serverdata>
          <mappings>
            <mapping deploy="/domains/radiustheme.net/public_html/sandbox" local="$PROJECT_DIR$" web="/" />
          </mappings>
          <excludedPaths>
            <excludedPath local="true" path="$PROJECT_DIR$/vendor" />
            <excludedPath path="/domains/radiustheme.net/logs" />
          </excludedPaths>
        </serverdata>
      </paths>
    </serverData>
    <option name="myAutoUpload" value="ALWAYS" />
  </component>
</project>"#;

    #[test]
    fn reads_servers_mappings_and_ssh_details() {
        let setup = parse(WEB_SERVERS, Some(SSH), Some(DEPLOYMENT));
        assert_eq!(
            setup.default_server.as_deref(),
            Some("RT - radiustheme.net")
        );
        assert_eq!(setup.auto_upload, Some(AutoUpload::Always));
        assert_eq!(setup.servers.len(), 2);

        let rt = &setup.servers[0];
        assert!(rt.mapped);
        assert_eq!(rt.server.kind, ServerType::Ftp);
        assert_eq!(rt.server.host, "ftp.radiustheme.net");
        assert_eq!(rt.server.web_url, "http://ftp.radiustheme.net");
        assert_eq!(rt.server.root_path, "/");
        assert_eq!(
            rt.server.mappings,
            [Mapping {
                local: String::new(),
                remote: "domains/radiustheme.net/public_html/sandbox".into(),
                web: "/".into(),
            }]
        );
        assert_eq!(rt.server.excluded_local, ["vendor"]);
        assert_eq!(rt.server.excluded_remote, ["/domains/radiustheme.net/logs"]);

        let harmony = &setup.servers[1];
        assert!(!harmony.mapped);
        assert_eq!(harmony.server.kind, ServerType::Sftp);
        assert_eq!(harmony.server.port, Some(2200));
        assert_eq!(harmony.server.username, "harmony");
        assert_eq!(harmony.server.root_path, "/home/harmony");
        assert_eq!(harmony.server.auth, Some(SftpAuth::Password));
        assert!(!harmony.server.passive);
        assert!(harmony.server.mappings.is_empty());
    }

    #[test]
    fn newest_version_first() {
        let mut dirs = vec![
            PathBuf::from("/x/PhpStorm2025.3"),
            PathBuf::from("/x/PhpStorm2026.2"),
            PathBuf::from("/x/PhpStorm2026.10"),
        ];
        dirs.sort_by(|a, b| version_key(b).cmp(&version_key(a)));
        assert_eq!(dirs[0], PathBuf::from("/x/PhpStorm2026.10"));
        assert_eq!(dirs[2], PathBuf::from("/x/PhpStorm2025.3"));
    }
}
