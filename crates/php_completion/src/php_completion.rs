//! What to suggest while PHP is typed: text in, suggestions out. No editor
//! code, and no syntax tree, because half-typed code rarely has a good one.

mod context;
mod functions;
mod keywords;
mod postfix;
mod tokens;

pub use context::{ClassKind, Context, Place, context};
pub use functions::{Function, functions};
pub use keywords::{Keyword, keywords};
pub use postfix::{Postfix, postfix};

/// Whether the code has spaces inside of parentheses, as WordPress wants it.
pub fn is_padded(text: &str) -> bool {
    text.contains("( $") || text.contains("( '")
}
