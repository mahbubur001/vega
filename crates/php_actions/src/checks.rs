//! Problems in PHP code that the syntax tree alone shows. They are meant to be
//! right nearly always, so each skips what it can't be sure of.

use std::ops::Range;

use collections::{HashMap, HashSet};
use tree_sitter::Node;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    UnusedVariable,
    Unreachable,
    AssignmentInCondition,
    DuplicateKey,
    DuplicateCase,
    SameOperands,
    EmptyBody,
}

impl Kind {
    /// Intelephense reports these too.
    pub fn is_in_intelephense(self) -> bool {
        matches!(
            self,
            Self::UnusedVariable | Self::Unreachable | Self::AssignmentInCondition
        )
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::UnusedVariable => "unused_variable",
            Self::Unreachable => "unreachable_code",
            Self::AssignmentInCondition => "assignment_in_condition",
            Self::DuplicateKey => "duplicate_key",
            Self::DuplicateCase => "duplicate_case",
            Self::SameOperands => "same_operands",
            Self::EmptyBody => "empty_body",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub range: Range<usize>,
    pub kind: Kind,
    pub message: String,
}

pub fn problems(root: Node, text: &str) -> Vec<Problem> {
    let mut found = Vec::new();
    let mut nodes = vec![root];
    while let Some(node) = nodes.pop() {
        // What a parser can't read is somebody's half-typed line.
        if node.is_error() {
            continue;
        }
        match node.kind() {
            "function_definition" | "method_declaration" | "anonymous_function" => {
                unused_variables(node, text, &mut found)
            }
            "compound_statement" | "case_statement" | "default_statement" | "colon_block" => {
                unreachable(node, &mut found)
            }
            "if_statement" | "else_if_clause" => condition(node, text, &mut found),
            "array_creation_expression" => duplicate_keys(node, text, &mut found),
            "switch_block" => duplicate_cases(node, text, &mut found),
            "binary_expression" => same_operands(node, text, &mut found),
            _ => {}
        }
        nodes.extend(node.children(&mut node.walk()));
    }
    found.sort_by_key(|problem| (problem.range.start, problem.range.end));
    found
}

fn is_function(node: Node) -> bool {
    matches!(
        node.kind(),
        "function_definition" | "method_declaration" | "anonymous_function"
    )
}

fn unused_variables(function: Node, text: &str, found: &mut Vec<Problem>) {
    let Some(body) = function.child_by_field_name("body") else {
        return;
    };
    if body.has_error() {
        return;
    }
    // Parameters, and what a closure takes with `use`, belong to others too.
    let mut used: HashSet<&str> = HashSet::default();
    used.insert("$this");
    for child in function.children(&mut function.walk()) {
        if child != body {
            used.extend(variables(child, text).into_iter().map(|(name, _)| name));
        }
    }
    let mut assigned: HashMap<&str, Node> = HashMap::default();
    let mut nodes = vec![body];
    while let Some(node) = nodes.pop() {
        match node.kind() {
            // Any variable can be meant.
            "dynamic_variable_name"
            | "include_expression"
            | "include_once_expression"
            | "require_expression"
            | "require_once_expression" => return,
            "function_call_expression" => {
                let name = node.child_by_field_name("function").map(|name| {
                    text[name.byte_range()]
                        .trim_start_matches('\\')
                        .to_lowercase()
                });
                if name.is_some_and(|name| {
                    matches!(
                        name.as_str(),
                        "compact" | "extract" | "get_defined_vars" | "eval" | "parse_str"
                    )
                }) {
                    return;
                }
            }
            "variable_name" => {
                let name = &text[node.byte_range()];
                let is_assignment = node.parent().is_some_and(|parent| {
                    parent.kind() == "assignment_expression"
                        && parent.child_by_field_name("left") == Some(node)
                });
                if is_assignment {
                    let first = assigned.entry(name).or_insert(node);
                    if node.start_byte() < first.start_byte() {
                        *first = node;
                    }
                } else {
                    used.insert(name);
                }
                continue;
            }
            _ => {}
        }
        if is_function(node) {
            // Of a function inside this one only `use ( $a )` is ours.
            for child in node.children(&mut node.walk()) {
                if child.kind() == "anonymous_function_use_clause" {
                    used.extend(variables(child, text).into_iter().map(|(name, _)| name));
                }
            }
            continue;
        }
        if node.kind() == "class_declaration" || node.kind() == "declaration_list" {
            continue;
        }
        nodes.extend(node.children(&mut node.walk()));
    }
    for (name, node) in assigned {
        if !used.contains(name) && !is_superglobal(name) {
            found.push(Problem {
                range: node.byte_range(),
                kind: Kind::UnusedVariable,
                message: format!("Unused variable '{name}'. Its value is never read."),
            });
        }
    }
}

fn is_superglobal(name: &str) -> bool {
    name == "$GLOBALS" || name.starts_with("$_")
}

fn variables<'a, 'tree>(node: Node<'tree>, text: &'a str) -> Vec<(&'a str, Node<'tree>)> {
    let mut found = Vec::new();
    let mut nodes = vec![node];
    while let Some(node) = nodes.pop() {
        if node.kind() == "variable_name" {
            found.push((&text[node.byte_range()], node));
        } else {
            nodes.extend(node.children(&mut node.walk()));
        }
    }
    found
}

fn unreachable(block: Node, found: &mut Vec<Problem>) {
    let mut cursor = block.walk();
    let mut statements = block
        .named_children(&mut cursor)
        .filter(|node| node.kind() != "comment");
    if !statements.by_ref().any(ends_here) {
        return;
    }
    let Some(next) = statements.next() else {
        return;
    };
    // Declarations are read before anything runs, a label can be jumped to,
    // and `break` after `return` is a habit in `switch`.
    if matches!(
        next.kind(),
        "function_definition"
            | "class_declaration"
            | "interface_declaration"
            | "trait_declaration"
            | "enum_declaration"
            | "named_label_statement"
            | "break_statement"
            | "empty_statement"
            | "text_interpolation"
            | "text"
    ) || next.is_error()
    {
        return;
    }
    found.push(Problem {
        range: next.byte_range(),
        kind: Kind::Unreachable,
        message: "Unreachable code. The line before always leaves this block.".into(),
    });
}

fn ends_here(statement: Node) -> bool {
    match statement.kind() {
        "return_statement" | "break_statement" | "continue_statement" | "exit_statement" => true,
        "expression_statement" => statement
            .named_child(0)
            .is_some_and(|child| child.kind() == "throw_expression"),
        _ => false,
    }
}

fn condition(statement: Node, text: &str, found: &mut Vec<Problem>) {
    if let Some(body) = statement.child_by_field_name("body")
        && (body.kind() == "empty_statement" || &text[body.byte_range()] == ";")
    {
        found.push(Problem {
            range: body.byte_range(),
            kind: Kind::EmptyBody,
            message: "This ';' ends the 'if', so what follows always runs.".into(),
        });
    }
    let assignment = statement
        .child_by_field_name("condition")
        .and_then(|condition| condition.named_child(0))
        .filter(|node| node.kind() == "assignment_expression");
    // `if ( $post = get_post() )` is meant. A fixed value never is.
    if let Some(assignment) = assignment
        && let Some(value) = assignment.child_by_field_name("right")
        && literal(value, text).is_some()
    {
        found.push(Problem {
            range: assignment.byte_range(),
            kind: Kind::AssignmentInCondition,
            message: "This sets the variable instead of comparing it. Use '==' or '==='.".into(),
        });
    }
}

/// A fixed value in a form that can be compared.
fn literal(node: Node, text: &str) -> Option<String> {
    let written = &text[node.byte_range()];
    match node.kind() {
        "integer" | "float" => Some(written.to_string()),
        "boolean" | "null" => Some(written.to_lowercase()),
        "string" | "encapsed_string" => {
            let is_plain = node
                .named_children(&mut node.walk())
                .all(|child| child.kind() == "string_content");
            let inner = written.get(1..written.len().checked_sub(1)?)?;
            (is_plain && !inner.contains('\\')).then(|| format!("'{inner}'"))
        }
        _ => None,
    }
}

fn duplicate_keys(array: Node, text: &str, found: &mut Vec<Problem>) {
    let mut seen = HashSet::default();
    for element in array.named_children(&mut array.walk()) {
        if element.kind() != "array_element_initializer" || element.named_child_count() < 2 {
            continue;
        }
        if let Some(key) = element.named_child(0)
            && let Some(value) = literal(key, text)
            && !seen.insert(value.clone())
        {
            found.push(Problem {
                range: key.byte_range(),
                kind: Kind::DuplicateKey,
                message: format!("The key {value} is in this array already. The last one wins."),
            });
        }
    }
}

fn duplicate_cases(block: Node, text: &str, found: &mut Vec<Problem>) {
    let mut seen = HashSet::default();
    for case in block.named_children(&mut block.walk()) {
        if let Some(value) = case.child_by_field_name("value")
            && let Some(literal) = literal(value, text)
            && !seen.insert(literal.clone())
        {
            found.push(Problem {
                range: value.byte_range(),
                kind: Kind::DuplicateCase,
                message: format!("There is a case for {literal} already. This one never runs."),
            });
        }
    }
}

fn same_operands(node: Node, text: &str, found: &mut Vec<Problem>) {
    let part = |name| node.child_by_field_name(name);
    let (Some(left), Some(operator), Some(right)) = (part("left"), part("operator"), part("right"))
    else {
        return;
    };
    let operator = text[operator.byte_range()].to_lowercase();
    if !matches!(
        operator.as_str(),
        "==" | "===" | "!=" | "!==" | "<>" | "<" | ">" | "<=" | ">=" | "&&" | "||" | "and" | "or"
    ) || text[left.byte_range()] != text[right.byte_range()]
        || !is_steady(left)
    {
        return;
    }
    found.push(Problem {
        range: node.byte_range(),
        kind: Kind::SameOperands,
        message: format!("Both sides of '{operator}' are the same."),
    });
}

/// Whether reading it twice gives the same value.
fn is_steady(node: Node) -> bool {
    matches!(
        node.kind(),
        "variable_name"
            | "member_access_expression"
            | "subscript_expression"
            | "name"
            | "string"
            | "integer"
            | "scoped_property_access_expression"
            | "class_constant_access_expression"
    ) && node.named_children(&mut node.walk()).all(is_steady)
        || matches!(node.kind(), "string_content" | "relative_scope")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(code: &str) -> Vec<(Kind, String)> {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_php::LANGUAGE_PHP.into())
            .unwrap();
        let tree = parser.parse(code, None).unwrap();
        problems(tree.root_node(), code)
            .into_iter()
            .map(|problem| (problem.kind, code[problem.range].to_string()))
            .collect()
    }

    fn one(kind: Kind, at: &str) -> Vec<(Kind, String)> {
        vec![(kind, at.to_string())]
    }

    #[test]
    fn unused_variables() {
        assert_eq!(
            check("<?php function f($p) { $a = 1; $a = 2; $b = 3; return $b; }"),
            one(Kind::UnusedVariable, "$a")
        );
        for fine in [
            "function f() { $a = 1; return \"x $a\"; }",
            "function f() { $a = 1; return compact( 'a' ); }",
            "function f() { $a = 1; include 'view.php'; }",
            "function f() { global $a; $a = 1; }",
            "function f() { static $a; $a = 1; }",
            "function f( &$a ) { $a = 1; }",
            "function f() { $a = 1; return function () use ( $a ) { return $a; }; }",
            "function f() { $a = 1; return fn() => $a; }",
            "function f() { return function () use ( &$a ) { $a = 1; }; }",
            "function f() { $a = array(); $a['x'] = 1; }",
            "function f() { $a = new B(); $a->c = 1; }",
            "function f() { $a = 1; $$b = 2; }",
            "function f() { $_POST = array(); }",
            "$a = 1;",
        ] {
            assert_eq!(check(&format!("<?php {fine}")), vec![], "{fine}");
        }
    }

    #[test]
    fn unreachable_code() {
        assert_eq!(
            check("<?php function f() { return 1; // why\n g(); h(); }"),
            one(Kind::Unreachable, "g();")
        );
        assert_eq!(
            check("<?php function f() { throw new E(); g(); }"),
            one(Kind::Unreachable, "g();")
        );
        assert_eq!(
            check("<?php switch ( $a ) { case 1: return 1; break; case 2: exit; }"),
            vec![]
        );
        assert_eq!(check("<?php if ( $a ) { return; } g();"), vec![]);
        assert_eq!(
            check("<?php function f() { return 1; function g() {} }"),
            vec![]
        );
    }

    #[test]
    fn conditions() {
        assert_eq!(
            check("<?php if ( $a = 'x' ) { g(); }"),
            one(Kind::AssignmentInCondition, "$a = 'x'")
        );
        assert_eq!(check("<?php if ( $a = g() ) { g(); }"), vec![]);
        assert_eq!(
            check("<?php if ( $a ); { g(); }"),
            one(Kind::EmptyBody, ";")
        );
    }

    #[test]
    fn duplicates() {
        assert_eq!(
            check("<?php $a = array( 'x' => 1, 'y' => 2, \"x\" => 3 );"),
            one(Kind::DuplicateKey, "\"x\"")
        );
        assert_eq!(
            check("<?php $a = [ 'x', 'x', '1' => 1, 1 => 2, \"$b\" => 1, \"$b\" => 2 ];"),
            vec![]
        );
        assert_eq!(
            check("<?php switch ( $a ) { case 'x': break; case 'y': break; case 'x': break; }"),
            one(Kind::DuplicateCase, "'x'")
        );
    }

    #[test]
    fn same_operands() {
        assert_eq!(
            check("<?php $a = $b->c === $b->c;"),
            one(Kind::SameOperands, "$b->c === $b->c")
        );
        assert_eq!(check("<?php $a = g() === g();"), vec![]);
        assert_eq!(check("<?php $a = $b - $b;"), vec![]);
    }

    /// `PHP_REPORT=~/dev/classified-listing cargo test -p php_actions checks::tests::report -- --ignored --nocapture`
    #[test]
    #[ignore = "a report on a real project"]
    fn report() {
        let mut folders = vec![std::path::PathBuf::from(
            std::env::var("PHP_REPORT").unwrap(),
        )];
        let (mut files, mut slowest) = (0, std::time::Duration::ZERO);
        let started = std::time::Instant::now();
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if path.is_dir() {
                    if !matches!(name.as_str(), "vendor" | "node_modules" | ".git") {
                        folders.push(path);
                    }
                } else if name.ends_with(".php")
                    && let Ok(code) = std::fs::read_to_string(&path)
                {
                    files += 1;
                    let mut parser = tree_sitter::Parser::new();
                    parser
                        .set_language(&tree_sitter_php::LANGUAGE_PHP.into())
                        .unwrap();
                    let tree = parser.parse(&code, None).unwrap();
                    let one = std::time::Instant::now();
                    let found = problems(tree.root_node(), &code);
                    slowest = slowest.max(one.elapsed());
                    for problem in found {
                        let line = code[..problem.range.start].matches('\n').count() + 1;
                        let at = code[problem.range].lines().next().unwrap_or_default();
                        println!("{}\t{}:{line}\t{at}", problem.kind.code(), path.display());
                    }
                }
            }
        }
        println!(
            "{files} files, {:?}, slowest check {slowest:?}",
            started.elapsed()
        );
    }
}
