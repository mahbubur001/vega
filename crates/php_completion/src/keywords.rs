use crate::context::{Context, Place};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keyword {
    pub word: &'static str,
    /// What is inserted; `$0` is where the cursor goes.
    pub code: String,
}

const STATEMENTS: &[&str] = &[
    "if", "for", "foreach", "while", "do", "switch", "try", "throw", "return", "echo", "print",
    "unset", "global", "static", "function", "declare", "goto",
];
const DECLARATIONS: &[&str] = &[
    "class",
    "abstract",
    "final",
    "readonly",
    "interface",
    "trait",
    "enum",
    "namespace",
    "use",
    "const",
];
const EXPRESSIONS: &[&str] = &[
    "new",
    "clone",
    "isset",
    "empty",
    "array",
    "list",
    "match",
    "fn",
    "function",
    "true",
    "false",
    "null",
    "include",
    "include_once",
    "require",
    "require_once",
    "yield",
    "exit",
    "die",
    "print",
    "throw",
    "static",
];

/// The keywords that fit. `is_called` is whether a `(` follows already.
pub fn keywords(context: &Context, is_padded: bool, is_called: bool) -> Vec<Keyword> {
    let mut words = context.words.clone();
    match context.place {
        Place::Nothing | Place::Global => return Vec::new(),
        Place::Behind | Place::Member => {}
        Place::Statement => {
            words.extend(STATEMENTS);
            words.extend(EXPRESSIONS);
            if !context.is_in_function && context.class.is_none() {
                words.extend(DECLARATIONS);
            }
            if context.is_in_loop || context.is_in_switch {
                words.extend(["break", "continue"]);
            }
            if context.is_in_switch {
                words.extend(["case", "default"]);
            }
        }
        Place::Expression => {
            words.extend(EXPRESSIONS);
            if context.is_in_match {
                words.push("default");
            }
        }
    }
    if context.class.is_some() && matches!(context.place, Place::Statement | Place::Expression) {
        words.extend(["self", "parent"]);
    }
    let mut seen: Vec<&str> = Vec::new();
    words.retain(|word| {
        let is_new = !seen.contains(word);
        seen.push(word);
        is_new
    });
    words
        .into_iter()
        .map(|word| Keyword {
            word,
            code: code(word, context, is_padded, is_called),
        })
        .collect()
}

fn code(word: &str, context: &Context, is_padded: bool, is_called: bool) -> String {
    let inside = if is_padded { "( $0 )" } else { "($0)" };
    match word {
        "if" | "elseif" | "for" | "foreach" | "while" | "switch" | "match" | "catch"
        | "declare" => {
            if is_called {
                word.into()
            } else {
                format!("{word} {inside}")
            }
        }
        "isset" | "empty" | "unset" | "list" | "array" => {
            if is_called {
                word.into()
            } else {
                format!("{word}{inside}")
            }
        }
        "break" | "continue" | "endif" | "endfor" | "endforeach" | "endwhile" | "endswitch" => {
            format!("{word};")
        }
        "default" if context.is_in_switch => "default:".into(),
        "self" | "parent" => format!("{word}::"),
        "static" if matches!(context.place, Place::Statement | Place::Expression) => word.into(),
        "true" | "false" | "null" | "exit" | "die" | "else" | "do" | "try" | "finally"
        | "default" => word.into(),
        "fn" | "function" if context.place == Place::Expression => {
            if is_called {
                word.into()
            } else if word == "fn" {
                "fn($1) => $0".into()
            } else if is_padded {
                "function ( $1 ) {\n\t$0\n}".into()
            } else {
                "function ($1) {\n\t$0\n}".into()
            }
        }
        _ => format!("{word} "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context;

    fn at(code: &str) -> Vec<Keyword> {
        let code = format!("<?php\n{code}");
        let offset = code.find('¦').expect("a cursor");
        keywords(&context(&code.replacen('¦', "", 1), offset), true, false)
    }

    fn has(code: &str, word: &str) -> bool {
        at(code).iter().any(|keyword| keyword.word == word)
    }

    #[test]
    fn fits_the_place() {
        assert!(has("for¦", "foreach") && has("for¦", "for"));
        assert!(!has("$a = for¦", "foreach"));
        assert!(has("function a() { ret¦ }", "return"));
        assert!(has("cl¦", "class") && !has("function a() { cl¦ }", "class"));
        assert!(!has("br¦", "break") && has("while ( 1 ) { br¦ }", "break"));
        assert!(has("switch ( $a ) { ca¦ }", "case"));
        assert!(has("class A { pub¦ }", "public") && !has("class A { fore¦ }", "foreach"));
        assert!(at("$a->fo¦").is_empty());
        let words = at("sta¦");
        assert_eq!(words.iter().filter(|word| word.word == "static").count(), 1);
    }

    #[test]
    fn puts_the_cursor_inside() {
        let code = |at_code: &str, word: &str| {
            at(at_code)
                .into_iter()
                .find(|keyword| keyword.word == word)
                .unwrap()
                .code
        };
        assert_eq!(code("for¦", "foreach"), "foreach ( $0 )");
        assert_eq!(code("$a = is¦", "isset"), "isset( $0 )");
        assert_eq!(code("while ( 1 ) { br¦ }", "break"), "break;");
        assert_eq!(code("ret¦", "return"), "return ");
    }
}
