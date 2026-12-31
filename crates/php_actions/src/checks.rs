//! Problems in PHP code that the syntax tree alone shows. They are meant to be
//! right nearly always, so each skips what it can't be sure of.

use std::ops::Range;

use collections::{HashMap, HashSet};
use tree_sitter::Node;

use crate::actions::Rewrite;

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

/// Repairs for the problem at `offset`. Only where one is right without
/// knowing what was meant, so not for a key or a case that is there twice.
pub fn fixes(root: Node, text: &str, offset: usize) -> Vec<Rewrite> {
    problems(root, text)
        .into_iter()
        .filter(|problem| problem.range.start <= offset && offset <= problem.range.end)
        .flat_map(|problem| {
            let node = root.descendant_for_byte_range(problem.range.start, problem.range.end);
            let Some(node) = node else {
                return Vec::new();
            };
            match problem.kind {
                Kind::UnusedVariable => fix_unused_variable(node, text).into_iter().collect(),
                Kind::Unreachable => fix_unreachable(node, text).into_iter().collect(),
                Kind::AssignmentInCondition => fix_assignment(node),
                Kind::EmptyBody => fix_empty_body(node, text).into_iter().collect(),
                Kind::DuplicateKey | Kind::DuplicateCase | Kind::SameOperands => Vec::new(),
            }
        })
        .collect()
}

fn fix_unused_variable(variable: Node, text: &str) -> Option<Rewrite> {
    let assignment = up_to(variable, "assignment_expression")?;
    let name = &text[assignment.child_by_field_name("left")?.byte_range()];
    let value = assignment.child_by_field_name("right")?;
    let statement = assignment.parent()?;
    if statement.kind() != "expression_statement" || statement.has_error() {
        return None;
    }
    if !does_nothing(value) {
        return Some(Rewrite {
            title: format!("Remove '{name} =' and keep the rest"),
            range: assignment.start_byte()..value.start_byte(),
            new: String::new(),
        });
    }
    // The only statement of an `if` without braces has to stay.
    is_block(statement.parent()?).then(|| Rewrite {
        title: format!("Remove unused variable '{name}'"),
        range: whole_lines(statement.byte_range(), text),
        new: String::new(),
    })
}

fn fix_unreachable(node: Node, text: &str) -> Option<Rewrite> {
    // A statement can start with a node that is just as long.
    let mut first = node;
    while !is_block(first.parent()?) {
        first = first.parent()?;
    }
    let mut last = first;
    let mut next = Some(first);
    while let Some(statement) = next {
        if !is_removable(statement) {
            return None;
        }
        last = statement;
        next = statement.next_named_sibling();
    }
    Some(Rewrite {
        title: "Remove unreachable code".into(),
        range: whole_lines(first.start_byte()..last.end_byte(), text),
        new: String::new(),
    })
}

fn fix_assignment(node: Node) -> Vec<Rewrite> {
    let operator = up_to(node, "assignment_expression").and_then(|assignment| {
        assignment
            .children(&mut assignment.walk())
            .find(|child| child.kind() == "=")
    });
    let Some(operator) = operator else {
        return Vec::new();
    };
    ["===", "=="]
        .map(|new| Rewrite {
            title: format!("Compare with '{new}'"),
            range: operator.byte_range(),
            new: new.into(),
        })
        .into()
}

fn fix_empty_body(node: Node, text: &str) -> Option<Rewrite> {
    let statement = up_to(node, "if_statement")?;
    let body = statement.child_by_field_name("body")?;
    let mut next = statement.next_named_sibling();
    while let Some(comment) = next.filter(|next| next.kind() == "comment") {
        next = comment.next_named_sibling();
    }
    // What follows becomes the body, so it has to be there. An `else` would
    // lose its `if`.
    let next = next?;
    if body.end_byte() != statement.end_byte() || !is_removable(next) || next.has_error() {
        return None;
    }
    let before = text[..body.start_byte()].trim_end().len();
    Some(Rewrite {
        title: "Remove ';'".into(),
        range: before..body.end_byte(),
        new: String::new(),
    })
}

fn up_to<'tree>(node: Node<'tree>, kind: &str) -> Option<Node<'tree>> {
    let mut node = node;
    while node.kind() != kind {
        node = node.parent()?;
    }
    Some(node)
}

fn is_block(node: Node) -> bool {
    matches!(
        node.kind(),
        "program" | "compound_statement" | "case_statement" | "default_statement" | "colon_block"
    )
}

/// Whether leaving out a value changes nothing: no call, nothing to load.
fn does_nothing(value: Node) -> bool {
    match value.kind() {
        "integer" | "float" | "boolean" | "null" | "string" | "variable_name" => true,
        "encapsed_string" => value
            .named_children(&mut value.walk())
            .all(|part| matches!(part.kind(), "string_content" | "escape_sequence")),
        "array_creation_expression" | "array_element_initializer" => value
            .named_children(&mut value.walk())
            .all(|part| part.kind() == "comment" || does_nothing(part)),
        _ => false,
    }
}

/// Not a declaration, which counts wherever it is, nor a place to jump to, nor
/// HTML. And a `yield` makes a generator of its function even if it never runs.
fn is_removable(statement: Node) -> bool {
    let mut nodes = vec![statement];
    while let Some(node) = nodes.pop() {
        if node.is_error()
            || matches!(
                node.kind(),
                "function_definition"
                    | "class_declaration"
                    | "interface_declaration"
                    | "trait_declaration"
                    | "enum_declaration"
                    | "const_declaration"
                    | "named_label_statement"
                    | "yield_expression"
                    | "text_interpolation"
                    | "text"
                    | "php_tag"
                    | "php_end_tag"
            )
        {
            return false;
        }
        nodes.extend(node.children(&mut node.walk()));
    }
    true
}

/// `range` with its indentation and line break, if nothing else is there.
fn whole_lines(range: Range<usize>, text: &str) -> Range<usize> {
    let line = text[..range.start].rfind('\n').map_or(0, |at| at + 1);
    let rest = &text[range.end..];
    let line_end = rest.find('\n').map_or(rest.len(), |at| at + 1);
    let is_blank = |text: &str| text.chars().all(char::is_whitespace);
    if is_blank(&text[line..range.start]) && is_blank(&rest[..line_end]) {
        line..range.end + line_end
    } else {
        range
    }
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

    /// The code after each fix at `at`.
    fn fixed(code: &str, at: &str) -> Vec<String> {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_php::LANGUAGE_PHP.into())
            .unwrap();
        let tree = parser.parse(code, None).unwrap();
        fixes(tree.root_node(), code, code.find(at).unwrap())
            .into_iter()
            .map(|fix| {
                let mut new = code.to_string();
                new.replace_range(fix.range, &fix.new);
                let tree = parser.parse(&new, None).unwrap();
                assert!(!tree.root_node().has_error(), "{new}");
                new
            })
            .collect()
    }

    #[test]
    fn fixes_problems() {
        for (before, at, after) in [
            (
                "<?php\nfunction f() {\n\t$a = [1, 'x' => $b];\n\treturn 2;\n}\n",
                "$a",
                "<?php\nfunction f() {\n\treturn 2;\n}\n",
            ),
            (
                "<?php\nfunction f() {\n\t$a = g();\n}\n",
                "$a",
                "<?php\nfunction f() {\n\tg();\n}\n",
            ),
            (
                "<?php function f() { $a = 1; return 2; }",
                "$a",
                "<?php function f() {  return 2; }",
            ),
            (
                "<?php\nfunction f() {\n\treturn 1;\n\t// why\n\tg();\n\th();\n}\n",
                "g()",
                "<?php\nfunction f() {\n\treturn 1;\n\t// why\n}\n",
            ),
            (
                "<?php\nif ( $a );\n{\n\tg();\n}\n",
                ";",
                "<?php\nif ( $a )\n{\n\tg();\n}\n",
            ),
        ] {
            assert_eq!(fixed(before, at), [after], "{before}");
        }
        assert_eq!(
            fixed("<?php if ( $a = 'x' ) { g(); }", "$a"),
            [
                "<?php if ( $a === 'x' ) { g(); }",
                "<?php if ( $a == 'x' ) { g(); }"
            ]
        );
        // There is a problem, but no change that is surely right.
        for (code, at) in [
            ("<?php function f() { if ( g() ) $a = 1; }", "$a"),
            ("<?php function f() { if ( $a = g() ) { h(); } }", "$a"),
            ("<?php function f() { return 1; g(); yield 2; }", "g()"),
            (
                "<?php function f() { return 1; g(); function h() {} }",
                "g()",
            ),
            ("<?php function f() { if ( $a ); }", ";"),
            ("<?php if ( $a ); else { g(); }", ";"),
            ("<?php $a = [ 'x' => 1, 'x' => 2 ];", "'x' => 2"),
        ] {
            assert_ne!(check(code), vec![], "{code}");
            assert_eq!(fixed(code, at), Vec::<String>::new(), "{code}");
        }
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
                        for fix in fixes(tree.root_node(), &code, problem.range.start) {
                            let mut new = code.clone();
                            new.replace_range(fix.range, &fix.new);
                            let is_broken =
                                parser.parse(&new, None).unwrap().root_node().has_error();
                            assert!(!is_broken || tree.root_node().has_error(), "{new}");
                            println!("\t{}", fix.title);
                        }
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
