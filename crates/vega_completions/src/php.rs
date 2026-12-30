//! PHP keywords and functions as entries of the list.

use std::{ops::Range, sync::Arc};

use collections::HashSet;
use language::{BufferSnapshot, CodeLabel, ToOffset as _};
use lsp::{CompletionItemKind, InsertTextFormat, LanguageServerId};
use php_completion::{Context, Function, Place};
use project::{Completion, CompletionSource, lsp_store::CompletionDocumentation};
use text::Anchor;

use crate::{store::Functions, templates};

/// As VEGA's snippets have it: no language server gets this id.
const NO_SERVER: LanguageServerId = LanguageServerId(usize::MAX);
/// More can't be looked through. With the next letter they are searched again.
const MAX_FUNCTIONS: usize = 100;

pub struct Suggestions {
    pub completions: Vec<Completion>,
    pub is_incomplete: bool,
    /// What the language server needn't list again, in small letters.
    pub known: HashSet<String>,
}

/// The entries at `position`.
pub fn suggestions(
    snapshot: &BufferSnapshot,
    position: Anchor,
    functions: &[Arc<Functions>],
) -> Suggestions {
    let text = snapshot.text();
    let offset = position.to_offset(snapshot);
    let context = php_completion::context(&text, offset);
    let mut suggestions = Suggestions {
        completions: Vec::new(),
        is_incomplete: false,
        known: HashSet::default(),
    };
    if context.place == Place::Nothing {
        return suggestions;
    }
    let word = &text[context.word_start..offset];
    let is_called = text[offset..]
        .trim_start_matches([' ', '\t'])
        .starts_with('(');
    let is_padded = php_completion::is_padded(&text);
    let entry = Entry {
        range: snapshot.anchor_before(context.word_start)..position,
    };

    for keyword in php_completion::keywords(&context, is_padded, is_called) {
        suggestions.known.insert(keyword.word.to_string());
        suggestions.completions.push(entry.completion(
            keyword.word,
            "",
            keyword.code,
            CompletionItemKind::KEYWORD,
            "!0",
            None,
        ));
    }
    if !matches!(
        context.place,
        Place::Statement | Place::Expression | Place::Global
    ) {
        return suggestions;
    }

    // As the file is now, not as it was saved.
    let here = php_completion::functions(&text, "8.4");
    let candidates = here
        .iter()
        .map(|function| (0, function))
        .chain(
            functions
                .iter()
                .enumerate()
                .flat_map(|(ix, functions)| functions.all.iter().map(move |f| (ix, f))),
        )
        .filter(|(_, function)| is_reachable(function, &context));
    let mut found: Vec<(u32, usize, &Function)> = candidates
        .filter_map(|(source, function)| Some((rank(word, &function.name)?, source, function)))
        .collect();
    found.sort_by(|a, b| {
        (a.0, a.2.is_deprecated, a.1, &a.2.name).cmp(&(b.0, b.2.is_deprecated, b.1, &b.2.name))
    });
    let mut seen = HashSet::default();
    found.retain(|(_, _, function)| seen.insert(function.name.to_ascii_lowercase()));
    suggestions.is_incomplete = found.len() > MAX_FUNCTIONS;
    found.truncate(MAX_FUNCTIONS);

    for (_, source, function) in found {
        let code = if is_called {
            function.name.to_string()
        } else if function.parameters.is_empty() {
            format!("{}()$0", function.name)
        } else if is_padded {
            format!("{}( $0 )", function.name)
        } else {
            format!("{}($0)", function.name)
        };
        let order = match (function.is_deprecated, source) {
            (true, _) => "!3",
            (_, 0) => "!1",
            _ => "!2",
        };
        suggestions.completions.push(entry.completion(
            &function.name,
            &format!("({})", function.parameters),
            code,
            CompletionItemKind::FUNCTION,
            order,
            Some(function),
        ));
    }
    suggestions
}

/// `$a.isset`
pub fn postfix_completions(snapshot: &BufferSnapshot, position: Anchor) -> Vec<Completion> {
    let offset = position.to_offset(snapshot);
    // Most words aren't behind a dot, so without making a copy of the text.
    let before = snapshot
        .reversed_chars_at(offset)
        .find(|c| !c.is_ascii_alphanumeric() && *c != '_');
    if before != Some('.') {
        return Vec::new();
    }
    let text = snapshot.text();
    php_completion::postfix(&text, offset)
        .into_iter()
        .map(|postfix| {
            let shown = snippet::Snippet::parse(&postfix.code)
                .map(|snippet| snippet.text)
                .unwrap_or_default();
            templates::snippet_completion(
                postfix.name,
                postfix.description,
                postfix.code,
                shown,
                snapshot.anchor_before(postfix.start)..position,
                snapshot.anchor_before(postfix.word_start),
            )
        })
        .collect()
}

/// Not one of another namespace: that needs an import, which phpactor adds.
fn is_reachable(function: &Function, context: &Context) -> bool {
    function.namespace.is_empty()
        || (context.place != Place::Global
            && function.namespace.eq_ignore_ascii_case(&context.namespace))
}

/// How well the letters of `word` are in `name`; less is better.
fn rank(word: &str, name: &str) -> Option<u32> {
    let starts = |at: usize| {
        name.as_bytes()[at..]
            .get(..word.len())
            .is_some_and(|part| part.eq_ignore_ascii_case(word.as_bytes()))
    };
    if starts(0) {
        return Some(0);
    }
    let parts = name
        .bytes()
        .enumerate()
        .filter(|(at, byte)| *byte == b'_' && at + 1 < name.len())
        .map(|(at, _)| at + 1);
    if word.len() > 1 && parts.clone().any(starts) {
        return Some(1);
    }
    // `gpm` or `getpm` for `get_post_meta`: from its first letter on.
    let mut wanted = word.bytes().peekable();
    for (at, byte) in name.bytes().enumerate() {
        let Some(next) = wanted.peek() else {
            break;
        };
        if byte.eq_ignore_ascii_case(next) {
            wanted.next();
        } else if at == 0 {
            return None;
        }
    }
    wanted.peek().is_none().then_some(2)
}

struct Entry {
    range: Range<Anchor>,
}

impl Entry {
    fn completion(
        &self,
        name: &str,
        details: &str,
        code: String,
        kind: CompletionItemKind,
        order: &str,
        function: Option<&Function>,
    ) -> Completion {
        Completion {
            replace_range: self.range.clone(),
            new_text: code.clone(),
            label: CodeLabel::filtered(
                format!("{name}{details}"),
                name.len(),
                Some(name),
                Vec::new(),
            ),
            documentation: function.map(|function| {
                CompletionDocumentation::SingleLineAndMultiLinePlainText {
                    single_line: function.returns.to_string().into(),
                    plain_text: (!function.summary.is_empty())
                        .then(|| function.summary.to_string().into()),
                }
            }),
            source: CompletionSource::Lsp {
                insert_range: None,
                server_id: NO_SERVER,
                resolved: true,
                lsp_defaults: None,
                lsp_completion: Box::new(lsp::CompletionItem {
                    label: name.to_string(),
                    kind: Some(kind),
                    insert_text: Some(code),
                    insert_text_format: Some(InsertTextFormat::SNIPPET),
                    sort_text: Some(order.to_string()),
                    deprecated: function
                        .is_some_and(|function| function.is_deprecated)
                        .then_some(true),
                    ..Default::default()
                }),
            },
            icon_path: None,
            icon_color: None,
            match_start: Some(self.range.start),
            snippet_deduplication_key: None,
            insert_text_mode: None,
            confirm: None,
            group: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::rank;

    #[test]
    fn ranks_names() {
        assert_eq!(rank("for", "force_ssl_admin"), Some(0));
        assert_eq!(rank("meta", "get_post_meta"), Some(1));
        assert_eq!(rank("gpm", "get_post_meta"), Some(2));
        assert_eq!(rank("pm", "get_post_meta"), None);
        assert_eq!(rank("", "get_post_meta"), Some(0));
        assert_eq!(rank("getx", "get_post_meta"), None);
    }
}
