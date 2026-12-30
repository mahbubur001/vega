//! Which class a name in a PHP file means.

use std::ops::Range;

use tree_sitter::{Node, Tree};

pub fn parse(text: &str) -> Option<Tree> {
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_php::LANGUAGE_PHP.into())
        .ok()?;
    parser.parse(text, None)
}

/// `A\B\C` as `A\B` and `C`.
pub fn split(name: &str) -> (&str, &str) {
    name.rsplit_once('\\').unwrap_or(("", name))
}

pub fn join(namespace: &str, name: &str) -> String {
    if namespace.is_empty() {
        name.to_string()
    } else {
        format!("{namespace}\\{name}")
    }
}

/// PHP doesn't care about the case of class names.
pub fn is_same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportKind {
    Class,
    Function,
    Constant,
}

#[derive(Clone, Debug)]
pub struct Import {
    pub kind: ImportKind,
    /// Without a `\` in front.
    pub name: String,
    pub alias: Option<String>,
    /// The name as written; in a group, without the group's part.
    pub name_range: Range<usize>,
    pub clause: Range<usize>,
    pub declaration: Range<usize>,
    pub in_group: bool,
}

impl Import {
    /// What the file calls it.
    pub fn local(&self) -> &str {
        self.alias.as_deref().unwrap_or(split(&self.name).1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Code,
    Comment,
    /// The whole string is a class name, or one with `::` after it.
    Text {
        escaped: bool,
    },
}

/// A place where a class is named, other than an import.
#[derive(Clone, Debug)]
pub struct Reference {
    pub range: Range<usize>,
    pub written: String,
    pub place: Place,
}

#[derive(Debug)]
pub struct Declaration {
    pub name: String,
    pub name_range: Range<usize>,
    pub range: Range<usize>,
}

/// What one file declares, imports and names.
#[derive(Debug)]
pub struct FileNames {
    pub namespace: String,
    pub namespace_range: Option<Range<usize>>,
    /// Where the whole `namespace …;` ends.
    pub namespace_end: Option<usize>,
    /// More than one namespace, or one with braces.
    pub is_unusual: bool,
    pub has_errors: bool,
    pub imports: Vec<Import>,
    pub classes: Vec<Declaration>,
    /// Functions and constants outside of classes.
    pub functions: Vec<String>,
    pub constants: Vec<String>,
    pub references: Vec<Reference>,
    /// Calls of functions, and constants, by name.
    pub calls: Vec<Reference>,
    pub constant_uses: Vec<Reference>,
}

impl FileNames {
    pub fn read(text: &str) -> Option<Self> {
        let tree = parse(text)?;
        let mut names = Self {
            namespace: String::new(),
            namespace_range: None,
            namespace_end: None,
            is_unusual: false,
            has_errors: tree.root_node().has_error(),
            imports: Vec::new(),
            classes: Vec::new(),
            functions: Vec::new(),
            constants: Vec::new(),
            references: Vec::new(),
            calls: Vec::new(),
            constant_uses: Vec::new(),
        };
        let mut nodes = vec![tree.root_node()];
        while let Some(node) = nodes.pop() {
            if names.visit(node, text) {
                nodes.extend(node.children(&mut node.walk()));
            }
        }
        names.references.sort_by_key(|found| found.range.start);
        names.imports.sort_by_key(|found| found.clause.start);
        Some(names)
    }

    /// Whether to go on with what is inside `node`.
    fn visit(&mut self, node: Node, text: &str) -> bool {
        let code = |node: Node| text[node.byte_range()].to_string();
        match node.kind() {
            "namespace_definition" => {
                self.is_unusual |=
                    self.namespace_end.is_some() || node.child_by_field_name("body").is_some();
                self.namespace_end = Some(node.end_byte());
                if let Some(name) = node.child_by_field_name("name") {
                    self.namespace = code(name);
                    self.namespace_range = Some(name.byte_range());
                }
            }
            "namespace_use_declaration" => {
                self.read_imports(node, text);
                return false;
            }
            "class_declaration"
            | "interface_declaration"
            | "trait_declaration"
            | "enum_declaration" => {
                if let Some(name) = node.child_by_field_name("name") {
                    self.classes.push(Declaration {
                        name: code(name),
                        name_range: name.byte_range(),
                        range: node.byte_range(),
                    });
                }
            }
            "function_definition" => {
                if let Some(name) = node.child_by_field_name("name") {
                    self.functions.push(code(name));
                }
            }
            "const_element" => {
                let is_top = node
                    .parent()
                    .and_then(|declaration| declaration.parent())
                    .is_some_and(|parent| {
                        matches!(parent.kind(), "program" | "compound_statement")
                    });
                if is_top && let Some(name) = node.named_child(0) {
                    self.constants.push(code(name));
                }
            }
            "comment" => {
                self.read_comment(node, text);
                return false;
            }
            "string" | "encapsed_string" => {
                self.read_string(node, text);
                return node.kind() == "encapsed_string";
            }
            "name" | "qualified_name" | "relative_name" => {
                let found = Reference {
                    range: node.byte_range(),
                    written: code(node),
                    place: Place::Code,
                };
                match role(node) {
                    Role::Class => {
                        if !is_reserved(&found.written) {
                            self.references.push(found)
                        }
                    }
                    Role::Function => self.calls.push(found),
                    Role::Constant => self.constant_uses.push(found),
                    Role::Other => {}
                }
                return false;
            }
            _ => {}
        }
        true
    }

    fn read_imports(&mut self, declaration: Node, text: &str) {
        let kind = |node: Node| {
            node.children(&mut node.walk())
                .find_map(|child| match child.kind() {
                    "function" => Some(ImportKind::Function),
                    "const" => Some(ImportKind::Constant),
                    _ => None,
                })
        };
        let all = kind(declaration);
        let group = declaration.child_by_field_name("body");
        let prefix = group
            .and_then(|_| {
                declaration
                    .named_children(&mut declaration.walk())
                    .find(|child| child.kind() == "namespace_name")
            })
            .map(|prefix| text[prefix.byte_range()].to_string());
        let holder = group.unwrap_or(declaration);
        for clause in holder.named_children(&mut holder.walk()) {
            if clause.kind() != "namespace_use_clause" {
                continue;
            }
            let Some(name) = clause
                .named_children(&mut clause.walk())
                .find(|child| matches!(child.kind(), "name" | "qualified_name" | "namespace_name"))
            else {
                continue;
            };
            let written = text[name.byte_range()].trim_start_matches('\\');
            self.imports.push(Import {
                kind: kind(clause).or(all).unwrap_or(ImportKind::Class),
                name: match &prefix {
                    Some(prefix) => join(prefix.trim_matches('\\'), written),
                    None => written.to_string(),
                },
                alias: clause
                    .child_by_field_name("alias")
                    .map(|alias| text[alias.byte_range()].to_string()),
                name_range: name.byte_range(),
                clause: clause.byte_range(),
                declaration: declaration.byte_range(),
                in_group: group.is_some(),
            });
        }
    }

    fn read_comment(&mut self, node: Node, text: &str) {
        let start = node.start_byte();
        let mut offset = start;
        for line in text[node.byte_range()].split_inclusive('\n') {
            // A plain word is a class only after a tag, as in `@param Foo $a`.
            let tag = line.find('@').filter(|at| {
                let tag = &line[at + 1..];
                let tag = tag
                    .trim_start_matches("phpstan-")
                    .trim_start_matches("psalm-");
                [
                    "param",
                    "return",
                    "var",
                    "throws",
                    "see",
                    "property",
                    "method",
                    "extends",
                    "implements",
                    "mixin",
                    "uses",
                    "use",
                    "template",
                    "covers",
                    "link",
                ]
                .iter()
                .any(|known| tag.starts_with(known))
            });
            for (at, word) in words(line) {
                let after_tag = tag.is_some_and(|tag| at > tag + 1);
                let before = line[..at].chars().next_back();
                let is_other = matches!(before, Some('$' | '@' | '>' | ':' | '-' | '/' | '.'));
                let is_name = word.trim_start_matches('\\').contains('\\') || after_tag;
                if is_name && !is_other && !is_reserved(word) {
                    self.references.push(Reference {
                        range: offset + at..offset + at + word.len(),
                        written: word.to_string(),
                        place: Place::Comment,
                    });
                }
            }
            offset += line.len();
        }
    }

    fn read_string(&mut self, node: Node, text: &str) {
        let code = &text[node.byte_range()];
        let Some(inner) = code
            .strip_prefix(['\'', '"'])
            .and_then(|code| code.strip_suffix(['\'', '"']))
        else {
            return;
        };
        let class = inner.split("::").next().unwrap_or(inner);
        let escaped = class.contains("\\\\");
        let name = class.replace("\\\\", "\\");
        let is_name = name.contains('\\')
            && name
                .trim_start_matches('\\')
                .split('\\')
                .all(|part| is_word(part));
        if is_name {
            let start = node.start_byte() + 1;
            self.references.push(Reference {
                range: start..start + class.len(),
                // Always the full name.
                written: format!("\\{}", name.trim_start_matches('\\')),
                place: Place::Text { escaped },
            });
        }
    }

    /// The import a name goes through, if any.
    pub fn import_of(&self, written: &str) -> Option<&Import> {
        if written.starts_with('\\') || is_relative(written) {
            return None;
        }
        let first = written.split('\\').next()?;
        self.imports
            .iter()
            .find(|import| import.kind == ImportKind::Class && is_same(import.local(), first))
    }

    /// The full name, without a `\` in front.
    pub fn resolve(&self, written: &str) -> String {
        if let Some(full) = written.strip_prefix('\\') {
            return full.to_string();
        }
        if is_relative(written) {
            return join(&self.namespace, &written["namespace\\".len()..]);
        }
        if let Some(import) = self.import_of(written) {
            return match written.split_once('\\') {
                Some((_, rest)) => join(&import.name, rest),
                None => import.name.clone(),
            };
        }
        join(&self.namespace, written)
    }

    /// Whether the file already uses this short name for some class.
    pub fn is_taken(&self, short: &str) -> bool {
        self.imports
            .iter()
            .any(|import| import.kind == ImportKind::Class && is_same(import.local(), short))
            || self.classes.iter().any(|class| is_same(&class.name, short))
            || self
                .references
                .iter()
                .any(|found| found.place == Place::Code && is_same(&found.written, short))
    }
}

fn is_relative(written: &str) -> bool {
    written
        .get(.."namespace\\".len())
        .is_some_and(|start| is_same(start, "namespace\\"))
}

fn is_word(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with(|c: char| c.is_ascii_digit())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii())
}

/// The names in a line of a comment, with where they start.
fn words(line: &str) -> Vec<(usize, &str)> {
    let mut found = Vec::new();
    let is_part = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '\\' || !c.is_ascii();
    let mut start = None;
    for (at, c) in line.char_indices().chain([(line.len(), ' ')]) {
        match (is_part(c), start) {
            (true, None) => start = Some(at),
            (false, Some(from)) => {
                let word = line[from..at].trim_end_matches('\\');
                if word
                    .strip_prefix('\\')
                    .unwrap_or(word)
                    .split('\\')
                    .all(is_word)
                {
                    found.push((from, word));
                }
                start = None;
            }
            _ => {}
        }
    }
    found
}

pub fn is_reserved(written: &str) -> bool {
    [
        "self", "static", "parent", "int", "integer", "float", "double", "string", "bool",
        "boolean", "array", "callable", "iterable", "object", "mixed", "void", "never", "null",
        "false", "true", "resource",
    ]
    .iter()
    .any(|reserved| is_same(reserved, written))
}

enum Role {
    Class,
    Function,
    Constant,
    Other,
}

fn role(node: Node) -> Role {
    let Some(parent) = node.parent() else {
        return Role::Other;
    };
    let is_field = |name| parent.child_by_field_name(name) == Some(node);
    match parent.kind() {
        "named_type"
        | "base_clause"
        | "class_interface_clause"
        | "object_creation_expression"
        | "use_declaration"
        | "attribute"
        | "use_instead_of_clause" => Role::Class,
        // `use A { A::b as c; }` has the class in a node of its own.
        "scoped_call_expression" | "scoped_property_access_expression" => {
            if is_field("scope") {
                Role::Class
            } else {
                Role::Other
            }
        }
        "class_constant_access_expression" => {
            if parent.named_child(0) == Some(node) {
                Role::Class
            } else {
                Role::Other
            }
        }
        "function_call_expression" => Role::Function,
        "binary_expression" => {
            let is_instanceof = parent
                .child_by_field_name("operator")
                .is_some_and(|operator| is_same(operator.kind(), "instanceof"));
            if is_instanceof && is_field("right") {
                Role::Class
            } else {
                Role::Constant
            }
        }
        "class_declaration"
        | "interface_declaration"
        | "trait_declaration"
        | "enum_declaration"
        | "function_definition"
        | "method_declaration"
        | "const_element"
        | "enum_case"
        | "member_access_expression"
        | "member_call_expression"
        | "nullsafe_member_access_expression"
        | "nullsafe_member_call_expression"
        | "variable_name"
        | "use_as_clause"
        | "goto_statement"
        | "named_label_statement"
        | "namespace_name"
        | "qualified_name"
        | "declare_directive" => Role::Other,
        "argument" if is_field("name") => Role::Other,
        _ => Role::Constant,
    }
}
