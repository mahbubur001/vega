//! Getters, setters and constructor parameters for properties, and checks
//! around an expression.

use tree_sitter::Node;

use crate::actions::Rewrite;

pub(crate) fn member_rewrites(path: &[Node], text: &str, found: &mut Vec<Rewrite>) {
    if let Some(property) = Property::read(path, text) {
        property.rewrites(found);
    }
    expression_rewrites(path, text, found);
}

struct Property<'a> {
    text: &'a str,
    /// Without the `$`.
    name: &'a str,
    kind: Option<&'a str>,
    is_static: bool,
    is_readonly: bool,
    has_default: bool,
    declaration: Node<'a>,
    class_body: Node<'a>,
}

impl<'a> Property<'a> {
    fn read(path: &[Node<'a>], text: &'a str) -> Option<Self> {
        let at = path
            .iter()
            .position(|node| node.kind() == "property_element")
            .filter(|at| *at > 0)?;
        let (element, declaration, class_body) = (path[at], *path.get(at + 1)?, *path.get(at + 2)?);
        // From the name, not from the value.
        let name = element.child_by_field_name("name")?;
        let is_on_name = path[..at].iter().all(|node| {
            node.start_byte() >= name.start_byte() && node.end_byte() <= name.end_byte()
        });
        if !is_on_name
            || declaration.kind() != "property_declaration"
            || class_body.kind() != "declaration_list"
            || class_body.has_error()
        {
            return None;
        }
        let has = |kind: &str| {
            declaration
                .children(&mut declaration.walk())
                .any(|child| child.kind() == kind)
        };
        let elements = declaration
            .children(&mut declaration.walk())
            .filter(|child| child.kind() == "property_element")
            .count();
        let is_final_class = class_body
            .parent()
            .is_some_and(|class| class.kind() == "class_declaration");
        (elements == 1 && is_final_class).then(|| Self {
            text,
            name: text[name.byte_range()].trim_start_matches('$'),
            kind: declaration
                .child_by_field_name("type")
                .map(|kind| &text[kind.byte_range()]),
            is_static: has("static_modifier"),
            is_readonly: has("readonly_modifier"),
            has_default: element.named_child_count() > 1,
            declaration,
            class_body,
        })
    }

    fn methods(&self) -> Vec<(&'a str, Node<'a>)> {
        self.class_body
            .named_children(&mut self.class_body.walk())
            .filter(|child| child.kind() == "method_declaration")
            .filter_map(|method| {
                let name = method.child_by_field_name("name")?;
                Some((&self.text[name.byte_range()], method))
            })
            .collect()
    }

    /// `get_name` or `getName`, as the class has it.
    fn method_name(&self, prefix: &str) -> String {
        let methods = self.methods();
        let is_snake = |name: &str| name.trim_start_matches('_').contains('_');
        let is_camel =
            |name: &str| !name.contains('_') && name.chars().any(|c| c.is_ascii_uppercase());
        let snake = methods.iter().filter(|(name, _)| is_snake(name)).count();
        let camel = methods.iter().filter(|(name, _)| is_camel(name)).count();
        let name = self.name.trim_start_matches('_');
        if snake > camel || (snake == camel && name.contains('_')) {
            return format!("{prefix}_{name}");
        }
        let words: String = name
            .split('_')
            .map(|word| {
                let mut chars = word.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().chain(chars).collect::<String>(),
                    None => String::new(),
                }
            })
            .collect();
        format!("{prefix}{words}")
    }

    fn rewrites(&self, found: &mut Vec<Rewrite>) {
        let (getter, setter) = (self.method_name("get"), self.method_name("set"));
        let has = |name: &str| {
            self.methods()
                .iter()
                .any(|(method, _)| method.eq_ignore_ascii_case(name))
        };
        let (needs_getter, needs_setter) = (!has(&getter), !has(&setter) && !self.is_readonly);
        let get = self.getter(&getter);
        let set = self.setter(&setter);
        if needs_getter && needs_setter {
            found.push(self.at_end("Add getter and setter", &format!("{get}\n\n{set}")));
        }
        if needs_getter {
            found.push(self.at_end("Add getter", &get));
        }
        if needs_setter {
            found.push(self.at_end("Add setter", &set));
        }
        if !self.is_static && !self.has_default {
            found.extend(self.constructor());
        }
    }

    fn step(&self) -> String {
        let line = self.text[..self.declaration.start_byte()]
            .rfind('\n')
            .map_or(0, |at| at + 1);
        let indent = &self.text[line..self.declaration.start_byte()];
        if indent.trim().is_empty() && !indent.is_empty() {
            indent.to_string()
        } else {
            "\t".into()
        }
    }

    /// WordPress has spaces inside of parentheses.
    fn pad(&self) -> &'static str {
        if self.text.contains("( $") { " " } else { "" }
    }

    fn place(&self) -> String {
        if self.is_static {
            format!("self::${}", self.name)
        } else {
            format!("$this->{}", self.name)
        }
    }

    fn head(&self) -> String {
        let is_static = if self.is_static { " static" } else { "" };
        format!("public{is_static} function")
    }

    fn getter(&self, name: &str) -> String {
        let step = self.step();
        let kind = self
            .kind
            .map(|kind| format!(": {kind}"))
            .unwrap_or_default();
        format!(
            "{step}{} {name}(){kind} {{\n{step}{step}return {};\n{step}}}",
            self.head(),
            self.place()
        )
    }

    fn parameter(&self) -> String {
        match self.kind {
            Some(kind) => format!("{kind} ${}", self.name),
            None => format!("${}", self.name),
        }
    }

    fn setter(&self, name: &str) -> String {
        let (step, pad) = (self.step(), self.pad());
        // Without a type VEGA can't promise one for the function either.
        let kind = if self.kind.is_some() { ": void" } else { "" };
        format!(
            "{step}{} {name}({pad}{}{pad}){kind} {{\n{step}{step}{} = ${};\n{step}}}",
            self.head(),
            self.parameter(),
            self.place(),
            self.name
        )
    }

    fn at_end(&self, title: &str, code: &str) -> Rewrite {
        let end = self.class_body.end_byte() - 1;
        let start = self.text[..end].trim_end().len();
        Rewrite {
            title: title.into(),
            range: start..end,
            new: format!("\n\n{code}\n"),
        }
    }

    fn constructor(&self) -> Option<Rewrite> {
        let title = "Add constructor parameter".to_string();
        let (step, pad) = (self.step(), self.pad());
        let assignment = format!("{} = ${};", self.place(), self.name);
        let constructor = self
            .methods()
            .into_iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("__construct"));
        let Some((_, method)) = constructor else {
            // After the last property, in front of the methods.
            let last = self
                .class_body
                .named_children(&mut self.class_body.walk())
                .filter(|child| child.kind() == "property_declaration")
                .last()?;
            let at = last.end_byte();
            return Some(Rewrite {
                title,
                range: at..at,
                new: format!(
                    "\n\n{step}public function __construct({pad}{}{pad}) {{\n{step}{step}{assignment}\n{step}}}",
                    self.parameter()
                ),
            });
        };
        let parameters = method.child_by_field_name("parameters")?;
        let body = method.child_by_field_name("body")?;
        let list: Vec<Node> = parameters.named_children(&mut parameters.walk()).collect();
        let variable = format!("${}", self.name);
        let has_it = list.iter().any(|parameter| {
            parameter.child_by_field_name("name").is_some_and(|name| {
                self.text[name.byte_range()].trim_start_matches('&') == variable
            })
        });
        let is_simple = list.iter().all(|parameter| {
            matches!(
                parameter.kind(),
                "simple_parameter" | "property_promotion_parameter"
            )
        });
        if has_it || !is_simple {
            return None;
        }
        // In front of those with a default, as PHP wants it.
        let needed: Vec<&Node> = list
            .iter()
            .take_while(|parameter| parameter.child_by_field_name("default_value").is_none())
            .collect();
        // One in the middle would change what calls mean.
        let has_optional = needed.len() < list.len();
        let new = if has_optional {
            format!("{} = null", self.parameter_or_null())
        } else {
            self.parameter()
        };
        let inner_start = parameters.start_byte() + 1;
        let (at, code) = match list.last() {
            Some(last) => {
                let gap_start = match list.len() {
                    1 => inner_start,
                    count => list[count - 2].end_byte(),
                };
                let gap = &self.text[gap_start..last.start_byte()];
                let gap = gap.trim_start_matches(',');
                let gap = if gap.contains('\n') { gap } else { " " };
                (last.end_byte(), format!(",{gap}{new}"))
            }
            None => (inner_start, format!("{pad}{new}{pad}")),
        };
        let end = if list.is_empty() {
            parameters.end_byte() - 1
        } else {
            at
        };
        let body_end = body.end_byte() - 1;
        let inside = self.text[body.start_byte()..body_end].trim_end();
        let line_end = body.start_byte() + inside.len();
        let outer = &step;
        Some(Rewrite {
            title,
            range: at..body_end,
            new: format!(
                "{code}{}\n{step}{step}{assignment}\n{outer}",
                &self.text[end..line_end]
            ),
        })
    }

    fn parameter_or_null(&self) -> String {
        match self.kind {
            Some(kind)
                if !kind.starts_with('?')
                    && !kind.contains(['|', '&'])
                    && !kind.eq_ignore_ascii_case("mixed") =>
            {
                format!("?{kind} ${}", self.name)
            }
            _ => self.parameter(),
        }
    }
}

fn is_checkable(node: Node) -> bool {
    match node.kind() {
        "variable_name" => true,
        "subscript_expression" => {
            node.named_child_count() > 1 && node.named_child(0).is_some_and(is_checkable)
        }
        "member_access_expression" | "nullsafe_member_access_expression" => {
            node.child_by_field_name("object").is_some_and(is_checkable)
        }
        "scoped_property_access_expression" => true,
        _ => false,
    }
}

fn expression_rewrites(path: &[Node], text: &str, found: &mut Vec<Rewrite>) {
    let code = |node: Node| &text[node.byte_range()];
    let pad = if text.contains("( $") { " " } else { "" };
    // The whole of `$a['b']->c`, when it is a condition or part of one.
    let whole = path
        .iter()
        .enumerate()
        .skip_while(|(_, node)| !is_checkable(**node))
        .take_while(|(_, node)| is_checkable(**node))
        .last();
    if let Some((at, node)) = whole
        && let Some(parent) = path.get(at + 1)
    {
        let is_condition = match parent.kind() {
            "parenthesized_expression" => path.get(at + 2).is_some_and(|above| {
                above.child_by_field_name("condition") == Some(*parent)
                    && matches!(
                        above.kind(),
                        "if_statement" | "else_if_clause" | "while_statement"
                    )
            }),
            // `$a ?: 1` gives the value itself.
            "conditional_expression" => {
                parent.child_by_field_name("condition") == Some(*node)
                    && parent.child_by_field_name("body").is_some()
            }
            "unary_op_expression" => code(*parent).starts_with('!'),
            "binary_expression" => parent
                .child_by_field_name("operator")
                .is_some_and(|operator| matches!(code(operator), "&&" | "||")),
            _ => false,
        };
        if is_condition {
            let value = code(*node);
            found.push(Rewrite {
                title: "Replace with isset() (changes the result)".into(),
                range: node.byte_range(),
                new: format!("isset({pad}{value}{pad})"),
            });
            // The same, only without a warning for a missing one.
            let (range, new) = if parent.kind() == "unary_op_expression" {
                (parent.byte_range(), format!("empty({pad}{value}{pad})"))
            } else {
                let space = if text.contains("! empty(") { " " } else { "" };
                (
                    node.byte_range(),
                    format!("!{space}empty({pad}{value}{pad})"),
                )
            };
            let title = if parent.kind() == "unary_op_expression" {
                "Replace with empty()"
            } else {
                "Replace with !empty()"
            };
            found.push(Rewrite {
                title: title.into(),
                range,
                new,
            });
        }
    }

    // `isset( $a ) ? $a : 1`
    let Some(ternary) = path
        .get(1)
        .filter(|node| node.kind() == "conditional_expression" && !node.has_error())
    else {
        return;
    };
    if path[0].kind() != "?" {
        return;
    }
    let (Some(condition), Some(yes), Some(no)) = (
        ternary.child_by_field_name("condition"),
        ternary.child_by_field_name("body"),
        ternary.child_by_field_name("alternative"),
    ) else {
        return;
    };
    let plain = |code: &str| -> String { code.chars().filter(|c| !c.is_whitespace()).collect() };
    let is_same = is_checkable(yes)
        && plain(code(condition)).eq_ignore_ascii_case(&format!("isset({})", plain(code(yes))));
    // `??` binds tighter than these.
    let is_simple = matches!(
        no.kind(),
        "variable_name"
            | "string"
            | "encapsed_string"
            | "integer"
            | "float"
            | "boolean"
            | "null"
            | "array_creation_expression"
            | "function_call_expression"
            | "member_call_expression"
            | "scoped_call_expression"
            | "member_access_expression"
            | "subscript_expression"
            | "class_constant_access_expression"
            | "parenthesized_expression"
            | "name"
    );
    let has_comment = ternary
        .children(&mut ternary.walk())
        .any(|child| child.kind() == "comment");
    let may_stand = path.get(2).is_some_and(|parent| {
        matches!(
            parent.kind(),
            "assignment_expression"
                | "return_statement"
                | "argument"
                | "array_element_initializer"
                | "parenthesized_expression"
                | "echo_statement"
        )
    });
    if is_same && is_simple && may_stand && !has_comment {
        found.push(Rewrite {
            title: "Replace with '??'".into(),
            range: ternary.byte_range(),
            new: format!("{} ?? {}", code(yes), code(no)),
        });
    }
}

#[cfg(test)]
mod tests {
    use crate::actions::rewrites;

    fn after(code: &str, title: &str) -> Option<String> {
        let code = format!("<?php\n{code}");
        let offset = code.find('¦').unwrap();
        let mut text = code.replacen('¦', "", 1);
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_php::LANGUAGE_PHP.into())
            .unwrap();
        let tree = parser.parse(&text, None).unwrap();
        let rewrite = rewrites(tree.root_node(), &text, offset)
            .into_iter()
            .find(|rewrite| rewrite.title.starts_with(title))?;
        text.replace_range(rewrite.range, &rewrite.new);
        let tree = parser.parse(&text, None).unwrap();
        assert!(!tree.root_node().has_error(), "{text}");
        Some(text["<?php\n".len()..].to_string())
    }

    #[track_caller]
    fn check(code: &str, title: &str, expected: &str) {
        assert_eq!(after(code, title).as_deref(), Some(expected), "{code}");
    }

    #[test]
    fn adds_getters_and_setters() {
        check(
            "class A {\n\tprivate ?int $post_¦id;\n}",
            "Add getter and setter",
            "class A {\n\tprivate ?int $post_id;\n\n\tpublic function get_post_id(): ?int {\n\t\treturn $this->post_id;\n\t}\n\n\tpublic function set_post_id(?int $post_id): void {\n\t\t$this->post_id = $post_id;\n\t}\n}",
        );
        check(
            "class A {\n    private static $post_¦id;\n    function doThis( $a ) {}\n}",
            "Add setter",
            "class A {\n    private static $post_id;\n    function doThis( $a ) {}\n\n    public static function setPostId( $post_id ) {\n        self::$post_id = $post_id;\n    }\n}",
        );
        assert_eq!(
            after("class A { private $¦a; function getA() {} }", "Add getter"),
            None
        );
        assert_eq!(
            after("class A { private readonly int $¦a; }", "Add setter"),
            None
        );
        assert_eq!(after("class A { private $a = ¦5; }", "Add getter"), None);
    }

    #[test]
    fn adds_constructor_parameters() {
        let title = "Add constructor";
        check(
            "class A {\n\tprivate int $¦a;\n\tprivate $b;\n\n\tfunction c() {}\n}",
            title,
            "class A {\n\tprivate int $a;\n\tprivate $b;\n\n\tpublic function __construct(int $a) {\n\t\t$this->a = $a;\n\t}\n\n\tfunction c() {}\n}",
        );
        check(
            "class A {\n\tprivate int $¦a;\n\n\tfunction __construct() {\n\t}\n}",
            title,
            "class A {\n\tprivate int $a;\n\n\tfunction __construct(int $a) {\n\t\t$this->a = $a;\n\t}\n}",
        );
        check(
            "class A {\n\tprivate int $¦a;\n\n\tfunction __construct( $b, $c = 1 ) {\n\t\tparent::__construct();\n\t}\n}",
            title,
            "class A {\n\tprivate int $a;\n\n\tfunction __construct( $b, $c = 1, ?int $a = null ) {\n\t\tparent::__construct();\n\t\t$this->a = $a;\n\t}\n}",
        );
        assert_eq!(
            after(
                "class A { private $¦a; function __construct( $a ) {} }",
                title
            ),
            None
        );
        assert_eq!(after("class A { private $¦a = 1; }", title), None);
    }

    #[test]
    fn checks_expressions() {
        check(
            "if ( $a['b'¦]->c && d() ) {}",
            "Replace with isset()",
            "if ( isset( $a['b']->c ) && d() ) {}",
        );
        check("if (!$¦a) {}", "Replace with empty()", "if (empty($a)) {}");
        check("if ($¦a) {}", "Replace with !empty()", "if (!empty($a)) {}");
        assert_eq!(after("b( $¦a );", "Replace with isset()"), None);
        check(
            "$a = isset( $b['c'] ) ¦? $b[ 'c' ] : 'd';",
            "Replace with '??'",
            "$a = $b[ 'c' ] ?? 'd';",
        );
        assert_eq!(
            after("$a = isset( $b ) ¦? $c : 'd';", "Replace with '??'"),
            None
        );
        assert_eq!(
            after("$a = isset( $b ) ¦? $b : $c = 1;", "Replace with '??'"),
            None
        );
    }
}
