//! The changes themselves: from a syntax tree and a position to new code.

use std::ops::Range;

use tree_sitter::Node;

use crate::literal::{self, Part};

/// A change of one stretch of code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rewrite {
    pub title: String,
    pub range: Range<usize>,
    pub new: String,
}

/// What can be done at `offset`.
pub fn rewrites(root: Node, text: &str, offset: usize) -> Vec<Rewrite> {
    let mut found = Vec::new();
    // At `a|b` both sides count: the end of one token, the start of the next.
    for start in [offset, offset.saturating_sub(1)] {
        let Some(mut node) = root.descendant_for_byte_range(start, start) else {
            continue;
        };
        let mut path = vec![node];
        while let Some(parent) = node.parent() {
            path.push(parent);
            node = parent;
        }
        if path.iter().any(|node| node.is_error() || node.is_missing()) {
            continue;
        }
        operator_rewrites(&path, text, offset, &mut found);
        string_rewrites(&path, text, offset, &mut found);
        crate::statements::statement_rewrites(&path, text, &mut found);
        crate::members::member_rewrites(&path, text, &mut found);
    }
    let mut titles = Vec::new();
    found.retain(|rewrite: &Rewrite| {
        let is_new = !titles.contains(&rewrite.title);
        titles.push(rewrite.title.clone());
        is_new
    });
    found
}

fn operator_rewrites(path: &[Node], text: &str, offset: usize, found: &mut Vec<Rewrite>) {
    let Some(binary) = path
        .get(1)
        .copied()
        .filter(|node| node.kind() == "binary_expression")
    else {
        return;
    };
    let (Some(left), Some(operator), Some(right)) = (
        binary.child_by_field_name("left"),
        binary.child_by_field_name("operator"),
        binary.child_by_field_name("right"),
    ) else {
        return;
    };
    if operator != path[0]
        || offset < operator.start_byte()
        || offset > operator.end_byte()
        || binary.has_error()
    {
        return;
    }
    let old = &text[operator.byte_range()];
    let between = |from: Node, to: Node| &text[from.end_byte()..to.start_byte()];
    let (before, after) = (between(left, operator), between(operator, right));
    // Comments can't change places.
    if !before.trim().is_empty() || !after.trim().is_empty() {
        return;
    }

    let flipped = match old {
        "||" | "&&" | "==" | "===" | "!=" | "!==" | "<>" => Some(old),
        "<" => Some(">"),
        ">" => Some("<"),
        "<=" => Some(">="),
        ">=" => Some("<="),
        _ => None,
    };
    if let Some(new) = flipped {
        let first = if takes_all_after_it(right) {
            format!("({})", &text[right.byte_range()])
        } else {
            text[right.byte_range()].to_string()
        };
        let title = match old {
            "||" | "&&" => format!("Flip '{old}' (may change what runs)"),
            _ if new == old => format!("Flip '{old}'"),
            _ => format!("Flip '{old}' to '{new}'"),
        };
        found.push(Rewrite {
            title,
            range: binary.byte_range(),
            new: format!("{first}{before}{new}{after}{}", &text[left.byte_range()]),
        });
    }

    let other = match old {
        "||" => "&&",
        "&&" => "||",
        _ => return,
    };
    // `&&` binds tighter than `||`, so the parts must stay together.
    let operand = |node: Node| {
        let code = &text[node.byte_range()];
        if other == "&&" && operator_of(node, text) == Some("||") {
            format!("({code})")
        } else {
            code.to_string()
        }
    };
    let new = format!("{}{before}{other}{after}{}", operand(left), operand(right));
    let parent_binds_tighter = other == "||"
        && binary
            .parent()
            .is_some_and(|parent| operator_of(parent, text) == Some("&&"));
    found.push(Rewrite {
        title: format!("Replace '{old}' with '{other}' (changes the result)"),
        range: binary.byte_range(),
        new: if parent_binds_tighter {
            format!("({new})")
        } else {
            new
        },
    });
}

fn operator_of<'a>(node: Node, text: &'a str) -> Option<&'a str> {
    (node.kind() == "binary_expression")
        .then(|| node.child_by_field_name("operator"))
        .flatten()
        .map(|operator| &text[operator.byte_range()])
}

/// `$a && $b = 1`: an assignment at the end would also take what comes to
/// stand behind it.
fn takes_all_after_it(node: Node) -> bool {
    let mut last = Some(node);
    while let Some(node) = last {
        if matches!(
            node.kind(),
            "assignment_expression"
                | "augmented_assignment_expression"
                | "reference_assignment_expression"
                | "conditional_expression"
                | "include_expression"
                | "include_once_expression"
                | "require_expression"
                | "require_once_expression"
                | "print_intrinsic"
                | "throw_expression"
                | "yield_expression"
                | "arrow_function"
        ) {
            return true;
        }
        last = node.child(node.child_count().saturating_sub(1));
    }
    false
}

fn string_rewrites(path: &[Node], text: &str, offset: usize, found: &mut Vec<Rewrite>) {
    let is_string = |node: &Node| {
        matches!(
            node.kind(),
            "string" | "encapsed_string" | "heredoc" | "nowdoc"
        )
    };
    // The outermost one: `"{$list['key']}"` holds a string of its own, which
    // is better left alone.
    if let Some(at) = path.iter().rposition(is_string) {
        let string = path[at];
        let is_innermost = path.iter().position(is_string) == Some(at);
        if string.has_error() || !is_innermost {
            return;
        }
        let parent = path.get(at + 1).copied();
        one_string(string, parent, text, offset, found);
    }

    // `'Hello ' . $name`, from the whole chain.
    let is_dot = |node: &Node| operator_of(*node, text) == Some(".");
    let Some(first) = path.iter().position(is_dot) else {
        return;
    };
    // Not from inside `foo( 'a' )`, which is one part of a chain.
    if path[..first]
        .iter()
        .any(|node| matches!(node.kind(), "arguments" | "parenthesized_expression"))
    {
        return;
    }
    let chain = path[first..].iter().take_while(|node| is_dot(node)).last();
    if let Some(chain) = chain
        && !chain.has_error()
        && let Some(new) = interpolated(*chain, text)
    {
        found.push(Rewrite {
            title: "Replace concatenation with interpolation".into(),
            range: chain.byte_range(),
            new,
        });
    }
}

fn one_string(
    string: Node,
    parent: Option<Node>,
    text: &str,
    offset: usize,
    found: &mut Vec<Rewrite>,
) {
    let mut add = |title: &str, new: String| {
        found.push(Rewrite {
            title: title.into(),
            range: string.byte_range(),
            new,
        })
    };
    if matches!(string.kind(), "heredoc" | "nowdoc") {
        if let Some(new) = literal::from_heredoc(string, text) {
            add("Replace with a quoted string", new);
        }
        return;
    }
    let Some((quote, range, written)) = literal::between_quotes(string, text) else {
        return;
    };
    let has_variables = quote == '"' && literal::has_variables(string, text);
    if quote == '\'' {
        let value = literal::decode_single(written);
        add(
            "Replace quotes with double quotes",
            format!("\"{}\"", literal::encode_double(&value)),
        );
    } else if !has_variables && let Some(value) = literal::decode_double(written) {
        add(
            "Replace quotes with single quotes",
            format!("'{}'", literal::encode_single(&value)),
        );
    }

    let concatenated = |code: String| {
        if parent.is_some_and(|parent| can_hold_concatenation(parent, text)) {
            code
        } else {
            format!("({code})")
        }
    };
    if has_variables
        && let Some(parts) = literal::parts(string, text)
        && parts.iter().any(|part| matches!(part, Part::Text(_)))
    {
        let code: Vec<_> = parts
            .iter()
            .map(|part| match part {
                Part::Text(text) => literal::quoted(text),
                Part::Code(code) => code.clone(),
            })
            .collect();
        add(
            "Replace interpolation with concatenation",
            concatenated(code.join(" . ")),
        );
    }
    if range.start < offset && offset < range.end && literal::is_in_text(string, text, offset) {
        let (first, second) = (&text[range.start..offset], &text[offset..range.end]);
        add(
            "Split the string here",
            concatenated(format!("{quote}{first}{quote} . {quote}{second}{quote}")),
        );
    }
    // `use`, `declare` and the like take no heredoc; a key may, but nobody
    // wants one there.
    if parent.is_none_or(|parent| parent.kind() != "subscript_expression")
        && let Some(new) = literal::to_heredoc(string, text)
    {
        let title = if quote == '\'' {
            "Replace with a nowdoc"
        } else {
            "Replace with a heredoc"
        };
        add(title, new);
    }
}

/// Whether `'a' . 'b'` can stand in `parent` without parentheses.
fn can_hold_concatenation(parent: Node, text: &str) -> bool {
    matches!(
        parent.kind(),
        "expression_statement"
            | "assignment_expression"
            | "augmented_assignment_expression"
            | "argument"
            | "array_element_initializer"
            | "return_statement"
            | "echo_statement"
            | "parenthesized_expression"
            | "sequence_expression"
            | "property_element"
            | "const_element"
    ) || operator_of(parent, text) == Some(".")
}

fn interpolated(chain: Node, text: &str) -> Option<String> {
    let mut operands = Vec::new();
    collect_operands(chain, text, &mut operands)?;
    let mut parts = Vec::new();
    let mut strings = 0;
    for operand in operands {
        match operand.kind() {
            "string" | "encapsed_string" => {
                strings += 1;
                parts.extend(literal::parts(operand, text)?);
            }
            _ if starts_with_variable(operand) => {
                parts.push(Part::Code(text[operand.byte_range()].to_string()));
            }
            _ => return None,
        }
    }
    let has_code = parts.iter().any(|part| matches!(part, Part::Code(_)));
    (strings > 0 && has_code)
        .then(|| literal::joined(&parts))
        .flatten()
}

fn collect_operands<'tree>(
    node: Node<'tree>,
    text: &str,
    found: &mut Vec<Node<'tree>>,
) -> Option<()> {
    if operator_of(node, text) != Some(".") {
        found.push(node);
        return Some(());
    }
    // A comment in between would get lost.
    if node.named_child_count() != 2 {
        return None;
    }
    collect_operands(node.child_by_field_name("left")?, text, found)?;
    collect_operands(node.child_by_field_name("right")?, text, found)
}

/// `$post`, `$post->title`, `$list['key']`, `$post->title()`: what can stand
/// between braces in a string.
fn starts_with_variable(node: Node) -> bool {
    match node.kind() {
        "variable_name" => true,
        "member_access_expression"
        | "nullsafe_member_access_expression"
        | "member_call_expression"
        | "nullsafe_member_call_expression" => node
            .child_by_field_name("object")
            .is_some_and(starts_with_variable),
        "subscript_expression" => node.named_child(0).is_some_and(starts_with_variable),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(code: &str) -> (String, Vec<Rewrite>) {
        // `¦` where the code has a `|` of its own.
        let cursor = if code.contains('¦') { '¦' } else { '|' };
        let offset = code.find(cursor).unwrap();
        let rest = &code[offset + cursor.len_utf8()..];
        let text = format!("<?php\n{}{rest}", &code[..offset]);
        let found = at(&text, offset + "<?php\n".len());
        (text, found)
    }

    fn at(text: &str, offset: usize) -> Vec<Rewrite> {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_php::LANGUAGE_PHP.into())
            .unwrap();
        let tree = parser.parse(text, None).unwrap();
        rewrites(tree.root_node(), text, offset)
    }

    /// The code after the action whose title starts with `title`; the cursor
    /// is the first `|` or `¦`.
    fn after(code: &str, title: &str) -> Option<String> {
        let (mut text, found) = all(code);
        let rewrite = found.into_iter().find(|r| r.title.starts_with(title))?;
        text.replace_range(rewrite.range, &rewrite.new);
        Some(text["<?php\n".len()..].to_string())
    }

    #[track_caller]
    fn check(code: &str, title: &str, expected: &str) {
        assert_eq!(after(code, title).as_deref(), Some(expected), "{code}");
    }

    #[test]
    fn flips_operands() {
        check("$a ||| $b;", "Flip", "$b || $a;");
        check("$a |&& $b = 1;", "Flip", "($b = 1) && $a;");
        check("$a |&& !$b = 1;", "Flip", "(!$b = 1) && $a;");
        check("$a |< 3;", "Flip '<' to '>'", "3 > $a;");
        check("null ===| $a;", "Flip", "$a === null;");
        assert_eq!(after("$a |- $b;", "Flip"), None);
        assert_eq!(after("$a ||| /* why */ $b;", "Flip"), None);
        assert_eq!(after("$abc| || $b;", "Flip"), None);
    }

    #[test]
    fn swaps_and_with_or() {
        check("$a |&& $b;", "Replace '&&'", "$a || $b;");
        check("$a || $b ¦|| $c;", "Replace '||'", "($a || $b) && $c;");
        check("$a |&& $b && $c;", "Replace '&&'", "($a || $b) && $c;");
        check("$a && $b |&& $c;", "Replace '&&'", "$a && $b || $c;");
    }

    #[test]
    fn changes_quotes() {
        check(
            r"$a = 'it\'s| \d $5 $x';",
            "Replace quotes",
            r#"$a = "it's \\d $5 \$x";"#,
        );
        check(
            r#"$a = "say| \"hi\" \$x \d";"#,
            "Replace quotes",
            r#"$a = 'say "hi" $x \d';"#,
        );
        assert_eq!(after(r#"$a = "li|ne\n";"#, "Replace quotes"), None);
        assert_eq!(after(r#"$a = "Hi| $x";"#, "Replace quotes"), None);
        assert_eq!(all(r#"$a = "Hi {$x['ke|y']}";"#).1, []);
    }

    #[test]
    fn turns_concatenation_into_interpolation_and_back() {
        let title = "Replace concatenation";
        check(
            "$a = 'Hi |' . $b->name . \"!\\n\";",
            title,
            r#"$a = "Hi {$b->name}!\n";"#,
        );
        check(
            "$a = 'k: ' |. $b['k'] . '$';",
            title,
            r#"$a = "k: {$b['k']}\$";"#,
        );
        check("$a = \"US$|\" . $b;", title, r#"$a = "US\${$b}";"#);
        assert_eq!(after("$a = 'x|' . foo();", title), None);
        assert_eq!(after("$a = 'x|' . 'y';", title), None);
        assert_eq!(after("$a = \"\\x4|\" . \"1\" . $b;", title), None);

        let title = "Replace interpolation";
        check(
            r#"$a = "Hi| $b[key] {$c->d()}\n";"#,
            title,
            r#"$a = 'Hi ' . $b['key'] . ' ' . $c->d() . "\n";"#,
        );
        check(r#"$a = !"x|$b";"#, title, "$a = !('x' . $b);");
        assert_eq!(after(r#"$a = "$|b";"#, title), None);
        assert_eq!(after(r#"$a = "x| ${b}";"#, title), None);
    }

    #[test]
    fn splits_strings() {
        check("foo( 'ab|cd' );", "Split", "foo( 'ab' . 'cd' );");
        check("$a = 'ab|cd'[0];", "Split", "$a = ('ab' . 'cd')[0];");
        assert_eq!(after("foo( '|cd' );", "Split"), None);
        assert_eq!(after(r"foo( 'a\|'b' );", "Split"), None);
        assert_eq!(after(r#"foo( "a {$b|c}" );"#, "Split"), None);
    }

    #[test]
    fn changes_heredocs() {
        check(
            r"$a = 'it\'s| $5';",
            "Replace with a nowdoc",
            "$a = <<<'TEXT'\nit's $5\nTEXT;",
        );
        check(
            r#"$a = "say| \"$b\"";"#,
            "Replace with a heredoc",
            "$a = <<<TEXT\nsay \"$b\"\nTEXT;",
        );
        check(
            "$a = 'TEXT|';",
            "Replace with a nowdoc",
            "$a = <<<'TEXT_'\nTEXT\nTEXT_;",
        );
        let title = "Replace with a quoted";
        check(
            "$a = <<<'X'\n  it's |$b\n    two\n  X;",
            title,
            "$a = 'it\\'s $b\n  two';",
        );
        check(
            "$a = <<<X\n  say| \"$b\"\n\n  two\n  X;",
            title,
            "$a = \"say \\\"$b\\\"\n\ntwo\";",
        );
    }

    /// Runs the code before and after each change with PHP, from every cursor
    /// position: `cargo test -p php_actions same_result -- --ignored`
    #[test]
    #[ignore = "needs PHP"]
    #[allow(clippy::disallowed_methods)]
    fn same_result_in_php() {
        let setup = "$n = 'N'; $i = 7; $o = ['key' => 'K', 0 => 'zero', 'l' => ['z' => 'Z'], 'N' => 'nn']; \
            $p = new class { public $q = 'Q'; public $r = ['x' => 'X']; function m($a = 'dflt') { return \"m$a\"; } };";
        let codes = [
            r#"'it\'s \\ $5 $n {$n} \d "q" \n'"#,
            r#"'ends with \\'"#,
            r#"'\\\\ \\\' $'"#,
            r#"'{$5 ${n} $_ $ü é'"#,
            r#"''"#,
            r#""""#,
            r#""a \"q\" \$n \\ \d 'x' $ {$ 5""#,
            r#""tab\t\x41\101\u{1F600} \\n""#,
            r#""$n""#,
            r#""Hi \"$n\" $o[key] $o[0] $o[$n] $p->q {$o['l']['z']} \n \d {$p->m("in \"quotes\"")}""#,
            r#""$n$i{$n}""#,
            r#""\\$n \\\$n $""#,
            r#"'Hi ' . $n . '!' . "\n" . $o['key'] . $p->r['x'] . $p->m('a') . ' $n {'"#,
            r#""cost $" . $i . '$' . $n . "{" . $n . '}' . "\\" . $n"#,
            r#"'{' . "$n" . '$' . "n""#,
            r#"$n . "\x4" . '1'"#,
            r#"'a' . strtoupper('b' . $n) . 'c'"#,
            r#"strlen('a' . $n)"#,
            r#"'abc'[1] . 'x'"#,
            r#"!"x$n""#,
            r#"'12' + 3"#,
            r#""1$i" * 2"#,
            r#""1$i" == '17' ? 'yes' : 'no'"#,
            r#"['k' => "v$n", "k$i" => 'v']"#,
            "'two\nlines \"q\" $n'",
            "\"two\n  $n lines \\\"q\\\"\n\"",
            "'TEXT\n TEXT_ x'",
            "<<<EOT\n  a \"q\" \\\" $n {$o['key']}\n    b \\t\n\n  \\$n\n  EOT",
            "<<<'EOT'\n    it's \\ $n\n  two \\\\\n  EOT",
            "<<<EOT\nEOT",
            "<<<'EOT'\n\nEOT",
            "<<<\"EOT\"\n$n\n  x\nEOT",
            "3 < $i",
            "$i >= 7 && $n === 'N'",
            "$n == 'x' || $i > 3 || $i <= 2",
            "$i !== 7 && $z = 5",
        ];
        let mut script = format!(
            "<?php\nerror_reporting(0);\n$failed = 0; $count = 0;\nfunction run($code) {{ {setup} \
             try {{ return var_export(eval('return ' . $code . ';'), true); }} \
             catch (\\Throwable $e) {{ return get_class($e) . $e->getMessage(); }} }}\n"
        );
        let mut seen = std::collections::BTreeSet::new();
        for code in codes {
            let text = format!("<?php\n$r = {code};\n");
            let start = "<?php\n$r = ".len();
            for offset in (start..=start + code.len()).filter(|at| text.is_char_boundary(*at)) {
                for rewrite in at(&text, offset) {
                    // The second one changes the whole statement; `statements`
                    // has a test for it.
                    if rewrite.title.contains("changes the result")
                        || rewrite.title == "Replace '?:' with 'if'"
                    {
                        continue;
                    }
                    let mut new = text.clone();
                    new.replace_range(rewrite.range.clone(), &rewrite.new);
                    let new = new[start..].trim_end().trim_end_matches(';').to_string();
                    if !seen.insert((code, new.clone())) {
                        continue;
                    }
                    let php = |code: &str| {
                        let bytes: String = code.bytes().map(|b| format!("{b:02x}")).collect();
                        format!("hex2bin('{bytes}')")
                    };
                    script.push_str(&format!(
                        "$count++; $a = run({0}); $b = run({1}); if ($a !== $b) {{ $failed++; \
                         echo {2}, \"\\n\", {0}, \"\\n=> \", {1}, \"\\n$a\\n$b\\n\\n\"; }}\n",
                        php(code),
                        php(&new),
                        php(&rewrite.title),
                    ));
                }
            }
        }
        script.push_str("echo \"$count changes, $failed failed\\n\"; exit($failed ? 1 : 0);\n");
        let file = std::env::temp_dir().join("vega_php_actions_check.php");
        std::fs::write(&file, script).unwrap();
        let output = std::process::Command::new("php")
            .arg(&file)
            // Xdebug's `var_dump` prints line numbers, which the changes move.
            .env("XDEBUG_MODE", "off")
            .output()
            .unwrap();
        std::fs::remove_file(&file).unwrap();
        let output_text = String::from_utf8_lossy(&output.stdout);
        println!("{output_text}");
        assert!(output.status.success(), "{output_text}");
    }
}
