//! A project's PHP settings (`.vega/php.json`) and how they reach the PHP
//! language servers (`lsp` keys in `.vega/settings.json`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use settings_json::replace_value_in_json_text;

/// PHP versions the language level can be set to.
pub const LANGUAGE_LEVELS: &[&str] = &["7.4", "8.0", "8.1", "8.2", "8.3", "8.4", "8.5"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct PhpConfig {
    /// `8.3`; `None` lets the language server decide (composer.json, then the interpreter).
    pub language_level: Option<String>,
    /// The CLI interpreter's path; `None` is `php` from `PATH`.
    pub interpreter: Option<String>,
    /// Folders outside the project that PHP code may use (absolute paths).
    pub include_paths: Vec<String>,
    /// Extensions whose stubs the language server loads; `None` is its default set.
    pub stubs: Option<Vec<String>>,
    /// List Composer packages under External Libraries.
    pub composer_libraries: bool,
    /// VEGA's own checks, which need no other program.
    pub own_checks: bool,
    /// Intelephense next to phpactor, for the problems only it finds.
    pub intelephense: bool,
    pub phpstan: bool,
    /// `5`; `None` is the level in the project's PHPStan configuration.
    pub phpstan_level: Option<String>,
    pub code_sniffer: bool,
    /// `WordPress`; `None` is the project's `phpcs.xml`.
    pub code_sniffer_standard: Option<String>,
}

/// Where PHPStan and PHP_CodeSniffer are, if they were found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Linters {
    pub phpstan: Option<PathBuf>,
    pub code_sniffer: Option<PathBuf>,
}

impl Default for PhpConfig {
    fn default() -> Self {
        Self {
            language_level: None,
            interpreter: None,
            include_paths: Vec::new(),
            stubs: None,
            composer_libraries: true,
            own_checks: true,
            intelephense: false,
            phpstan: false,
            phpstan_level: None,
            code_sniffer: false,
            code_sniffer_standard: None,
        }
    }
}

impl PhpConfig {
    /// The interpreter command to run.
    pub fn php(&self) -> String {
        self.interpreter
            .clone()
            .filter(|path| !path.trim().is_empty())
            .unwrap_or_else(|| "php".into())
    }

    pub fn include_paths(&self) -> Vec<PathBuf> {
        self.include_paths.iter().map(PathBuf::from).collect()
    }
}

pub fn config_path(root: &Path) -> PathBuf {
    root.join(paths::local_settings_folder_name())
        .join("php.json")
}

pub fn settings_path(root: &Path) -> PathBuf {
    root.join(paths::local_settings_folder_name())
        .join("settings.json")
}

pub fn parse_config(text: &str) -> PhpConfig {
    serde_json::from_str(text).unwrap_or_default()
}

pub fn config_text(config: &PhpConfig) -> String {
    let mut text = serde_json::to_string_pretty(config).unwrap_or_else(|_| "{}".into());
    text.push('\n');
    text
}

const INTELEPHENSE: &[&str] = &["lsp", "intelephense", "settings", "intelephense"];
const PHPACTOR: &[&str] = &["lsp", "phpactor", "initialization_options"];

/// `settings.json` text with the language-server keys for `config` and the
/// downloaded stubs (`stub_dir`) set, or removed when they are back to the
/// default. Other settings are kept.
pub fn settings_with_lsp_keys(
    settings: &str,
    config: &PhpConfig,
    stub_dir: Option<&Path>,
    linters: &Linters,
) -> String {
    let text = settings_with_stub_keys(settings, stub_dir);
    let text = settings_with_language_servers(text, config.intelephense);
    let text = apply_edits(
        text,
        linter_options(config, linters).map(|(key, value)| ([PHPACTOR, &[key]].concat(), value)),
    );
    let include_paths = (!config.include_paths.is_empty()).then(|| json!(config.include_paths));
    let level = config.language_level.as_deref();
    let edits: [(Vec<&str>, Option<Value>); 6] = [
        (
            [INTELEPHENSE, &["environment", "includePaths"]].concat(),
            include_paths.clone(),
        ),
        (
            [INTELEPHENSE, &["environment", "phpVersion"]].concat(),
            level.map(|level| json!(format!("{level}.0"))),
        ),
        (
            [INTELEPHENSE, &["stubs"]].concat(),
            config.stubs.as_ref().map(|stubs| json!(stubs)),
        ),
        (
            [PHPACTOR, &["php.version"]].concat(),
            level.map(|level| json!(level)),
        ),
        ([PHPACTOR, &["indexer.stub_paths"]].concat(), include_paths),
        // phpactor and Prettier format; Intelephense would be a second one.
        (
            [INTELEPHENSE, &["format", "enable"]].concat(),
            config.intelephense.then(|| json!(false)),
        ),
    ];
    apply_edits(text, edits)
}

/// phpactor's options for PHPStan and PHP_CodeSniffer. One that wasn't found
/// stays off: phpactor would report an error for every file.
pub fn linter_options(config: &PhpConfig, linters: &Linters) -> [(&'static str, Option<Value>); 7] {
    let phpstan = linters.phpstan.as_ref().filter(|_| config.phpstan);
    let sniffer = linters
        .code_sniffer
        .as_ref()
        .filter(|_| config.code_sniffer);
    let path = |path: &PathBuf| json!(path.to_string_lossy());
    [
        (
            "language_server_phpstan.enabled",
            phpstan.map(|_| json!(true)),
        ),
        ("language_server_phpstan.bin", phpstan.map(path)),
        (
            "language_server_phpstan.level",
            phpstan
                .and(config.phpstan_level.as_ref())
                .map(|level| json!(level)),
        ),
        ("php_code_sniffer.enabled", sniffer.map(|_| json!(true))),
        ("php_code_sniffer.bin", sniffer.map(path)),
        // Where it looks for `phpcs.xml`.
        (
            "php_code_sniffer.cwd",
            sniffer.map(|_| json!("%project_root%")),
        ),
        (
            "php_code_sniffer.args",
            sniffer
                .and(config.code_sniffer_standard.as_ref())
                .map(|standard| json!([format!("--standard={standard}")])),
        ),
    ]
}

/// Adds Intelephense to the project's PHP language servers, or takes our list
/// out again. A list someone wrote by hand stays when it's switched off.
fn settings_with_language_servers(text: String, intelephense: bool) -> String {
    let path = ["languages", "PHP", "language_servers"];
    let ours = json!(["phpactor", "intelephense", "!phptools", "!phpantom", "..."]);
    let is_ours = settings_json::parse_json_with_comments::<Value>(&text)
        .is_ok_and(|value| value["languages"]["PHP"]["language_servers"] == ours);
    if intelephense == is_ours {
        return text;
    }
    apply_edits(text, [(path.to_vec(), intelephense.then_some(ours))])
}

/// `settings.json` text with phpactor pointed at the downloaded stubs
/// (`stub_dir`), or back at its built-in ones when `stub_dir` is `None`.
///
/// phpactor's built-in stubs live inside `phpactor.phar`, so go-to-definition
/// on a PHP function like `defined` answers with a path the editor can't open.
/// phpactor caches its map of the stubs, so the downloaded stubs get their own
/// cache folder (next to them) and the map is rebuilt from them.
pub fn settings_with_stub_keys(settings: &str, stub_dir: Option<&Path>) -> String {
    let text = if settings.trim().is_empty() {
        "{\n}\n".to_string()
    } else {
        settings.to_string()
    };
    let path_value = |path: PathBuf| json!(path.to_string_lossy());
    let edits = [
        (
            [PHPACTOR, &["worse_reflection.stub_dir"]].concat(),
            stub_dir.map(|dir| path_value(dir.to_path_buf())),
        ),
        (
            [PHPACTOR, &["worse_reflection.cache_dir"]].concat(),
            stub_dir.map(|dir| path_value(phpactor_stub_cache_dir(dir))),
        ),
    ];
    apply_edits(text, edits)
}

/// phpactor's cache for the stubs in `stub_dir`.
pub fn phpactor_stub_cache_dir(stub_dir: &Path) -> PathBuf {
    let name = stub_dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    stub_dir.with_file_name(format!("{name}-phpactor-cache"))
}

fn apply_edits<const N: usize>(mut text: String, edits: [(Vec<&str>, Option<Value>); N]) -> String {
    for (path, value) in edits {
        if value.is_none() && !has_key(&text, &path) {
            continue;
        }
        let (range, replacement) =
            replace_value_in_json_text(&text, &path, 2, value.as_ref(), None);
        text.replace_range(range, &replacement);
    }
    text
}

fn has_key(text: &str, path: &[&str]) -> bool {
    let Ok(value) = settings_json::parse_json_with_comments::<Value>(text) else {
        return false;
    };
    path.iter()
        .try_fold(&value, |value, key| value.get(*key))
        .is_some()
}

/// The lowest PHP version `composer.json` requires (`"php": "^8.2"` → `8.2`).
pub fn composer_php_level(composer_json: &str) -> Option<String> {
    let value: Value = serde_json::from_str(composer_json).ok()?;
    let constraint = value.get("require")?.get("php")?.as_str()?;
    let digits: String = constraint
        .trim_start_matches(|c: char| !c.is_ascii_digit())
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let mut parts = digits.split('.').filter(|part| !part.is_empty());
    let major = parts.next()?;
    let minor = parts.next().unwrap_or("0");
    Some(format!("{major}.{minor}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trips_with_defaults() {
        let config = parse_config(r#"{"interpreter": "/opt/homebrew/bin/php"}"#);
        assert_eq!(config.php(), "/opt/homebrew/bin/php");
        assert!(config.composer_libraries);
        assert_eq!(config.language_level, None);
        assert_eq!(parse_config(&config_text(&config)), config);
        assert_eq!(parse_config("not json"), PhpConfig::default());
        assert_eq!(PhpConfig::default().php(), "php");
    }

    #[test]
    fn writes_language_server_keys_and_keeps_other_settings() {
        let config = PhpConfig {
            language_level: Some("8.2".into()),
            include_paths: vec!["/libs/wordpress".into()],
            stubs: Some(vec!["Core".into(), "standard".into()]),
            ..Default::default()
        };
        let text = settings_with_lsp_keys(
            "{\n  \"tab_size\": 4\n}\n",
            &config,
            None,
            &Linters::default(),
        );
        let value: Value = settings_json::parse_json_with_comments(&text).unwrap();
        assert_eq!(value["tab_size"], 4);
        let intelephense = &value["lsp"]["intelephense"]["settings"]["intelephense"];
        assert_eq!(
            intelephense["environment"]["includePaths"],
            json!(["/libs/wordpress"])
        );
        assert_eq!(intelephense["environment"]["phpVersion"], "8.2.0");
        assert_eq!(intelephense["stubs"], json!(["Core", "standard"]));
        let phpactor = &value["lsp"]["phpactor"]["initialization_options"];
        assert_eq!(phpactor["php.version"], "8.2");
        assert_eq!(phpactor["indexer.stub_paths"], json!(["/libs/wordpress"]));

        // Back to the defaults: the keys go away, the rest stays.
        let text = settings_with_lsp_keys(&text, &PhpConfig::default(), None, &Linters::default());
        let value: Value = settings_json::parse_json_with_comments(&text).unwrap();
        assert_eq!(value["tab_size"], 4);
        let intelephense = &value["lsp"]["intelephense"]["settings"]["intelephense"];
        assert!(intelephense["environment"].get("phpVersion").is_none());
        assert!(intelephense.get("stubs").is_none());
        assert!(
            value["lsp"]["phpactor"]["initialization_options"]
                .get("php.version")
                .is_none()
        );

        // Nothing to write into an empty file stays an empty object.
        let value: Value = settings_json::parse_json_with_comments(&settings_with_lsp_keys(
            "",
            &PhpConfig::default(),
            None,
            &Linters::default(),
        ))
        .unwrap();
        assert_eq!(value, json!({}));
    }

    #[test]
    fn switches_inspections_on_and_off() {
        let config = PhpConfig {
            intelephense: true,
            phpstan: true,
            phpstan_level: Some("5".into()),
            code_sniffer: true,
            code_sniffer_standard: Some("WordPress".into()),
            ..Default::default()
        };
        let linters = Linters {
            phpstan: Some("/shop/vendor/bin/phpstan".into()),
            code_sniffer: None,
        };
        let read = |text: &str| -> Value { settings_json::parse_json_with_comments(text).unwrap() };
        let before = "{\n  \"tab_size\": 4\n}\n";
        let text = settings_with_lsp_keys(before, &config, None, &linters);
        let value = read(&text);
        assert_eq!(
            value["languages"]["PHP"]["language_servers"],
            json!(["phpactor", "intelephense", "!phptools", "!phpantom", "..."])
        );
        assert_eq!(
            value["lsp"]["intelephense"]["settings"]["intelephense"]["format"]["enable"],
            false
        );
        let phpactor = &value["lsp"]["phpactor"]["initialization_options"];
        assert_eq!(phpactor["language_server_phpstan.enabled"], true);
        assert_eq!(phpactor["language_server_phpstan.level"], "5");
        assert_eq!(
            phpactor["language_server_phpstan.bin"],
            "/shop/vendor/bin/phpstan"
        );
        // It wasn't found.
        assert!(phpactor.get("php_code_sniffer.enabled").is_none());

        let linters = Linters {
            code_sniffer: Some("/bin/phpcs".into()),
            ..linters
        };
        let text = settings_with_lsp_keys(&text, &config, None, &linters);
        assert_eq!(
            read(&text)["lsp"]["phpactor"]["initialization_options"]["php_code_sniffer.args"],
            json!(["--standard=WordPress"])
        );

        let value = read(&settings_with_lsp_keys(
            &text,
            &PhpConfig::default(),
            None,
            &linters,
        ));
        assert!(value["languages"]["PHP"].get("language_servers").is_none());
        assert_eq!(
            value["lsp"]["phpactor"]["initialization_options"],
            json!({})
        );
        assert_eq!(value["tab_size"], 4);

        // A list of one's own isn't ours to remove.
        let own = r#"{"languages": {"PHP": {"language_servers": ["intelephense"]}}}"#;
        let kept = settings_with_lsp_keys(own, &PhpConfig::default(), None, &linters);
        assert_eq!(kept, own);
    }

    #[test]
    fn points_phpactor_at_the_downloaded_stubs() {
        let stubs = Path::new("/data/php-stubs");
        let text = settings_with_lsp_keys(
            "{\n  \"tab_size\": 4\n}\n",
            &PhpConfig::default(),
            Some(stubs),
            &Linters::default(),
        );
        let value: Value = settings_json::parse_json_with_comments(&text).unwrap();
        let phpactor = &value["lsp"]["phpactor"]["initialization_options"];
        assert_eq!(phpactor["worse_reflection.stub_dir"], "/data/php-stubs");
        assert_eq!(
            phpactor["worse_reflection.cache_dir"],
            "/data/php-stubs-phpactor-cache"
        );
        assert_eq!(value["tab_size"], 4);

        // Unchanged settings give the same text, so nothing is rewritten.
        assert_eq!(settings_with_stub_keys(&text, Some(stubs)), text);

        // Stub keys alone don't touch the other PHP keys someone wrote by hand.
        let hand = r#"{"lsp": {"phpactor": {"initialization_options": {"php.version": "8.1"}}}}"#;
        let value: Value =
            settings_json::parse_json_with_comments(&settings_with_stub_keys(hand, Some(stubs)))
                .unwrap();
        assert_eq!(
            value["lsp"]["phpactor"]["initialization_options"]["php.version"],
            "8.1"
        );

        // Without stubs the keys go away.
        let value: Value =
            settings_json::parse_json_with_comments(&settings_with_stub_keys(&text, None)).unwrap();
        let phpactor = &value["lsp"]["phpactor"]["initialization_options"];
        assert!(phpactor.get("worse_reflection.stub_dir").is_none());
        assert!(phpactor.get("worse_reflection.cache_dir").is_none());
    }

    #[test]
    fn reads_the_php_requirement_from_composer_json() {
        let level = |require: &str| {
            composer_php_level(&format!(r#"{{"require": {{"php": "{require}"}}}}"#))
        };
        assert_eq!(level("^8.2").as_deref(), Some("8.2"));
        assert_eq!(level(">=7.4.0").as_deref(), Some("7.4"));
        assert_eq!(level("~8.1.3 || ^8.3").as_deref(), Some("8.1"));
        assert_eq!(level("8").as_deref(), Some("8.0"));
        assert_eq!(composer_php_level(r#"{"require": {}}"#), None);
        assert_eq!(composer_php_level("nope"), None);
    }
}
