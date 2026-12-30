//! The classes, functions and members of a project, and who uses them.

use std::ops::Range;

use collections::{BTreeMap, BTreeSet, HashMap};
use tree_sitter::Node;

use crate::{
    SourceFile,
    names::{FileNames, ImportKind, is_same, join, parse},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MemberKind {
    Method,
    Property,
    Constant,
}

#[derive(Clone, Debug)]
pub struct Member {
    pub kind: MemberKind,
    /// Without the `$`.
    pub name: String,
    pub name_range: Range<usize>,
    /// All of it, without its comment.
    pub range: Range<usize>,
    /// The parentheses of a method.
    pub parameters: Option<Range<usize>>,
    pub body: Option<Range<usize>>,
    pub is_private: bool,
    pub is_static: bool,
    /// Shares its line with others, as in `private $a, $b;`, or is a
    /// parameter of the constructor.
    pub is_shared: bool,
}

#[derive(Clone, Debug)]
pub struct Class {
    pub name: String,
    pub file: usize,
    pub range: Range<usize>,
    pub body: Range<usize>,
    pub name_range: Range<usize>,
    pub is_interface: bool,
    pub parent: Option<String>,
    /// Interfaces and traits.
    pub others: Vec<String>,
    pub members: Vec<Member>,
}

#[derive(Clone, Debug)]
pub struct Function {
    pub name: String,
    pub file: usize,
    pub name_range: Range<usize>,
    pub range: Range<usize>,
    pub parameters: Range<usize>,
}

/// On what a member is used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Receiver {
    Class(String),
    Unknown,
}

#[derive(Clone, Debug)]
pub struct MemberUse {
    pub file: usize,
    pub kind: MemberKind,
    pub name: String,
    pub name_range: Range<usize>,
    /// All of `$a->b( … )`.
    pub range: Range<usize>,
    pub receiver: Receiver,
    /// The parentheses, when it is called there.
    pub arguments: Option<Range<usize>>,
    /// `[ $this, 'name' ]` or `'Class::name'`: something else calls it.
    pub is_callback: bool,
}

#[derive(Clone, Debug)]
pub struct FunctionUse {
    pub file: usize,
    pub name: String,
    pub name_range: Range<usize>,
    pub arguments: Option<Range<usize>>,
    pub is_callback: bool,
}

pub struct Index {
    pub classes: Vec<Class>,
    by_name: HashMap<String, usize>,
    pub functions: Vec<Function>,
    pub member_uses: Vec<MemberUse>,
    pub function_uses: Vec<FunctionUse>,
    pub names: Vec<Option<FileNames>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Certainty {
    Sure,
    /// The name fits, but the class isn't known.
    Unsure,
}

impl Index {
    pub fn new(files: &[SourceFile]) -> Self {
        let mut index = Self {
            classes: Vec::new(),
            by_name: HashMap::default(),
            functions: Vec::new(),
            member_uses: Vec::new(),
            function_uses: Vec::new(),
            names: Vec::new(),
        };
        for (ix, file) in files.iter().enumerate() {
            let names = FileNames::read(&file.text);
            if let Some(names) = &names
                && let Some(tree) = parse(&file.text)
            {
                let mut reader = Reader {
                    index: &mut index,
                    names,
                    text: &file.text,
                    file: ix,
                };
                reader.visit(tree.root_node(), &Scope::default());
            }
            index.names.push(names);
        }
        for (ix, class) in index.classes.iter().enumerate() {
            index.by_name.entry(class.name.to_lowercase()).or_insert(ix);
        }
        index
    }

    pub fn class(&self, name: &str) -> Option<&Class> {
        self.by_name
            .get(&name.to_lowercase())
            .map(|ix| &self.classes[*ix])
    }

    /// `class` and everything above it, in the project or not.
    pub fn ancestors(&self, class: &str) -> Vec<String> {
        let mut found = vec![class.to_string()];
        let mut at = 0;
        while let Some(name) = found.get(at).cloned() {
            at += 1;
            if let Some(class) = self.class(&name) {
                for above in class.others.iter().chain(&class.parent) {
                    if !found.iter().any(|known| is_same(known, above)) {
                        found.push(above.clone());
                    }
                }
            }
        }
        found
    }

    /// Whether something above `class` isn't in the project.
    pub fn has_unknown_ancestor(&self, class: &str) -> bool {
        self.ancestors(class)
            .iter()
            .any(|name| self.class(name).is_none())
    }

    pub fn declares<'a>(&'a self, class: &str, kind: MemberKind, name: &str) -> Option<&'a Member> {
        self.class(class)?
            .members
            .iter()
            .find(|member| member.kind == kind && is_same_member(kind, &member.name, name))
    }

    /// The classes whose member of this name is the same one: it is
    /// overridden, implemented or comes from a trait.
    pub fn family(&self, class: &str, kind: MemberKind, name: &str) -> BTreeSet<String> {
        let mut family = BTreeSet::from([class.to_lowercase()]);
        if self
            .declares(class, kind, name)
            .is_some_and(|member| member.is_private)
        {
            return family;
        }
        let lines: Vec<Vec<String>> = self
            .classes
            .iter()
            .map(|class| {
                self.ancestors(&class.name)
                    .into_iter()
                    .filter(|above| {
                        self.declares(above, kind, name)
                            .is_some_and(|member| !member.is_private)
                    })
                    .map(|above| above.to_lowercase())
                    .collect()
            })
            .collect();
        loop {
            let count = family.len();
            for line in &lines {
                if line.iter().any(|class| family.contains(class)) {
                    family.extend(line.iter().cloned());
                }
            }
            if family.len() == count {
                return family;
            }
        }
    }

    /// The class whose member is meant by `class::$name`.
    fn supplier(&self, class: &str, kind: MemberKind, name: &str) -> Option<String> {
        self.ancestors(class)
            .into_iter()
            .find(|above| self.declares(above, kind, name).is_some())
    }

    /// Who uses the member that `family` shares.
    pub fn uses_of(
        &self,
        family: &BTreeSet<String>,
        kind: MemberKind,
        name: &str,
    ) -> Vec<(&MemberUse, Certainty)> {
        self.member_uses
            .iter()
            .filter(|found| found.kind == kind && is_same_member(kind, &found.name, name))
            .filter_map(|found| match &found.receiver {
                Receiver::Unknown => Some((found, Certainty::Unsure)),
                Receiver::Class(class) => {
                    match self.supplier(class, kind, name) {
                        Some(supplier) => family
                            .contains(&supplier.to_lowercase())
                            .then_some((found, Certainty::Sure)),
                        // A trait uses what its classes have; a parent may
                        // call what only its children have.
                        None => {
                            let is_near = family.iter().any(|member| {
                                self.classes.iter().any(|below| {
                                    let above = self.ancestors(&below.name);
                                    let has = |name: &str| above.iter().any(|a| is_same(a, name));
                                    has(class) && has(member)
                                })
                            });
                            is_near.then_some((found, Certainty::Unsure))
                        }
                    }
                }
            })
            .collect()
    }

    /// How many unrelated classes have a member of this name.
    pub fn is_only_family(&self, family: &BTreeSet<String>, kind: MemberKind, name: &str) -> bool {
        self.classes
            .iter()
            .filter(|class| !family.contains(&class.name.to_lowercase()))
            .all(|class| self.declares(&class.name, kind, name).is_none())
    }

    pub fn function_uses_of(&self, name: &str) -> Vec<&FunctionUse> {
        self.function_uses
            .iter()
            .filter(|found| is_same(&found.name, name))
            .collect()
    }
}

/// Methods don't care about case, the others do.
pub fn is_same_member(kind: MemberKind, a: &str, b: &str) -> bool {
    match kind {
        MemberKind::Method => is_same(a, b),
        _ => a == b,
    }
}

/// What is known where the code stands.
#[derive(Clone, Default)]
struct Scope {
    class: Option<String>,
    parent: Option<String>,
    /// Classes of variables. `None`: more than one, or unknown.
    variables: BTreeMap<String, Option<String>>,
    properties: BTreeMap<String, Option<String>>,
}

struct Reader<'a> {
    index: &'a mut Index,
    names: &'a FileNames,
    text: &'a str,
    file: usize,
}

impl Reader<'_> {
    fn code(&self, node: Node) -> &str {
        &self.text[node.byte_range()]
    }

    fn visit(&mut self, node: Node, scope: &Scope) {
        match node.kind() {
            "class_declaration"
            | "interface_declaration"
            | "trait_declaration"
            | "enum_declaration" => {
                let scope = self.read_class(node);
                return self.visit_children(node, &scope);
            }
            // `new class { … }`: nobody else can name it.
            "anonymous_class" | "object_creation_expression"
                if node
                    .children(&mut node.walk())
                    .any(|child| child.kind() == "declaration_list") =>
            {
                for child in node.children(&mut node.walk()) {
                    if child.kind() == "declaration_list" {
                        self.visit(child, &Scope::default());
                    } else {
                        self.visit(child, scope);
                    }
                }
                return;
            }
            "function_definition" => {
                if let (Some(name), Some(parameters)) = (
                    node.child_by_field_name("name"),
                    node.child_by_field_name("parameters"),
                ) {
                    let function = Function {
                        name: join(&self.names.namespace, self.code(name)),
                        file: self.file,
                        name_range: name.byte_range(),
                        range: node.byte_range(),
                        parameters: parameters.byte_range(),
                    };
                    self.index.functions.push(function);
                }
                let scope = Scope {
                    variables: self.read_variables(node),
                    ..Scope::default()
                };
                return self.visit_children(node, &scope);
            }
            "method_declaration" => {
                let scope = Scope {
                    variables: self.read_variables(node),
                    ..scope.clone()
                };
                return self.visit_children(node, &scope);
            }
            "anonymous_function" | "arrow_function" => {
                let mut inner = scope.clone();
                inner.variables.extend(self.read_variables(node));
                return self.visit_children(node, &inner);
            }
            _ => self.read_use(node, scope),
        }
        self.visit_children(node, scope);
    }

    fn visit_children(&mut self, node: Node, scope: &Scope) {
        for child in node.children(&mut node.walk()) {
            self.visit(child, scope);
        }
    }

    fn read_class(&mut self, node: Node) -> Scope {
        let (Some(name), Some(body)) = (
            node.child_by_field_name("name"),
            node.child_by_field_name("body"),
        ) else {
            return Scope::default();
        };
        let mut above = Vec::new();
        let mut parent = None;
        let add = |clause: Node, to: &mut Vec<String>| {
            for child in clause.named_children(&mut clause.walk()) {
                if matches!(child.kind(), "name" | "qualified_name" | "relative_name") {
                    to.push(self.names.resolve(self.code(child)));
                }
            }
        };
        for child in node.named_children(&mut node.walk()) {
            match child.kind() {
                "base_clause" if node.kind() == "class_declaration" => {
                    let mut found = Vec::new();
                    add(child, &mut found);
                    parent = found.pop();
                }
                "base_clause" | "class_interface_clause" => add(child, &mut above),
                _ => {}
            }
        }
        let mut members = Vec::new();
        let mut properties = BTreeMap::new();
        for child in body.named_children(&mut body.walk()) {
            if child.kind() == "use_declaration" {
                add(child, &mut above);
            }
            self.read_member(child, &mut members, &mut properties);
        }
        let class = join(&self.names.namespace, self.code(name));
        self.index.classes.push(Class {
            name: class.clone(),
            file: self.file,
            range: node.byte_range(),
            body: body.byte_range(),
            name_range: name.byte_range(),
            is_interface: node.kind() == "interface_declaration",
            parent: parent.clone(),
            others: above,
            members,
        });
        Scope {
            class: Some(class),
            parent,
            variables: BTreeMap::new(),
            properties,
        }
    }

    fn read_member(
        &self,
        node: Node,
        members: &mut Vec<Member>,
        properties: &mut BTreeMap<String, Option<String>>,
    ) {
        let children: Vec<Node> = node.children(&mut node.walk()).collect();
        let is_private = |nodes: &[Node]| {
            nodes.iter().any(|child| {
                child.kind() == "visibility_modifier" && is_same(self.code(*child), "private")
            })
        };
        let is_static = children
            .iter()
            .any(|child| child.kind() == "static_modifier");
        match node.kind() {
            "method_declaration" => {
                let Some(name) = node.child_by_field_name("name") else {
                    return;
                };
                let parameters = node.child_by_field_name("parameters");
                members.push(Member {
                    kind: MemberKind::Method,
                    name: self.code(name).to_string(),
                    name_range: name.byte_range(),
                    range: node.byte_range(),
                    parameters: parameters.map(|node| node.byte_range()),
                    body: node
                        .child_by_field_name("body")
                        .map(|node| node.byte_range()),
                    is_private: is_private(&children),
                    is_static,
                    is_shared: false,
                });
                let Some(parameters) = parameters else {
                    return;
                };
                for parameter in parameters.named_children(&mut parameters.walk()) {
                    if parameter.kind() != "property_promotion_parameter" {
                        continue;
                    }
                    if let Some(name) = parameter.child_by_field_name("name") {
                        let short = self.code(name).trim_start_matches(['&', '$']).to_string();
                        properties.insert(short.clone(), self.class_of_type(parameter));
                        let parts: Vec<Node> = parameter.children(&mut parameter.walk()).collect();
                        members.push(Member {
                            kind: MemberKind::Property,
                            name: short,
                            name_range: name.byte_range(),
                            range: parameter.byte_range(),
                            parameters: None,
                            body: None,
                            is_private: is_private(&parts),
                            is_static: false,
                            is_shared: true,
                        });
                    }
                }
            }
            "property_declaration" | "const_declaration" => {
                let (kind, element) = if node.kind() == "const_declaration" {
                    (MemberKind::Constant, "const_element")
                } else {
                    (MemberKind::Property, "property_element")
                };
                let elements: Vec<_> = children
                    .iter()
                    .filter(|child| child.kind() == element)
                    .collect();
                for one in &elements {
                    let Some(name) = one.named_child(0) else {
                        continue;
                    };
                    let short = self.code(name).trim_start_matches('$').to_string();
                    if kind == MemberKind::Property {
                        properties.insert(short.clone(), self.class_of_type(node));
                    }
                    members.push(Member {
                        kind,
                        name: short,
                        name_range: name.byte_range(),
                        range: node.byte_range(),
                        parameters: None,
                        body: None,
                        is_private: is_private(&children),
                        is_static,
                        is_shared: elements.len() > 1,
                    });
                }
            }
            _ => {}
        }
    }

    /// The class of `?Foo $a`, when it is just one.
    fn class_of_type(&self, declaration: Node) -> Option<String> {
        let mut kind = declaration.child_by_field_name("type")?;
        if kind.kind() == "optional_type" {
            kind = kind.named_child(0)?;
        }
        if kind.kind() != "named_type" {
            return None;
        }
        let name = self.code(kind);
        (!crate::names::is_reserved(name)).then(|| self.names.resolve(name))
    }

    /// Parameters with a class, and variables that only ever get a `new` one.
    fn read_variables(&self, function: Node) -> BTreeMap<String, Option<String>> {
        let mut found = BTreeMap::new();
        if let Some(parameters) = function.child_by_field_name("parameters") {
            for parameter in parameters.named_children(&mut parameters.walk()) {
                if let Some(name) = parameter.child_by_field_name("name") {
                    found.insert(self.code(name).to_string(), self.class_of_type(parameter));
                }
            }
        }
        let mut nodes: Vec<Node> = function.child_by_field_name("body").into_iter().collect();
        while let Some(node) = nodes.pop() {
            let target = match node.kind() {
                "assignment_expression" | "reference_assignment_expression" => {
                    node.child_by_field_name("left")
                }
                "foreach_statement"
                | "list_literal"
                | "global_declaration"
                | "static_variable_declaration"
                | "catch_clause"
                | "by_ref" => {
                    // Whatever is named in there may change.
                    for child in node.named_children(&mut node.walk()) {
                        let parts = [Some(child), child.named_child(0), child.named_child(1)];
                        for part in parts.into_iter().flatten() {
                            if part.kind() == "variable_name" {
                                found.insert(self.code(part).to_string(), None);
                            }
                        }
                    }
                    None
                }
                _ => None,
            };
            if let Some(target) = target.filter(|target| target.kind() == "variable_name") {
                let class = node
                    .child_by_field_name("right")
                    .filter(|right| right.kind() == "object_creation_expression")
                    .and_then(|new| new.named_child(0))
                    .filter(|class| matches!(class.kind(), "name" | "qualified_name"))
                    .map(|class| self.code(class))
                    .filter(|class| !crate::names::is_reserved(class))
                    .map(|class| self.names.resolve(class));
                let name = self.code(target).to_string();
                match found.get(&name) {
                    Some(known) if *known != class => {
                        found.insert(name, None);
                    }
                    _ => {
                        found.insert(name, class);
                    }
                }
            }
            if !matches!(node.kind(), "anonymous_function" | "arrow_function") {
                nodes.extend(node.children(&mut node.walk()));
            }
        }
        found
    }

    /// The class a name before `::` means.
    fn class_named(&self, node: Node, scope: &Scope) -> Receiver {
        let class = match node.kind() {
            "relative_scope" | "name" | "qualified_name" | "relative_name" => {
                let written = self.code(node);
                match written.to_lowercase().as_str() {
                    "self" | "static" => scope.class.clone(),
                    "parent" => scope.parent.clone(),
                    _ => Some(self.names.resolve(written)),
                }
            }
            _ => return self.receiver(node, scope),
        };
        class.map_or(Receiver::Unknown, Receiver::Class)
    }

    fn receiver(&self, node: Node, scope: &Scope) -> Receiver {
        let class = match node.kind() {
            "variable_name" => match self.code(node) {
                "$this" => scope.class.clone(),
                name => scope.variables.get(name).cloned().flatten(),
            },
            "member_access_expression" | "nullsafe_member_access_expression" => {
                let is_this = node
                    .child_by_field_name("object")
                    .is_some_and(|object| self.code(object) == "$this");
                node.child_by_field_name("name")
                    .filter(|_| is_this)
                    .and_then(|name| scope.properties.get(self.code(name)).cloned().flatten())
            }
            "parenthesized_expression" => {
                return node
                    .named_child(0)
                    .map_or(Receiver::Unknown, |inner| self.receiver(inner, scope));
            }
            "object_creation_expression" => {
                return node
                    .named_child(0)
                    .filter(|class| {
                        matches!(
                            class.kind(),
                            "name" | "qualified_name" | "relative_name" | "relative_scope"
                        )
                    })
                    .map_or(Receiver::Unknown, |class| self.class_named(class, scope));
            }
            _ => None,
        };
        class.map_or(Receiver::Unknown, Receiver::Class)
    }

    fn read_use(&mut self, node: Node, scope: &Scope) {
        let (receiver, kind) = match node.kind() {
            "member_call_expression" | "nullsafe_member_call_expression" => {
                (node.child_by_field_name("object"), MemberKind::Method)
            }
            "member_access_expression" | "nullsafe_member_access_expression" => {
                (node.child_by_field_name("object"), MemberKind::Property)
            }
            "scoped_call_expression" => (node.child_by_field_name("scope"), MemberKind::Method),
            "scoped_property_access_expression" => {
                (node.child_by_field_name("scope"), MemberKind::Property)
            }
            "class_constant_access_expression" => (node.named_child(0), MemberKind::Constant),
            "object_creation_expression" => return self.read_new(node, scope),
            "function_call_expression" => return self.read_call(node),
            "array_creation_expression" => return self.read_callable(node, scope),
            "string" | "encapsed_string" => return self.read_string(node),
            _ => return,
        };
        let name = node
            .child_by_field_name("name")
            .or_else(|| node.named_child(1));
        let (Some(receiver), Some(name)) = (receiver, name) else {
            return;
        };
        let short = self.code(name).trim_start_matches('$').to_string();
        let is_plain = matches!(name.kind(), "name" | "variable_name");
        // `$a->$b`: anything.
        let is_dynamic =
            !node.kind().starts_with("scoped_property") && self.code(name).starts_with(['$', '{']);
        if !is_plain || is_dynamic || (kind == MemberKind::Constant && is_same(&short, "class")) {
            return;
        }
        let found = MemberUse {
            file: self.file,
            kind,
            name: short,
            name_range: name.byte_range(),
            range: node.byte_range(),
            receiver: if node.kind().starts_with("scoped") || kind == MemberKind::Constant {
                self.class_named(receiver, scope)
            } else {
                self.receiver(receiver, scope)
            },
            arguments: node
                .child_by_field_name("arguments")
                .map(|arguments| arguments.byte_range()),
            is_callback: false,
        };
        self.index.member_uses.push(found);
    }

    /// `new Foo( … )` calls the constructor.
    fn read_new(&mut self, node: Node, scope: &Scope) {
        let Some(class) = node.named_child(0) else {
            return;
        };
        if !matches!(
            class.kind(),
            "name" | "qualified_name" | "relative_name" | "relative_scope"
        ) {
            return;
        }
        let found = MemberUse {
            file: self.file,
            kind: MemberKind::Method,
            name: "__construct".into(),
            name_range: class.end_byte()..class.end_byte(),
            range: node.byte_range(),
            receiver: self.class_named(class, scope),
            arguments: node
                .named_children(&mut node.walk())
                .find(|child| child.kind() == "arguments")
                .map(|arguments| arguments.byte_range()),
            is_callback: false,
        };
        self.index.member_uses.push(found);
    }

    fn read_call(&mut self, node: Node) {
        let Some(function) = node.child_by_field_name("function") else {
            return;
        };
        if !matches!(function.kind(), "name" | "qualified_name" | "relative_name") {
            return;
        }
        let written = self.code(function).to_string();
        let name = self.function_named(&written);
        self.index.function_uses.push(FunctionUse {
            file: self.file,
            name,
            name_range: function.byte_range(),
            arguments: node
                .child_by_field_name("arguments")
                .map(|arguments| arguments.byte_range()),
            is_callback: false,
        });
    }

    fn function_named(&self, written: &str) -> String {
        if written.contains('\\') {
            return self.names.resolve(written);
        }
        self.names
            .imports
            .iter()
            .find(|import| import.kind == ImportKind::Function && is_same(import.local(), written))
            // Without a namespace of its own it is the global one; which of
            // the two exists is looked up by who asks.
            .map_or_else(|| written.to_string(), |import| import.name.clone())
    }

    /// `[ $this, 'name' ]`
    fn read_callable(&mut self, node: Node, scope: &Scope) {
        let elements: Vec<Node> = node.named_children(&mut node.walk()).collect();
        let [target, name] = elements.as_slice() else {
            return;
        };
        if target.named_child_count() != 1 || name.named_child_count() != 1 {
            return;
        }
        let (Some(target), Some(name)) = (target.named_child(0), name.named_child(0)) else {
            return;
        };
        let Some((short, range)) = self.plain_string(name) else {
            return;
        };
        if short.is_empty() || !short.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return;
        }
        let receiver = match target.kind() {
            "string" | "encapsed_string" => match self.plain_string(target) {
                Some((class, _)) => Receiver::Class(
                    class
                        .replace("\\\\", "\\")
                        .trim_start_matches('\\')
                        .to_string(),
                ),
                None => return,
            },
            "class_constant_access_expression" => match target.named_child(0) {
                Some(class) => self.class_named(class, scope),
                None => return,
            },
            "variable_name" | "member_access_expression" | "object_creation_expression" => {
                self.receiver(target, scope)
            }
            "name" if self.code(target) == "__CLASS__" => scope
                .class
                .clone()
                .map_or(Receiver::Unknown, Receiver::Class),
            _ => return,
        };
        let short = short.to_string();
        self.index.member_uses.push(MemberUse {
            file: self.file,
            kind: MemberKind::Method,
            name: short,
            name_range: range,
            range: node.byte_range(),
            receiver,
            arguments: None,
            is_callback: true,
        });
    }

    fn plain_string(&self, node: Node) -> Option<(&str, Range<usize>)> {
        let code = self.code(node);
        let inner = code.strip_prefix(['\'', '"'])?.strip_suffix(['\'', '"'])?;
        let start = node.start_byte() + 1;
        Some((inner, start..start + inner.len()))
    }

    /// `'Class::name'`, or the name of a function.
    fn read_string(&mut self, node: Node) {
        let Some((inner, range)) = self.plain_string(node) else {
            return;
        };
        let is_name = |text: &str| {
            !text.is_empty()
                && text
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '\\'))
        };
        let full = |text: &str| {
            text.replace("\\\\", "\\")
                .trim_start_matches('\\')
                .to_string()
        };
        if let Some((class, name)) = inner.split_once("::") {
            if is_name(class) && is_name(name) {
                let found = MemberUse {
                    file: self.file,
                    kind: MemberKind::Method,
                    name: name.to_string(),
                    name_range: range.end - name.len()..range.end,
                    range: node.byte_range(),
                    receiver: Receiver::Class(full(class)),
                    arguments: None,
                    is_callback: true,
                };
                self.index.member_uses.push(found);
            }
        } else if is_name(inner) {
            let name = full(inner);
            self.index.function_uses.push(FunctionUse {
                file: self.file,
                name,
                name_range: range,
                arguments: None,
                is_callback: true,
            });
        }
    }
}

/// `range` with the comment above it, and the empty line it leaves.
pub fn with_comment(text: &str, range: &Range<usize>) -> Range<usize> {
    let line_start = |at: usize| text[..at].rfind('\n').map_or(0, |found| found + 1);
    let mut start = range.start;
    let before = text[..start].trim_end();
    if before.ends_with("*/")
        && let Some(comment) = before.rfind("/**")
        && !text[before.len()..start].contains("\n\n")
    {
        start = comment;
    }
    let first = line_start(start);
    let mut end = range.end;
    if text[first..start].trim().is_empty() {
        start = first;
        let rest = &text[end..];
        let line = rest.find('\n').map_or(rest.len(), |at| at + 1);
        if rest[..line].trim().is_empty() {
            end += line;
            // One empty line stays between its neighbors.
            let next = &text[end..];
            let empty = next.find('\n').map_or(0, |at| at + 1);
            let is_after_empty = text[..start].ends_with("\n\n") || text[..start].ends_with("{\n");
            if empty > 0 && next[..empty].trim().is_empty() && is_after_empty {
                end += empty;
            } else if text[..start].ends_with("\n\n") && next.trim_start().starts_with('}') {
                start -= 1;
            }
        }
    }
    start..end
}
