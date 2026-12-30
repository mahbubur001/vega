//! Moves a static method or a constant to another class.

use anyhow::{Result, bail};
use collections::BTreeMap;
use tree_sitter::Node;

use crate::{
    Edit, FileChange, Plan, SourceFile,
    index::{Certainty, Index, MemberKind, Receiver, with_comment},
    names::{FileNames, is_reserved, is_same, parse},
};

/// Moves `class::name` to the class `to`, given by its full name.
pub fn plan(
    files: &[SourceFile],
    index: &Index,
    class_name: &str,
    kind: MemberKind,
    name: &str,
    to: &str,
) -> Result<Plan> {
    let to = to.trim().trim_start_matches('\\');
    let (Some(class), Some(member)) = (
        index.class(class_name),
        index.declares(class_name, kind, name),
    ) else {
        bail!("VEGA can't find {class_name}::{name}");
    };
    let Some(target) = index.class(to) else {
        bail!("There is no class {to} in the project");
    };
    if is_same(&target.name, &class.name) {
        bail!("It is in this class already");
    }
    if member.is_shared {
        bail!("{name} is declared together with others");
    }
    if kind == MemberKind::Method && !member.is_static {
        bail!("Only static methods can move");
    }
    if target.is_interface && kind == MemberKind::Method {
        bail!("{to} is an interface");
    }
    if index
        .ancestors(&target.name)
        .iter()
        .any(|above| index.declares(above, kind, name).is_some())
    {
        bail!("{to} has a {name} already");
    }
    let family = index.family(class_name, kind, name);
    if family.len() > 1 {
        bail!("Related classes have a {name} too");
    }
    let (Some(names), Some(target_names)) = (&index.names[class.file], &index.names[target.file])
    else {
        bail!("VEGA can't read these files");
    };
    if names.is_unusual || target_names.is_unusual {
        bail!("One of the files has more than one namespace, or one with braces");
    }

    let mut plan = Plan::default();
    let mut edits: BTreeMap<usize, Vec<Edit>> = BTreeMap::new();
    let text = &files[class.file].text;
    let mut unsure = 0;
    let mut is_used_elsewhere = false;
    let mut inside = Vec::new();
    for (found, certainty) in index.uses_of(&family, kind, name) {
        if certainty == Certainty::Unsure {
            unsure += 1;
            continue;
        }
        let theirs = &files[found.file].text;
        let is_own = found.file == class.file && class.range.contains(&found.range.start);
        is_used_elsewhere |= !is_own;
        let written = &theirs[found.range.start..found.name_range.start];
        let in_target = found.file == target.file && target.range.contains(&found.range.start);
        let edit = if found.is_callback {
            // `[ self::class, 'name' ]`, `'A::name'`: the part before the name.
            let code = &theirs[found.range.clone()];
            let class_code = if code.starts_with(['\'', '"']) {
                let slashes = if code.contains("\\\\") { "\\\\" } else { "\\" };
                let end = found.name_range.start - "::".len();
                Edit {
                    range: found.range.start + 1..end,
                    new: target.name.replace('\\', slashes),
                }
            } else {
                let Some(first) = first_element(theirs, found.range.clone()) else {
                    continue;
                };
                Edit {
                    range: first,
                    new: format!("\\{}::class", target.name),
                }
            };
            class_code
        } else if written.ends_with("::") {
            Edit {
                range: found.range.start..found.name_range.start,
                new: if in_target {
                    "self::".into()
                } else {
                    format!("{}::", name_in(index, found.file, &target.name))
                },
            }
        } else {
            // `$this->name()` for a static one.
            Edit {
                range: found.range.start..found.name_range.start,
                new: format!("{}::", name_in(index, found.file, &target.name)),
            }
        };
        if found.file == class.file && member.range.contains(&found.range.start) {
            // Itself: it stays in the same class.
            inside.push(Edit {
                range: edit.range,
                new: if found.is_callback {
                    "self::class".into()
                } else {
                    "self::".into()
                },
            });
        } else {
            edits.entry(found.file).or_default().push(edit);
        }
    }
    if unsure > 0 {
        plan.warnings.push(format!(
            "{unsure} other uses of a {name} stay as they are, because VEGA can't tell the class"
        ));
    }
    if !member.is_private {
        plan.warnings
            .push("Code outside of the project may use it by its old class".into());
    }

    inside.extend(changes_inside(
        text,
        names,
        class_name,
        member.range.clone(),
        &inside,
    ));
    inside.sort_by_key(|edit| edit.range.start);
    for found in &index.member_uses {
        let is_inside = found.file == class.file && member.range.contains(&found.range.start);
        let Receiver::Class(on) = &found.receiver else {
            continue;
        };
        if is_inside
            && !(found.kind == kind && found.name == name)
            && index
                .declares(on, found.kind, &found.name)
                .is_some_and(|other| other.is_private)
        {
            bail!(
                "{name} uses {}, which is private: make that one public first",
                found.name
            );
        }
    }

    let whole = with_comment(text, &member.range);
    let shifted: Vec<Edit> = inside
        .iter()
        .map(|edit| Edit {
            range: edit.range.start - whole.start..edit.range.end - whole.start,
            new: edit.new.clone(),
        })
        .collect();
    let mut code = crate::apply(&text[whole.clone()], &shifted);
    if member.is_private {
        // Its old class still has to reach it.
        let has_uses = edits.values().any(|edits| !edits.is_empty()) || is_used_elsewhere;
        if has_uses && let Some(at) = code.to_lowercase().find("private") {
            code.replace_range(at..at + "private".len(), "public");
        }
    }
    let body = code.trim_matches('\n').trim_end();
    let target_text = &files[target.file].text;
    let end = target.body.end - 1;
    let before = target_text[..end].trim_end();
    let is_empty = before.ends_with('{');
    let gap = if is_empty { "\n" } else { "\n\n" };
    edits.entry(target.file).or_default().push(Edit {
        range: before.len()..end,
        new: format!("{gap}{body}\n"),
    });
    edits.entry(class.file).or_default().push(Edit {
        range: whole,
        new: String::new(),
    });
    for (file, mut list) in edits {
        list.sort_by_key(|edit| (edit.range.start, edit.range.end));
        plan.changes.push(FileChange {
            path: files[file].path.clone(),
            edits: list,
        });
    }
    plan.changes.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(plan)
}

/// What a file calls a class: its import, its namespace, or the full name.
fn name_in(index: &Index, file: usize, class: &str) -> String {
    let full = format!("\\{class}");
    let Some(names) = &index.names[file] else {
        return full;
    };
    if let Some(import) = names.imports.iter().find(|import| {
        import.kind == crate::names::ImportKind::Class && is_same(&import.name, class)
    }) {
        return import.local().to_string();
    }
    let short = crate::names::split(class).1;
    if is_same(&names.resolve(short), class) {
        short.to_string()
    } else {
        full
    }
}

fn first_element(text: &str, range: std::ops::Range<usize>) -> Option<std::ops::Range<usize>> {
    let tree = parse(text)?;
    let array = tree
        .root_node()
        .descendant_for_byte_range(range.start, range.end)?;
    Some(array.named_child(0)?.byte_range())
}

/// Names inside of the member that mean something else in another class.
fn changes_inside(
    text: &str,
    names: &FileNames,
    class: &str,
    range: std::ops::Range<usize>,
    done: &[Edit],
) -> Vec<Edit> {
    let mut found = Vec::new();
    let Some(tree) = parse(text) else {
        return found;
    };
    let is_done = |node: Node| {
        done.iter()
            .any(|edit| edit.range.start <= node.start_byte() && node.end_byte() <= edit.range.end)
    };
    for reference in &names.references {
        let is_inside = range.contains(&reference.range.start);
        let is_full = reference.written.starts_with('\\');
        let is_covered = done
            .iter()
            .any(|edit| edit.range.contains(&reference.range.start));
        if is_inside && !is_full && !is_covered && reference.place != crate::names::Place::Comment {
            found.push(Edit {
                range: reference.range.clone(),
                new: format!("\\{}", names.resolve(&reference.written)),
            });
        }
    }
    let mut nodes = vec![tree.root_node()];
    while let Some(node) = nodes.pop() {
        if node.end_byte() <= range.start || node.start_byte() >= range.end {
            continue;
        }
        let is_class_word = matches!(node.kind(), "relative_scope" | "name")
            && ["self", "static"]
                .iter()
                .any(|word| is_same(word, &text[node.byte_range()]))
            && is_reserved(&text[node.byte_range()]);
        if is_class_word && range.contains(&node.start_byte()) && !is_done(node) {
            found.push(Edit {
                range: node.byte_range(),
                new: format!("\\{class}"),
            });
            continue;
        }
        nodes.extend(node.children(&mut node.walk()));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply;

    fn files() -> Vec<SourceFile> {
        [
            (
                "A.php",
                "<?php\nnamespace N;\nuse M\\Tool;\n\nclass A {\n\tconst X = 'x';\n\tprivate static $p = 1;\n\n\t/** Makes. */\n\tprivate static function make( ?Tool $t = null ): string { return self::X . self::help() . ( $t ? self::make() : 'n' ) . Near::class; }\n\n\tpublic static function help() { return 'h'; }\n\n\tpublic static function go() { return self::make( new Tool ) . static::help() . json_encode( array_map( [ self::class, 'help' ], [ 1 ] ) ); }\n}\n",
            ),
            ("Near.php", "<?php\nnamespace N;\nclass Near {}\n"),
            ("Tool.php", "<?php\nnamespace M;\n\nclass Tool {\n\tpublic $a;\n}\n"),
            (
                "use.php",
                "<?php\nnamespace U;\nuse N\\A;\nuse M\\Tool;\nfunction run() { return [ A::go(), A::help(), call_user_func( 'N\\A::help' ), \\N\\A::X, ( new Tool )->a ]; }\n",
            ),
        ]
        .into_iter()
        .map(|(path, text)| SourceFile {
            path: path.into(),
            text: text.into(),
        })
        .collect()
    }

    fn done(files: &[SourceFile], plan: &Plan) -> Vec<String> {
        files
            .iter()
            .map(|file| {
                let change = plan.changes.iter().find(|change| change.path == file.path);
                let text =
                    change.map_or(file.text.clone(), |change| apply(&file.text, &change.edits));
                assert!(!parse(&text).unwrap().root_node().has_error(), "{text}");
                text
            })
            .collect()
    }

    #[test]
    fn moves_a_static_method() {
        let files = files();
        let index = Index::new(&files);
        let plan = plan(
            &files,
            &index,
            "N\\A",
            MemberKind::Method,
            "make",
            "M\\Tool",
        )
        .unwrap();
        let after = done(&files, &plan);
        assert_eq!(
            after[2],
            "<?php\nnamespace M;\n\nclass Tool {\n\tpublic $a;\n\n\t/** Makes. */\n\tpublic static function make( ?\\M\\Tool $t = null ): string { return \\N\\A::X . \\N\\A::help() . ( $t ? self::make() : 'n' ) . \\N\\Near::class; }\n}\n",
        );
        assert!(after[0].contains("return Tool::make( new Tool )"));
        assert!(!after[0].contains("Makes."));
        let error = |name, to| {
            super::plan(&files, &index, "N\\A", MemberKind::Method, name, to)
                .unwrap_err()
                .to_string()
        };
        assert!(error("make", "M\\None").contains("no class"));
        assert!(error("make", "N\\A").contains("already"));
    }

    /// `cargo test -p php_refactor moved_members -- --ignored`
    #[test]
    #[ignore = "needs PHP"]
    #[allow(clippy::disallowed_methods)]
    fn moved_members_run_the_same_in_php() {
        let files = files();
        let index = Index::new(&files);
        let run = |texts: &[String]| {
            let code: String = texts
                .iter()
                .map(|text| {
                    let text = text.trim_start_matches("<?php\n");
                    let (namespace, rest) = text.split_once(";\n").unwrap();
                    format!("{namespace} {{ {rest} }}\n")
                })
                .collect();
            let output = std::process::Command::new("php")
                .args([
                    "-r",
                    &format!("{code} namespace {{ echo json_encode( \\U\\run() ); }}"),
                ])
                .output()
                .unwrap();
            String::from_utf8_lossy(&output.stdout).into_owned()
                + &String::from_utf8_lossy(&output.stderr)
        };
        let before = run(&done(&files, &Plan::default()));
        assert!(before.starts_with('['), "{before}");
        for (kind, name) in [
            (MemberKind::Method, "make"),
            (MemberKind::Method, "help"),
            (MemberKind::Method, "go"),
            (MemberKind::Constant, "X"),
        ] {
            for to in ["M\\Tool", "N\\Near"] {
                let plan = match plan(&files, &index, "N\\A", kind, name, to) {
                    Err(error) if name == "go" => {
                        assert!(error.to_string().contains("make, which is private"));
                        continue;
                    }
                    plan => plan.unwrap(),
                };
                let after = done(&files, &plan);
                assert_eq!(run(&after), before, "{name} to {to}\n{}", after.join("\n"));
            }
        }
    }
}
