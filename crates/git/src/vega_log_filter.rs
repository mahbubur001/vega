//! VEGA: the filters of the Git Log window (text, branches, users, dates and
//! paths), turned into arguments for `git log`.

use std::borrow::Cow;

use anyhow::Result;
use gpui::SharedString;

use crate::repository::{RepoPath, commit_hash_search_query, ensure_revision_is_not_an_option};

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct LogFilter {
    /// Full ref names, or a commit hash. Empty means every branch and tag.
    pub revisions: Vec<SharedString>,
    /// Text in the commit message, or the start of a commit hash.
    pub text: SharedString,
    pub regex: bool,
    pub case_sensitive: bool,
    /// Email addresses.
    pub authors: Vec<SharedString>,
    /// Seconds since 1970.
    pub since: Option<i64>,
    pub until: Option<i64>,
    pub hide_merges: bool,
    pub paths: Vec<RepoPath>,
}

impl LogFilter {
    /// Whether the log leaves out commits between the ones it shows, so lines
    /// between them would be wrong.
    pub fn has_gaps(&self) -> bool {
        !self.text.is_empty()
            || !self.authors.is_empty()
            || self.since.is_some()
            || self.until.is_some()
            || self.hide_merges
            || !self.paths.is_empty()
    }

    pub(crate) fn get_args(&self) -> Result<Vec<Cow<'_, str>>> {
        let mut args: Vec<Cow<'_, str>> = Vec::new();
        if let Some(hash) = commit_hash_search_query(&self.text) {
            return Ok(vec!["--no-walk".into(), hash.into(), "--".into()]);
        }
        if !self.text.is_empty() {
            args.push(format!("--grep={}", self.text).into());
        }
        // These two also apply to `--author`, so its pattern has to fit both.
        args.push(if self.regex {
            "--extended-regexp".into()
        } else {
            "--fixed-strings".into()
        });
        if !self.case_sensitive {
            args.push("--regexp-ignore-case".into());
        }
        for author in &self.authors {
            let author = if self.regex {
                escape_extended_regex(author)
            } else {
                author.to_string()
            };
            args.push(format!("--author=<{author}>").into());
        }
        if let Some(since) = self.since {
            args.push(format!("--since=@{since}").into());
        }
        if let Some(until) = self.until {
            args.push(format!("--until=@{until}").into());
        }
        if self.hide_merges {
            args.push("--no-merges".into());
        }
        if self.revisions.is_empty() {
            args.extend(
                [
                    "--ignore-missing", // needed in case of unborn HEAD
                    "--branches",
                    "--remotes",
                    "--tags",
                    "HEAD",
                ]
                .map(Cow::Borrowed),
            );
        }
        for revision in &self.revisions {
            ensure_revision_is_not_an_option(revision)?;
            args.push(revision.as_str().into());
        }
        args.push("--".into());
        // `:(literal)`: a `*` in a file's name is not a pattern.
        args.extend(
            self.paths
                .iter()
                .map(|path| format!(":(top,literal){}", path.as_unix_str()).into()),
        );
        Ok(args)
    }
}

fn escape_extended_regex(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if r"\.+*?()|[]{}^$".contains(character) {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_filter_arguments() {
        let args = |filter: &LogFilter| -> Vec<String> {
            filter
                .get_args()
                .unwrap()
                .into_iter()
                .map(Cow::into_owned)
                .collect()
        };
        let filter = LogFilter {
            revisions: vec!["refs/heads/dev".into()],
            text: "-fix (a)".into(),
            regex: true,
            authors: vec!["a.b+c@example.com".into()],
            since: Some(5),
            paths: vec![RepoPath::new("src/*.rs").unwrap()],
            ..Default::default()
        };
        assert!(filter.has_gaps());
        assert_eq!(
            args(&filter),
            [
                "--grep=-fix (a)",
                "--extended-regexp",
                "--regexp-ignore-case",
                r"--author=<a\.b\+c@example\.com>",
                "--since=@5",
                "refs/heads/dev",
                "--",
                ":(top,literal)src/*.rs",
            ]
        );

        let by_hash = LogFilter {
            text: "0a1b2c3d".into(),
            ..Default::default()
        };
        assert_eq!(args(&by_hash), ["--no-walk", "0a1b2c3d", "--"]);

        let option = LogFilter {
            revisions: vec!["--output=x".into()],
            ..Default::default()
        };
        assert!(option.get_args().is_err());
        assert!(!option.has_gaps());
    }
}
