//! Deletes something only when nothing uses it.

use anyhow::{Result, bail};

use crate::{
    Edit, FileChange, Plan, SourceFile, Spot,
    index::{Certainty, Index, MemberKind, with_comment},
    names::{is_same, split},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Class(String),
    Function(String),
    Member(String, MemberKind, String),
}

pub fn plan(files: &[SourceFile], index: &Index, target: &Target) -> Result<Plan> {
    match target {
        Target::Class(name) => class(files, index, name),
        Target::Function(name) => function(files, index, name),
        Target::Member(class, kind, name) => member(files, index, class, *kind, name),
    }
}

fn spot(files: &[SourceFile], file: usize, offset: usize) -> Spot {
    Spot::new(&files[file].path, &files[file].text, offset)
}

fn class(files: &[SourceFile], index: &Index, name: &str) -> Result<Plan> {
    let Some(class) = index.class(name) else {
        bail!("VEGA can't find {name}");
    };
    let mut plan = Plan::default();
    for (ix, names) in index.names.iter().enumerate() {
        let Some(names) = names else {
            continue;
        };
        let is_inside = |at: usize| ix == class.file && class.range.contains(&at);
        for import in &names.imports {
            if is_same(&import.name, &class.name) {
                plan.blockers.push(spot(files, ix, import.clause.start));
            }
        }
        for found in &names.references {
            if found.place != crate::names::Place::Comment
                && !is_inside(found.range.start)
                && is_same(&names.resolve(&found.written), &class.name)
            {
                plan.blockers.push(spot(files, ix, found.range.start));
            }
        }
    }
    plan.blockers.dedup();
    let short = split(name).1;
    let mentions = files
        .iter()
        .enumerate()
        .filter(|(ix, file)| {
            *ix != class.file
                && file.text.contains(short)
                && !plan
                    .blockers
                    .iter()
                    .any(|blocker| blocker.path == file.path)
                && file
                    .text
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .any(|word| word == short)
        })
        .count();
    if mentions > 0 {
        plan.warnings.push(format!(
            "The word {short} is in {mentions} other files, which seem to mean something else"
        ));
    }
    let names = index.names[class.file].as_ref();
    let is_alone = names.is_some_and(|names| {
        names.classes.len() == 1 && names.functions.is_empty() && names.constants.is_empty()
    });
    let file = &files[class.file];
    if is_alone {
        plan.deleted_file = Some(file.path.clone());
    } else {
        plan.changes.push(removal(file, &class.range));
    }
    Ok(plan)
}

fn removal(file: &SourceFile, range: &std::ops::Range<usize>) -> FileChange {
    FileChange {
        path: file.path.clone(),
        edits: vec![Edit {
            range: with_comment(&file.text, range),
            new: String::new(),
        }],
    }
}

fn function(files: &[SourceFile], index: &Index, name: &str) -> Result<Plan> {
    let Some(function) = index
        .functions
        .iter()
        .find(|function| is_same(&function.name, name))
    else {
        bail!("VEGA can't find {name}");
    };
    let mut plan = Plan::default();
    let (namespace, short) = split(name);
    for found in &index.function_uses {
        let same_namespace = index.names[found.file]
            .as_ref()
            .is_some_and(|names| is_same(&names.namespace, namespace));
        let is_it = is_same(&found.name, name)
            || (same_namespace && !found.is_callback && is_same(&found.name, short));
        let is_inside =
            found.file == function.file && function.range.contains(&found.name_range.start);
        if is_it && !is_inside {
            plan.blockers
                .push(spot(files, found.file, found.name_range.start));
        }
    }
    for (ix, names) in index.names.iter().enumerate() {
        for import in names.iter().flat_map(|names| &names.imports) {
            if import.kind == crate::names::ImportKind::Function && is_same(&import.name, name) {
                plan.blockers.push(spot(files, ix, import.clause.start));
            }
        }
    }
    plan.changes
        .push(removal(&files[function.file], &function.range));
    Ok(plan)
}

fn member(
    files: &[SourceFile],
    index: &Index,
    class_name: &str,
    kind: MemberKind,
    name: &str,
) -> Result<Plan> {
    let (Some(class), Some(member)) = (
        index.class(class_name),
        index.declares(class_name, kind, name),
    ) else {
        bail!("VEGA can't find {class_name}::{name}");
    };
    if member.is_shared {
        bail!("{name} is declared together with others: remove it by hand");
    }
    if kind == MemberKind::Method && name.starts_with("__") {
        bail!("PHP itself calls {name}");
    }
    let family = index.family(class_name, kind, name);
    let mut plan = Plan::default();
    if !member.is_private {
        for above in index.ancestors(class_name).iter().skip(1) {
            if index.declares(above, kind, name).is_some() {
                let what = match index.class(above) {
                    Some(above) if above.is_interface => "needs it",
                    _ => "has it too, and its uses would mean that one",
                };
                plan.warnings.push(format!("{above} {what}"));
            }
        }
        if index.has_unknown_ancestor(class_name) {
            plan.warnings.push(format!(
                "{} extends or implements something outside of the project, which may call it",
                split(class_name).1
            ));
        }
    }
    let mut unsure = Vec::new();
    for (found, certainty) in index.uses_of(&family, kind, name) {
        let is_inside = found.file == class.file && member.range.contains(&found.range.start);
        if is_inside {
            continue;
        }
        let spot = spot(files, found.file, found.name_range.start);
        match certainty {
            Certainty::Sure => plan.blockers.push(spot),
            Certainty::Unsure => unsure.push(spot),
        }
    }
    // With no other class it could mean, it means this one.
    if index.is_only_family(&family, kind, name) {
        plan.blockers.append(&mut unsure);
    }
    if !unsure.is_empty() {
        plan.warnings.push(format!(
            "{} other places use a {name} of a class VEGA can't tell, first in {}:{}",
            unsure.len(),
            unsure[0].path,
            unsure[0].line
        ));
    }
    plan.changes
        .push(removal(&files[class.file], &member.range));
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply;

    fn files(list: &[(&str, &str)]) -> Vec<SourceFile> {
        list.iter()
            .map(|(path, text)| SourceFile {
                path: path.to_string(),
                text: format!("<?php\n{text}"),
            })
            .collect()
    }

    fn method(files: &[SourceFile], class: &str, name: &str) -> Plan {
        let index = Index::new(files);
        let target = Target::Member(class.into(), MemberKind::Method, name.into());
        plan(files, &index, &target).unwrap()
    }

    fn blockers(plan: &Plan) -> Vec<&str> {
        plan.blockers
            .iter()
            .map(|spot| spot.text.as_str())
            .collect()
    }

    #[test]
    fn deletes_an_unused_method() {
        let files = files(&[(
            "A.php",
            "class A {\n\tfunction a() {}\n\n\t/** Says b. */\n\tfunction b() { $this->b(); }\n\n\tfunction c() {}\n}\nclass B { function b() {} function d() { $this->b(); } }\n",
        )]);
        let plan = method(&files, "A", "b");
        assert_eq!(blockers(&plan), [] as [&str; 0]);
        assert_eq!(
            apply(&files[0].text, &plan.changes[0].edits),
            "<?php\nclass A {\n\tfunction a() {}\n\n\tfunction c() {}\n}\nclass B { function b() {} function d() { $this->b(); } }\n"
        );
    }

    #[test]
    fn finds_uses_of_methods() {
        let uses = [
            "class C extends A { function x() { parent::go(); } }",
            "class C extends A { function x() { $this->go(); } }",
            "function f( A $a ) { $a->go(); }",
            "function f() { $a = new A; $a->go(); }",
            "add_action( 'init', [ new A, 'go' ] );",
            "add_action( 'init', array( A::class, 'go' ) );",
            "add_action( 'init', 'A::go' );",
            "class C { private ?A $a; function x() { $this->a?->go(); } }",
            // Only one class has it.
            "$b->go();",
        ];
        for line in uses {
            let files = files(&[
                ("A.php", "class A {\n\tfunction go() {}\n}\n"),
                ("b.php", line),
            ]);
            assert_eq!(blockers(&method(&files, "A", "go")), [line]);
        }
        let other = "class Z { function go() {} }\n";
        for line in [
            "$b->go();",
            "function f( A $a ) { $a = foo(); $a->go(); }",
            "function f() { foreach ( $x as $a ) { $a->go(); } }",
        ] {
            let files = files(&[
                ("A.php", "class A {\n\tfunction go() {}\n}\n"),
                ("b.php", &format!("{other}{line}")),
            ]);
            let plan = method(&files, "A", "go");
            assert_eq!(blockers(&plan), [] as [&str; 0], "{line}");
            assert_eq!(plan.warnings.len(), 1, "{line}");
        }
        let files = files(&[
            ("A.php", "class A {\n\tfunction go() {}\n}\n"),
            (
                "b.php",
                &format!("{other}Z::go(); ( new Z )->go(); $a->going();"),
            ),
        ]);
        let plan = method(&files, "A", "go");
        assert!(plan.blockers.is_empty() && plan.warnings.is_empty());
    }

    #[test]
    fn deletes_classes_and_functions() {
        let files = files(&[
            (
                "A.php",
                "namespace N;\nclass A { function x() { return new A; } }\n",
            ),
            ("B.php", "namespace N;\nclass B {}\nfunction help() {}\n"),
            ("C.php", "namespace M;\nuse N\\B;\nuse function N\\help;\n"),
        ]);
        let index = Index::new(&files);
        let done = plan(&files, &index, &Target::Class("N\\A".into())).unwrap();
        assert_eq!(done.deleted_file.as_deref(), Some("A.php"));
        assert!(done.blockers.is_empty());
        let used = plan(&files, &index, &Target::Class("N\\B".into())).unwrap();
        assert_eq!(blockers(&used), ["use N\\B;"]);
        let used = plan(&files, &index, &Target::Function("N\\help".into())).unwrap();
        assert_eq!(blockers(&used), ["use function N\\help;"]);
    }

    #[test]
    fn warns_about_what_is_above() {
        let files = files(&[
            (
                "A.php",
                "interface I { function go(); }\nclass A implements I {\n\tfunction go() {}\n\tfunction on() {}\n}\n",
            ),
            (
                "B.php",
                "class B extends \\WP_Widget {\n\tfunction widget() {}\n}\n",
            ),
        ]);
        assert_eq!(method(&files, "A", "go").warnings, ["I needs it"]);
        assert!(method(&files, "A", "on").warnings.is_empty());
        assert!(method(&files, "B", "widget").warnings[0].contains("outside of the project"));
    }
}
