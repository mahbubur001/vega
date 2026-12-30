//! Refactorings of PHP that change many files. The parts that work out the
//! changes know nothing of the editor: text in, edits out.

pub mod move_class;
pub mod names;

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
    pub warnings: Vec<String>,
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
