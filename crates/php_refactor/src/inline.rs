//! Puts the value of a variable, constant or short function where its name
//! is, and takes the name away. Only when the code keeps doing the same.

use std::ops::Range;

use anyhow::{Result, bail};
use tree_sitter::Node;

use crate::{
    Edit, FileChange, Plan, SourceFile, Spot,
    index::{Certainty, Index, MemberKind, Receiver, with_comment},
    names::{is_same, parse, split},
};

fn code<'a>(node: Node, text: &'a str) -> &'a str {
    &text[node.byte_range()]
}

/// Needs no parentheses wherever it goes.
fn is_primary(node: Node) -> bool {
    matches!(
        node.kind(),
        "variable_name"
            | "integer"
            | "float"
            | "string"
            | "encapsed_string"
            | "boolean"
            | "null"
            | "name"
            | "qualified_name"
            | "array_creation_expression"
            | "function_call_expression"
            | "member_call_expression"
            | "nullsafe_member_call_expression"
            | "scoped_call_expression"
            | "member_access_expression"
            | "nullsafe_member_access_expression"
            | "scoped_property_access_expression"
            | "class_constant_access_expression"
            | "subscript_expression"
            | "parenthesized_expression"
    )
}

/// Whether `value` can stand where `place` is without parentheses.
fn fits(value: Node, place: Node) -> bool {
    let Some(parent) = place.parent() else {
        return false;
    };
    let is_target = ["object", "scope", "function"]
        .iter()
        .any(|field| parent.child_by_field_name(field) == Some(place))
        || (parent.kind() == "subscript_expression" && parent.named_child(0) == Some(place));
    if is_target {
        // `5->a` and `'a'()` are something else.
        return value.kind() == "variable_name"
            || (is_primary(value)
                && !matches!(
                    value.kind(),
                    "integer" | "float" | "boolean" | "null" | "name" | "qualified_name"
                )
                && parent.child_by_field_name("function") != Some(place));
    }
    is_primary(value)
        || matches!(
            parent.kind(),
            "argument"
                | "return_statement"
                | "expression_statement"
                | "parenthesized_expression"
                | "echo_statement"
                | "array_element_initializer"
        )
        || (matches!(parent.kind(), "assignment_expression")
            && parent.child_by_field_name("right") == Some(place))
}

fn placed(value: Node, value_text: &str, place: Node, text: &str) -> String {
    if fits(value, place) && !joins_dot(value_text, text, &place.byte_range()) {
        value_text.to_string()
    } else {
        format!("({value_text})")
    }
}

/// `$a.$b` with a number in it would be another number: `1.2`.
fn joins_dot(value: &str, text: &str, place: &Range<usize>) -> bool {
    value.starts_with(|c: char| c.is_ascii_digit())
        && (text[..place.start].ends_with('.') || text[place.end..].starts_with('.'))
}

/// Doing it twice, or a bit later, gives the same and changes nothing.
fn is_steady(node: Node, text: &str) -> bool {
    let is_fine = match node.kind() {
        "function_call_expression"
        | "member_call_expression"
        | "nullsafe_member_call_expression"
        | "scoped_call_expression"
        | "object_creation_expression"
        | "assignment_expression"
        | "augmented_assignment_expression"
        | "reference_assignment_expression"
        | "update_expression"
        | "include_expression"
        | "include_once_expression"
        | "require_expression"
        | "require_once_expression"
        | "yield_expression"
        | "print_intrinsic"
        | "exit_statement"
        | "shell_command_expression"
        | "anonymous_function"
        | "arrow_function"
        | "clone_expression"
        | "throw_expression" => false,
        _ => !code(node, text).starts_with("exit"),
    };
    is_fine && {
        node.named_children(&mut node.walk())
            .all(|child| is_steady(child, text))
    }
}

/// Reads something that other code can change.
fn reads_state(node: Node) -> bool {
    matches!(
        node.kind(),
        "member_access_expression"
            | "nullsafe_member_access_expression"
            | "scoped_property_access_expression"
            | "subscript_expression"
    ) || node.named_children(&mut node.walk()).any(reads_state)
}

fn variables(node: Node, text: &str, found: &mut Vec<String>) {
    if node.kind() == "variable_name" {
        found.push(code(node, text).to_string());
    }
    for child in node.named_children(&mut node.walk()) {
        variables(child, text, found);
    }
}

fn function_around(node: Node) -> Node {
    let mut at = node;
    while let Some(parent) = at.parent() {
        at = parent;
        if matches!(
            at.kind(),
            "function_definition" | "method_declaration" | "anonymous_function" | "arrow_function"
        ) {
            break;
        }
    }
    at
}

/// The variable at `offset`, when it is one that can be asked for.
pub fn variable_at(text: &str, offset: usize) -> Option<String> {
    let tree = parse(text)?;
    for at in [offset, offset.saturating_sub(1)] {
        let mut node = tree.root_node().descendant_for_byte_range(at, at)?;
        if node.kind() != "variable_name" {
            node = node.parent()?;
        }
        if node.kind() == "variable_name" && code(node, text) != "$this" {
            let is_property = node.parent().is_some_and(|parent| {
                matches!(
                    parent.kind(),
                    "property_element"
                        | "simple_parameter"
                        | "variadic_parameter"
                        | "property_promotion_parameter"
                        | "scoped_property_access_expression"
                )
            });
            return (!is_property).then(|| code(node, text).to_string());
        }
    }
    None
}

/// Functions that write to what they are given.
const WRITES: &[&str] = &[
    "sort",
    "rsort",
    "usort",
    "uasort",
    "uksort",
    "asort",
    "arsort",
    "ksort",
    "krsort",
    "natsort",
    "natcasesort",
    "shuffle",
    "array_push",
    "array_pop",
    "array_shift",
    "array_unshift",
    "array_splice",
    "array_walk",
    "array_walk_recursive",
    "array_multisort",
    "end",
    "reset",
    "next",
    "prev",
    "each",
    "key",
    "current",
    "settype",
    "preg_match",
    "preg_match_all",
    "preg_replace",
    "preg_replace_callback",
    "str_replace",
    "str_ireplace",
    "similar_text",
    "sscanf",
    "parse_str",
    "list",
    "exec",
    "openssl_sign",
    "stream_select",
    "getopt",
    "extract",
    "is_callable",
    "wp_parse_str",
    "mysqli_stmt_bind_param",
];

pub fn variable(file: &SourceFile, offset: usize) -> Result<Plan> {
    let text = &file.text;
    let Some(name) = variable_at(text, offset) else {
        bail!("There is no variable here");
    };
    let Some(tree) = parse(text) else {
        bail!("VEGA can't read this file");
    };
    let Some(at) = tree
        .root_node()
        .descendant_for_byte_range(offset.saturating_sub(1), offset)
    else {
        bail!("There is no variable here");
    };
    let function = function_around(at);
    if function.has_error() {
        bail!("Fix the syntax errors first");
    }
    if function.kind() == "program" {
        bail!("Outside of functions other files may use {name} too");
    }
    let mut places = Vec::new();
    let mut nodes = vec![function];
    while let Some(node) = nodes.pop() {
        match node.kind() {
            "variable_name" if code(node, text) == name => places.push(node),
            "dynamic_variable_name" => bail!("The function uses $$ names"),
            "function_call_expression" => {
                let called = node
                    .child_by_field_name("function")
                    .map(|called| code(called, text).trim_start_matches('\\').to_lowercase());
                if matches!(
                    called.as_deref(),
                    Some("compact" | "extract" | "get_defined_vars")
                ) {
                    bail!("The function uses {}()", called.unwrap_or_default());
                }
            }
            _ => {}
        }
        nodes.extend(node.children(&mut node.walk()));
    }
    places.sort_by_key(|node| node.start_byte());
    if places
        .iter()
        .any(|place| function_around(*place) != function)
    {
        bail!("{name} is also used in a function inside of this one");
    }

    let mut writes = Vec::new();
    let mut reads = Vec::new();
    for place in places {
        let Some(parent) = place.parent() else {
            continue;
        };
        if parent.kind() == "assignment_expression"
            && parent.child_by_field_name("left") == Some(place)
        {
            writes.push(parent);
            continue;
        }
        let is_part_of_target = {
            let (mut part, mut above) = (place, Some(parent));
            // `$a['b'] = 1` writes to `$a`; `$a->b = 1` doesn't.
            while let Some(node) = above.filter(|node| {
                node.kind() == "subscript_expression" && node.named_child(0) == Some(part)
            }) {
                part = node;
                above = node.parent();
            }
            above.is_some_and(|above| {
                above.child_by_field_name("left") == Some(part)
                    && above.kind().contains("assignment")
                    || matches!(
                        above.kind(),
                        "update_expression"
                            | "unset_statement"
                            | "reference_assignment_expression"
                            | "by_ref"
                            | "foreach_statement"
                                if above.kind() != "foreach_statement"
                                    || above.named_child(0) != Some(part)
                    )
            })
        };
        let is_other = matches!(
            parent.kind(),
            "simple_parameter"
                | "variadic_parameter"
                | "property_promotion_parameter"
                | "global_declaration"
                | "static_variable_declaration"
                | "list_literal"
                | "by_ref"
                | "catch_clause"
                | "pair"
        );
        if is_part_of_target || is_other {
            bail!("{name} gets its value in more than one way");
        }
        reads.push(place);
    }
    let [assignment] = writes.as_slice() else {
        bail!(
            "{name} must get its value once, and it does {} times",
            writes.len()
        );
    };
    if reads.is_empty() {
        bail!("{name} is never read");
    }
    let (Some(statement), Some(value)) = (
        assignment
            .parent()
            .filter(|parent| parent.kind() == "expression_statement"),
        assignment.child_by_field_name("right"),
    ) else {
        bail!("{name} gets its value inside of another expression");
    };
    let Some(block) = statement.parent() else {
        bail!("VEGA can't read this file");
    };
    let is_in_block = |node: &Node| {
        node.start_byte() >= statement.end_byte() && node.end_byte() <= block.end_byte()
    };
    if !reads.iter().all(is_in_block) || block.kind() == "case_statement" {
        bail!("{name} is also read where it may have no value");
    }
    let repeats = |place: Node| {
        let mut at = place;
        while let Some(parent) = at.parent().filter(|parent| *parent != block) {
            at = parent;
            if matches!(
                at.kind(),
                "for_statement" | "foreach_statement" | "while_statement" | "do_statement"
            ) {
                return true;
            }
        }
        false
    };
    let mut plan = Plan::default();
    let last = reads.last().map_or(0, |read| read.end_byte());
    let steady = is_steady(value, text);
    if !steady && (reads.len() > 1 || reads.iter().any(|read| repeats(*read))) {
        bail!("The value of {name} would be worked out more than once");
    }

    // What the value is made of must still be the same.
    let mut parts = Vec::new();
    variables(value, text, &mut parts);
    let mut between = Vec::new();
    let mut does_things = false;
    let mut nodes = vec![block];
    while let Some(node) = nodes.pop() {
        if node.end_byte() <= statement.end_byte() || node.start_byte() >= last {
            continue;
        }
        if node.start_byte() >= statement.end_byte() {
            let is_effect = node.kind().ends_with("call_expression")
                || node.kind() == "object_creation_expression"
                || node.kind().contains("assignment")
                || matches!(node.kind(), "update_expression" | "unset_statement");
            // The read itself may be an argument of a call.
            let holds_read = reads
                .iter()
                .any(|read| node.byte_range().contains(&read.start_byte()));
            does_things |= is_effect && !holds_read;
            if node.kind() == "variable_name" {
                between.push(node);
            }
        }
        nodes.extend(node.children(&mut node.walk()));
    }
    for other in between {
        if !parts.iter().any(|part| part == code(other, text)) {
            continue;
        }
        let mut at = other;
        while let Some(parent) = at.parent().filter(|parent| {
            parent.kind() == "subscript_expression" && parent.named_child(0) == Some(at)
        }) {
            at = parent;
        }
        let is_written = at.parent().is_some_and(|parent| {
            (parent.kind().contains("assignment") && parent.child_by_field_name("left") == Some(at))
                || matches!(
                    parent.kind(),
                    "update_expression"
                        | "unset_statement"
                        | "by_ref"
                        | "list_literal"
                        | "catch_clause"
                        | "global_declaration"
                        | "pair"
                )
                || (parent.kind() == "foreach_statement" && parent.named_child(0) != Some(at))
                || is_written_by_call(at, text)
        });
        if is_written {
            bail!("{} changes before {name} is read", code(other, text));
        }
    }
    if does_things && (!steady || reads_state(value)) {
        plan.warnings.push(format!(
            "Other code runs between the value of {name} and its use: check that the order doesn't matter"
        ));
    }

    let value_text = code(value, text);
    let mut edits = vec![Edit {
        range: with_comment(text, &statement.byte_range()),
        new: String::new(),
    }];
    for read in reads {
        if is_written_by_call(read, text) {
            bail!("A function may write to {name}");
        }
        if is_in_isset(read, text)
            && !matches!(
                value.kind(),
                "variable_name"
                    | "subscript_expression"
                    | "member_access_expression"
                    | "nullsafe_member_access_expression"
                    | "scoped_property_access_expression"
            )
        {
            bail!("isset() needs {name} to be a variable");
        }
        if let Some(edit) = in_string(read, value, value_text, text)? {
            edits.push(edit);
            continue;
        }
        edits.push(Edit {
            range: read.byte_range(),
            new: placed(value, value_text, read, text),
        });
    }
    edits.sort_by_key(|edit| edit.range.start);
    plan.changes.push(FileChange {
        path: file.path.clone(),
        edits,
    });
    Ok(plan)
}

fn is_written_by_call(place: Node, text: &str) -> bool {
    let Some(argument) = place.parent().filter(|parent| parent.kind() == "argument") else {
        return false;
    };
    argument
        .parent()
        .and_then(|arguments| arguments.parent())
        .and_then(|call| call.child_by_field_name("function"))
        .is_some_and(|function| {
            let name = code(function, text).trim_start_matches('\\').to_lowercase();
            WRITES.contains(&name.as_str())
        })
}

/// Directly: `isset( $a[1] )` takes any value for `$a`.
fn is_in_isset(place: Node, text: &str) -> bool {
    let mut at = place.parent();
    while let Some(node) = at {
        match node.kind() {
            "argument" | "arguments" => at = node.parent(),
            "function_call_expression" => {
                return node
                    .child_by_field_name("function")
                    .is_some_and(|name| is_same(code(name, text), "isset"));
            }
            kind => return kind.contains("isset"),
        }
    }
    false
}

/// `"… $a …"`: only what starts with a variable can go in there.
fn in_string(read: Node, value: Node, value_text: &str, text: &str) -> Result<Option<Edit>> {
    let (mut inner, mut above) = (read, read.parent());
    while let Some(node) = above {
        match node.kind() {
            "encapsed_string" | "heredoc_body" | "heredoc" | "shell_command_expression" => {
                let has_braces = text[..inner.start_byte()].ends_with('{')
                    && text[inner.end_byte()..].starts_with('}');
                let starts_well = matches!(
                    value.kind(),
                    "variable_name"
                        | "member_access_expression"
                        | "member_call_expression"
                        | "subscript_expression"
                ) && value_text.starts_with('$');
                if !starts_well || value_text.contains(['"', '\n']) {
                    bail!("The value can't stand inside of a string: change the string first");
                }
                if inner != read && !has_braces {
                    bail!("{} is part of a longer name in a string", code(read, text));
                }
                return Ok((!has_braces).then(|| Edit {
                    range: read.byte_range(),
                    new: format!("{{{value_text}}}"),
                }));
            }
            "argument" | "parenthesized_expression" => return Ok(None),
            _ => {}
        }
        inner = node;
        above = node.parent();
    }
    Ok(None)
}

/// Whether the code means the same in another file or class.
fn is_portable(node: Node, text: &str) -> bool {
    let is_fine = match node.kind() {
        "name" | "qualified_name" | "relative_name" => node.parent().is_some_and(|parent| {
            code(node, text).starts_with('\\')
                || matches!(
                    parent.kind(),
                    "member_access_expression" | "member_call_expression" | "variable_name"
                )
                || parent.child_by_field_name("name") == Some(node)
        }),
        "relative_scope" => false,
        "variable_name" => code(node, text) != "$this",
        _ => true,
    };
    is_fine
        && (matches!(node.kind(), "variable_name" | "qualified_name" | "name")
            || node
                .named_children(&mut node.walk())
                .all(|child| is_portable(child, text)))
}

pub fn constant(files: &[SourceFile], index: &Index, class_name: &str, name: &str) -> Result<Plan> {
    let kind = MemberKind::Constant;
    let (Some(class), Some(member)) = (
        index.class(class_name),
        index.declares(class_name, kind, name),
    ) else {
        bail!("VEGA can't find {class_name}::{name}");
    };
    if member.is_shared {
        bail!("{name} is declared together with others");
    }
    let family = index.family(class_name, kind, name);
    if family.len() > 1 {
        bail!("Related classes have a {name} too");
    }
    let file = &files[class.file];
    let Some(tree) = parse(&file.text) else {
        bail!("VEGA can't read {}", file.path);
    };
    let value = tree
        .root_node()
        .descendant_for_byte_range(member.name_range.start, member.name_range.end)
        .and_then(|name| name.parent())
        .and_then(|element| element.named_child(1));
    let Some(value) = value else {
        bail!("VEGA can't read the value of {name}");
    };
    let mut plan = Plan::default();
    let mut edits: Vec<(usize, Edit)> = Vec::new();
    for (found, certainty) in index.uses_of(&family, kind, name) {
        let text = &files[found.file].text;
        if certainty == Certainty::Unsure {
            plan.blockers.push(Spot::new(
                &files[found.file].path,
                text,
                found.name_range.start,
            ));
            continue;
        }
        let is_inside = found.file == class.file && class.range.contains(&found.range.start);
        if !is_inside && !is_portable(value, &file.text) {
            plan.blockers.push(Spot::new(
                &files[found.file].path,
                text,
                found.name_range.start,
            ));
            continue;
        }
        let Some(tree) = parse(text) else {
            continue;
        };
        let Some(place) = tree
            .root_node()
            .descendant_for_byte_range(found.range.start, found.range.end)
        else {
            continue;
        };
        edits.push((
            found.file,
            Edit {
                range: found.range.clone(),
                new: placed(value, code(value, &file.text), place, text),
            },
        ));
    }
    if !plan.blockers.is_empty() {
        plan.warnings
            .push("The value doesn't mean the same in these places".into());
    }
    let is_public = !member.is_private;
    if is_public {
        plan.warnings
            .push("Code outside of the project may use the constant".into());
    }
    edits.push((
        class.file,
        Edit {
            range: with_comment(&file.text, &member.range),
            new: String::new(),
        },
    ));
    plan.changes = by_file(files, edits);
    Ok(plan)
}

fn by_file(files: &[SourceFile], edits: Vec<(usize, Edit)>) -> Vec<FileChange> {
    let mut changes: Vec<FileChange> = Vec::new();
    for (file, edit) in edits {
        let path = &files[file].path;
        match changes.iter_mut().find(|change| change.path == *path) {
            Some(change) => change.edits.push(edit),
            None => changes.push(FileChange {
                path: path.clone(),
                edits: vec![edit],
            }),
        }
    }
    for change in &mut changes {
        change.edits.sort_by_key(|edit| edit.range.start);
    }
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    changes
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Callee {
    Function(String),
    Method(String, String),
}

struct Use {
    file: usize,
    range: Range<usize>,
    arguments: Option<Range<usize>>,
    is_near: bool,
}

/// A function that is only `return …;`.
pub fn function(files: &[SourceFile], index: &Index, callee: &Callee) -> Result<Plan> {
    let mut plan = Plan::default();
    let mut uses = Vec::new();
    let mut block = |file: usize, at: usize| {
        plan.blockers
            .push(Spot::new(&files[file].path, &files[file].text, at));
    };
    let (home, range, label) = match callee {
        Callee::Function(name) => {
            let Some(function) = index
                .functions
                .iter()
                .find(|function| is_same(&function.name, name))
            else {
                bail!("VEGA can't find {name}");
            };
            let (namespace, short) = split(name);
            for found in &index.function_uses {
                let same_namespace = index.names[found.file]
                    .as_ref()
                    .is_some_and(|names| is_same(&names.namespace, namespace));
                if !is_same(&found.name, name)
                    && !(same_namespace && !found.is_callback && is_same(&found.name, short))
                {
                    continue;
                }
                match &found.arguments {
                    Some(arguments) if !found.is_callback => uses.push(Use {
                        file: found.file,
                        range: found.name_range.start..arguments.end,
                        arguments: Some(arguments.clone()),
                        is_near: found.file == function.file,
                    }),
                    _ => block(found.file, found.name_range.start),
                }
            }
            (function.file, function.range.clone(), short.to_string())
        }
        Callee::Method(class_name, name) => {
            let kind = MemberKind::Method;
            let (Some(class), Some(member)) = (
                index.class(class_name),
                index.declares(class_name, kind, name),
            ) else {
                bail!("VEGA can't find {class_name}::{name}");
            };
            if name.starts_with("__") {
                bail!("PHP itself calls {name}");
            }
            let family = index.family(class_name, kind, name);
            if family.len() > 1 {
                bail!("Related classes have a {name} too");
            }
            if !member.is_private && index.has_unknown_ancestor(class_name) {
                bail!("Something outside of the project may call {name}");
            }
            let is_only = index.is_only_family(&family, kind, name);
            let mut unsure = 0;
            for (found, certainty) in index.uses_of(&family, kind, name) {
                if certainty == Certainty::Unsure && !is_only {
                    unsure += 1;
                    continue;
                }
                let text = &files[found.file].text;
                let written = &text[found.range.start..found.name_range.start];
                let is_own = found.file == class.file
                    && class.range.contains(&found.range.start)
                    && matches!(
                        written.to_lowercase().as_str(),
                        "$this->" | "self::" | "static::"
                    );
                let is_static = matches!(&found.receiver, Receiver::Class(_))
                    && written.ends_with("::")
                    && member.is_static;
                if found.is_callback || found.arguments.is_none() || !(is_own || is_static) {
                    block(found.file, found.name_range.start);
                    continue;
                }
                uses.push(Use {
                    file: found.file,
                    range: found.range.clone(),
                    arguments: found.arguments.clone(),
                    is_near: is_own,
                });
            }
            if unsure > 0 {
                bail!("{unsure} calls of a {name} are of a class VEGA can't tell");
            }
            (class.file, member.range.clone(), name.clone())
        }
    };
    let text = &files[home].text;
    let Some(tree) = parse(text) else {
        bail!("VEGA can't read {}", files[home].path);
    };
    let Some(node) = tree
        .root_node()
        .descendant_for_byte_range(range.start, range.end)
    else {
        bail!("VEGA can't read {}", files[home].path);
    };
    let value = node.child_by_field_name("body").and_then(|body| {
        let only = body.named_child(0)?;
        (body.named_child_count() == 1 && only.kind() == "return_statement")
            .then(|| only.named_child(0))
            .flatten()
    });
    let Some(value) = value else {
        bail!("{label} must be just one return, without comments");
    };
    let mut parameters = Vec::new();
    if let Some(list) = node.child_by_field_name("parameters") {
        for parameter in list.named_children(&mut list.walk()) {
            let name = parameter.child_by_field_name("name");
            let is_plain = parameter.kind() == "simple_parameter"
                && parameter
                    .child_by_field_name("reference_modifier")
                    .is_none();
            let (Some(name), true) = (name, is_plain) else {
                bail!("{label} has a parameter with & or ...");
            };
            parameters.push((
                code(name, text).to_string(),
                parameter
                    .child_by_field_name("default_value")
                    .map(|value| code(value, text).to_string()),
            ));
        }
    }
    let mut own = Vec::new();
    variables(value, text, &mut own);
    let is_unusual = own
        .iter()
        .any(|name| name != "$this" && !parameters.iter().any(|(own, _)| own == name));
    let mut has_function = false;
    let mut nodes = vec![value];
    while let Some(node) = nodes.pop() {
        has_function |= matches!(
            node.kind(),
            "anonymous_function" | "arrow_function" | "encapsed_string" | "heredoc"
        ) && {
            let mut inside = Vec::new();
            variables(node, text, &mut inside);
            !inside.is_empty()
        };
        nodes.extend(node.named_children(&mut node.walk()));
    }
    if is_unusual || has_function {
        bail!("{label} uses variables in a way VEGA can't move");
    }
    let calls_itself = uses
        .iter()
        .any(|found| found.file == home && range.contains(&found.range.start));
    if calls_itself {
        bail!("{label} calls itself");
    }

    let mut edits: Vec<(usize, Edit)> = Vec::new();
    // From the inside out, as one call can be an argument of another.
    uses.sort_by_key(|found| found.range.len());
    for found in &uses {
        let theirs = &files[found.file].text;
        let spot = Spot::new(&files[found.file].path, theirs, found.range.start);
        if !found.is_near && !is_portable(value, text) {
            plan.blockers.push(spot);
            continue;
        }
        let is_inside = |file: usize, edit: &Edit| {
            file == found.file
                && found.range.start <= edit.range.start
                && edit.range.end <= found.range.end
        };
        let mut inner: Vec<Edit> = edits
            .iter()
            .filter(|(file, edit)| is_inside(*file, edit))
            .map(|(_, edit)| Edit {
                range: edit.range.start - found.range.start..edit.range.end - found.range.start,
                new: edit.new.clone(),
            })
            .collect();
        inner.sort_by_key(|edit| edit.range.start);
        let written = crate::apply(&theirs[found.range.clone()], &inner);
        let given = found
            .arguments
            .as_ref()
            .and_then(|_| arguments_of(&written));
        let Some(new) = given.and_then(|given| filled(value, text, &parameters, &given)) else {
            plan.blockers.push(spot);
            continue;
        };
        let Some(tree) = parse(theirs) else {
            plan.blockers.push(spot);
            continue;
        };
        let place = tree
            .root_node()
            .descendant_for_byte_range(found.range.start, found.range.end);
        let new = match place {
            Some(place) if fits(value, place) => new,
            _ => format!("({new})"),
        };
        edits.retain(|(file, edit)| !is_inside(*file, edit));
        edits.push((
            found.file,
            Edit {
                range: found.range.clone(),
                new,
            },
        ));
    }
    if !plan.blockers.is_empty() {
        plan.warnings
            .push("These uses can't take the code of the function".into());
    }
    edits.push((
        home,
        Edit {
            range: with_comment(text, &range),
            new: String::new(),
        },
    ));
    plan.changes = by_file(files, edits);
    Ok(plan)
}

/// The arguments of a call, when they are plain ones.
fn arguments_of(call: &str) -> Option<Vec<(String, bool, bool)>> {
    let text = format!("<?php {call};");
    let tree = parse(&text)?;
    if tree.root_node().has_error() {
        return None;
    }
    // The outermost call: what was inlined into its arguments has none before.
    let statement = tree.root_node().named_child(1)?;
    let arguments = statement.named_child(0)?.child_by_field_name("arguments")?;
    let mut found = Vec::new();
    for argument in arguments.named_children(&mut arguments.walk()) {
        let is_plain = argument.kind() == "argument"
            && argument.named_child_count() == 1
            && !code(argument, &text).starts_with("...");
        let value = argument.named_child(0).filter(|_| is_plain)?;
        found.push((
            code(value, &text).to_string(),
            is_steady(value, &text),
            is_primary(value),
        ));
    }
    Some(found)
}

/// The body with the arguments in place of the parameters.
fn filled(
    value: Node,
    text: &str,
    parameters: &[(String, Option<String>)],
    given: &[(String, bool, bool)],
) -> Option<String> {
    if given.len() > parameters.len() {
        return None;
    }
    let mut places = Vec::new();
    let mut nodes = vec![value];
    while let Some(node) = nodes.pop() {
        if node.kind() == "variable_name" {
            places.push(node);
        }
        nodes.extend(node.named_children(&mut node.walk()));
    }
    places.sort_by_key(|node| node.start_byte());
    let mut edits = Vec::new();
    let mut order = Vec::new();
    for (ix, (name, default)) in parameters.iter().enumerate() {
        let (new, is_steady, is_simple) = match given.get(ix) {
            Some(given) => given.clone(),
            None => (default.clone()?, true, true),
        };
        let reads: Vec<&Node> = places
            .iter()
            .filter(|place| code(**place, text) == name)
            .collect();
        if !is_steady {
            if reads.len() != 1 {
                return None;
            }
            order.push(reads[0].start_byte());
        }
        for read in reads {
            let is_argument = read
                .parent()
                .is_some_and(|parent| matches!(parent.kind(), "argument"));
            // One that writes to a parameter would write outside.
            let is_target = read.parent().is_some_and(|parent| {
                parent.kind().contains("assignment") || parent.kind() == "update_expression"
            });
            if is_target || is_written_by_call(*read, text) {
                return None;
            }
            edits.push(Edit {
                range: read.start_byte() - value.start_byte()..read.end_byte() - value.start_byte(),
                new: if is_simple && !joins_dot(&new, text, &read.byte_range()) || is_argument {
                    new.clone()
                } else {
                    format!("({new})")
                },
            });
        }
    }
    // Two calls must keep their order, and stay in front of the rest.
    let is_in_order = order.windows(2).all(|pair| pair[0] < pair[1]);
    if !is_in_order || (!order.is_empty() && !is_steady(value, text) && order.len() > 1) {
        return None;
    }
    edits.sort_by_key(|edit| edit.range.start);
    Some(crate::apply(code(value, text), &edits))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply;

    fn file(code: &str) -> SourceFile {
        SourceFile {
            path: "a.php".into(),
            text: format!("<?php\n{code}"),
        }
    }

    fn result(file: &SourceFile, plan: &Plan) -> String {
        let text = apply(&file.text, &plan.changes[0].edits);
        assert!(!parse(&text).unwrap().root_node().has_error(), "{text}");
        text["<?php\n".len()..].to_string()
    }

    /// `$x` is the variable.
    fn inlined(code: &str) -> Result<(String, usize)> {
        let file = file(code);
        let plan = variable(&file, file.text.find("$x").unwrap() + 1)?;
        Ok((result(&file, &plan), plan.warnings.len()))
    }

    #[test]
    fn inlines_variables() {
        for (code, expected) in [
            (
                "function f( $a ) {\n\t$x = $a + 1;\n\treturn $x * 2 . g( $x );\n}",
                "function f( $a ) {\n\treturn ($a + 1) * 2 . g( $a + 1 );\n}",
            ),
            (
                "function f() {\n\t$x = g();\n\treturn $x->a;\n}",
                "function f() {\n\treturn g()->a;\n}",
            ),
            (
                "function f() {\n\t$x = new A;\n\treturn $x->a();\n}",
                "function f() {\n\treturn (new A)->a();\n}",
            ),
            (
                "function f( $a ) {\n\t$x = $a->b;\n\treturn \"$x {$x}\";\n}",
                "function f( $a ) {\n\treturn \"{$a->b} {$a->b}\";\n}",
            ),
        ] {
            assert_eq!(inlined(code).unwrap(), (expected.to_string(), 0));
        }
        let code = "function f() {\n\t$x = g();\n\th();\n\treturn $x;\n}";
        assert_eq!(inlined(code).unwrap().1, 1);
    }

    #[test]
    fn keeps_variables_it_cannot_inline() {
        for (code, problem) in [
            (
                "function f() { $x = g(); return $x + $x; }",
                "more than once",
            ),
            (
                "function f() { $x = g(); while ( a() ) { b( $x ); } }",
                "more than once",
            ),
            ("function f() { $x = 1; $x = 2; return $x; }", "2 times"),
            (
                "function f() { $x = 1; $x++; return $x; }",
                "more than one way",
            ),
            (
                "function f() { $x = []; $x['a'] = 1; return $x; }",
                "more than one way",
            ),
            (
                "function f( $a ) { $x = $a; $a = 2; return $x; }",
                "$a changes",
            ),
            (
                "function f( $a ) { $x = $a; sort( $a ); return $x; }",
                "$a changes",
            ),
            (
                "function f( $a ) { $x = $a; foreach ( $b as $a ) {} return $x; }",
                "$a changes",
            ),
            (
                "function f() { if ( $a ) { $x = 1; } return $x; }",
                "no value",
            ),
            ("function f() { $x = [ 1 ]; sort( $x ); }", "may write"),
            (
                "function f() { $x = 1; return \"a $x\"; }",
                "inside of a string",
            ),
            (
                "function f() { $x = 1; return function () use ( $x ) { return $x; }; }",
                "inside of this one",
            ),
            ("function f() { $x = 1; return compact( 'x' ); }", "compact"),
            ("function f() { $x = 1; }", "never read"),
            ("$x = 1; echo $x;", "other files"),
        ] {
            let error = inlined(code).expect_err(code).to_string();
            assert!(error.contains(problem), "{code}: {error}");
        }
    }

    #[test]
    fn inlines_constants() {
        let file = file(
            "class A {\n\tprivate const X = 1 + 2;\n\n\tfunction a() { return self::X * A::X; }\n}\nclass B { const X = 1; }\nB::X;",
        );
        let files = [file];
        let index = Index::new(&files);
        let plan = constant(&files, &index, "A", "X").unwrap();
        assert!(plan.blockers.is_empty() && plan.warnings.is_empty());
        assert_eq!(
            result(&files[0], &plan),
            "class A {\n\tfunction a() { return (1 + 2) * (1 + 2); }\n}\nclass B { const X = 1; }\nB::X;",
        );
    }

    #[test]
    fn inlines_functions() {
        let check = |code: &str, callee: Callee, expected: &str| {
            let files = [file(code)];
            let index = Index::new(&files);
            let plan = function(&files, &index, &callee).unwrap();
            assert_eq!(plan.blockers, []);
            assert_eq!(result(&files[0], &plan), expected);
        };
        check(
            "function f( $a, $b = 2 ) { return $a + $b; }\necho f( 1 ) * f( f( 3, 4 ), $c ? 1 : 0 );",
            Callee::Function("f".into()),
            "echo (1 + 2) * ((3 + 4) + ($c ? 1 : 0));",
        );
        check(
            "class A {\n\tprivate function f( $a ) { return $this->b . $a; }\n\n\tfunction g() { return h( $this->f( 'x' ) ); }\n}",
            Callee::Method("A".into(), "f".into()),
            "class A {\n\tfunction g() { return h( $this->b . 'x' ); }\n}",
        );
        let files = [file(
            "function f( $a ) { return $a . $a; }\nf( g() ); add( 'f' ); f( ...$b );",
        )];
        let index = Index::new(&files);
        let plan = function(&files, &index, &Callee::Function("f".into())).unwrap();
        assert_eq!(plan.blockers.len(), 3);
    }

    /// `cargo test -p php_refactor inlined_code_runs -- --ignored`
    #[test]
    #[ignore = "needs PHP"]
    #[allow(clippy::disallowed_methods)]
    fn inlined_code_runs_the_same_in_php() {
        let run = |code: &str| {
            let output = std::process::Command::new("php")
                .args(["-r", &format!("error_reporting(0); {code}")])
                .output()
                .unwrap();
            String::from_utf8_lossy(&output.stdout).into_owned()
        };
        let values = [
            "$a + 1",
            "$a . 'b'",
            "$a ?: 3",
            "$a ? 1 : 2",
            "-$a",
            "!$a",
            "$a ?? 1",
            "[ $a, 2 ]",
            "'s'",
            "5",
            "1.5",
            "$a",
            "$a && $b",
            "$b = 4",
            "new ArrayObject( [ 3, 4 ] )",
            "strrev( 'ab' )",
            "(string) $a",
            "$o->p",
            "$o->q[1]",
            "fn() => 5",
            "$a <=> 2",
            "$a instanceof A",
            "null",
            "true",
            "'ab'[0]",
            "$a and $b",
            "g( $a )",
        ];
        let uses = [
            "$x",
            "$x + 2",
            "2 - $x",
            "$x . $x",
            "!$x",
            "-$x",
            "$x ? 'y' : 'n'",
            "$x ?: 'e'",
            "$x ?? 'd'",
            "\"v $x\"",
            "\"v {$x}\"",
            "[ $x, 'k' => $x ]",
            "g( $x )",
            "$x[1]",
            "$x['a']",
            "count( (array) $x )",
            "$x === $a",
            "(int) $x",
            "(string) $x[0]",
            "$x()",
            "$x->p",
            "isset( $x )",
            "is_array( $x ) && $x",
            "$x ** 2",
            "$x instanceof ArrayObject",
        ];
        let setup = "class A { public $p = 'P'; public $q = [ 7, 8 ]; } function g( $v ) { return [ $v ]; } ";
        let (mut before, mut after) = (String::from(setup), String::from(setup));
        let mut codes = Vec::new();
        for value in values {
            for used in uses {
                let one = file(&format!(
                    "function f( $a, $b, $o ) {{\n\t$x = {value};\n\treturn {used};\n}}"
                ));
                let Ok(plan) = variable(&one, one.text.find("$x").unwrap() + 1) else {
                    continue;
                };
                let new = result(&one, &plan);
                for (code, all) in [(&one.text[6..], &mut before), (&new, &mut after)] {
                    let code = code.replace("function f(", &format!("function f{}(", codes.len()));
                    all.push_str(&code);
                    all.push_str(&format!(
                        " foreach ( [ 0, 1, 'x', null ] as $v ) {{ try {{ echo json_encode( f{}( $v, 2, new A ) ); }} catch ( Throwable $e ) {{ echo get_class( $e ); }} }} echo \"\\n\";\n",
                        codes.len()
                    ));
                }
                codes.push((value, used, new));
            }
        }
        let (before, after) = (run(&before), run(&after));
        assert_eq!(before.lines().count(), codes.len(), "{before}");
        assert_eq!(after.lines().count(), codes.len(), "{after}");
        let failed: Vec<_> = before
            .lines()
            .zip(after.lines())
            .zip(&codes)
            .filter(|((before, after), _)| before != after)
            .map(|(lines, code)| format!("{code:?}: {lines:?}"))
            .collect();
        println!("{} inlined, {} failed", codes.len(), failed.len());
        assert!(failed.is_empty(), "{}", failed.join("\n"));
    }
}
