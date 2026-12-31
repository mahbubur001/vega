//! "Add argument name": `show($a, true)` to `show($a, strict: true)`. The
//! names aren't in the code of the call, so they come from the signature the
//! language server gives.

use std::ops::Range;

use tree_sitter::Node;

use crate::actions::Rewrite;

/// A call whose arguments, from the one at the cursor on, can get names.
#[derive(Debug, PartialEq, Eq)]
pub struct UnnamedArguments {
    /// The function or method; none for `new Foo`.
    function: Option<String>,
    /// Right after the call, where the language server gives its signature and
    /// not that of a call inside of it.
    pub signature_at: usize,
    /// Which argument the first of `arguments` is.
    first: usize,
    /// After a named argument PHP allows no other, so all of these get names.
    arguments: Vec<Range<usize>>,
}

pub fn unnamed_arguments(root: Node, text: &str, offset: usize) -> Option<UnnamedArguments> {
    // At `a|)` the argument is on the left.
    [offset, offset.saturating_sub(1)]
        .into_iter()
        .find_map(|at| unnamed_at(root.descendant_for_byte_range(at, at)?, text))
}

fn unnamed_at(mut node: Node, text: &str) -> Option<UnnamedArguments> {
    while node.kind() != "argument" {
        // The code of a closure is no longer the argument.
        if node.kind() == "compound_statement" || node.is_error() || node.is_missing() {
            return None;
        }
        node = node.parent()?;
    }
    let list = node.parent().filter(|list| list.kind() == "arguments")?;
    let call = list.parent()?;
    if call.has_error() {
        return None;
    }
    let function = match call.kind() {
        "function_call_expression" => Some(call.child_by_field_name("function")?),
        "member_call_expression" | "nullsafe_member_call_expression" | "scoped_call_expression" => {
            Some(call.child_by_field_name("name")?)
        }
        "object_creation_expression" => None,
        _ => return None,
    };
    let function = match function {
        Some(name) if matches!(name.kind(), "name" | "qualified_name") => {
            let name = &text[name.byte_range()];
            Some(name.rsplit('\\').next().unwrap_or(name).to_string())
        }
        // `$function(…)`
        Some(_) => return None,
        None => None,
    };

    let all: Vec<Node> = list
        .named_children(&mut list.walk())
        .filter(|child| child.kind() == "argument")
        .collect();
    let first = all.iter().position(|argument| *argument == node)?;
    let is_unpacked = |argument: &Node| text[argument.byte_range()].starts_with("...");
    if all.iter().any(is_unpacked) {
        return None;
    }
    let arguments: Vec<_> = all[first..]
        .iter()
        .take_while(|argument| argument.child_by_field_name("name").is_none())
        .map(|argument| argument.byte_range())
        .collect();
    (!arguments.is_empty()).then(|| UnnamedArguments {
        function,
        signature_at: list.end_byte(),
        first,
        arguments,
    })
}

impl UnnamedArguments {
    /// `signature` as phpactor writes it: `pub add(int $more, $times = 1): int`.
    pub fn rewrite(&self, signature: &str, text: &str) -> Option<Rewrite> {
        let (before, rest) = signature.split_once('(')?;
        let name = before.split_whitespace().last()?;
        let name = name.rsplit(['\\', ':']).next()?;
        let expected = self.function.as_deref().unwrap_or("__construct");
        if !name.eq_ignore_ascii_case(expected) {
            return None;
        }
        let parameters = parameters(rest);
        let names: Vec<&str> = (self.first..self.first + self.arguments.len())
            .map(|ix| {
                let parameter = parameters.get(ix)?;
                let is_last = ix + 1 == parameters.len();
                (!is_last || !parameter.may_be_variadic).then_some(parameter.name.as_str())
            })
            .collect::<Option<_>>()?;

        let range = self.arguments.first()?.start..self.arguments.last()?.end;
        let mut new = String::new();
        let mut written = range.start;
        for (argument, name) in self.arguments.iter().zip(&names) {
            new.push_str(&text[written..argument.start]);
            new.push_str(name);
            new.push_str(": ");
            new.push_str(&text[argument.clone()]);
            written = argument.end;
        }
        let title = match names.as_slice() {
            [name] => format!("Add argument name '{name}:'"),
            [name, ..] => format!("Add argument names from '{name}:' on"),
            [] => return None,
        };
        Some(Rewrite { title, range, new })
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Parameter {
    /// Without the `$`.
    name: String,
    /// phpactor writes `...$rest` as `array $rest` and `int ...$rest` as
    /// `int[] $rest`. A name would become a key in it.
    may_be_variadic: bool,
}

/// The parameters in `int $a, $b = [1, 2]): int`.
fn parameters(code: &str) -> Vec<Parameter> {
    let mut found = Vec::new();
    let mut depth = 0;
    let mut quote = None;
    let mut start = 0;
    for (at, c) in code.char_indices() {
        if let Some(open) = quote {
            if c == open {
                quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '(' | '[' | '{' => depth += 1,
            ')' if depth == 0 => {
                found.extend(parameter(&code[start..at]));
                break;
            }
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                found.extend(parameter(&code[start..at]));
                start = at + 1;
            }
            _ => {}
        }
    }
    found
}

fn parameter(code: &str) -> Option<Parameter> {
    let (kind, rest) = code.split_once('$')?;
    let end = rest
        .find(|c: char| !c.is_alphanumeric() && c != '_')
        .unwrap_or(rest.len());
    let has_default = rest[end..].trim_start().starts_with('=');
    let kind = kind.trim().trim_end_matches('&').trim_end();
    Some(Parameter {
        name: rest[..end].to_string(),
        may_be_variadic: !has_default
            && (kind == "array" || kind.ends_with("[]") || kind.ends_with("...")),
    })
}

/// Whether PHP `level`, such as `7.4`, has named arguments.
pub fn has_named_arguments(level: &str) -> bool {
    level
        .split('.')
        .next()
        .and_then(|major| major.parse::<u32>().ok())
        .is_none_or(|major| major >= 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The title and the code after it; the cursor is the `|`.
    fn after(code: &str, signature: &str) -> Option<(String, String)> {
        let offset = code.find('|').unwrap();
        let mut text = format!("<?php\n{}", code.replacen('|', "", 1));
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_php::LANGUAGE_PHP.into())
            .unwrap();
        let tree = parser.parse(&text, None).unwrap();
        let found = unnamed_arguments(tree.root_node(), &text, offset + "<?php\n".len())?;
        assert_eq!(&text[found.signature_at - 1..found.signature_at], ")");
        let rewrite = found.rewrite(signature, &text)?;
        text.replace_range(rewrite.range, &rewrite.new);
        Some((rewrite.title, text["<?php\n".len()..].to_string()))
    }

    #[track_caller]
    fn check(code: &str, signature: &str, title: &str, expected: &str) {
        let (found, text) = after(code, signature).unwrap();
        assert_eq!((found.as_str(), text.as_str()), (title, expected));
    }

    const IN_ARRAY: &str = "in_array(mixed $needle, array $haystack, bool $strict = false): bool";

    #[test]
    fn adds_names() {
        check(
            "in_array(1, $a, tr|ue);",
            IN_ARRAY,
            "Add argument name 'strict:'",
            "in_array(1, $a, strict: true);",
        );
        check(
            "\\in_array(1, |$a, /* yes */ true);",
            IN_ARRAY,
            "Add argument names from 'haystack:' on",
            "\\in_array(1, haystack: $a, /* yes */ strict: true);",
        );
        check(
            "in_array(1, [|2], strict: true);",
            IN_ARRAY,
            "Add argument name 'haystack:'",
            "in_array(1, haystack: [2], strict: true);",
        );
        check(
            "new Price(12|);",
            "pub __construct(int $amount, string $currency = 'E, )')",
            "Add argument name 'amount:'",
            "new Price(amount: 12);",
        );
        // The outer call, at its own argument.
        check(
            "$p?->add(|$q->add(1));",
            "pub add(int $more)",
            "Add argument name 'more:'",
            "$p?->add(more: $q->add(1));",
        );
    }

    #[test]
    fn offers_nothing_where_a_name_is_wrong() {
        for (code, signature) in [
            ("in_array(1, $a, strict: tr|ue);", IN_ARRAY),
            ("in_array(1|, ...$a);", IN_ARRAY),
            ("$f(1|);", "f(int $a)"),
            ("$a[1|];", IN_ARRAY),
            // Another function's signature.
            ("other(1|);", IN_ARRAY),
            // More arguments than parameters.
            ("f(1, 2|);", "f(int $a)"),
            // A name would become a key of `$values`.
            (
                "sprintf('%s', 5|);",
                "sprintf(string $format, mixed[] $values): string",
            ),
            ("any(1, 2|);", "pub any($a, array $rest)"),
            ("any(1|, 2);", "pub any($a, array $rest)"),
            (
                "map(function () { return 1|; }, $a);",
                "map($callback, $list = [])",
            ),
        ] {
            assert_eq!(after(code, signature), None, "{code}");
        }
    }

    #[test]
    fn knows_which_php_has_names() {
        assert!(!has_named_arguments("7.4"));
        assert!(has_named_arguments("8.0"));
        assert!(has_named_arguments("8.5"));
    }
}
