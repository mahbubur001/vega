//! PhpStorm's own files: `templates/PHP.xml` in its settings folder.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context as _, Result};
use fs::Fs;
use futures::StreamExt as _;
use serde::Deserialize;

use super::{Applies, Template, Variable};

#[derive(Deserialize)]
struct Set {
    #[serde(rename = "@group", default)]
    group: String,
    #[serde(rename = "template", default)]
    templates: Vec<XmlTemplate>,
}

#[derive(Deserialize)]
struct XmlTemplate {
    #[serde(rename = "@name")]
    name: String,
    #[serde(rename = "@value", default)]
    value: String,
    #[serde(rename = "@description", default)]
    description: String,
    #[serde(rename = "@deactivated", default)]
    is_off: bool,
    #[serde(rename = "variable", default)]
    variables: Vec<XmlVariable>,
    #[serde(default)]
    context: XmlContext,
}

#[derive(Deserialize)]
struct XmlVariable {
    #[serde(rename = "@name")]
    name: String,
    #[serde(rename = "@expression", default)]
    expression: String,
    #[serde(rename = "@defaultValue", default)]
    default: String,
    #[serde(rename = "@alwaysStopAt", default)]
    stops: Option<bool>,
}

#[derive(Default, Deserialize)]
struct XmlContext {
    #[serde(rename = "option", default)]
    options: Vec<XmlOption>,
}

#[derive(Deserialize)]
struct XmlOption {
    #[serde(rename = "@name")]
    name: String,
    #[serde(rename = "@value", default)]
    value: String,
}

pub fn parse_templates(xml: &str) -> Result<Vec<Template>> {
    let set: Set = quick_xml::de::from_str(xml).context("not a file with Live Templates")?;
    Ok(set
        .templates
        .into_iter()
        .map(|template| {
            let mut applies: Vec<Applies> = Vec::new();
            for option in &template.context.options {
                if option.value == "true"
                    && let Some(place) = place(&option.name)
                    && !applies.contains(&place)
                {
                    applies.push(place);
                }
            }
            // PhpStorm has some without any, and never offers them.
            if applies.is_empty() {
                applies.push(guess(&set.group));
            }
            Template {
                group: set.group.trim().to_string(),
                abbreviation: template.name.trim().to_string(),
                description: template.description,
                text: template.value,
                applies,
                variables: template
                    .variables
                    .into_iter()
                    .filter_map(|variable| {
                        let read = Variable {
                            expression: variable.expression,
                            default: variable.default,
                            skip: variable.stops == Some(false),
                        };
                        (read != Variable::default()).then_some((variable.name, read))
                    })
                    .collect(),
                enabled: !template.is_off,
            }
        })
        .collect())
}

fn place(option: &str) -> Option<Applies> {
    Some(match option {
        "PHP" => Applies::Php,
        "PHP Statement" | "PHP Method Statement" => Applies::PhpStatement,
        "PHP Expression" | "PHP Method Expression" => Applies::PhpExpression,
        "PHP Class Member" | "PHP Trait Member" => Applies::PhpClass,
        "PHP Interface Member" => Applies::PhpInterface,
        "OTHER" => Applies::Anywhere,
        _ if option.starts_with("JAVA_SCRIPT")
            || option.starts_with("JS_")
            || option.starts_with("JSX")
            || option.starts_with("TS_")
            || option.starts_with("TypeScript") =>
        {
            Applies::JavaScript
        }
        _ if option.starts_with("CSS") => Applies::Css,
        _ if option.starts_with("HTML") || option.starts_with("XML") => Applies::Html,
        _ => return None,
    })
}

fn guess(group: &str) -> Applies {
    let group = group.to_lowercase();
    if group.contains("php") || group.contains("wordpress") {
        Applies::Php
    } else if group.contains("css") {
        Applies::Css
    } else if group.contains("html") {
        Applies::Html
    } else if ["react", "javascript", "typescript", "vue", "jquery"]
        .iter()
        .any(|name| group.contains(name))
    {
        Applies::JavaScript
    } else {
        Applies::Anywhere
    }
}

/// Of the newest PhpStorm that has templates.
pub async fn newest_templates_folder(fs: Arc<dyn Fs>) -> Option<PathBuf> {
    let settings = if cfg!(target_os = "macos") {
        paths::home_dir().join("Library/Application Support/JetBrains")
    } else if cfg!(target_os = "windows") {
        PathBuf::from(std::env::var_os("APPDATA")?).join("JetBrains")
    } else {
        paths::home_dir().join(".config/JetBrains")
    };
    newest_in(&settings, &*fs).await
}

async fn newest_in(settings: &Path, fs: &dyn Fs) -> Option<PathBuf> {
    let mut entries = fs.read_dir(settings).await.ok()?;
    let mut newest: Option<(Vec<u32>, PathBuf)> = None;
    while let Some(entry) = entries.next().await {
        let Ok(path) = entry else { continue };
        let version = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix("PhpStorm"))
            .map(|version| {
                version
                    .split('.')
                    .filter_map(|part| part.parse().ok())
                    .collect::<Vec<u32>>()
            });
        let folder = path.join("templates");
        if let Some(version) = version
            && newest.as_ref().is_none_or(|(best, _)| version > *best)
            && fs.is_dir(&folder).await
        {
            newest = Some((version, folder));
        }
    }
    newest.map(|(_, folder)| folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_phpstorm_files() {
        let templates = parse_templates(
            r#"<templateSet group="PHP">
  <template name="_p" value="echo &quot;&lt;pre&gt;&quot;;&#10;print_r($VAR$);" description="print_r" toReformat="true" toShortenFQNames="true">
    <variable name="VAR" expression="" defaultValue="" alwaysStopAt="true" />
    <context>
      <option name="PHP" value="true" />
      <option name="JS_STATEMENT" value="false" />
    </context>
  </template>
  <template name="off" value="a" deactivated="true"><variable name="N" expression="phpClassName()" defaultValue="" alwaysStopAt="false" /></template>
</templateSet>"#,
        )
        .unwrap();
        assert_eq!(templates[0].text, "echo \"<pre>\";\nprint_r($VAR$);");
        assert_eq!(templates[0].applies, [Applies::Php]);
        assert!(templates[0].variables.is_empty() && templates[0].enabled);
        assert!(!templates[1].enabled && templates[1].variables["N"].skip);
        assert!(parse_templates("<a").is_err());
    }
}
