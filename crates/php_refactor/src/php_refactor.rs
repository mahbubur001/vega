//! Refactorings of PHP that change many files. The parts that work out the
//! changes know nothing of the editor: text in, edits out.

pub mod change_signature;
pub mod index;
pub mod inline;
pub mod move_class;
pub mod move_member;
pub mod names;
pub mod safe_delete;

use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub new: String,
}

#[derive(Clone, Debug)]
pub struct SourceFile {
    /// From the project folder, with `/`.
    pub path: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    /// In order, and none touches another.
    pub edits: Vec<Edit>,
}

/// What a refactoring would do, to look at before it happens.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub changes: Vec<FileChange>,
    /// From, to.
    pub moved_file: Option<(String, String)>,
    pub deleted_file: Option<String>,
    /// Places that stand in the way: with any of these nothing is done.
    pub blockers: Vec<Spot>,
    pub warnings: Vec<String>,
}

/// A line to look at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spot {
    pub path: String,
    /// From 1.
    pub line: usize,
    pub text: String,
}

impl Spot {
    pub fn new(path: &str, text: &str, offset: usize) -> Self {
        let start = text[..offset].rfind('\n').map_or(0, |at| at + 1);
        let end = text[offset..]
            .find('\n')
            .map_or(text.len(), |at| offset + at);
        Self {
            path: path.to_string(),
            line: text[..offset].matches('\n').count() + 1,
            text: text[start..end].trim().to_string(),
        }
    }
}

pub fn apply(text: &str, edits: &[Edit]) -> String {
    let mut new = String::with_capacity(text.len());
    let mut at = 0;
    for edit in edits {
        new.push_str(&text[at..edit.range.start]);
        new.push_str(&edit.new);
        at = edit.range.end;
    }
    new.push_str(&text[at..]);
    new
}
