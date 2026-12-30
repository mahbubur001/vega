//! What is offered where, and what each refactoring asks for.

use anyhow::Result;
use php_refactor::{
    Plan, SourceFile,
    move_class::{self, read_psr4},
    names::{FileNames, join},
};

pub struct Field {
    pub label: &'static str,
    pub initial: String,
}

/// The files of the project, and what else a refactoring may need.
pub struct ProjectFiles {
    pub files: Vec<SourceFile>,
    pub composer_json: Option<String>,
}

pub trait Refactoring: Send + Sync {
    fn title(&self) -> String;
    fn fields(&self) -> Vec<Field>;
    fn plan(&self, project: &ProjectFiles, values: &[String]) -> Result<Plan>;
}

/// The id and title of each refactoring for the code at `offset`.
pub fn offers(text: &str, offset: usize) -> Vec<(&'static str, String)> {
    let mut found = Vec::new();
    if let Some(names) = FileNames::read(text)
        && names
            .classes
            .iter()
            .any(|class| class.name_range.start <= offset && offset <= class.name_range.end)
    {
        found.push(("move_class", "Move or rename class…".to_string()));
    }
    found
}

pub fn create(
    id: &str,
    text: &str,
    path: &str,
    offset: usize,
) -> Option<std::sync::Arc<dyn Refactoring>> {
    let names = FileNames::read(text)?;
    match id {
        "move_class" => {
            let class = names
                .classes
                .iter()
                .find(|class| class.name_range.start <= offset && offset <= class.name_range.end)?;
            Some(std::sync::Arc::new(MoveClass {
                path: path.to_string(),
                name: join(&names.namespace, &class.name),
            }))
        }
        _ => None,
    }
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
            .map(read_psr4)
            .unwrap_or_default();
        let name = values.first().map(String::as_str).unwrap_or_default();
        move_class::plan(&project.files, &self.path, name.trim(), &map)
    }
}
