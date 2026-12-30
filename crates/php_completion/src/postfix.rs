//! `$a.isset` becomes `if ( isset( $a ) ) { … }`.

use crate::{
    context::{Place, Walk, context},
    is_padded,
    tokens::{Kind, Token, is_name, tokens},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Postfix {
    pub name: &'static str,
    pub description: &'static str,
    /// Instead of everything from `start` to the cursor; `$0` is where the
    /// cursor goes.
    pub code: String,
    pub start: usize,
    pub word_start: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Takes {
    /// All of the statement: `$a > 1`.
    Statement,
    /// A value that is all of the statement: `$a->b`.
    Value,
    /// A value anywhere.
    Part,
}

/// `E` is the expression, `N` the same with a `!` in front.
const ALL: &[(&str, &str, Takes, &str)] = &[
    (
        "if",
        "if ( … ) { }",
        Takes::Statement,
        "if ( E ) {\n\t$0\n}",
    ),
    (
        "else",
        "if ( ! … ) { }",
        Takes::Statement,
        "if ( N ) {\n\t$0\n}",
    ),
    (
        "isset",
        "if ( isset( … ) ) { }",
        Takes::Value,
        "if ( isset( E ) ) {\n\t$0\n}",
    ),
    (
        "empty",
        "if ( empty( … ) ) { }",
        Takes::Value,
        "if ( empty( E ) ) {\n\t$0\n}",
    ),
    (
        "null",
        "if ( null === … ) { }",
        Takes::Value,
        "if ( null === E ) {\n\t$0\n}",
    ),
    (
        "notnull",
        "if ( null !== … ) { }",
        Takes::Value,
        "if ( null !== E ) {\n\t$0\n}",
    ),
    (
        "foreach",
        "foreach ( … as $value ) { }",
        Takes::Value,
        "foreach ( E as \\$${1:value} ) {\n\t$0\n}",
    ),
    ("return", "return …;", Takes::Statement, "return E;$0"),
    ("echo", "echo …;", Takes::Statement, "echo E;$0"),
    ("throw", "throw …;", Takes::Statement, "throw E;$0"),
    ("var", "$name = …;", Takes::Statement, "\\$${1:name} = E;$0"),
    (
        "print_r",
        "print_r( … );",
        Takes::Statement,
        "print_r( E );$0",
    ),
    (
        "var_dump",
        "var_dump( … );",
        Takes::Statement,
        "var_dump( E );$0",
    ),
    ("not", "! …", Takes::Part, "N$0"),
    ("par", "( … )", Takes::Part, "( E )$0"),
];

/// Those that fit in front of the cursor at `offset`.
pub fn postfix(text: &str, offset: usize) -> Vec<Postfix> {
    let bytes = text.as_bytes();
    let mut word_start = offset;
    while word_start > 0 && is_name(bytes[word_start - 1]) {
        word_start -= 1;
    }
    let word = &text[word_start..offset];
    let Some(dot) = word_start.checked_sub(1).filter(|dot| bytes[*dot] == b'.') else {
        return Vec::new();
    };
    // `$a . b` is two texts put together.
    if word.is_empty() || dot == 0 || bytes[dot - 1].is_ascii_whitespace() {
        return Vec::new();
    }
    let tokens: Vec<Token> = tokens(&text[..dot])
        .into_iter()
        .filter(|token| !matches!(token.kind, Kind::Comment | Kind::DocComment))
        .collect();
    let chain = Chain {
        text,
        tokens: &tokens,
    };
    let Some(value) = chain.start() else {
        return Vec::new();
    };
    let value_start = tokens[value].range.start;
    let head = Walk::new(text, &tokens).head;
    let is_statement = head <= value
        && context(text, tokens[head].range.start).place == Place::Statement
        && chain.is_expression(head);

    let is_padded = is_padded(text);
    ALL.iter()
        .filter(|(name, ..)| name.starts_with(word))
        .filter(|(_, _, takes, _)| match takes {
            Takes::Part => true,
            Takes::Statement => is_statement,
            Takes::Value => is_statement && head == value,
        })
        .map(|(name, description, takes, code)| {
            let start = match takes {
                Takes::Statement => tokens[head].range.start,
                Takes::Value | Takes::Part => value_start,
            };
            let expression = text[start..dot].trim_end();
            let is_simple = start == value_start;
            let space = if is_padded { " " } else { "" };
            let not = if is_simple {
                format!("!{space}{expression}")
            } else {
                format!("!{space}({space}{expression}{space})")
            };
            let escaped = |code: &str| {
                code.replace('\\', "\\\\")
                    .replace('$', "\\$")
                    .replace('}', "\\}")
            };
            let code = if is_padded {
                code.to_string()
            } else {
                code.replace("( ", "(").replace(" )", ")")
            };
            // At once, so that nothing in the expression is replaced.
            let mut written = String::new();
            for c in code.chars() {
                match c {
                    'E' => written.push_str(&escaped(expression)),
                    'N' => written.push_str(&escaped(&not)),
                    _ => written.push(c),
                }
            }
            Postfix {
                name,
                description,
                code: written,
                start,
                word_start,
            }
        })
        .collect()
}

struct Chain<'a> {
    text: &'a str,
    tokens: &'a [Token],
}

impl Chain<'_> {
    fn code(&self, at: usize) -> &str {
        &self.text[self.tokens[at].range.clone()]
    }

    fn is(&self, at: usize, signs: &[&str]) -> bool {
        self.tokens[at].kind == Kind::Sign && signs.contains(&self.code(at))
    }

    fn is_word(&self, at: usize) -> bool {
        const WORDS: &[&str] = &[
            "if",
            "elseif",
            "else",
            "while",
            "for",
            "foreach",
            "switch",
            "match",
            "return",
            "echo",
            "print",
            "and",
            "or",
            "xor",
            "throw",
            "yield",
            "case",
            "catch",
            "function",
            "fn",
            "use",
            "new",
            "clone",
            "instanceof",
            "as",
            "do",
            "try",
            "finally",
            "class",
            "global",
            "static",
            "const",
            "namespace",
            "interface",
            "trait",
            "include",
            "include_once",
            "require",
            "require_once",
            "break",
            "continue",
            "goto",
            "unset",
            "declare",
        ];
        self.tokens[at].kind == Kind::Name
            && WORDS
                .iter()
                .any(|word| self.code(at).eq_ignore_ascii_case(word))
    }

    fn opening(&self, close: usize) -> Option<usize> {
        let mut depth = 0;
        for at in (0..=close).rev() {
            if self.is(at, &[")", "]", "}"]) {
                depth += 1;
            } else if self.is(at, &["(", "[", "{"]) || self.tokens[at].kind == Kind::Attribute {
                depth -= 1;
                if depth == 0 {
                    return Some(at);
                }
            }
        }
        None
    }

    /// Where the value starts that the last token ends: `new A( 1 )`,
    /// `a()->b['c']`.
    fn start(&self) -> Option<usize> {
        let mut at = self.tokens.len().checked_sub(1)?;
        loop {
            let token = &self.tokens[at];
            if token.is_open {
                return None;
            }
            match token.kind {
                Kind::Sign if self.is(at, &[")", "]"]) => {
                    let open = self.opening(at)?;
                    let Some(before) = open.checked_sub(1) else {
                        return Some(open);
                    };
                    let is_part = self.is(before, &[")", "]"])
                        || matches!(self.tokens[before].kind, Kind::Variable | Kind::Text)
                        || (self.tokens[before].kind == Kind::Name
                            && (!self.is_word(before) || self.is_member(before)));
                    if !is_part {
                        return Some(open);
                    }
                    at = before;
                    continue;
                }
                Kind::Name if self.is_word(at) && !self.is_member(at) => return None,
                Kind::Variable | Kind::Name | Kind::Number | Kind::Text => {}
                _ => return None,
            }
            let Some(before) = at.checked_sub(1) else {
                return Some(at);
            };
            if self.is(before, &["->", "?->", "::"]) {
                at = before.checked_sub(1)?;
            } else if self.code(before).eq_ignore_ascii_case("new") {
                return Some(before);
            } else {
                return Some(at);
            }
        }
    }

    fn is_member(&self, at: usize) -> bool {
        at > 0 && self.is(at - 1, &["->", "?->", "::"])
    }

    /// Not `$a = b()` or `return b()`.
    fn is_expression(&self, head: usize) -> bool {
        const ASSIGNS: &[&str] = &[
            "=", "+=", "-=", "*=", "/=", ".=", "%=", "**=", "??=", "&=", "|=", "^=", "<<=", ">>=",
        ];
        let is_new = self.code(head).eq_ignore_ascii_case("new");
        if self.is_word(head) && !is_new {
            return false;
        }
        let mut depth = 0;
        for at in head..self.tokens.len() {
            if self.is(at, &["(", "[", "{"]) {
                depth += 1;
            } else if self.is(at, &[")", "]", "}"]) {
                depth -= 1;
            } else if depth == 0 && self.is(at, ASSIGNS) {
                return false;
            }
        }
        depth == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(code: &str, name: &str) -> Option<String> {
        let code = format!("<?php\n// ( $\n{code}");
        let offset = code.find('¦').expect("a cursor");
        let text = code.replacen('¦', "", 1);
        let postfix = postfix(&text, offset)
            .into_iter()
            .find(|postfix| postfix.name == name)?;
        let code = format!(
            "{}{}{}",
            &text[..postfix.start],
            postfix.code,
            &text[offset..]
        );
        Some(
            code["<?php\n// ( $\n".len()..]
                .replace("\\$", "$")
                .replace("\\}", "}"),
        )
    }

    #[track_caller]
    fn check(code: &str, name: &str, expected: &str) {
        assert_eq!(after(code, name).as_deref(), Some(expected), "{code}");
    }

    #[test]
    fn puts_code_around() {
        check(
            "$a->b['c'].is¦",
            "isset",
            "if ( isset( $a->b['c'] ) ) {\n\t$0\n}",
        );
        check("$a > 1.i¦", "if", "if ( $a > 1 ) {\n\t$0\n}");
        check("$a > 1.e¦", "else", "if ( ! ( $a > 1 ) ) {\n\t$0\n}");
        check(
            "is_a( $a, 'E N' ).e¦",
            "else",
            "if ( ! is_a( $a, 'E N' ) ) {\n\t$0\n}",
        );
        check(
            "function a() { b()->c( 1 ).r¦ }",
            "return",
            "function a() { return b()->c( 1 );$0 }",
        );
        check(
            "$a.f¦",
            "foreach",
            "foreach ( $a as $${1:value} ) {\n\t$0\n}",
        );
        check("new A( 1 ).th¦", "throw", "throw new A( 1 );$0");
        check("return $a.n¦;", "not", "return ! $a$0;");
        check("$b = $a + $c.pa¦;", "par", "$b = $a + ( $c )$0;");
        check("A::b().v¦", "var", "$${1:name} = A::b();$0");
        check("a( $b.no¦ )", "not", "a( ! $b$0 )");
    }

    #[test]
    fn fits_only_there() {
        assert_eq!(after("$b = $a.i¦", "if"), None);
        assert_eq!(after("return $a.i¦", "isset"), None);
        assert_eq!(after("$a > 1.i¦", "isset"), None);
        assert_eq!(after("$a . i¦", "if"), None);
        assert_eq!(after("a( $b.i¦ )", "if"), None);
        assert_eq!(after("'a.i¦", "if"), None);
        assert_eq!(after("// a.i¦", "if"), None);
        assert_eq!(after("$a->¦", "if"), None);
    }

    #[test]
    fn follows_the_spacing() {
        let text = "<?php\n$a.i";
        let found = postfix(text, text.len());
        assert_eq!(found[0].code, "if (\\$a) {\n\t$0\n}");
    }
}
