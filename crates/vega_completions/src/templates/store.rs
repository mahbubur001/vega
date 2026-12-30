//! The user's templates, in `live_templates.json` next to the settings.
//! Only what differs from the built-in ones is saved.

use std::{path::PathBuf, sync::Arc};

use anyhow::Result;
use fs::Fs;
use futures::StreamExt as _;
use gpui::{App, AppContext as _, Context, Entity, Global, SharedString, Task};
use serde::{Deserialize, Serialize};

use super::{Template, built_in};

pub fn templates_path() -> PathBuf {
    paths::config_dir().join("live_templates.json")
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    templates: Vec<Template>,
    /// Built-in ones that were removed: group and abbreviation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    removed: Vec<(String, String)>,
}

pub struct TemplateStore {
    fs: Arc<dyn Fs>,
    templates: Arc<Vec<Template>>,
    /// Why the file can't be used. It isn't written then.
    error: Option<SharedString>,
    _watch: Task<()>,
}

struct GlobalStore(Entity<TemplateStore>);

impl Global for GlobalStore {}

impl TemplateStore {
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(store) = cx.try_global::<GlobalStore>() {
            return store.0.clone();
        }
        let fs = <dyn Fs>::global(cx);
        let store = cx.new(|cx| {
            let (mut texts, watching) =
                settings::watch_config_file(cx.background_executor(), fs.clone(), templates_path());
            Self {
                fs,
                templates: Arc::new(built_in().to_vec()),
                error: None,
                _watch: cx.spawn(async move |this, cx| {
                    let _watching = watching;
                    while let Some(text) = texts.next().await {
                        let result = this.update(cx, |this: &mut Self, cx| {
                            match read(&text) {
                                Ok(templates) => {
                                    this.templates = Arc::new(templates);
                                    this.error = None;
                                }
                                Err(error) => {
                                    this.error =
                                        Some(format!("live_templates.json: {error}").into());
                                }
                            }
                            cx.notify();
                        });
                        if result.is_err() {
                            break;
                        }
                    }
                }),
            }
        });
        cx.set_global(GlobalStore(store.clone()));
        store
    }

    pub fn templates(&self) -> Arc<Vec<Template>> {
        self.templates.clone()
    }

    pub fn error(&self) -> Option<SharedString> {
        self.error.clone()
    }

    pub fn save(&mut self, templates: Vec<Template>, cx: &mut Context<Self>) -> Task<Result<()>> {
        if let Some(error) = &self.error {
            return Task::ready(Err(anyhow::anyhow!("{error}")));
        }
        let text = match written(&templates) {
            Ok(text) => text,
            Err(error) => return Task::ready(Err(error)),
        };
        self.templates = Arc::new(templates);
        cx.notify();
        let fs = self.fs.clone();
        cx.background_spawn(async move {
            fs.create_dir(paths::config_dir()).await?;
            fs.atomic_write(templates_path(), text).await
        })
    }
}

fn read(text: &str) -> Result<Vec<Template>> {
    let saved: Saved = if text.trim().is_empty() {
        Saved::default()
    } else {
        serde_json::from_str(text)?
    };
    let is_replaced = |own: &Template| {
        saved
            .removed
            .iter()
            .any(|(group, abbreviation)| own.key() == (group, abbreviation))
            || saved
                .templates
                .iter()
                .any(|template| template.key() == own.key())
    };
    let mut templates: Vec<Template> = built_in()
        .iter()
        .filter(|own| !is_replaced(own))
        .cloned()
        .collect();
    templates.extend(saved.templates);
    templates.sort_by(|a, b| {
        (a.group.to_lowercase(), &a.abbreviation).cmp(&(b.group.to_lowercase(), &b.abbreviation))
    });
    Ok(templates)
}

fn written(templates: &[Template]) -> Result<String> {
    let saved = Saved {
        templates: templates
            .iter()
            .filter(|template| !built_in().contains(template))
            .cloned()
            .collect(),
        removed: built_in()
            .iter()
            .filter(|own| !templates.iter().any(|template| template.key() == own.key()))
            .map(|own| (own.group.clone(), own.abbreviation.clone()))
            .collect(),
    };
    let mut text = serde_json::to_string_pretty(&saved)?;
    text.push('\n');
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_only_what_differs() {
        let mut templates = read("").unwrap();
        assert_eq!(templates.len(), built_in().len());
        assert!(!written(&templates).unwrap().contains("fore"));
        templates.retain(|template| template.abbreviation != "forek");
        for template in &mut templates {
            if template.abbreviation == "eco" {
                template.enabled = false;
            }
        }
        let text = written(&templates).unwrap();
        assert!(text.contains("forek") && text.contains("eco") && !text.contains("fori"));
        assert_eq!(read(&text).unwrap(), templates);
        assert!(read("{").is_err());
    }
}
