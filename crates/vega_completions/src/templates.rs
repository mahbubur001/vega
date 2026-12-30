//! Live Templates like PhpStorm's: an abbreviation that becomes code with
//! blanks to fill in. `$NAME$` is a blank, `$END$` is where the cursor ends.

mod built_in;
mod expand;
mod import;
mod store;

use std::collections::BTreeMap;

use collections::HashSet;
use language::{BufferSnapshot, CodeLabel, LanguageName, ToOffset as _};
use lsp::{CompletionItemKind, InsertTextFormat, LanguageServerId};
use php_completion::{ClassKind, Context, Place};
use project::{Completion, CompletionSource, lsp_store::CompletionDocumentation};
use serde::{Deserialize, Serialize};

pub use built_in::built_in;
pub use expand::{Surroundings, blanks};
pub use import::{newest_templates_folder, parse_templates};
pub use store::{TemplateStore, templates_path};

/// Where a template is offered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Applies {
    /// Anywhere in PHP code.
    Php,
    PhpStatement,
    PhpExpression,
    PhpClass,
    PhpInterface,
    /// Also TypeScript, JSX and Vue.
    JavaScript,
    /// Also SCSS and Less.
    Css,
    Html,
    Anywhere,
}

impl Applies {
    pub const ALL: [Self; 9] = [
        Self::Php,
        Self::PhpStatement,
        Self::PhpExpression,
        Self::PhpClass,
        Self::PhpInterface,
        Self::JavaScript,
        Self::Css,
        Self::Html,
        Self::Anywhere,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Php => "PHP",
            Self::PhpStatement => "PHP statement",
            Self::PhpExpression => "PHP expression",
            Self::PhpClass => "PHP class",
            Self::PhpInterface => "PHP interface",
            Self::JavaScript => "JavaScript",
            Self::Css => "CSS",
            Self::Html => "HTML",
            Self::Anywhere => "Everywhere",
        }
    }

    fn fits(self, language: &LanguageName, php: Option<&Context>) -> bool {
        let language = language.as_ref();
        match self {
            Self::Anywhere => php.is_none_or(|php| php.place != Place::Nothing),
            Self::JavaScript => matches!(
                language,
                "JavaScript" | "TypeScript" | "TSX" | "JSX" | "Vue.js" | "Vue" | "Svelte"
            ),
            Self::Css => matches!(
                language,
                "CSS" | "SCSS" | "Sass" | "Less" | "LESS" | "PostCSS"
            ),
            Self::Html => matches!(language, "HTML" | "Blade" | "Twig" | "Vue.js" | "Vue"),
            _ => php.is_some_and(|php| {
                let is_interface = matches!(&php.class, Some((_, ClassKind::Interface)));
                match self {
                    Self::Php => !matches!(php.place, Place::Nothing | Place::Global),
                    Self::PhpStatement => php.place == Place::Statement,
                    Self::PhpExpression => {
                        matches!(php.place, Place::Statement | Place::Expression)
                    }
                    Self::PhpClass => php.place == Place::Member && !is_interface,
                    Self::PhpInterface => php.place == Place::Member && is_interface,
                    _ => false,
                }
            }),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Variable {
    /// `capitalize(fileNameWithoutExtension())`
    #[serde(skip_serializing_if = "String::is_empty")]
    pub expression: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub default: String,
    /// Not stopped at when it has a value.
    #[serde(skip_serializing_if = "is_false")]
    pub skip: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Template {
    pub group: String,
    pub abbreviation: String,
    #[serde(default)]
    pub description: String,
    pub text: String,
    pub applies: Vec<Applies>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub variables: BTreeMap<String, Variable>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

impl Template {
    /// Two with the same key can't both be there.
    pub fn key(&self) -> (&str, &str) {
        (&self.group, &self.abbreviation)
    }
}

/// The templates that fit in front of the cursor, for the letters there.
pub fn completions(
    templates: &[Template],
    snapshot: &BufferSnapshot,
    position: text::Anchor,
) -> Vec<Completion> {
    let offset = position.to_offset(snapshot);
    let Some(language) = snapshot.language_at(offset) else {
        return Vec::new();
    };
    let language = language.name();
    let before: String = snapshot
        .reversed_chars_at(offset)
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    if before.is_empty() {
        return Vec::new();
    }
    let word: String = before.chars().rev().collect();
    let matching: Vec<&Template> = templates
        .iter()
        .filter(|template| {
            template.enabled
                && template
                    .abbreviation
                    .get(..word.len())
                    .is_some_and(|start| start.eq_ignore_ascii_case(&word))
        })
        .collect();
    if matching.is_empty() {
        return Vec::new();
    }
    let is_php = language.as_ref() == "PHP";
    let text = snapshot.text();
    let php = is_php.then(|| php_completion::context(&text, offset));
    if !is_php {
        let scope = snapshot.language_scope_at(offset);
        if scope
            .as_ref()
            .and_then(|scope| scope.override_name())
            .is_some_and(|name| matches!(name, "string" | "comment"))
        {
            return Vec::new();
        }
        // `$abc` or `a.abc`
        let start = offset - word.len();
        if matches!(
            text[..start].chars().next_back(),
            Some('.' | '$' | '-' | '@' | '#')
        ) {
            return Vec::new();
        }
    }
    let surroundings = Surroundings {
        file_name: snapshot
            .file()
            .and_then(|file| Some(file.path().file_name()?.to_string()))
            .unwrap_or_default(),
        class: php
            .as_ref()
            .and_then(|php| php.class.as_ref())
            .map(|(name, _)| name.clone())
            .unwrap_or_default(),
        namespace: php
            .as_ref()
            .map(|php| php.namespace.clone())
            .unwrap_or_default(),
    };
    let is_padded = php_completion::is_padded(&text);
    let start = snapshot.anchor_before(offset - word.len());
    let mut seen = HashSet::default();
    matching
        .into_iter()
        .filter(|template| {
            template
                .applies
                .iter()
                .any(|applies| applies.fits(&language, php.as_ref()))
        })
        .filter(|template| seen.insert(template.abbreviation.clone()))
        .map(|template| {
            // VEGA's own follow the file, the user's are as they wrote them.
            let text = if !is_padded && built_in::is_built_in(template) {
                built_in::without_padding(&template.text)
            } else {
                template.text.clone()
            };
            let code = expand::snippet(&text, &template.variables, &surroundings);
            let shown = snippet::Snippet::parse(&code)
                .map(|snippet| snippet.text)
                .unwrap_or_default();
            snippet_completion(
                &template.abbreviation,
                &template.description,
                code,
                shown,
                start..position,
                start,
            )
        })
        .collect()
}

/// `shown` is the code as it will be, for the box next to the list.
pub(crate) fn snippet_completion(
    name: &str,
    description: &str,
    code: String,
    shown: String,
    range: std::ops::Range<text::Anchor>,
    word_start: text::Anchor,
) -> Completion {
    Completion {
        replace_range: range,
        new_text: code.clone(),
        label: CodeLabel::plain(name.to_string(), None),
        documentation: Some(CompletionDocumentation::SingleLineAndMultiLinePlainText {
            single_line: description.to_string().into(),
            plain_text: Some(shown.trim().to_string().into()),
        }),
        source: CompletionSource::Lsp {
            insert_range: None,
            server_id: LanguageServerId(usize::MAX),
            resolved: true,
            lsp_defaults: None,
            lsp_completion: Box::new(lsp::CompletionItem {
                label: name.to_string(),
                kind: Some(CompletionItemKind::SNIPPET),
                insert_text: Some(code),
                insert_text_format: Some(InsertTextFormat::SNIPPET),
                sort_text: Some("!4".into()),
                ..Default::default()
            }),
        },
        icon_path: None,
        icon_color: None,
        match_start: Some(word_start),
        snippet_deduplication_key: None,
        insert_text_mode: None,
        confirm: None,
        group: None,
    }
}
