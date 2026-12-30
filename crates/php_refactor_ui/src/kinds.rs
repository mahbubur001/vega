//! What is offered where, and what each refactoring asks for.

use std::sync::{Arc, OnceLock};

use anyhow::Result;
use php_refactor::{
    Plan, SourceFile, change_signature,
    index::{Class, Function, Index, Member, MemberKind},
    inline, move_class, move_member, safe_delete,
};

pub struct Field {
    pub label: &'static str,
    pub initial: String,
}

/// The files of the project, and what else a refactoring may need.
pub struct ProjectFiles {
    pub files: Vec<SourceFile>,
    pub composer_json: Option<String>,
    /// Reading all files takes a moment, so it is done once.
    pub index: OnceLock<Index>,
}

impl ProjectFiles {
    fn index(&self) -> &Index {
        self.index.get_or_init(|| Index::new(&self.files))
    }
}

pub trait Refactoring: Send + Sync {
    fn title(&self) -> String;
    fn fields(&self) -> Vec<Field>;
    fn plan(&self, project: &ProjectFiles, values: &[String]) -> Result<Plan>;
}

/// What the name at the cursor declares.
enum Found {
    Class(Class),
    Function(Function),
    Member(String, Member),
    Variable(String),
}

fn find(text: &str, offset: usize) -> Option<(Found, Index)> {
    let files = [SourceFile {
        path: String::new(),
        text: text.to_string(),
    }];
    let index = Index::new(&files);
    if index.names.first()?.as_ref()?.is_unusual {
        return None;
    }
    let is_here = |range: &std::ops::Range<usize>| range.start <= offset && offset <= range.end;
    for class in &index.classes {
        if is_here(&class.name_range) {
            return Some((Found::Class(class.clone()), index));
        }
        if let Some(member) = class
            .members
            .iter()
            .find(|member| is_here(&member.name_range))
        {
            let found = Found::Member(class.name.clone(), member.clone());
            return Some((found, index));
        }
    }
    if let Some(function) = index
        .functions
        .iter()
        .find(|function| is_here(&function.name_range))
    {
        return Some((Found::Function(function.clone()), index));
    }
    let name = inline::variable_at(text, offset)?;
    // Whether it can be done is quick to find out, as it is all in one file.
    inline::variable(&files[0], offset).ok()?;
    Some((Found::Variable(name), index))
}

/// The id and title of each refactoring for the code at `offset`.
pub fn offers(text: &str, offset: usize) -> Vec<(&'static str, String)> {
    let mut offers = Vec::new();
    let Some((found, _)) = find(text, offset) else {
        return offers;
    };
    let mut add = |id, title: &str| offers.push((id, title.to_string()));
    match found {
        Found::Class(_) => {
            add("move_class", "Move or rename class…");
            add("safe_delete", "Safe delete…");
        }
        Found::Function(_) => {
            add("change_signature", "Change signature…");
            add("inline", "Inline function…");
            add("safe_delete", "Safe delete…");
        }
        Found::Member(_, member) => {
            let is_magic = member.name.starts_with("__");
            match member.kind {
                MemberKind::Method => {
                    add("change_signature", "Change signature…");
                    if !is_magic && member.body.is_some() {
                        add("inline", "Inline method…");
                    }
                    if member.is_static && !is_magic {
                        add("move_member", "Move to another class…");
                    }
                }
                MemberKind::Constant if !member.is_shared => {
                    add("inline", "Inline constant…");
                    add("move_member", "Move to another class…");
                }
                _ => {}
            }
            if !is_magic && !member.is_shared {
                add("safe_delete", "Safe delete…");
            }
        }
        Found::Variable(name) => add("inline", &format!("Inline {name}…")),
    }
    offers
}

pub fn create(id: &str, text: &str, path: &str, offset: usize) -> Option<Arc<dyn Refactoring>> {
    let (found, _) = find(text, offset)?;
    Some(match (id, found) {
        ("move_class", Found::Class(class)) => Arc::new(MoveClass {
            path: path.to_string(),
            name: class.name,
        }),
        ("safe_delete", found) => Arc::new(SafeDelete(match found {
            Found::Class(class) => safe_delete::Target::Class(class.name),
            Found::Function(function) => safe_delete::Target::Function(function.name),
            Found::Member(class, member) => {
                safe_delete::Target::Member(class, member.kind, member.name)
            }
            Found::Variable(_) => return None,
        })),
        ("change_signature", found) => {
            let (target, parentheses) = match found {
                Found::Function(function) => (
                    change_signature::Target::Function(function.name),
                    function.parameters,
                ),
                Found::Member(class, member) => (
                    change_signature::Target::Method(class, member.name),
                    member.parameters?,
                ),
                _ => return None,
            };
            Arc::new(ChangeSignature {
                parameters: change_signature::parameters_of(text, &parentheses)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
                target,
            })
        }
        ("inline", found) => Arc::new(match found {
            Found::Function(function) => Inline::Function(inline::Callee::Function(function.name)),
            Found::Member(class, member) if member.kind == MemberKind::Constant => {
                Inline::Constant(class, member.name)
            }
            Found::Member(class, member) => {
                Inline::Function(inline::Callee::Method(class, member.name))
            }
            Found::Variable(name) => Inline::Variable {
                path: path.to_string(),
                offset,
                name,
            },
            Found::Class(_) => return None,
        }),
        ("move_member", Found::Member(class, member)) => Arc::new(MoveMember {
            class,
            kind: member.kind,
            name: member.name,
        }),
        _ => return None,
    })
}

fn value(values: &[String], ix: usize) -> &str {
    values.get(ix).map(|value| value.trim()).unwrap_or_default()
}

struct MoveClass {
    path: String,
    name: String,
}

impl Refactoring for MoveClass {
    fn title(&self) -> String {
        "Move or Rename Class".into()
    }

    fn fields(&self) -> Vec<Field> {
        vec![Field {
            label: "Namespace and name",
            initial: self.name.clone(),
        }]
    }

    fn plan(&self, project: &ProjectFiles, values: &[String]) -> Result<Plan> {
        let map = project
            .composer_json
            .as_deref()
            .map(move_class::read_psr4)
            .unwrap_or_default();
        move_class::plan(&project.files, &self.path, value(values, 0), &map)
    }
}

struct SafeDelete(safe_delete::Target);

impl Refactoring for SafeDelete {
    fn title(&self) -> String {
        let name = match &self.0 {
            safe_delete::Target::Class(name) | safe_delete::Target::Function(name) => name,
            safe_delete::Target::Member(_, _, name) => name,
        };
        format!("Safe Delete “{name}”")
    }

    fn fields(&self) -> Vec<Field> {
        Vec::new()
    }

    fn plan(&self, project: &ProjectFiles, _: &[String]) -> Result<Plan> {
        safe_delete::plan(&project.files, project.index(), &self.0)
    }
}

struct ChangeSignature {
    target: change_signature::Target,
    parameters: String,
}

impl Refactoring for ChangeSignature {
    fn title(&self) -> String {
        "Change Signature".into()
    }

    fn fields(&self) -> Vec<Field> {
        vec![
            Field {
                label: "Parameters",
                initial: self.parameters.clone(),
            },
            Field {
                label: "Value for a new parameter without a default, in calls",
                initial: "null".into(),
            },
        ]
    }

    fn plan(&self, project: &ProjectFiles, values: &[String]) -> Result<Plan> {
        change_signature::plan(
            &project.files,
            project.index(),
            &self.target,
            value(values, 0),
            value(values, 1),
        )
    }
}

enum Inline {
    Variable {
        path: String,
        offset: usize,
        name: String,
    },
    Constant(String, String),
    Function(inline::Callee),
}

impl Refactoring for Inline {
    fn title(&self) -> String {
        let name = match self {
            Self::Variable { name, .. } | Self::Constant(_, name) => name,
            Self::Function(inline::Callee::Function(name) | inline::Callee::Method(_, name)) => {
                name
            }
        };
        format!("Inline “{name}”")
    }

    fn fields(&self) -> Vec<Field> {
        Vec::new()
    }

    fn plan(&self, project: &ProjectFiles, _: &[String]) -> Result<Plan> {
        match self {
            Self::Variable { path, offset, .. } => {
                let Some(file) = project.files.iter().find(|file| file.path == *path) else {
                    anyhow::bail!("{path} isn't in the project");
                };
                inline::variable(file, *offset)
            }
            Self::Constant(class, name) => {
                inline::constant(&project.files, project.index(), class, name)
            }
            Self::Function(callee) => inline::function(&project.files, project.index(), callee),
        }
    }
}

struct MoveMember {
    class: String,
    kind: MemberKind,
    name: String,
}

impl Refactoring for MoveMember {
    fn title(&self) -> String {
        format!("Move “{}” to Another Class", self.name)
    }

    fn fields(&self) -> Vec<Field> {
        vec![Field {
            label: "To class, with its namespace",
            initial: self.class.clone(),
        }]
    }

    fn plan(&self, project: &ProjectFiles, values: &[String]) -> Result<Plan> {
        move_member::plan(
            &project.files,
            project.index(),
            &self.class,
            self.kind,
            &self.name,
            value(values, 0),
        )
    }
}
