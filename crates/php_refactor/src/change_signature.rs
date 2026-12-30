//! Other parameters for a function or method, and other arguments in all its
//! calls.

use std::ops::Range;

use anyhow::{Result, bail};
use collections::{BTreeMap, BTreeSet};
use tree_sitter::Node;

use crate::{
    Edit, FileChange, Plan, SourceFile, Spot,
    index::{Certainty, Index, MemberKind},
    names::{is_same, parse, split},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Function(String),
    Method(String, String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Parameter {
    /// With the `$`.
    name: String,
    code: String,
    default: Option<String>,
    is_variadic: bool,
}

/// What one of the new parameters was.
#[derive(Clone, Debug)]
enum Source {
    Old(usize),
    New { value: String },
}

/// The code between the parentheses.
pub fn parameters_of(text: &str, parentheses: &Range<usize>) -> String {
    let code = &text[parentheses.clone()];
    code.trim_start_matches('(')
        .trim_end_matches(')')
        .trim()
        .trim_end_matches(',')
        .to_string()
}

fn read_parameters(code: &str) -> Result<Vec<Parameter>> {
    // Inside a class, so that `private $a` is allowed too.
    let start = "<?php class A { function __construct( ";
    let text = format!("{start}{code} ) {{}} }}");
    let Some(tree) = parse(&text) else {
        bail!("VEGA can't read the parameters");
    };
    if tree.root_node().has_error() {
        bail!("These aren't valid parameters");
    }
    let mut found = Vec::new();
    let mut nodes = vec![tree.root_node()];
    while let Some(node) = nodes.pop() {
        if node.kind() != "formal_parameters" {
            nodes.extend(node.named_children(&mut node.walk()));
            continue;
        }
        if node.end_byte() < start.len() + code.len() {
            bail!("These aren't valid parameters");
        }
        for parameter in node.named_children(&mut node.walk()) {
            if parameter.kind() == "comment" {
                bail!("Take the comments out of the parameters");
            }
            let Some(name) = parameter.child_by_field_name("name") else {
                bail!("These aren't valid parameters");
            };
            let name = text[name.byte_range()].trim_start_matches('&').to_string();
            if found.iter().any(|other: &Parameter| other.name == name) {
                bail!("{name} is there twice");
            }
            found.push(Parameter {
                name,
                code: text[parameter.byte_range()].to_string(),
                default: parameter
                    .child_by_field_name("default_value")
                    .map(|value| text[value.byte_range()].to_string()),
                is_variadic: parameter.kind() == "variadic_parameter",
            });
        }
    }
    if let Some(at) = found.iter().position(|parameter| parameter.is_variadic)
        && at + 1 != found.len()
    {
        bail!("Only the last parameter can have ...");
    }
    Ok(found)
}

fn sources(old: &[Parameter], new: &[Parameter], value: &str) -> Result<Vec<Source>> {
    let gone: Vec<usize> = (0..old.len())
        .filter(|ix| !new.iter().any(|parameter| parameter.name == old[*ix].name))
        .collect();
    let mut sources = Vec::new();
    for (ix, parameter) in new.iter().enumerate() {
        if let Some(at) = old.iter().position(|other| other.name == parameter.name) {
            sources.push(Source::Old(at));
        } else if old.len() == new.len() && gone.contains(&ix) {
            // The same place with another name.
            sources.push(Source::Old(ix));
        } else {
            let value = match &parameter.default {
                Some(default) => default.clone(),
                None if parameter.is_variadic => String::new(),
                None => {
                    let value = value.trim();
                    let is_valid = parse(&format!("<?php f( {value} );"))
                        .is_some_and(|tree| !tree.root_node().has_error());
                    if value.is_empty() || !is_valid {
                        bail!(
                            "Calls need a value for {}, or give it a default",
                            parameter.name
                        );
                    }
                    value.to_string()
                }
            };
            sources.push(Source::New { value });
        }
    }
    Ok(sources)
}

struct Declaration {
    file: usize,
    range: Range<usize>,
    parameters: Range<usize>,
}

struct Call {
    file: usize,
    arguments: Option<Range<usize>>,
    /// Where `( … )` goes for a `new Foo` without.
    end: usize,
}

/// `parameters` is the new code between the parentheses, `value` what calls
/// get for a parameter that has no default.
pub fn plan(
    files: &[SourceFile],
    index: &Index,
    target: &Target,
    parameters: &str,
    value: &str,
) -> Result<Plan> {
    let new = read_parameters(parameters)?;
    let mut plan = Plan::default();
    let mut declarations = Vec::new();
    let mut calls = Vec::new();
    let mut callbacks = Vec::new();
    match target {
        Target::Function(name) => {
            let Some(function) = index
                .functions
                .iter()
                .find(|function| is_same(&function.name, name))
            else {
                bail!("VEGA can't find {name}");
            };
            declarations.push(Declaration {
                file: function.file,
                range: function.range.clone(),
                parameters: function.parameters.clone(),
            });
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
                if found.is_callback {
                    callbacks.push((found.file, found.name_range.start));
                } else {
                    calls.push(Call {
                        file: found.file,
                        arguments: found.arguments.clone(),
                        end: found.name_range.end,
                    });
                }
            }
        }
        Target::Method(class, name) => {
            let family = index.family(class, MemberKind::Method, name);
            // Each class has a constructor of its own shape.
            let family = if is_same(name, "__construct") {
                BTreeSet::from([class.to_lowercase()])
            } else {
                family
            };
            for one in &family {
                let (Some(class), Some(member)) = (
                    index.class(one),
                    index.declares(one, MemberKind::Method, name),
                ) else {
                    continue;
                };
                let Some(parameters) = member.parameters.clone() else {
                    continue;
                };
                declarations.push(Declaration {
                    file: class.file,
                    range: member.range.clone(),
                    parameters,
                });
            }
            if declarations.is_empty() {
                bail!("VEGA can't find {class}::{name}");
            }
            if family.len() > 1 {
                plan.warnings.push(format!(
                    "{} related classes have this method, and all of them change",
                    family.len()
                ));
            }
            let is_outside = family.iter().any(|class| index.has_unknown_ancestor(class));
            if is_outside && !is_same(name, "__construct") {
                plan.warnings.push(
                    "It may come from a class or interface outside of the project, which stays as it is"
                        .into(),
                );
            }
            let is_only = index.is_only_family(&family, MemberKind::Method, name);
            let mut unsure = Vec::new();
            for (found, certainty) in index.uses_of(&family, MemberKind::Method, name) {
                if certainty == Certainty::Unsure && (!is_only || is_same(name, "__construct")) {
                    unsure.push((found.file, found.name_range.start));
                } else if found.is_callback {
                    callbacks.push((found.file, found.name_range.start));
                } else {
                    calls.push(Call {
                        file: found.file,
                        arguments: found.arguments.clone(),
                        end: found.range.end,
                    });
                }
            }
            if let Some((file, at)) = unsure.first() {
                let spot = Spot::new(&files[*file].path, &files[*file].text, *at);
                plan.warnings.push(format!(
                    "{} calls of a {name} stay as they are, because VEGA can't tell the class: first in {}:{}",
                    unsure.len(),
                    spot.path,
                    spot.line
                ));
            }
        }
    }
    if let Some((file, at)) = callbacks.first() {
        let spot = Spot::new(&files[*file].path, &files[*file].text, *at);
        plan.warnings.push(format!(
            "It is a callback in {} places, where something else gives the arguments: first in {}:{}",
            callbacks.len(),
            spot.path,
            spot.line
        ));
    }

    let first = &declarations[0];
    let chosen = match target {
        Target::Method(class, name) => index
            .class(class)
            .and_then(|class| {
                let member = index.declares(&class.name, MemberKind::Method, name)?;
                Some((class.file, member.parameters.clone()?))
            })
            .unwrap_or((first.file, first.parameters.clone())),
        Target::Function(_) => (first.file, first.parameters.clone()),
    };
    let old_code = parameters_of(&files[chosen.0].text, &chosen.1);
    let old = read_parameters(&old_code)?;
    if old == new {
        bail!("The parameters are the same");
    }
    let sources = sources(&old, &new, value)?;

    let mut edits: BTreeMap<usize, Vec<Edit>> = BTreeMap::new();
    for declaration in &declarations {
        let text = &files[declaration.file].text;
        let is_chosen = (declaration.file, &declaration.parameters) == (chosen.0, &chosen.1);
        let theirs = read_parameters(&parameters_of(text, &declaration.parameters))?;
        let mut list = Vec::new();
        let mut renames = Vec::new();
        for (parameter, source) in new.iter().zip(&sources) {
            match source {
                Source::Old(at) if !is_chosen => {
                    // They keep their own names and types.
                    let Some(own) = theirs.get(*at) else {
                        bail!(
                            "{} has other parameters: change it by hand first",
                            files[declaration.file].path
                        );
                    };
                    let had_default = old[*at].default.is_some();
                    list.push(match (&own.default, &parameter.default) {
                        (Some(theirs), None) if had_default => own.code
                            [..own.code.len() - theirs.len()]
                            .trim_end()
                            .trim_end_matches('=')
                            .trim_end()
                            .to_string(),
                        (None, Some(default)) if !own.is_variadic => {
                            format!("{} = {default}", own.code)
                        }
                        _ => own.code.clone(),
                    });
                }
                Source::Old(at) => {
                    if old[*at].name != parameter.name {
                        renames.push((old[*at].name.clone(), parameter.name.clone()));
                    }
                    list.push(parameter.code.clone());
                }
                Source::New { .. } => {
                    if theirs.iter().any(|own| own.name == parameter.name) && !is_chosen {
                        bail!(
                            "{} has a {} already",
                            files[declaration.file].path,
                            parameter.name
                        );
                    }
                    list.push(parameter.code.clone());
                }
            }
        }
        if !is_chosen && theirs.len() > old.len() {
            // Extra ones of an override stay at the end.
            list.extend(theirs[old.len()..].iter().map(|own| own.code.clone()));
        }
        let gone: Vec<&str> = theirs
            .iter()
            .enumerate()
            .filter(|(at, _)| {
                *at < old.len()
                    && !sources
                        .iter()
                        .any(|source| matches!(source, Source::Old(kept) if kept == at))
            })
            .map(|(_, own)| own.name.as_str())
            .collect();
        let edits = edits.entry(declaration.file).or_default();
        edits.push(Edit {
            range: declaration.parameters.clone(),
            new: in_parentheses(&text[declaration.parameters.clone()], &list),
        });
        let body = Body::read(text, declaration);
        for (from, to) in renames {
            if body.has(&to) {
                bail!("{to} is used in the function already");
            }
            if body.is_dynamic {
                plan.warnings
                    .push("The function uses compact(), extract() or $$ names: check them".into());
            }
            edits.extend(body.renames(&from, &to));
        }
        for name in gone {
            if body.has(name) {
                let spot = Spot::new(&files[declaration.file].path, text, declaration.range.start);
                plan.warnings.push(format!(
                    "{name} is still used in the function at {}:{}",
                    spot.path, spot.line
                ));
            }
        }
    }

    // From the inside out: a call may be an argument of another one.
    calls.sort_by_key(|call| {
        call.arguments
            .as_ref()
            .map_or(0, |arguments| arguments.len())
    });
    for call in &calls {
        let file = &files[call.file];
        let range = call.arguments.clone().unwrap_or(call.end..call.end);
        let spot = Spot::new(&file.path, &file.text, range.start);
        let edits = edits.entry(call.file).or_default();
        let is_inside = |edit: &Edit| range.start < edit.range.start && edit.range.end < range.end;
        let mut inner: Vec<Edit> = edits
            .iter()
            .filter(|edit| is_inside(edit))
            .map(|edit| Edit {
                range: edit.range.start - range.start..edit.range.end - range.start,
                new: edit.new.clone(),
            })
            .collect();
        inner.sort_by_key(|edit| edit.range.start);
        let written = crate::apply(&file.text[range.clone()], &inner);
        let given = call.arguments.as_ref().map(|_| written.as_str());
        match new_arguments(given, &old, &new, &sources) {
            Ok(None) => {}
            Ok(Some(list)) => {
                if changes_order(&written, &list) {
                    plan.warnings.push(format!(
                        "{}:{} works out its arguments in another order",
                        spot.path, spot.line
                    ));
                }
                edits.retain(|edit| !is_inside(edit));
                let like = if written.len() > 2 {
                    written.as_str()
                } else if file.text.contains("( ") {
                    "( )"
                } else {
                    "()"
                };
                edits.push(Edit {
                    range,
                    new: in_parentheses(like, &list),
                });
            }
            Err(problem) => plan.warnings.push(format!(
                "{}:{} {problem}: change it by hand",
                spot.path, spot.line
            )),
        }
    }

    for (file, mut list) in edits {
        list.sort_by_key(|edit| (edit.range.start, edit.range.end));
        list.retain(|edit| files[file].text[edit.range.clone()] != edit.new);
        if !list.is_empty() {
            plan.changes.push(FileChange {
                path: files[file].path.clone(),
                edits: list,
            });
        }
    }
    plan.changes.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(plan)
}

/// `( $a, $b )` with the spaces and lines that `like` has.
fn in_parentheses(like: &str, list: &[String]) -> String {
    let inner = like
        .strip_prefix('(')
        .and_then(|like| like.strip_suffix(')'))
        .unwrap_or(like);
    if list.is_empty() {
        return "()".into();
    }
    let lead = &inner[..inner.len() - inner.trim_start().len()];
    if lead.contains('\n') {
        let tail = &inner[inner.trim_end().len()..];
        let comma = if inner.trim_end().ends_with(',') {
            ","
        } else {
            ""
        };
        let between = format!(",{lead}");
        return format!("({lead}{}{comma}{tail})", list.join(&between));
    }
    let space = if lead.is_empty() { "" } else { " " };
    format!("({space}{}{space})", list.join(", "))
}

fn new_arguments(
    written: Option<&str>,
    old: &[Parameter],
    new: &[Parameter],
    sources: &[Source],
) -> Result<Option<Vec<String>>, &'static str> {
    let mut plain = Vec::new();
    let mut named: Vec<(String, String)> = Vec::new();
    if let Some(written) = written {
        let start = "<?php f";
        let text = format!("{start}{written};");
        let tree = parse(&text).ok_or("can't be read")?;
        let mut nodes = vec![tree.root_node()];
        while let Some(node) = nodes.pop() {
            if node.kind() != "arguments" {
                nodes.extend(node.named_children(&mut node.walk()));
                continue;
            }
            for argument in node.named_children(&mut node.walk()) {
                let code = text[argument.byte_range()].to_string();
                match argument.kind() {
                    "comment" => return Err("has a comment between its arguments"),
                    "variadic_placeholder" => return Ok(None),
                    _ => {}
                }
                if code.starts_with("...") {
                    return Err("uses ... for its arguments");
                }
                if let Some(name) = argument.child_by_field_name("name") {
                    let name = text[name.byte_range()].to_string();
                    let value = code
                        .split_once(':')
                        .map(|(_, value)| value.trim().to_string())
                        .unwrap_or_default();
                    named.push((name, value));
                } else {
                    plain.push(code);
                }
            }
            break;
        }
    }
    let last = old.iter().position(|parameter| parameter.is_variadic);
    let given = |at: usize| -> Option<(Vec<String>, bool)> {
        if last == Some(at) {
            let rest = plain.get(at..).unwrap_or_default();
            return (!rest.is_empty()).then(|| (rest.to_vec(), false));
        }
        if let Some(code) = plain.get(at) {
            return Some((vec![code.clone()], false));
        }
        let name = old[at].name.trim_start_matches('$');
        named
            .iter()
            .find(|(given, _)| given == name)
            .map(|(_, code)| (vec![code.clone()], true))
    };
    let mut list: Vec<String> = Vec::new();
    // What a left out one is, until a later one needs it.
    let mut waiting: Vec<Option<String>> = Vec::new();
    let mut only_named = false;
    for (parameter, source) in new.iter().zip(sources) {
        let short = parameter.name.trim_start_matches('$');
        let (values, was_named) = match source {
            Source::Old(at) => match given(*at) {
                Some(found) => found,
                None => {
                    if parameter.is_variadic {
                        continue;
                    }
                    // Its old default, which may no longer be the same.
                    let default = old[*at].default.clone();
                    if default != parameter.default && default.is_some() {
                        (default.into_iter().collect(), false)
                    } else {
                        waiting.push(default);
                        continue;
                    }
                }
            },
            Source::New { value } => {
                if parameter.is_variadic {
                    continue;
                }
                if parameter.default.is_some() {
                    waiting.push(Some(value.clone()));
                    continue;
                }
                (vec![value.clone()], false)
            }
        };
        only_named |= was_named;
        if only_named {
            waiting.clear();
            list.extend(values.iter().map(|value| format!("{short}: {value}")));
            continue;
        }
        for filler in waiting.drain(..) {
            list.push(filler.ok_or("has fewer arguments than it needs")?);
        }
        list.extend(values);
    }
    // More than the function takes: `func_get_args()` may read them.
    if last.is_none() && plain.len() > old.len() {
        return Err("gives more arguments than there are parameters");
    }
    let before: Vec<String> = plain
        .iter()
        .cloned()
        .chain(named.iter().map(|(name, value)| format!("{name}: {value}")))
        .collect();
    Ok((list != before).then_some(list))
}

/// Whether arguments that call something change places.
fn changes_order(written: &str, list: &[String]) -> bool {
    let mut last = 0;
    for argument in list.iter().filter(|argument| argument.contains('(')) {
        let code = argument
            .split_once(": ")
            .map_or(argument.as_str(), |(_, code)| code);
        let Some(at) = written
            .find(argument.as_str())
            .or_else(|| written.find(code))
        else {
            continue;
        };
        if at < last {
            return true;
        }
        last = at;
    }
    false
}

/// The variables of a function.
struct Body {
    variables: Vec<(String, Range<usize>)>,
    is_dynamic: bool,
}

impl Body {
    fn read(text: &str, declaration: &Declaration) -> Self {
        let mut body = Self {
            variables: Vec::new(),
            is_dynamic: false,
        };
        let Some(tree) = parse(text) else {
            return body;
        };
        let range = &declaration.range;
        let Some(node) = tree
            .root_node()
            .descendant_for_byte_range(range.start, range.end)
        else {
            return body;
        };
        if let Some(code) = node.child_by_field_name("body") {
            body.visit(code, text, &BTreeSet::new());
        }
        // Its comment names the parameters too.
        let before = text[..range.start].trim_end();
        if before.ends_with("*/")
            && let Some(start) = before.rfind("/**")
        {
            let comment = &before[start..];
            for (at, _) in comment.match_indices('$') {
                let name: String = comment[at + 1..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                let from = start + at;
                body.variables
                    .push((format!("#${name}"), from..from + 1 + name.len()));
            }
        }
        body
    }

    fn visit(&mut self, node: Node, text: &str, hidden: &BTreeSet<String>) {
        match node.kind() {
            "variable_name" => {
                let name = text[node.byte_range()].to_string();
                if !hidden.contains(&name) {
                    self.variables.push((name, node.byte_range()));
                }
                return;
            }
            "dynamic_variable_name" => self.is_dynamic = true,
            "function_call_expression" => {
                let name = node
                    .child_by_field_name("function")
                    .map(|name| text[name.byte_range()].to_lowercase());
                self.is_dynamic |= matches!(
                    name.as_deref(),
                    Some("compact" | "extract" | "get_defined_vars" | "func_get_args")
                );
            }
            // `A::$b` is another variable.
            "scoped_property_access_expression" => {
                if let Some(scope) = node.child_by_field_name("scope") {
                    self.visit(scope, text, hidden);
                }
                return;
            }
            "function_definition" | "class_declaration" | "declaration_list" => return,
            "anonymous_function" => {
                // It only sees what `use` gives it.
                let mut taken = BTreeSet::new();
                for child in node.named_children(&mut node.walk()) {
                    if child.kind() == "anonymous_function_use_clause" {
                        self.visit(child, text, hidden);
                        for name in child.named_children(&mut child.walk()) {
                            taken.insert(
                                text[name.byte_range()].trim_start_matches('&').to_string(),
                            );
                        }
                    }
                }
                let mut own = Self {
                    variables: Vec::new(),
                    is_dynamic: false,
                };
                if let Some(body) = node.child_by_field_name("body") {
                    own.visit(body, text, &BTreeSet::new());
                }
                self.is_dynamic |= own.is_dynamic;
                self.variables.extend(
                    own.variables
                        .into_iter()
                        .filter(|(name, _)| taken.contains(name) && !hidden.contains(name)),
                );
                return;
            }
            "arrow_function" => {
                let mut hidden = hidden.clone();
                if let Some(parameters) = node.child_by_field_name("parameters") {
                    for parameter in parameters.named_children(&mut parameters.walk()) {
                        if let Some(name) = parameter.child_by_field_name("name") {
                            hidden.insert(
                                text[name.byte_range()].trim_start_matches('&').to_string(),
                            );
                        }
                    }
                }
                if let Some(body) = node.child_by_field_name("body") {
                    self.visit(body, text, &hidden);
                }
                return;
            }
            _ => {}
        }
        for child in node.children(&mut node.walk()) {
            self.visit(child, text, hidden);
        }
    }

    fn has(&self, name: &str) -> bool {
        self.variables.iter().any(|(found, _)| found == name)
    }

    fn renames(&self, from: &str, to: &str) -> Vec<Edit> {
        let in_comment = format!("#{from}");
        self.variables
            .iter()
            .filter(|(name, _)| name == from || *name == in_comment)
            .map(|(_, range)| Edit {
                range: range.clone(),
                new: to.to_string(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply;

    fn change(code: &str, target: Target, parameters: &str, value: &str) -> Result<(String, Plan)> {
        let files = [SourceFile {
            path: "a.php".into(),
            text: format!("<?php\n{code}"),
        }];
        let index = Index::new(&files);
        let plan = plan(&files, &index, &target, parameters, value)?;
        let edits = plan.changes.first().map(|change| change.edits.clone());
        let text = apply(&files[0].text, &edits.unwrap_or_default());
        assert!(!parse(&text).unwrap().root_node().has_error(), "{text}");
        Ok((text["<?php\n".len()..].to_string(), plan))
    }

    #[track_caller]
    fn check(code: &str, parameters: &str, expected: &str) {
        let (text, plan) = change(code, Target::Function("f".into()), parameters, "7").unwrap();
        assert_eq!(text, expected);
        assert_eq!(plan.warnings, Vec::<String>::new());
    }

    #[test]
    fn changes_calls() {
        let code = "function f( $a, $b = 2 ) {}\nf( 1, 5 ); f( 1 ); f( f( 3 ), 4 );";
        check(
            code,
            "$b, $a",
            "function f( $b, $a ) {}\nf( 5, 1 ); f( 2, 1 ); f( 4, f( 2, 3 ) );",
        );
        check(
            code,
            "$a",
            "function f( $a ) {}\nf( 1 ); f( 1 ); f( f( 3 ) );",
        );
        check(
            code,
            "$new, $a, $b = 2",
            "function f( $new, $a, $b = 2 ) {}\nf( 7, 1, 5 ); f( 7, 1 ); f( 7, f( 7, 3 ), 4 );",
        );
        check(
            code,
            "$a, $c = 3, $b = 2",
            "function f( $a, $c = 3, $b = 2 ) {}\nf( 1, 3, 5 ); f( 1 ); f( f( 3 ), 3, 4 );",
        );
        let (text, plan) = change(
            "function f( $a, $b ) {}\nf( g( 1, 2 ), f( 1, 2 ) );",
            Target::Function("f".into()),
            "$b, $a",
            "",
        )
        .unwrap();
        assert_eq!(text, "function f( $b, $a ) {}\nf( f( 2, 1 ), g( 1, 2 ) );");
        assert!(plan.warnings[0].contains("another order"));
        // The old default stays what it was for those that relied on it.
        check(
            "function f( $a, $b = 2 ) {}\nf( 1 );",
            "$a, $b = 9",
            "function f( $a, $b = 9 ) {}\nf( 1, 2 );",
        );
        check(
            "function f( $a = 1, ...$b ) {}\nf( 1, 2, 3 ); f();",
            "...$b",
            "function f( ...$b ) {}\nf( 2, 3 ); f();",
        );
        check(
            "function f( $a = 1, $b = 2 ) {}\nf( b: 3 );",
            "$x = 1, $c = 2",
            "function f( $x = 1, $c = 2 ) {}\nf( c: 3 );",
        );
        check(
            "function f(\n\t$a,\n\t$b\n) {}\nf(\n\t1,\n\t2\n);",
            "$b, $a",
            "function f(\n\t$b,\n\t$a\n) {}\nf(\n\t2,\n\t1\n);",
        );
    }

    #[test]
    fn renames_in_the_body() {
        check(
            "/**\n * @param int $a One.\n */\nfunction f( int $a ) { $x = \"$a\"; g( function () use ( $a ) { return $a; }, function ( $a ) { return $a; }, fn( $a ) => $a, fn() => $a, A::$a ); }",
            "int $b",
            "/**\n * @param int $b One.\n */\nfunction f( int $b ) { $x = \"$b\"; g( function () use ( $b ) { return $b; }, function ( $a ) { return $a; }, fn( $a ) => $a, fn() => $b, A::$a ); }",
        );
        let error = |code, parameters| {
            change(code, Target::Function("f".into()), parameters, "")
                .unwrap_err()
                .to_string()
        };
        assert!(error("function f( $a ) { $b = 1; }", "$b").contains("already"));
        assert!(error("function f() {}", "$b").contains("need a value"));
        assert!(error("function f() {}", "$b ) { (").contains("valid"));
        assert!(error("function f( $a ) {}", "$a").contains("the same"));
    }

    #[test]
    fn changes_related_methods() {
        let method = Target::Method("A".into(), "go".into());
        let (text, plan) = change(
            "interface I { function go( $x ); }\nclass A implements I { function go( $a ) { $this->go( 1 ); } }\nclass B extends A { function go( $b, $c = 1 ) { parent::go( $b ); } }\nclass Z { function go( $z ) {} }\nfunction t( A $a, Z $z ) { $a->go( 2 ); $z->go( 3 ); $q->go( 4 ); add( [ $a, 'go' ] ); }",
            method,
            "$a, $n",
            "null",
        )
        .unwrap();
        assert_eq!(
            text,
            "interface I { function go( $x, $n ); }\nclass A implements I { function go( $a, $n ) { $this->go( 1, null ); } }\nclass B extends A { function go( $b, $n, $c = 1 ) { parent::go( $b, null ); } }\nclass Z { function go( $z ) {} }\nfunction t( A $a, Z $z ) { $a->go( 2, null ); $z->go( 3 ); $q->go( 4 ); add( [ $a, 'go' ] ); }",
        );
        assert_eq!(plan.warnings.len(), 3, "{:?}", plan.warnings);

        let (text, _) = change(
            "class A { function __construct( private $a = 1 ) {} }\nnew A; new A( 2 );",
            Target::Method("A".into(), "__construct".into()),
            "private $n, private $a = 1",
            "3",
        )
        .unwrap();
        assert_eq!(
            text,
            "class A { function __construct( private $n, private $a = 1 ) {} }\nnew A( 3 ); new A( 3, 2 );"
        );
    }

    #[test]
    fn warns_about_calls_it_leaves() {
        let (_, plan) = change(
            "function f( $a, $b ) { return $b; }\nf( ...$x ); f( 1, /* two */ 2 ); add( 'f' );",
            Target::Function("f".into()),
            "$a",
            "",
        )
        .unwrap();
        assert_eq!(plan.warnings.len(), 4, "{:?}", plan.warnings);
    }

    #[allow(clippy::disallowed_methods)]
    fn run_php(code: &str) -> String {
        let output = std::process::Command::new("php")
            .args(["-r", code])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
            + &String::from_utf8_lossy(&output.stderr)
    }

    /// Runs calls with PHP before and after every order of the parameters:
    /// `cargo test -p php_refactor gives_the_same -- --ignored`
    #[test]
    #[ignore = "needs PHP"]
    #[allow(clippy::disallowed_methods)]
    fn gives_the_same_arguments_in_php() {
        let calls = "f( 1 ); f( 1, 2 ); f( 1, 2, 3 ); f( 1, c: 5 ); f( b: 4, a: 3 ); f( f( 1, f( 6 ) ), g( 1, 2 ), f( 1, 2 ) ); f( [ 1, 2 ], 'a, b)' ); $o->m( 1, 2 ); A::s( 3 ); ( new B )->m( 1, 2, 3 ); new C( 1, c: 2 );";
        let signature = "$a, $b = 2, $c = [ 3 ]";
        let code = |name: &str| {
            let body = "{ $r = json_encode( [ $a, $b, $c ] ); echo $r, \"\\n\"; return $r; }";
            format!(
                "function f( {signature} ) {body}\nfunction g( $a, $b ) {{ return $a - $b; }}\nclass A {{ function m( {signature} ) {body} static function s( {signature} ) {body} }}\nclass B extends A {{ function m( {signature} ) {{ return parent::m( $a, $b, $c ); }} }}\nclass C {{ function __construct( {signature} ) {body} }}\nfunction t( A $o ) {{ {calls} }}\nt( new B ); // {name}\n"
            )
        };
        let before = run_php(&code(""));
        assert!(
            before.lines().count() > 12 && !before.contains("rror"),
            "{before}"
        );
        let targets = [
            Target::Function("f".into()),
            Target::Method("A".into(), "m".into()),
            Target::Method("B".into(), "m".into()),
            Target::Method("A".into(), "s".into()),
            Target::Method("C".into(), "__construct".into()),
        ];
        for target in targets {
            for order in [
                "$a, $c = [ 3 ], $b = 2",
                "$b, $a, $c = [ 3 ]",
                "$c, $b, $a",
                "$b, $c, $a",
                "$c, $a, $b = 2",
                "$a, $b, $c",
                "$a, $extra = 0, $b = 2, $c = [ 3 ]",
                "$extra, $a, $b = 2, $c = [ 3 ]",
                "$c, $extra, $b, $a",
                "$a, $b = 9, $c = 8",
            ] {
                let (text, plan) = change(&code(""), target.clone(), order, "null").unwrap();
                let after = run_php(&text);
                let sorted = |text: &str| {
                    let mut lines: Vec<_> = text.lines().map(str::to_string).collect();
                    lines.sort();
                    lines
                };
                assert_eq!(
                    sorted(&after),
                    sorted(&before),
                    "{target:?} {order}\n{text}"
                );
                let warns = plan
                    .warnings
                    .iter()
                    .any(|one| one.contains("another order"));
                assert!(after == before || warns, "{target:?} {order}");
            }
        }
    }

    /// There and back again must be the same code:
    /// `PHP_REPORT=~/project cargo test -p php_refactor there_and_back -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a project"]
    fn there_and_back_in_a_real_project() {
        let root = std::path::PathBuf::from(std::env::var("PHP_REPORT").unwrap());
        let files = crate::move_class::read_project(&root);
        let start = std::time::Instant::now();
        let index = Index::new(&files);
        println!("index: {:?}", start.elapsed());
        let methods: Vec<_> = index
            .classes
            .iter()
            .flat_map(|class| {
                class
                    .members
                    .iter()
                    .filter(|member| {
                        member.kind == MemberKind::Method && !member.name.starts_with("__")
                    })
                    .map(|member| {
                        (
                            class.name.clone(),
                            member.name.clone(),
                            member.clone(),
                            class.file,
                        )
                    })
            })
            .collect();
        let (mut changed, mut calls, mut refused) = (0, 0, BTreeMap::<String, usize>::new());
        for (class, name, member, file) in methods.iter().step_by((methods.len() / 7).max(1)) {
            let Some(parentheses) = &member.parameters else {
                continue;
            };
            let old = parameters_of(&files[*file].text, parentheses);
            let new = if old.is_empty() {
                "$vega_new".to_string()
            } else {
                format!("$vega_new, {old}")
            };
            let target = Target::Method(class.clone(), name.clone());
            let there = match plan(&files, &index, &target, &new, "null") {
                Ok(plan) => plan,
                Err(error) => {
                    *refused.entry(error.to_string()).or_default() += 1;
                    continue;
                }
            };
            let after: Vec<SourceFile> = files
                .iter()
                .map(|file| {
                    let edits = there.changes.iter().find(|change| change.path == file.path);
                    SourceFile {
                        path: file.path.clone(),
                        text: edits
                            .map_or(file.text.clone(), |change| apply(&file.text, &change.edits)),
                    }
                })
                .collect();
            let back = plan(&after, &Index::new(&after), &target, &old, "").unwrap();
            for (before, after) in files.iter().zip(&after) {
                let edits = back.changes.iter().find(|change| change.path == after.path);
                let text = edits.map_or(after.text.clone(), |change| {
                    apply(&after.text, &change.edits)
                });
                // Trailing commas and the like go.
                let plain = |text: &str| -> String {
                    text.chars()
                        .filter(|c| !c.is_whitespace() && *c != ',')
                        .collect()
                };
                assert!(
                    plain(&text) == plain(&before.text),
                    "{class}::{name} in {}",
                    before.path
                );
            }
            changed += 1;
            calls += there
                .changes
                .iter()
                .map(|change| change.edits.len())
                .sum::<usize>();
        }
        println!("{changed} methods, {calls} places, refused: {refused:?}");
        assert!(changed > 3);
    }
}
