//! VEGA: Intelephense next to phpactor only looks for problems. phpactor keeps
//! completion, navigation and refactoring, so nothing is offered twice, and
//! what both report is shown once.

use language::{LanguageName, language_settings::AllLanguageSettings};
use lsp::{LanguageServer, LanguageServerName, ServerCapabilities};
use settings::{Settings as _, SettingsLocation};
use util::rel_path::RelPath;
use worktree::WorktreeId;

pub const PHPACTOR: LanguageServerName = LanguageServerName::new_static("phpactor");
pub const INTELEPHENSE: LanguageServerName = LanguageServerName::new_static("intelephense");

/// What phpactor reports that Intelephense reports too, and more completely:
/// phpactor names a missing function once per file.
const REPORTED_BY_INTELEPHENSE: &[&str] = &[
    "implement_contracts",
    "worse.assignment_to_missing_property",
    "worse.missing_member",
    "worse.undefined_variable",
    "worse.unresolved_name",
    "worse.unused_import",
];

/// Takes everything but its diagnostics from an Intelephense that runs next to
/// phpactor.
pub(crate) fn limit_to_problems(
    server: &LanguageServer,
    worktree_id: WorktreeId,
    language: &LanguageName,
    cx: &gpui::App,
) {
    if server.name() != INTELEPHENSE {
        return;
    }
    let location = SettingsLocation {
        worktree_id,
        path: RelPath::empty(),
    };
    let runs_phpactor = AllLanguageSettings::get(Some(location), cx)
        .language(Some(location), Some(language), cx)
        .customized_language_servers(&[PHPACTOR, INTELEPHENSE])
        .contains(&PHPACTOR);
    if runs_phpactor {
        server.update_capabilities(|capabilities| *capabilities = problems_only(capabilities));
    }
}

fn problems_only(capabilities: &ServerCapabilities) -> ServerCapabilities {
    ServerCapabilities {
        position_encoding: capabilities.position_encoding.clone(),
        text_document_sync: capabilities.text_document_sync.clone(),
        diagnostic_provider: capabilities.diagnostic_provider.clone(),
        ..ServerCapabilities::default()
    }
}

/// Removes from phpactor's diagnostics what Intelephense reports as well.
pub(crate) fn remove_duplicates(diagnostics: &mut Vec<lsp::Diagnostic>) {
    diagnostics.retain(|diagnostic| {
        !matches!(
            &diagnostic.code,
            Some(lsp::NumberOrString::String(code))
                if REPORTED_BY_INTELEPHENSE.contains(&code.as_str())
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_what_only_phpactor_reports() {
        let diagnostic = |code: &str| lsp::Diagnostic {
            code: Some(lsp::NumberOrString::String(code.into())),
            ..Default::default()
        };
        let mut diagnostics = vec![
            diagnostic("worse.unresolved_name"),
            diagnostic("worse.missing_return_type"),
            diagnostic("return.type"),
            lsp::Diagnostic::default(),
        ];
        remove_duplicates(&mut diagnostics);
        assert_eq!(
            diagnostics,
            vec![
                diagnostic("worse.missing_return_type"),
                diagnostic("return.type"),
                lsp::Diagnostic::default(),
            ]
        );
    }

    #[test]
    fn keeps_only_what_diagnostics_need() {
        let all = ServerCapabilities {
            text_document_sync: Some(lsp::TextDocumentSyncCapability::Kind(
                lsp::TextDocumentSyncKind::INCREMENTAL,
            )),
            hover_provider: Some(lsp::HoverProviderCapability::Simple(true)),
            completion_provider: Some(Default::default()),
            ..Default::default()
        };
        let limited = problems_only(&all);
        assert_eq!(limited.text_document_sync, all.text_document_sync);
        assert!(limited.hover_provider.is_none());
        assert!(limited.completion_provider.is_none());
    }
}
