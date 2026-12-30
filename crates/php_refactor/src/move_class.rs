//! Another namespace or name for a class, in every file that uses it.

use std::ops::Range;

use anyhow::{Result, bail};
use collections::{BTreeMap, BTreeSet};

use crate::{
    Edit, FileChange, Plan, SourceFile,
    names::{FileNames, Import, ImportKind, Place, Reference, is_same, join, split},
};

/// `"Rtcl\\": "app"` of `composer.json`, as `Rtcl` and `app`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Psr4 {
    pub prefix: String,
    pub folder: String,
}

pub fn read_psr4(composer_json: &str) -> Vec<Psr4> {
    let Ok(json) = serde_json::from_str::<serde_json::Value>(composer_json) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for section in ["autoload", "autoload-dev"] {
        let Some(map) = json[section]["psr-4"].as_object() else {
            continue;
        };
        for (prefix, folders) in map {
            let folders = match folders {
                serde_json::Value::Array(folders) => folders.iter().collect(),
                folder => vec![folder],
            };
            for folder in folders.into_iter().filter_map(|folder| folder.as_str()) {
                found.push(Psr4 {
                    prefix: prefix.trim_matches('\\').to_string(),
                    folder: folder
                        .trim_start_matches("./")
                        .trim_matches('/')
                        .to_string(),
                });
            }
        }
    }
    // The closest one wins.
    found.sort_by_key(|entry| std::cmp::Reverse(entry.prefix.len()));
    found
}

/// The files a class can be in, the closest folder first.
fn files_for(class: &str, map: &[Psr4]) -> Vec<String> {
    map.iter()
        .filter_map(|entry| {
            let rest = if entry.prefix.is_empty() {
                class
            } else {
                class.strip_prefix(&entry.prefix)?.strip_prefix('\\')?
            };
            let path = format!("{}.php", rest.replace('\\', "/"));
            Some(if entry.folder.is_empty() {
                path
            } else {
                format!("{}/{path}", entry.folder)
            })
        })
        .collect()
}

/// Whether `name` can be the full name of a class.
pub fn name_problem(name: &str) -> Option<&'static str> {
    let is_fine = name.split('\\').all(|part| {
        !part.is_empty()
            && !part.starts_with(|c: char| c.is_ascii_digit())
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii())
    });
    if !is_fine {
        return Some("Not a class name: use letters, digits, _ and \\");
    }
    const TAKEN: &[&str] = &[
        "abstract",
        "and",
        "array",
        "as",
        "bool",
        "break",
        "callable",
        "case",
        "catch",
        "class",
        "clone",
        "const",
        "continue",
        "declare",
        "default",
        "do",
        "echo",
        "else",
        "elseif",
        "empty",
        "enddeclare",
        "endfor",
        "endforeach",
        "endif",
        "endswitch",
        "endwhile",
        "enum",
        "eval",
        "exit",
        "extends",
        "false",
        "final",
        "finally",
        "float",
        "fn",
        "for",
        "foreach",
        "function",
        "global",
        "goto",
        "if",
        "implements",
        "include",
        "include_once",
        "instanceof",
        "insteadof",
        "int",
        "interface",
        "isset",
        "iterable",
        "list",
        "match",
        "mixed",
        "namespace",
        "never",
        "new",
        "null",
        "object",
        "or",
        "parent",
        "print",
        "private",
        "protected",
        "public",
        "readonly",
        "require",
        "require_once",
        "return",
        "self",
        "static",
        "string",
        "switch",
        "throw",
        "trait",
        "true",
        "try",
        "unset",
        "use",
        "var",
        "void",
        "while",
        "xor",
        "yield",
    ];
    let short = split(name).1;
    TAKEN
        .iter()
        .any(|word| is_same(word, short))
        .then_some("PHP uses this word itself")
}

/// Moves the class of the file at `path` to the full name `new`.
pub fn plan(files: &[SourceFile], path: &str, new: &str, map: &[Psr4]) -> Result<Plan> {
    let new = new.trim_matches('\\');
    if let Some(problem) = name_problem(new) {
        bail!("{problem}");
    }
    let Some(file) = files.iter().find(|file| file.path == path) else {
        bail!("{path} isn't in the project");
    };
    let Some(names) = FileNames::read(&file.text) else {
        bail!("VEGA can't read {path}");
    };
    if names.has_errors {
        bail!("Fix the syntax errors in {path} first");
    }
    if names.is_unusual {
        bail!("{path} has more than one namespace, or one with braces");
    }
    let [class] = names.classes.as_slice() else {
        bail!(
            "{path} must have one class, and it has {}",
            names.classes.len()
        );
    };
    if !names.functions.is_empty() || !names.constants.is_empty() {
        bail!("{path} also has functions or constants, which would move too");
    }
    let old = join(&names.namespace, &class.name);
    if old == new {
        bail!("That is its name already");
    }
    let (new_namespace, new_short) = split(new);
    if new_namespace.is_empty() && !names.namespace.is_empty() {
        bail!("VEGA can't move a class out of all namespaces");
    }

    if let Some(import) = names.imports.iter().find(|import| {
        import.kind == ImportKind::Class
            && is_same(import.local(), new_short)
            && !is_same(&import.name, &old)
    }) {
        bail!("{path} imports {} under this name", import.name);
    }

    let mut plan = Plan::default();
    let is_rename = !is_same(split(&old).1, new_short);
    let old_short = split(&old).1.to_lowercase();
    let mut functions = BTreeSet::new();
    let mut constants = BTreeSet::new();
    let moves = !is_same(&names.namespace, new_namespace);
    for other in files {
        if other.path == path {
            continue;
        }
        let lower = other.text.to_lowercase();
        // Reading every file closely would take seconds.
        let may_declare = lower.contains(&new_short.to_lowercase())
            || (moves && lower.contains(&names.namespace.to_lowercase()));
        if !lower.contains(&old_short) && !may_declare {
            continue;
        }
        let Some(others) = FileNames::read(&other.text) else {
            continue;
        };
        let declares = |name: &str| {
            others
                .classes
                .iter()
                .any(|class| is_same(&join(&others.namespace, &class.name), name))
        };
        if !is_same(&old, new) && declares(new) {
            bail!("{} already has a class {new}", other.path);
        }
        if declares(&old) {
            plan.warnings
                .push(format!("{} has a class {old} too", other.path));
        }
        if is_same(&others.namespace, &names.namespace) {
            functions.extend(others.functions.iter().map(|name| name.to_lowercase()));
            constants.extend(others.constants.iter().cloned());
        }
        let uses_it = others
            .references
            .iter()
            .any(|found| is_same(&others.resolve(&found.written), &old))
            || others
                .imports
                .iter()
                .any(|import| is_same(&import.name, &old));
        if !uses_it {
            continue;
        }
        if others.is_unusual {
            plan.warnings.push(format!(
                "{} uses it, but has more than one namespace: change it by hand",
                other.path
            ));
            continue;
        }
        if others.has_errors {
            plan.warnings.push(format!(
                "{} has syntax errors: check the changes there",
                other.path
            ));
        }
        let edits = change_user(&other.text, &others, &old, new);
        if !edits.is_empty() {
            plan.changes.push(FileChange {
                path: other.path.clone(),
                edits,
            });
        }
    }

    let edits = change_itself(&file.text, &names, &old, new, &functions, &constants);
    plan.changes.push(FileChange {
        path: path.to_string(),
        edits,
    });
    plan.changes.sort_by(|a, b| a.path.cmp(&b.path));

    if files_for(&old, map).iter().any(|place| place == path) {
        match files_for(new, map).into_iter().next() {
            Some(place) if place != path => {
                if files.iter().any(|file| file.path == place) && !is_same(&place, path) {
                    bail!("{place} exists already");
                }
                plan.moved_file = Some((path.to_string(), place));
            }
            Some(_) => {}
            None => plan.warnings.push(format!(
                "composer.json has no folder for {new_namespace}, so the file stays where it is"
            )),
        }
    } else if is_rename && split_path(path).1 == format!("{}.php", class.name) {
        let folder = split_path(path).0;
        let place = format!("{folder}{new_short}.php");
        if files.iter().any(|file| file.path == place) {
            bail!("{place} exists already");
        }
        plan.moved_file = Some((path.to_string(), place));
    } else if moves {
        plan.warnings.push(
            "The file isn't where composer.json's autoload expects it, so it stays there".into(),
        );
    }
    let folder_changes = plan
        .moved_file
        .as_ref()
        .is_some_and(|(from, to)| split_path(from).0 != split_path(to).0);
    if folder_changes
        && ["__DIR__", "__FILE__", "plugin_dir_path"]
            .iter()
            .any(|word| file.text.contains(word))
    {
        plan.warnings
            .push(format!("{path} uses its own folder (__DIR__ or __FILE__)"));
    }
    if moves && file.text.contains("__NAMESPACE__") {
        plan.warnings
            .push(format!("{path} uses __NAMESPACE__, which changes"));
    }
    Ok(plan)
}

fn split_path(path: &str) -> (&str, &str) {
    path.split_at(path.rfind('/').map_or(0, |at| at + 1))
}

/// The edits of one file. Two for one place would be a mistake.
#[derive(Default)]
struct Edits {
    edits: BTreeMap<usize, Edit>,
    uses: BTreeSet<String>,
}

impl Edits {
    fn add(&mut self, range: Range<usize>, new: String) {
        self.edits.insert(range.start, Edit { range, new });
    }

    fn finish(mut self, text: &str, names: &FileNames) -> Vec<Edit> {
        if !self.uses.is_empty() {
            let lines: Vec<String> = self
                .uses
                .iter()
                .map(|name| format!("use {name};"))
                .collect();
            let lines = lines.join("\n");
            let last = names
                .imports
                .iter()
                .filter(|import| import.kind == ImportKind::Class)
                .map(|import| import.declaration.end)
                .max();
            let (at, new) = match (last, names.namespace_end) {
                (Some(at), _) => (at, format!("\n{lines}")),
                (None, Some(at)) => (at, format!("\n\n{lines}")),
                (None, None) => {
                    let at = first_statement(text);
                    (at, format!("{lines}\n\n"))
                }
            };
            // Nothing else ends or starts exactly there, except a removed line.
            match self.edits.values_mut().find(|edit| edit.range.end == at) {
                Some(edit) => edit.new.push_str(&new),
                None => self.add(at..at, new),
            }
        }
        self.edits
            .into_values()
            .filter(|edit| text[edit.range.clone()] != edit.new)
            .collect()
    }
}

/// Where the first statement after `<?php` and its comments starts.
fn first_statement(text: &str) -> usize {
    let Some(tree) = crate::names::parse(text) else {
        return 0;
    };
    let root = tree.root_node();
    root.named_children(&mut root.walk())
        .find(|node| {
            !matches!(
                node.kind(),
                "php_tag" | "comment" | "text" | "declare_statement"
            )
        })
        .map_or(text.len(), |node| node.start_byte())
}

/// The name in `found`'s place, in full.
fn full(found: &Reference, class: &str) -> String {
    match found.place {
        Place::Text { escaped: true } => class.replace('\\', "\\\\"),
        Place::Text { escaped: false } => class.to_string(),
        _ => format!("\\{class}"),
    }
}

fn change_text(found: &Reference, text: &str, class: &str) -> String {
    let written = &text[found.range.clone()];
    let slashes = &written[..written.len() - written.trim_start_matches('\\').len()];
    format!("{slashes}{}", full(found, class))
}

fn change_user(text: &str, names: &FileNames, old: &str, new: &str) -> Vec<Edit> {
    let mut edits = Edits::default();
    let new_short = split(new).1;
    let old_short = split(old).1;
    let is_rename = !is_same(old_short, new_short);
    let is_taken = is_rename && names.is_taken(new_short);
    // What the file will call it, when it went by its short name.
    let mut local = new_short.to_string();

    let imports: Vec<&Import> = names
        .imports
        .iter()
        .filter(|import| import.kind == ImportKind::Class && is_same(&import.name, old))
        .collect();
    let plain_import = imports.iter().any(|import| import.alias.is_none());
    for import in &imports {
        let keeps_short = import.alias.is_none() && is_taken;
        if keeps_short {
            local = old_short.to_string();
        }
        if import.in_group {
            let (range, is_last) = group_part(text, names, import);
            edits.add(range, String::new());
            let _ = is_last;
            let line = match &import.alias {
                Some(alias) => format!("{new} as {alias}"),
                None if keeps_short => format!("{new} as {old_short}"),
                None => new.to_string(),
            };
            edits.uses.insert(line);
        } else {
            let slash = if text[import.name_range.clone()].starts_with('\\') {
                "\\"
            } else {
                ""
            };
            let alias = if keeps_short {
                format!(" as {old_short}")
            } else {
                String::new()
            };
            edits.add(import.name_range.clone(), format!("{slash}{new}{alias}"));
        }
    }

    let same_namespace = is_same(&names.namespace, split(new).0);
    let needs_import = !plain_import && !same_namespace;
    for found in &names.references {
        if !is_same(&names.resolve(&found.written), old) {
            continue;
        }
        let new_name = match found.place {
            Place::Text { .. } => change_text(found, text, new),
            _ if found.written.contains('\\') => full(found, new),
            _ => match names.import_of(&found.written) {
                Some(import) if import.alias.is_some() => continue,
                Some(_) => local.clone(),
                // By the namespace they shared.
                None if is_taken => format!("\\{new}"),
                None if needs_import => {
                    if found.place == Place::Comment {
                        // An import only for a comment isn't worth it.
                        let has_code = names.references.iter().any(|other| {
                            other.place == Place::Code && is_same(&other.written, &found.written)
                        });
                        if has_code {
                            new_short.to_string()
                        } else {
                            format!("\\{new}")
                        }
                    } else {
                        edits.uses.insert(new.to_string());
                        new_short.to_string()
                    }
                }
                None => new_short.to_string(),
            },
        };
        edits.add(found.range.clone(), new_name);
    }
    edits.finish(text, names)
}

/// The part of `use A\{B, C};` to take away for one of them.
fn group_part(text: &str, names: &FileNames, import: &Import) -> (Range<usize>, bool) {
    let mut others = names
        .imports
        .iter()
        .filter(|other| other.declaration == import.declaration && other.clause != import.clause);
    if others.next().is_none() {
        return (import.declaration.clone(), true);
    }
    let after = &text[import.clause.end..import.declaration.end];
    let spaces = after.len() - after.trim_start().len();
    if after[spaces..].starts_with(',') {
        let rest = &after[spaces + 1..];
        let gap = rest.len() - rest.trim_start().len();
        // The last one may have a comma of its own.
        if !rest.trim_start().starts_with('}') {
            return (
                import.clause.start..import.clause.end + spaces + 1 + gap,
                false,
            );
        }
    }
    let before = text[..import.clause.start].trim_end();
    let start = before.trim_end_matches(',').len();
    (start..import.clause.end, false)
}

fn change_itself(
    text: &str,
    names: &FileNames,
    old: &str,
    new: &str,
    functions: &BTreeSet<String>,
    constants: &BTreeSet<String>,
) -> Vec<Edit> {
    let mut edits = Edits::default();
    let (old_namespace, _) = split(old);
    let (new_namespace, new_short) = split(new);
    let moves = !is_same(old_namespace, new_namespace);
    if let Some(class) = names.classes.first() {
        edits.add(class.name_range.clone(), new_short.to_string());
    }
    match &names.namespace_range {
        Some(range) => edits.add(range.clone(), new_namespace.to_string()),
        None if !new_namespace.is_empty() => {
            let at = first_statement(text);
            edits.add(at..at, format!("namespace {new_namespace};\n\n"));
        }
        None => {}
    }

    for found in &names.references {
        let resolved = names.resolve(&found.written);
        if is_same(&resolved, old) {
            let new_name = match found.place {
                Place::Text { .. } => change_text(found, text, new),
                _ if found.written.contains('\\') => full(found, new),
                _ if names.import_of(&found.written).is_some() => continue,
                _ => new_short.to_string(),
            };
            edits.add(found.range.clone(), new_name);
            continue;
        }
        let is_by_namespace =
            !found.written.starts_with('\\') && names.import_of(&found.written).is_none();
        if !moves || !is_by_namespace {
            continue;
        }
        // It was next to it, and now is far away.
        if found.written.contains('\\') || is_same(&found.written, new_short) {
            edits.add(found.range.clone(), format!("\\{resolved}"));
        } else if names.namespace_range.is_none() && names.imports.is_empty() {
            // The new `namespace` goes where the imports would.
            edits.add(found.range.clone(), format!("\\{resolved}"));
        } else if found.place == Place::Code {
            edits.uses.insert(resolved);
        }
    }
    // Imports of the class by its own file.
    for import in &names.imports {
        if import.kind == ImportKind::Class && is_same(&import.name, old) && !import.in_group {
            edits.add(import.name_range.clone(), new.to_string());
        }
    }
    if moves {
        for (uses, declared, kind) in [
            (&names.calls, functions, ImportKind::Function),
            (&names.constant_uses, constants, ImportKind::Constant),
        ] {
            for found in uses {
                let first = found.written.split('\\').next().unwrap_or_default();
                let is_imported = names.imports.iter().any(|import| {
                    let kind = if found.written.contains('\\') {
                        ImportKind::Class
                    } else {
                        kind
                    };
                    import.kind == kind && is_same(import.local(), first)
                });
                if found.written.starts_with('\\') || is_imported {
                    continue;
                }
                let is_ours = found.written.contains('\\')
                    || declared.contains(&found.written)
                    || (kind == ImportKind::Function
                        && declared.contains(&found.written.to_lowercase()));
                if is_ours {
                    let resolved = names.resolve(&found.written);
                    edits.add(found.range.clone(), format!("\\{resolved}"));
                }
            }
        }
    }
    edits.finish(text, names)
}

#[cfg(test)]
pub(crate) fn read_project(root: &std::path::Path) -> Vec<SourceFile> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let (path, name) = (entry.path(), entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                if !["vendor", "node_modules", ".git"]
                    .iter()
                    .any(|skip| name == *skip)
                {
                    folders.push(path);
                }
            } else if path.extension().is_some_and(|extension| extension == "php")
                && let Ok(text) = std::fs::read_to_string(&path)
            {
                let path = path.strip_prefix(root).unwrap().to_string_lossy();
                found.push(SourceFile {
                    path: path.into_owned(),
                    text,
                });
            }
        }
    }
    found
}

#[cfg(test)]
mod tests;
