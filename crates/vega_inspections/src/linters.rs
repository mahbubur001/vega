//! PHPStan and PHP_CodeSniffer on the whole project at once.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use fs::Fs;
use php_settings::{PhpConfig, config::Linters};
use serde_json::Value;

use crate::inspect::Group;

/// A problem in a file on disk.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Finding {
    pub path: PathBuf,
    /// From 0.
    pub row: u32,
    pub column: u32,
    pub message: String,
    pub group: Group,
}

pub(crate) async fn phpstan(
    root: &Path,
    config: &PhpConfig,
    linters: &Linters,
    fs: &dyn Fs,
) -> Result<Vec<Finding>> {
    let bin = linters.phpstan.as_ref().context("PHPStan wasn't found")?;
    let mut args = vec![
        "analyse".to_string(),
        "--no-progress".into(),
        "--error-format=json".into(),
        "--memory-limit=1G".into(),
    ];
    if let Some(level) = &config.phpstan_level {
        args.push(format!("--level={level}"));
    }
    let mut has_config = false;
    for name in ["phpstan.neon", "phpstan.neon.dist", "phpstan.dist.neon"] {
        has_config |= fs.is_file(&root.join(name)).await;
    }
    if !has_config {
        // Without a configuration it has to be told what to check.
        args.extend(own_entries(root, fs).await);
    }
    let output = run(root, config, bin, &args).await?;
    parse(&output, root, "PHPStan", |message, line, _| Finding {
        path: PathBuf::new(),
        row: line.saturating_sub(1),
        column: 0,
        message,
        group: Group::Error,
    })
}

pub(crate) async fn code_sniffer(
    root: &Path,
    config: &PhpConfig,
    linters: &Linters,
    fs: &dyn Fs,
) -> Result<Vec<Finding>> {
    let bin = linters
        .code_sniffer
        .as_ref()
        .context("PHP_CodeSniffer wasn't found")?;
    let mut args = vec![
        "--report=json".to_string(),
        "-q".into(),
        "--no-colors".into(),
        "--extensions=php".into(),
    ];
    if let Some(standard) = &config.code_sniffer_standard {
        args.push(format!("--standard={standard}"));
    }
    let mut names_files = false;
    for name in [
        ".phpcs.xml",
        "phpcs.xml",
        ".phpcs.xml.dist",
        "phpcs.xml.dist",
    ] {
        if let Ok(text) = fs.load(&root.join(name)).await {
            names_files = text.contains("<file>") && config.code_sniffer_standard.is_none();
            break;
        }
    }
    if !names_files {
        args.extend(own_entries(root, fs).await);
    }
    let output = run(root, config, bin, &args).await?;
    parse(&output, root, "PHP_CodeSniffer", |message, line, column| {
        Finding {
            path: PathBuf::new(),
            row: line.saturating_sub(1),
            column: column.saturating_sub(1),
            message,
            group: Group::Style,
        }
    })
}

/// The project's folders and PHP files, without its libraries.
async fn own_entries(root: &Path, fs: &dyn Fs) -> Vec<String> {
    use futures::StreamExt as _;
    let mut names = Vec::new();
    let Ok(mut entries) = fs.read_dir(root).await else {
        return names;
    };
    while let Some(Ok(path)) = entries.next().await {
        let Some(name) = path.file_name().map(|name| name.to_string_lossy()) else {
            continue;
        };
        let is_own = !name.starts_with('.') && !matches!(&*name, "vendor" | "node_modules");
        if is_own && (name.ends_with(".php") || fs.is_dir(&path).await) {
            names.push(name.into_owned());
        }
    }
    names.sort();
    names
}

async fn run(root: &Path, config: &PhpConfig, bin: &Path, args: &[String]) -> Result<String> {
    let output = util::command::new_command(config.php())
        .arg(bin)
        .args(args)
        .env("XDEBUG_MODE", "off")
        .current_dir(root)
        .kill_on_drop(true)
        .output()
        .await?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    // Both exit with an error when they find something.
    if text.trim().is_empty() {
        let error = String::from_utf8_lossy(&output.stderr);
        let line = error.lines().find(|line| !line.trim().is_empty());
        anyhow::bail!("{}", line.unwrap_or("it printed nothing").trim());
    }
    Ok(text)
}

/// Both print `{"files": {"path": {"messages": [{"message": …, "line": …}]}}}`.
fn parse(
    output: &str,
    root: &Path,
    name: &str,
    finding: impl Fn(String, u32, u32) -> Finding,
) -> Result<Vec<Finding>> {
    let start = output.find('{').unwrap_or_default();
    let report: Value = serde_json::from_str(output[start..].trim()).map_err(|_| {
        let line = output.lines().find(|line| !line.trim().is_empty());
        anyhow::anyhow!("{name}: {}", line.unwrap_or_default().trim())
    })?;
    let mut found = Vec::new();
    // An empty list instead of an object when there is nothing.
    for (path, file) in report["files"].as_object().into_iter().flatten() {
        for message in file["messages"].as_array().into_iter().flatten() {
            let number = |key: &str| message[key].as_u64().unwrap_or(1) as u32;
            let text = message["message"].as_str().unwrap_or_default().to_string();
            found.push(Finding {
                path: root.join(path),
                ..finding(text, number("line"), number("column"))
            });
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_reports() {
        let finding = |message, line, column| Finding {
            path: PathBuf::new(),
            row: line,
            column,
            message,
            group: Group::Error,
        };
        let root = Path::new("/shop");
        let report = r#"{"files":{"/shop/a.php":{"errors":1,"messages":[
            {"message":"No","line":3,"ignorable":true}]}},"errors":[]}"#;
        assert_eq!(
            parse(report, root, "PHPStan", finding).unwrap(),
            vec![Finding {
                path: "/shop/a.php".into(),
                row: 3,
                column: 1,
                message: "No".into(),
                group: Group::Error,
            }]
        );
        let nothing = r#"{"totals":{"errors":0},"files":[],"errors":[]}"#;
        assert_eq!(parse(nothing, root, "PHPStan", finding).unwrap(), vec![]);
        let error = parse(
            "ERROR: no such standard\n",
            root,
            "PHP_CodeSniffer",
            finding,
        );
        assert_eq!(
            error.unwrap_err().to_string(),
            "PHP_CodeSniffer: ERROR: no such standard"
        );
    }
}
