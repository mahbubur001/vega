//! Changes to statements, closures and declarations. Code whose shape they
//! don't know, or with a comment that would get lost, gets no offer.

use tree_sitter::Node;

use crate::actions::Rewrite;

pub(crate) fn statement_rewrites(path: &[Node], text: &str, found: &mut Vec<Rewrite>) {
    let code = Code { text };
    let (Some(token), Some(parent)) = (path.first().copied(), path.get(1).copied()) else {
        return;
    };
    if parent.has_error() {
        return;
    }
    let mut add = |title: &str, node: Node, new: Option<String>| {
        if let Some(new) = new {
            found.push(Rewrite {
                title: title.into(),
                range: node.byte_range(),
                new,
            });
        }
    };
    match (token.kind().to_lowercase().as_str(), parent.kind()) {
        ("if", "if_statement") => {
            add("Invert 'if'", parent, code.invert_if(parent));
            add(
                "Merge with the nested 'if'",
                parent,
                code.merge_nested(parent),
            );
            add("Replace 'if' with '?:'", parent, code.if_to_ternary(parent));
            let is_strict = code.is_strict_chain(parent);
            let title = if is_strict {
                "Replace 'if' with 'switch' (compares with '==')"
            } else {
                "Replace 'if' with 'switch'"
            };
            add(title, parent, code.if_to_switch(parent));
        }
        ("else", "else_clause") => add("Merge 'else' and 'if'", parent, code.merge_else_if(parent)),
        ("elseif", "else_if_clause") => {
            if let Some(whole) = parent.parent() {
                add(
                    "Split 'elseif' into 'else' and 'if'",
                    whole,
                    code.split_else_if(whole, parent),
                )
            }
        }
        ("&&", "binary_expression") => {
            let statement = path.get(3).filter(|_| {
                path.get(2)
                    .is_some_and(|node| node.kind() == "parenthesized_expression")
            });
            if let Some(statement) = statement.filter(|node| node.kind() == "if_statement") {
                add(
                    "Split into two 'if's",
                    *statement,
                    code.split_condition(*statement, parent),
                );
            }
        }
        ("?", "conditional_expression") => {
            if let Some((statement, new)) = code.ternary_to_if(parent) {
                add("Replace '?:' with 'if'", statement, Some(new));
            }
        }
        ("switch", "switch_statement") => add(
            "Replace 'switch' with 'if'",
            parent,
            code.switch_to_if(parent),
        ),
        ("array" | "[", "array_creation_expression") => {
            let written = code.of(parent);
            if written.starts_with('[') {
                let new = format!("array({})", &written[1..written.len() - 1]);
                add("Replace '[]' with 'array()'", parent, Some(new));
            } else if let Some(open) = written.find('(') {
                // A comment may stand between `array` and `(`.
                let is_plain = written[5..open].trim().is_empty();
                let new = format!("[{}]", &written[open + 1..written.len() - 1]);
                add(
                    "Replace 'array()' with '[]'",
                    parent,
                    is_plain.then_some(new),
                );
            }
        }
        ("fn" | "=>", "arrow_function") => add(
            "Replace with a closure",
            parent,
            code.arrow_to_closure(parent),
        ),
        ("function", "anonymous_function") => add(
            "Replace with an arrow function",
            parent,
            code.closure_to_arrow(parent),
        ),
        ("public" | "protected" | "private", "visibility_modifier") => {
            // Those of an interface are always public.
            let in_interface = path
                .iter()
                .any(|node| node.kind() == "interface_declaration");
            let is_abstract = path.get(2).is_some_and(|declaration| {
                declaration
                    .children(&mut declaration.walk())
                    .any(|child| child.kind() == "abstract_modifier")
            });
            for new in ["public", "protected", "private"] {
                let is_allowed = !in_interface && !(is_abstract && new == "private");
                if is_allowed && !token.kind().eq_ignore_ascii_case(new) {
                    add(&format!("Make {new}"), parent, Some(new.into()));
                }
            }
        }
        _ => {}
    }

    let is_heading = matches!(token.kind(), "function" | "name");
    let is_function = matches!(parent.kind(), "function_definition" | "method_declaration");
    if is_heading
        && is_function
        && let Some(new) = code.doc_comment(parent)
    {
        let start = parent.start_byte();
        let first = text[start..].chars().next().map_or(0, char::len_utf8);
        found.push(Rewrite {
            title: "Add a doc comment".into(),
            range: start..start + first,
            new: format!("{new}{}", &text[start..start + first]),
        });
    }
}

struct Code<'a> {
    text: &'a str,
}

impl<'a> Code<'a> {
    fn of(&self, node: Node) -> &'a str {
        &self.text[node.byte_range()]
    }

    /// The white space before the line `node` starts on.
    fn indent(&self, node: Node) -> &'a str {
        let line = self.text[..node.start_byte()]
            .rfind('\n')
            .map_or(0, |at| at + 1);
        let rest = &self.text[line..];
        &rest[..rest.len() - rest.trim_start_matches([' ', '\t']).len()]
    }

    /// One step of indentation, as the block has it.
    fn step(&self, block: Node) -> String {
        let outer = self.indent(block);
        statements(block)
            .first()
            .and_then(|first| self.indent(*first).strip_prefix(outer))
            .filter(|step| !step.is_empty())
            .unwrap_or("\t")
            .to_string()
    }

    /// The code between the parentheses, and whether it has spaces around it.
    fn condition(&self, statement: Node<'a>) -> Option<(Node<'a>, bool)> {
        let whole = statement.child_by_field_name("condition")?;
        let inner = whole.named_child(0)?;
        (whole.named_child_count() == 1).then(|| (inner, self.of(whole).starts_with("( ")))
    }

    /// The body, when it has braces.
    fn block(&self, statement: Node<'a>) -> Option<Node<'a>> {
        statement
            .child_by_field_name("body")
            .filter(|body| body.kind() == "compound_statement")
    }

    fn alternatives(&self, statement: Node<'a>) -> Vec<Node<'a>> {
        statement
            .children_by_field_name("alternative", &mut statement.walk())
            .collect()
    }

    /// The only alternative, an `else` with braces.
    fn plain_else(&self, statement: Node<'a>) -> Option<Node<'a>> {
        match self.alternatives(statement).as_slice() {
            [only] if only.kind() == "else_clause" => self.block(*only),
            _ => None,
        }
    }

    /// Whether every comment in `node` is in one of `kept`.
    fn keeps_comments(&self, node: Node, kept: &[Node]) -> bool {
        if kept.contains(&node) {
            return true;
        }
        node.kind() != "comment"
            && node
                .children(&mut node.walk())
                .all(|child| self.keeps_comments(child, kept))
    }

    /// `node` as a part of `&&` or in front of `?`.
    fn operand(&self, node: Node, spaced: bool) -> String {
        let code = self.of(node);
        if is_tight(node, self.text) {
            code.to_string()
        } else {
            parenthesized(code, spaced)
        }
    }

    fn negated(&self, condition: Node, spaced: bool) -> String {
        let code = self.of(condition);
        if condition.kind() == "unary_op_expression"
            && let Some(argument) = condition.child_by_field_name("argument")
            && code.starts_with('!')
        {
            let inner = argument
                .named_child(0)
                .filter(|_| argument.kind() == "parenthesized_expression");
            return self.of(inner.unwrap_or(argument)).to_string();
        }
        if condition.kind() == "binary_expression"
            && let Some(operator) = condition.child_by_field_name("operator")
        {
            // Not `<`: with NAN or null its opposite isn't `>=`.
            let opposite = match self.of(operator) {
                "==" => "!=",
                "!=" | "<>" => "==",
                "===" => "!==",
                "!==" => "===",
                _ => "",
            };
            if !opposite.is_empty() {
                let at = operator.start_byte() - condition.start_byte();
                let after = operator.end_byte() - condition.start_byte();
                return format!("{}{opposite}{}", &code[..at], &code[after..]);
            }
        }
        let space = if spaced { " " } else { "" };
        if is_primary(condition) {
            format!("!{space}{code}")
        } else {
            format!("!{space}{}", parenthesized(code, spaced))
        }
    }

    fn invert_if(&self, statement: Node<'a>) -> Option<String> {
        let (condition, spaced) = self.condition(statement)?;
        let body = self.block(statement)?;
        let other = self.plain_else(statement)?;
        let between = &self.text[body.end_byte()..other.start_byte()];
        Some(format!(
            "{}{}{}{}{between}{}",
            &self.text[statement.start_byte()..condition.start_byte()],
            self.negated(condition, spaced),
            &self.text[condition.end_byte()..body.start_byte()],
            self.of(other),
            self.of(body),
        ))
    }

    fn merge_nested(&self, statement: Node<'a>) -> Option<String> {
        let (condition, spaced) = self.condition(statement)?;
        let body = self.block(statement)?;
        let inner = only_statement(body).filter(|inner| inner.kind() == "if_statement")?;
        let (inner_condition, _) = self.condition(inner)?;
        let inner_body = self.block(inner)?;
        if !self.alternatives(statement).is_empty()
            || !self.alternatives(inner).is_empty()
            || !self.keeps_comments(statement, &[condition, inner_condition, inner_body])
        {
            return None;
        }
        Some(format!(
            "{}{} && {}{}{}",
            &self.text[statement.start_byte()..condition.start_byte()],
            self.operand(condition, spaced),
            self.operand(inner_condition, spaced),
            &self.text[condition.end_byte()..body.start_byte()],
            self.moved(inner_body, self.indent(inner), self.indent(statement))?,
        ))
    }

    /// The code of `node` with its lines at another indentation.
    fn moved(&self, node: Node, from: &str, to: &str) -> Option<String> {
        let code = self.of(node);
        // The lines of a text are its value.
        if from != to && has_long_text(node, self.text) {
            return None;
        }
        let lines: Vec<String> = code
            .split('\n')
            .enumerate()
            .map(|(ix, line)| match line.strip_prefix(from) {
                Some(rest) if ix > 0 && !line.trim().is_empty() => format!("{to}{rest}"),
                _ => line.to_string(),
            })
            .collect();
        Some(lines.join("\n"))
    }

    fn split_condition(&self, statement: Node<'a>, and: Node<'a>) -> Option<String> {
        let (condition, _) = self.condition(statement)?;
        let body = self.block(statement)?;
        let (left, right) = (
            and.child_by_field_name("left")?,
            and.child_by_field_name("right")?,
        );
        if condition != and
            || !self.alternatives(statement).is_empty()
            || !self.keeps_comments(statement, &[left, right, body])
        {
            return None;
        }
        let outer = self.indent(statement);
        let inner = format!("{outer}{}", self.step(body));
        let head = &self.text[statement.start_byte()..condition.start_byte()];
        let tail = &self.text[condition.end_byte()..body.start_byte()];
        Some(format!(
            "{head}{}{tail}{{\n{inner}{head}{}{tail}{}\n{outer}}}",
            self.of(left),
            self.of(right),
            self.moved(body, outer, &inner)?,
        ))
    }

    fn merge_else_if(&self, clause: Node<'a>) -> Option<String> {
        let body = self.block(clause)?;
        let inner = only_statement(body).filter(|inner| inner.kind() == "if_statement")?;
        if self.block(inner).is_none() || !self.keeps_comments(clause, &[inner]) {
            return None;
        }
        let code = self.moved(inner, self.indent(inner), self.indent(clause))?;
        Some(format!("else{code}"))
    }

    fn split_else_if(&self, whole: Node<'a>, clause: Node<'a>) -> Option<String> {
        let body = self.block(clause)?;
        let outer = self.indent(whole);
        let step = self.step(body);
        let start = clause.start_byte();
        // From `if` to the end, with the clauses that follow.
        let rest = &self.text[start + "else".len()..whole.end_byte()];
        if has_long_text(whole, self.text) {
            return None;
        }
        let rest: Vec<String> = rest
            .split('\n')
            .enumerate()
            .map(|(ix, line)| {
                if ix == 0 || line.trim().is_empty() {
                    line.to_string()
                } else {
                    format!("{step}{line}")
                }
            })
            .collect();
        Some(format!(
            "{}else {{\n{outer}{step}{}\n{outer}}}",
            &self.text[whole.start_byte()..start],
            rest.join("\n"),
        ))
    }

    /// `$a = …;` or `return …;`: what stands before the value, and the value.
    fn result(&self, statement: Node<'a>) -> Option<(&'a str, Node<'a>)> {
        let value = match statement.kind() {
            "return_statement" => statement.named_child(0)?,
            "expression_statement" => {
                let assignment = statement.named_child(0)?;
                if assignment.kind() != "assignment_expression" {
                    return None;
                }
                assignment.child_by_field_name("right")?
            }
            _ => return None,
        };
        Some((
            &self.text[statement.start_byte()..value.start_byte()],
            value,
        ))
    }

    fn if_to_ternary(&self, statement: Node<'a>) -> Option<String> {
        let (condition, spaced) = self.condition(statement)?;
        let (yes, no) = (self.block(statement)?, self.plain_else(statement)?);
        let (head, yes) = self.result(only_statement(yes)?)?;
        let (other_head, no) = self.result(only_statement(no)?)?;
        if head.trim_end() != other_head.trim_end()
            || !self.keeps_comments(statement, &[condition, yes, no])
        {
            return None;
        }
        let part = |node: Node| {
            if is_loose(node) {
                parenthesized(self.of(node), spaced)
            } else {
                self.of(node).to_string()
            }
        };
        Some(format!(
            "{head}{} ? {} : {};",
            part(condition),
            part(yes),
            part(no)
        ))
    }

    fn ternary_to_if(&self, ternary: Node<'a>) -> Option<(Node<'a>, String)> {
        let mut statement = ternary.parent()?;
        if statement.kind() == "assignment_expression" {
            statement = statement.parent()?;
        }
        let (head, value) = self.result(statement)?;
        let (condition, yes, no) = (
            ternary.child_by_field_name("condition")?,
            // `?:` has none.
            ternary.child_by_field_name("body")?,
            ternary.child_by_field_name("alternative")?,
        );
        let holds_statements = statement
            .parent()
            .is_some_and(|parent| matches!(parent.kind(), "compound_statement" | "program"));
        if value != ternary
            || !holds_statements
            || !self.keeps_comments(statement, &[condition, yes, no])
        {
            return None;
        }
        let condition = condition
            .named_child(0)
            .filter(|_| condition.kind() == "parenthesized_expression")
            .unwrap_or(condition);
        let outer = self.indent(statement);
        let step = statement
            .parent()
            .filter(|parent| parent.kind() == "compound_statement")
            .map_or("\t".to_string(), |parent| self.step(parent));
        // WordPress has spaces inside parentheses.
        let pad = if self.text.contains("if ( ") { " " } else { "" };
        Some((
            statement,
            format!(
                "if ({pad}{}{pad}) {{\n{outer}{step}{head}{};\n{outer}}} else {{\n{outer}{step}{head}{};\n{outer}}}",
                self.of(condition),
                self.of(yes),
                self.of(no),
            ),
        ))
    }

    /// `$a == 'x'`: `$a`, `'x'` and whether it is `===`.
    fn comparison(&self, condition: Node<'a>) -> Option<(Node<'a>, Node<'a>, bool)> {
        if condition.kind() != "binary_expression" {
            return None;
        }
        let is_strict = match self.of(condition.child_by_field_name("operator")?) {
            "==" => false,
            "===" => true,
            _ => return None,
        };
        let (left, right) = (
            condition.child_by_field_name("left")?,
            condition.child_by_field_name("right")?,
        );
        if is_fixed(right) && is_steady(left) {
            Some((left, right, is_strict))
        } else if is_fixed(left) && is_steady(right) {
            Some((right, left, is_strict))
        } else {
            None
        }
    }

    fn is_strict_chain(&self, statement: Node<'a>) -> bool {
        std::iter::once(statement)
            .chain(self.alternatives(statement))
            .filter_map(|part| self.comparison(self.condition(part)?.0))
            .any(|(_, _, is_strict)| is_strict)
    }

    fn if_to_switch(&self, statement: Node<'a>) -> Option<String> {
        let (_, spaced) = self.condition(statement)?;
        let alternatives = self.alternatives(statement);
        if !alternatives
            .first()
            .is_some_and(|first| first.kind() == "else_if_clause")
        {
            return None;
        }
        let outer = self.indent(statement);
        let step = self.step(self.block(statement)?);
        let pad = if spaced { " " } else { "" };
        let mut subject: Option<&str> = None;
        let mut code = String::new();
        let mut kept = Vec::new();
        for part in std::iter::once(statement).chain(alternatives) {
            let body = self.block(part)?;
            if leaves_loop(body) {
                return None;
            }
            if part.kind() == "else_clause" {
                code.push_str(&format!("{outer}{step}default:\n"));
            } else {
                let (condition, _) = self.condition(part)?;
                let (left, right, _) = self.comparison(condition)?;
                if *subject.get_or_insert(self.of(left)) != self.of(left) {
                    return None;
                }
                kept.push(condition);
                code.push_str(&format!("{outer}{step}case {}:\n", self.of(right)));
            }
            kept.push(body);
            code.push_str(&self.lines(body, &format!("{outer}{step}{step}"))?);
            if !statements(body).last().is_some_and(|last| ends_here(*last)) {
                code.push_str(&format!("{outer}{step}{step}break;\n"));
            }
        }
        if !self.keeps_comments(statement, &kept) {
            return None;
        }
        Some(format!(
            "switch ({pad}{}{pad}) {{\n{code}{outer}}}",
            subject?
        ))
    }

    /// The lines inside a block, at `indent`.
    fn lines(&self, block: Node, indent: &str) -> Option<String> {
        let inner = &self.text[block.start_byte() + 1..block.end_byte() - 1];
        if inner.trim().is_empty() {
            return Some(String::new());
        }
        let first = block.named_child(0)?;
        // `{ foo(); }` on one line.
        if !inner[..first.start_byte() - block.start_byte() - 1].contains('\n') {
            return (!inner.trim().contains('\n')).then(|| format!("{indent}{}\n", inner.trim()));
        }
        let old = self.indent(first);
        if old != indent && has_long_text(block, self.text) {
            return None;
        }
        let mut code = String::new();
        for line in inner
            .trim_start_matches([' ', '\t', '\r'])
            .trim_start_matches('\n')
            .trim_end()
            .split('\n')
        {
            if !line.trim().is_empty() {
                match line.strip_prefix(old) {
                    Some(rest) => {
                        code.push_str(indent);
                        code.push_str(rest);
                    }
                    None => code.push_str(line),
                }
            }
            code.push('\n');
        }
        Some(code)
    }

    fn switch_to_if(&self, statement: Node<'a>) -> Option<String> {
        let (subject, spaced) = self.condition(statement)?;
        if !is_steady(subject) || !self.keeps_comments(statement, &[]) {
            return None;
        }
        let block = statement.child_by_field_name("body")?;
        if !self.of(block).starts_with('{') {
            return None;
        }
        let outer = self.indent(statement);
        let cases: Vec<Node> = block.named_children(&mut block.walk()).collect();
        let step = cases
            .first()
            .and_then(|case| self.indent(*case).strip_prefix(outer))
            .filter(|step| !step.is_empty())
            .unwrap_or("\t");
        let pad = if spaced { " " } else { "" };
        let mut code = String::new();
        let mut tests: Vec<String> = Vec::new();
        let count = cases.len();
        for (ix, case) in cases.into_iter().enumerate() {
            let value = case.child_by_field_name("value");
            let mut body: Vec<Node> = case
                .named_children(&mut case.walk())
                .filter(|child| Some(*child) != value)
                .collect();
            if let Some(value) = value {
                if !is_fixed(value) {
                    return None;
                }
                tests.push(format!("{} == {}", self.of(subject), self.of(value)));
            } else if ix + 1 != count || !tests.is_empty() || ix == 0 {
                // `default` has to be last and on its own.
                return None;
            }
            if body.is_empty() && ix + 1 != count {
                if value.is_none() {
                    return None;
                }
                continue;
            }
            let last = body.last().copied();
            match last {
                Some(last) if last.kind() == "break_statement" => {
                    if last.named_child_count() > 0 {
                        return None;
                    }
                    body.pop();
                }
                Some(last) if ends_here(last) && last.kind() != "continue_statement" => {}
                // The last one needs no `break`.
                _ if ix + 1 == count => {}
                _ => return None,
            }
            if body.iter().any(|statement| leaves_loop(*statement)) {
                return None;
            }
            code.push_str(if value.is_none() {
                " else "
            } else if code.is_empty() {
                "if "
            } else {
                " elseif "
            });
            if value.is_some() {
                code.push_str(&format!("({pad}{}{pad}) ", tests.join(" || ")));
                tests.clear();
            }
            code.push_str("{\n");
            for statement in body {
                let indent = format!("{outer}{step}");
                let moved = self.moved(statement, self.indent(statement), &indent)?;
                code.push_str(&format!("{indent}{moved}\n"));
            }
            code.push_str(&format!("{outer}}}"));
        }
        (tests.is_empty() && !code.is_empty()).then_some(code)
    }

    fn arrow_to_closure(&self, arrow: Node<'a>) -> Option<String> {
        let body = arrow.child_by_field_name("body")?;
        let parameters = arrow.child_by_field_name("parameters")?;
        let returned = arrow.child_by_field_name("return_type");
        if !self.keeps_comments(arrow, &[body, parameters])
            || returned.is_some_and(|kind| {
                matches!(self.of(kind).to_lowercase().as_str(), "void" | "never")
            })
        {
            return None;
        }
        let names = self.captured(body, parameters)?;
        let spaced = self.of(parameters).starts_with("( ") || self.text.contains("function( ");
        let pad = if spaced { " " } else { "" };
        let mut head = String::new();
        if arrow.child_by_field_name("static_modifier").is_some() {
            head.push_str("static ");
        }
        head.push_str("function ");
        if arrow.child_by_field_name("reference_modifier").is_some() {
            head.push('&');
        }
        head.push_str(self.of(parameters));
        if !names.is_empty() {
            head.push_str(&format!(" use ({pad}{}{pad})", names.join(", ")));
        }
        if let Some(returned) = returned {
            head.push_str(&format!(": {}", self.of(returned)));
        }
        let attributes = arrow
            .child_by_field_name("attributes")
            .map(|attributes| format!("{} ", self.of(attributes)))
            .unwrap_or_default();
        Some(format!(
            "{attributes}{head} {{ return {}; }}",
            self.of(body)
        ))
    }

    /// The variables of `body` that come from outside, in order. `None` when
    /// that can't be told.
    fn captured(&self, body: Node, parameters: Node) -> Option<Vec<&'a str>> {
        let mut own = Vec::new();
        self.variables(parameters, &mut own)?;
        let mut used = Vec::new();
        self.variables(body, &mut used)?;
        let mut names = Vec::new();
        for name in used {
            let is_global = name.starts_with("$_") || name == "$GLOBALS";
            if name != "$this" && !is_global && !own.contains(&name) && !names.contains(&name) {
                names.push(name);
            }
        }
        Some(names)
    }

    fn variables(&self, node: Node, names: &mut Vec<&'a str>) -> Option<()> {
        match node.kind() {
            "variable_name" => names.push(self.of(node)),
            // Theirs and ours can't be told apart by name alone.
            "dynamic_variable_name"
            | "arrow_function"
            | "anonymous_function"
            | "include_expression"
            | "include_once_expression"
            | "require_expression"
            | "require_once_expression" => return None,
            "function_call_expression" => {
                let name = self
                    .of(node.child_by_field_name("function")?)
                    .to_lowercase();
                if matches!(
                    name.trim_start_matches('\\'),
                    "compact" | "extract" | "get_defined_vars" | "func_get_args" | "eval"
                ) {
                    return None;
                }
                for child in node.children(&mut node.walk()) {
                    self.variables(child, names)?;
                }
            }
            _ => {
                for child in node.children(&mut node.walk()) {
                    self.variables(child, names)?;
                }
            }
        }
        Some(())
    }

    fn closure_to_arrow(&self, closure: Node<'a>) -> Option<String> {
        let body = closure.child_by_field_name("body")?;
        let parameters = closure.child_by_field_name("parameters")?;
        let statement = only_statement(body).filter(|node| node.kind() == "return_statement")?;
        let value = statement.named_child(0)?;
        if !self.keeps_comments(closure, &[parameters, value]) {
            return None;
        }
        let taken = closure
            .named_children(&mut closure.walk())
            .find(|child| child.kind() == "anonymous_function_use_clause");
        let mut names = Vec::new();
        if let Some(taken) = taken {
            // `&$a` changes the variable outside, which `fn` can't.
            if self.of(taken).contains('&') {
                return None;
            }
            self.variables(taken, &mut names)?;
        }
        // One it doesn't take is empty here, but `fn` would find it outside.
        let captured = self.captured(value, parameters)?;
        if captured.iter().any(|name| !names.contains(name)) {
            return None;
        }
        let mut head = String::new();
        if let Some(attributes) = closure.child_by_field_name("attributes") {
            head.push_str(&format!("{} ", self.of(attributes)));
        }
        if closure.child_by_field_name("static_modifier").is_some() {
            head.push_str("static ");
        }
        head.push_str("fn");
        if closure.child_by_field_name("reference_modifier").is_some() {
            head.push('&');
        }
        head.push_str(self.of(parameters));
        if let Some(returned) = closure.child_by_field_name("return_type") {
            head.push_str(&format!(": {}", self.of(returned)));
        }
        Some(format!("{head} => {}", self.of(value)))
    }

    /// `@param` and `@return` lines, up to where the function starts.
    fn doc_comment(&self, function: Node<'a>) -> Option<String> {
        let has_one = function
            .prev_sibling()
            .is_some_and(|before| before.kind() == "comment" && self.of(before).starts_with("/**"));
        if has_one {
            return None;
        }
        let kind = |node: Option<Node>| match node {
            Some(node) => match self.of(node).strip_prefix('?') {
                Some(kind) => format!("{kind}|null"),
                None => self.of(node).to_string(),
            },
            None => "mixed".into(),
        };
        let indent = self.indent(function);
        let mut lines = Vec::new();
        let parameters = function.child_by_field_name("parameters")?;
        for parameter in parameters.named_children(&mut parameters.walk()) {
            if let Some(name) = parameter.child_by_field_name("name") {
                let dots = if parameter.kind() == "variadic_parameter" {
                    "..."
                } else {
                    ""
                };
                lines.push(format!(
                    " * @param {} {dots}{}",
                    kind(parameter.child_by_field_name("type")),
                    self.of(name).trim_start_matches('&'),
                ));
            }
        }
        let name = self.of(function.child_by_field_name("name")?);
        if !matches!(name, "__construct" | "__destruct") {
            let returned = function.child_by_field_name("return_type");
            let returned = match (returned, function.child_by_field_name("body")) {
                (None, Some(body)) if !returns_value(body) => "void".to_string(),
                _ => kind(returned),
            };
            if !lines.is_empty() {
                lines.push(" *".into());
            }
            lines.push(format!(" * @return {returned}"));
        }
        if lines.is_empty() {
            return None;
        }
        let lines = lines.join(&format!("\n{indent}"));
        Some(format!("/**\n{indent}{lines}\n{indent} */\n{indent}"))
    }
}

fn parenthesized(code: &str, spaced: bool) -> String {
    if spaced {
        format!("( {code} )")
    } else {
        format!("({code})")
    }
}

fn statements<'tree>(block: Node<'tree>) -> Vec<Node<'tree>> {
    block
        .named_children(&mut block.walk())
        .filter(|child| child.kind() != "comment")
        .collect()
}

fn only_statement(block: Node) -> Option<Node> {
    match statements(block).as_slice() {
        [only] => Some(*only),
        _ => None,
    }
}

fn is_primary(node: Node) -> bool {
    matches!(
        node.kind(),
        "variable_name"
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
            | "name"
            | "qualified_name"
            | "boolean"
    )
}

/// Binds at least as tight as `&&`.
fn is_tight(node: Node, text: &str) -> bool {
    if node.kind() == "binary_expression" {
        let operator = node
            .child_by_field_name("operator")
            .map(|operator| text[operator.byte_range()].to_lowercase());
        let is_loose = operator
            .is_none_or(|operator| matches!(operator.as_str(), "||" | "??" | "and" | "or" | "xor"));
        return !is_loose
            && node
                .child_by_field_name("right")
                .is_some_and(|right| is_tight(right, text));
    }
    if node.kind() == "unary_op_expression" {
        // `!$a = 1` reaches to its end.
        return node
            .child_by_field_name("argument")
            .is_some_and(|argument| is_tight(argument, text));
    }
    is_primary(node) || is_fixed(node)
}

/// Binds looser than `?:`, or is one.
fn is_loose(node: Node) -> bool {
    match node.kind() {
        "binary_expression" => {
            let is_word = node
                .child_by_field_name("operator")
                .is_some_and(|operator| {
                    matches!(
                        operator.kind().to_lowercase().as_str(),
                        "and" | "or" | "xor"
                    )
                });
            is_word || node.child_by_field_name("right").is_some_and(is_loose)
        }
        "unary_op_expression" => node.child_by_field_name("argument").is_some_and(is_loose),
        "array_creation_expression"
        | "string"
        | "encapsed_string"
        | "object_creation_expression"
        | "cast_expression"
        | "clone_expression" => false,
        _ => !(is_primary(node) || is_fixed(node)),
    }
}

/// A value that is the same every time and has no side effects.
fn is_fixed(node: Node) -> bool {
    match node.kind() {
        "integer"
        | "float"
        | "boolean"
        | "null"
        | "string"
        | "name"
        | "qualified_name"
        | "class_constant_access_expression" => true,
        "encapsed_string" => node
            .named_children(&mut node.walk())
            .all(|child| matches!(child.kind(), "string_content" | "escape_sequence")),
        _ => false,
    }
}

/// Reading it again gives the same value.
fn is_steady(node: Node) -> bool {
    match node.kind() {
        "variable_name" => true,
        "member_access_expression" | "subscript_expression" => node
            .named_children(&mut node.walk())
            .all(|child| is_steady(child) || is_fixed(child)),
        _ => false,
    }
}

fn ends_here(statement: Node) -> bool {
    match statement.kind() {
        "return_statement" | "exit_statement" | "continue_statement" => true,
        "expression_statement" => statement
            .named_child(0)
            .is_some_and(|child| child.kind() == "throw_expression"),
        _ => false,
    }
}

/// Whether it has a `break` or `continue` for something around it. Inside a
/// `switch` they would mean the `switch`.
fn leaves_loop(node: Node) -> bool {
    match node.kind() {
        "break_statement" | "continue_statement" => true,
        "function_definition" | "class_declaration" | "anonymous_function" => false,
        // `break 2` may still mean ours.
        "while_statement" | "do_statement" | "for_statement" | "foreach_statement"
        | "switch_statement" => {
            let mut nodes = vec![node];
            while let Some(node) = nodes.pop() {
                if matches!(node.kind(), "break_statement" | "continue_statement")
                    && node.named_child_count() > 0
                {
                    return true;
                }
                nodes.extend(node.named_children(&mut node.walk()));
            }
            false
        }
        _ => node.named_children(&mut node.walk()).any(leaves_loop),
    }
}

/// A string or HTML of more than one line.
fn has_long_text(node: Node, text: &str) -> bool {
    match node.kind() {
        "string"
        | "encapsed_string"
        | "heredoc"
        | "nowdoc"
        | "text_interpolation"
        | "shell_command_expression" => text[node.byte_range()].contains('\n'),
        _ => node
            .named_children(&mut node.walk())
            .any(|child| has_long_text(child, text)),
    }
}

fn returns_value(node: Node) -> bool {
    match node.kind() {
        "return_statement" => node.named_child_count() > 0,
        "yield_expression" => true,
        "function_definition" | "class_declaration" | "anonymous_function" | "arrow_function" => {
            false
        }
        _ => node.named_children(&mut node.walk()).any(returns_value),
    }
}

#[cfg(test)]
mod tests {
    use crate::actions::{Rewrite, rewrites};

    fn at(text: &str, offset: usize) -> Vec<Rewrite> {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_php::LANGUAGE_PHP.into())
            .unwrap();
        let tree = parser.parse(text, None).unwrap();
        rewrites(tree.root_node(), text, offset)
    }

    /// The code after the action; the cursor is at `¦`.
    fn after(code: &str, title: &str) -> Option<String> {
        let code = format!("<?php\n{code}");
        let offset = code.find('¦').unwrap();
        let mut text = code.replacen('¦', "", 1);
        let rewrite = at(&text, offset)
            .into_iter()
            .find(|rewrite| rewrite.title.starts_with(title))?;
        text.replace_range(rewrite.range, &rewrite.new);
        Some(text["<?php\n".len()..].to_string())
    }

    #[track_caller]
    fn check(code: &str, title: &str, expected: &str) {
        assert_eq!(after(code, title).as_deref(), Some(expected), "{code}");
    }

    #[test]
    fn inverts_if() {
        check(
            "¦if ( $a === 1 ) {\n\tb();\n} else {\n\tc();\n}",
            "Invert",
            "if ( $a !== 1 ) {\n\tc();\n} else {\n\tb();\n}",
        );
        check(
            "¦if (!$a) { b(); } else { c(); }",
            "Invert",
            "if ($a) { c(); } else { b(); }",
        );
        check(
            "¦if ( $a && $b ) { b(); } else { c(); }",
            "Invert",
            "if ( ! ( $a && $b ) ) { c(); } else { b(); }",
        );
        check(
            "¦if ($a < 1) { b(); } else { c(); }",
            "Invert",
            "if (!($a < 1)) { c(); } else { b(); }",
        );
        assert_eq!(after("¦if ( $a ) { b(); }", "Invert"), None);
    }

    #[test]
    fn merges_and_splits_if() {
        let nested = "if ( $a || $b ) {\n\tif ( $c ) {\n\t\td();\n\t}\n}";
        let merged = "if ( ( $a || $b ) && $c ) {\n\td();\n}";
        check(&format!("¦{nested}"), "Merge", merged);
        check(
            "if ( $a ¦&& $c ) {\n\td();\n}",
            "Split into",
            "if ( $a ) {\n\tif ( $c ) {\n\t\td();\n\t}\n}",
        );
        assert_eq!(
            after("¦if ($a) { if ($b) { c(); } else { d(); } }", "Merge"),
            None
        );
        assert_eq!(
            after("¦if ($a) { /* why */ if ($b) { c(); } }", "Merge"),
            None
        );
        assert_eq!(
            after("if ($a ¦&& $b) { c(); } else { d(); }", "Split into"),
            None
        );
    }

    #[test]
    fn merges_and_splits_elseif() {
        let split =
            "if ( $a ) {\n\tb();\n} else {\n\tif ( $c ) {\n\t\td();\n\t} else {\n\t\te();\n\t}\n}";
        let merged = "if ( $a ) {\n\tb();\n} elseif ( $c ) {\n\td();\n} else {\n\te();\n}";
        check(&split.replacen("else", "¦else", 1), "Merge 'else'", merged);
        check(
            &merged.replacen("elseif", "¦elseif", 1),
            "Split 'elseif'",
            split,
        );
    }

    #[test]
    fn changes_if_and_ternary() {
        let long = "if ( $a ) {\n\t$b = 1;\n} else {\n\t$b = c( 2 );\n}";
        check(
            &format!("¦{long}"),
            "Replace 'if' with '?:'",
            "$b = $a ? 1 : c( 2 );",
        );
        check(
            "if ( 1 ) {\n\treturn $a ¦? 1 : 2;\n}",
            "Replace '?:'",
            "if ( 1 ) {\n\tif ( $a ) {\n\t\treturn 1;\n\t} else {\n\t\treturn 2;\n\t}\n}",
        );
        assert_eq!(after("$a ¦?: 2;", "Replace '?:'"), None);
        assert_eq!(after("foo( $a ¦? 1 : 2 );", "Replace '?:'"), None);
        assert_eq!(
            after(
                "¦if ($a) { $b = 1; } else { $c = 1; }",
                "Replace 'if' with '?:'"
            ),
            None
        );
    }

    #[test]
    fn changes_if_and_switch() {
        let ifs =
            "if ( $a == 1 ) {\n\tb();\n} elseif ( $a == 'x' ) {\n\treturn 2;\n} else {\n\tc();\n}";
        let switch = "switch ( $a ) {\n\tcase 1:\n\t\tb();\n\t\tbreak;\n\tcase 'x':\n\t\treturn 2;\n\tdefault:\n\t\tc();\n\t\tbreak;\n}";
        check(&format!("¦{ifs}"), "Replace 'if' with 'switch'", switch);
        check(&format!("¦{switch}"), "Replace 'switch'", ifs);
        check(
            "¦switch ($a) {\n\tcase 1:\n\tcase 2:\n\t\tb();\n}",
            "Replace 'switch'",
            "if ($a == 1 || $a == 2) {\n\tb();\n}",
        );
        // Falls through to the next one.
        assert_eq!(
            after(
                "¦switch ($a) { case 1: b(); case 2: c(); }",
                "Replace 'switch'"
            ),
            None
        );
        assert_eq!(
            after(
                "¦switch ($a) { case 1: if ($b) { break; } c(); break; }",
                "Replace 'switch'"
            ),
            None
        );
        assert_eq!(
            after(
                "¦if ($a == 1) { break; } elseif ($a == 2) { b(); }",
                "Replace 'if' with 'switch'"
            ),
            None
        );
    }

    #[test]
    fn changes_arrays_and_closures() {
        check(
            "$a = ¦array( 1, array( 2 ) );",
            "Replace 'array()'",
            "$a = [ 1, array( 2 ) ];",
        );
        check("$a = ¦[1, 2];", "Replace '[]'", "$a = array(1, 2);");
        assert_eq!(after("¦[$a, $b] = c();", "Replace '[]'"), None);
        check(
            "$a = ¦fn( int $x ): int => $x + $y + $this->z;",
            "Replace with a closure",
            "$a = function ( int $x ) use ( $y ): int { return $x + $y + $this->z; };",
        );
        check(
            "$a = ¦function ($x) use ($y) { return $x + $y; };",
            "Replace with an arrow",
            "$a = fn($x) => $x + $y;",
        );
        for no in [
            "$a = ¦function ($x) use (&$y) { return $x + $y; };",
            "$a = ¦function ($x) { return $x + $y; };",
            "$a = ¦function ($x) { b(); return $x; };",
        ] {
            assert_eq!(after(no, "Replace with an arrow"), None, "{no}");
        }
        assert_eq!(
            after(
                "$a = ¦fn($x) => compact('x', 'y');",
                "Replace with a closure"
            ),
            None
        );
    }

    #[test]
    fn changes_declarations() {
        check(
            "class A {\n\tpri¦vate static function b() {}\n}",
            "Make public",
            "class A {\n\tpublic static function b() {}\n}",
        );
        check(
            "class A {\n\tpublic function ¦b( ?int $x, &$y, string ...$z ) {\n\t\treturn 1;\n\t}\n}",
            "Add a doc",
            "class A {\n\t/**\n\t * @param int|null $x\n\t * @param mixed $y\n\t * @param string ...$z\n\t *\n\t * @return mixed\n\t */\n\tpublic function b( ?int $x, &$y, string ...$z ) {\n\t\treturn 1;\n\t}\n}",
        );
        check(
            "function ¦a() { return; }",
            "Add a doc",
            "/**\n * @return void\n */\nfunction a() { return; }",
        );
        assert_eq!(
            after("/** Has one. */\nfunction ¦a() {}", "Add a doc"),
            None
        );
    }

    #[test]
    fn keeps_to_the_allowed_visibility() {
        let method = "abstract class A { abstract pub¦lic function b(); }";
        assert!(after(method, "Make protected").is_some());
        assert_eq!(after(method, "Make private"), None);
        let method = "interface A { pub¦lic function b(); }";
        assert_eq!(after(method, "Make"), None);
    }

    /// Runs code before and after each change with PHP, for many values:
    /// `cargo test -p php_actions statements_do_the_same -- --ignored`
    #[test]
    #[ignore = "needs PHP"]
    #[allow(clippy::disallowed_methods)]
    fn statements_do_the_same_in_php() {
        let conditions = [
            "$a",
            "!$a",
            "$a == $b",
            "$a === $b",
            "$a != 1",
            "$a < $b",
            "$a && $b",
            "$a || $b",
            "$a ?? $b",
            "$a and $b",
            "$a xor $b",
            "$c = $b",
            "!$c = $b",
            "$a ? $b : 1",
            "$a instanceof stdClass",
            "isset($a)",
            "empty($b)",
            "(int) $a",
            "$a . $b",
            "$a || $c = $b",
            "$a + 1 > 1",
            "!($a && $b)",
            "strlen((string) $b)",
            "[$a] == [$b]",
        ];
        let mut codes = Vec::new();
        for one in conditions {
            codes.push(format!(
                "if ({one}) {{\n\techo 1;\n}} else {{\n\techo 2;\n}}\nvar_dump($c);"
            ));
            codes.push(format!(
                "if ({one}) {{\n\t$c = [1];\n}} else {{\n\t$c = $a ?: 2;\n}}\nvar_dump($c);"
            ));
            codes.push(format!("$d = ({one}) ? $a : $b;\nvar_dump($c, $d);"));
            codes.push(format!(
                "$f = fn($a) => {one};\nvar_dump($f(1), $f(0), $c);"
            ));
            codes.push(format!(
                "$f = function ($a) use ($b, $c) {{ return {one}; }};\nvar_dump($f(1), $f(0), $c);"
            ));
            for two in conditions {
                codes.push(format!(
                    "if ({one}) {{\n\tif ({two}) {{\n\t\techo 1;\n\t}}\n}}\nvar_dump($c);"
                ));
                codes.push(format!(
                    "if (({one}) && ({two})) {{\n\techo 1;\n}}\nvar_dump($c);"
                ));
                codes.push(format!(
                    "if ({one}) {{\n\techo 1;\n}} else {{\n\tif ({two}) {{\n\t\techo 2;\n\t}} else {{\n\t\techo 3;\n\t}}\n}}"
                ));
                codes.push(format!(
                    "if ({one}) {{\n\techo 1;\n}} elseif ({two}) {{\n\techo 2;\n}} elseif ($a) {{\n\techo 4;\n}} else {{\n\techo 3;\n}}"
                ));
            }
        }
        for code in [
            "if ($a == 1) {\n\techo 1;\n} elseif ('x' == $a) {\n\techo 2;\n} elseif ($a == null) {\n\techo 3;\n}",
            "if ($a == 0) {\n\t$c = 1;\n} elseif ($a == 'a') {\n\tforeach ([1, 2] as $i) {\n\t\tif ($i) {\n\t\t\tbreak;\n\t\t}\n\t}\n} else {\n\t$c = 3;\n}\nvar_dump($c);",
            "switch ($a) {\n\tcase 1:\n\tcase 'x':\n\t\techo 1;\n\t\tbreak;\n\tcase 0:\n\t\techo 2;\n\t\techo 5;\n\t\tbreak;\n\tdefault:\n\t\techo 3;\n}",
            "switch ($b) {\n\tcase null:\n\t\techo 1;\n\t\tbreak;\n\tcase '1':\n\t\techo 2;\n}",
            "$c = array( 1, 'k' => array( $a ), [ $b ] );\nvar_dump($c);",
        ] {
            codes.push(code.to_string());
        }
        let hex = |code: &str| {
            let bytes: String = code.bytes().map(|byte| format!("{byte:02x}")).collect();
            format!("hex2bin('{bytes}')")
        };
        let mut script = String::from(
            "<?php\nerror_reporting(0);\n$failed = 0; $count = 0;\n\
             function run($code) { $all = ''; \
             $values = [0, 1, '', 'x', '1', null, 1.5, NAN, [], [1], new stdClass]; \
             foreach ($values as $a) { foreach ($values as $b) { ob_start(); \
             try { (function () use ($a, $b, $code) { $c = 'C'; eval($code); })(); } \
             catch (\\Throwable $e) { echo get_class($e), $e->getMessage(); } \
             $all .= ob_get_clean() . '|'; } } \
             /* Object numbers depend on what ran before. */ \
             return preg_replace('/#\\d+/', '#', $all); }\n",
        );
        let mut seen = std::collections::BTreeSet::new();
        let mut titles = std::collections::BTreeMap::new();
        for code in &codes {
            let text = format!("<?php\n{code}\n");
            for offset in "<?php\n".len()..text.len() {
                for rewrite in at(&text, offset) {
                    let changes_result = ["Flip", "changes the result", "compares with"]
                        .iter()
                        .any(|part| rewrite.title.contains(part));
                    if changes_result {
                        continue;
                    }
                    let mut new = text.clone();
                    new.replace_range(rewrite.range.clone(), &rewrite.new);
                    let new = new["<?php\n".len()..].to_string();
                    if !seen.insert((code.clone(), new.clone())) {
                        continue;
                    }
                    *titles.entry(rewrite.title.clone()).or_insert(0) += 1;
                    script.push_str(&format!(
                        "$count++; if (run({0}) !== run({1})) {{ $failed++; if ($failed < 9) \
                         echo {2}, \"\\n\", {0}, \"\\n=> \", {1}, \"\\n\\n\"; }}\n",
                        hex(code),
                        hex(&new),
                        hex(&rewrite.title),
                    ));
                }
            }
        }
        script.push_str("echo \"$count changes, $failed failed\\n\"; exit($failed ? 1 : 0);\n");
        let file = std::env::temp_dir().join("vega_php_statements_check.php");
        std::fs::write(&file, script).unwrap();
        let output = std::process::Command::new("php")
            .arg(&file)
            // Xdebug's `var_dump` prints line numbers, which the changes move.
            .env("XDEBUG_MODE", "off")
            .output()
            .unwrap();
        std::fs::remove_file(&file).unwrap();
        let output_text = String::from_utf8_lossy(&output.stdout);
        println!("{titles:#?}\n{output_text}");
        assert!(output.status.success(), "{output_text}");
    }

    /// Every change in a real project must still be PHP:
    /// `PHP_REPORT=~/project cargo test -p php_actions real_code -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a project"]
    fn real_code_stays_valid() {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_php::LANGUAGE_PHP.into())
            .unwrap();
        let mut folders = vec![std::path::PathBuf::from(
            std::env::var("PHP_REPORT").unwrap(),
        )];
        let mut titles = std::collections::BTreeMap::<String, usize>::new();
        let (mut slowest, mut broken) = (std::time::Duration::ZERO, 0);
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                let path = entry.path();
                let name = entry.file_name();
                if entry.file_type().unwrap().is_dir() {
                    if !["vendor", "node_modules", ".git"]
                        .iter()
                        .any(|skip| name == *skip)
                    {
                        folders.push(path);
                    }
                    continue;
                }
                if path.extension().is_none_or(|extension| extension != "php") {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let tree = parser.parse(&text, None).unwrap();
                if tree.root_node().has_error() {
                    continue;
                }
                let mut nodes = vec![tree.root_node()];
                while let Some(node) = nodes.pop() {
                    nodes.extend(node.children(&mut node.walk()));
                    if node.child_count() > 0 {
                        continue;
                    }
                    let start = std::time::Instant::now();
                    let mut found = Vec::new();
                    let mut path_up = vec![node];
                    while let Some(parent) = path_up.last().unwrap().parent() {
                        path_up.push(parent);
                    }
                    super::statement_rewrites(&path_up, &text, &mut found);
                    crate::members::member_rewrites(&path_up, &text, &mut found);
                    slowest = slowest.max(start.elapsed());
                    for rewrite in found {
                        let count = titles.entry(rewrite.title.clone()).or_default();
                        *count += 1;
                        // Parsing a file for each of thousands takes long.
                        if *count > 150 {
                            continue;
                        }
                        let mut new = text.clone();
                        new.replace_range(rewrite.range.clone(), &rewrite.new);
                        if parser.parse(&new, None).unwrap().root_node().has_error() {
                            broken += 1;
                            println!(
                                "{} {}:\n{}\n=>\n{}\n",
                                path.display(),
                                rewrite.title,
                                &text[rewrite.range],
                                rewrite.new
                            );
                        }
                    }
                }
            }
        }
        println!("{titles:#?}\nslowest {slowest:?}, {broken} broken");
        assert_eq!(broken, 0);
    }
}
