//! From `$NAME$` to the editor's `${1:…}`.

use std::collections::BTreeMap;

use super::Variable;

/// What an expression can ask for.
#[derive(Clone, Debug, Default)]
pub struct Surroundings {
    pub file_name: String,
    /// With its namespace.
    pub class: String,
    pub namespace: String,
}

enum Piece<'a> {
    Text(&'a str),
    Variable(&'a str),
}

/// `$$` is one `$`, as in PhpStorm; any other `$` stays.
fn pieces(text: &str) -> Vec<Piece<'_>> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut at = 0;
    while let Some(found) = text[at..].find('$') {
        let dollar = at + found;
        let rest = &text[dollar + 1..];
        let len = rest
            .bytes()
            .take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
            .count();
        let is_closed = rest[len..].starts_with('$');
        if is_closed && len > 0 {
            pieces.push(Piece::Text(&text[start..dollar]));
            pieces.push(Piece::Variable(&rest[..len]));
            at = dollar + len + 2;
            start = at;
        } else if is_closed {
            pieces.push(Piece::Text(&text[start..=dollar]));
            at = dollar + 2;
            start = at;
        } else {
            at = dollar + 1;
        }
    }
    pieces.push(Piece::Text(&text[start..]));
    pieces
}

/// The blanks of a template in their order, without `END`.
pub fn blanks(text: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for piece in pieces(text) {
        if let Piece::Variable(name) = piece
            && !matches!(name, "END" | "SELECTION")
            && !names.iter().any(|have| have == name)
        {
            names.push(name.to_string());
        }
    }
    names
}

fn escaped(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('$', "\\$")
        .replace('}', "\\}")
}

pub fn snippet(
    text: &str,
    variables: &BTreeMap<String, Variable>,
    surroundings: &Surroundings,
) -> String {
    let blanks = blanks(text);
    let mut code = String::with_capacity(text.len() + 16);
    // PhpStorm's end up with one empty line too many.
    for piece in pieces(text.trim_matches('\n')) {
        match piece {
            Piece::Text(text) => code.push_str(&escaped(text)),
            Piece::Variable("END") => code.push_str("$0"),
            Piece::Variable("SELECTION") => {}
            Piece::Variable(name) => {
                let index = blanks.iter().position(|blank| blank == name).unwrap_or(0) + 1;
                let variable = variables.get(name);
                let value = variable
                    .map(|variable| value(variable, surroundings))
                    .unwrap_or_default();
                if value.is_empty() {
                    code.push_str(&format!("${{{index}}}"));
                } else if variable.is_some_and(|variable| variable.skip) {
                    code.push_str(&escaped(&value));
                } else {
                    code.push_str(&format!("${{{index}:{}}}", escaped(&value)));
                }
            }
        }
    }
    code
}

fn value(variable: &Variable, surroundings: &Surroundings) -> String {
    evaluate(&variable.expression, surroundings)
        .filter(|value| !value.is_empty())
        .or_else(|| evaluate(&variable.default, surroundings))
        // PhpStorm has text in quotes there, but takes it without.
        .unwrap_or_else(|| variable.default.clone())
}

/// `None` when it has something VEGA doesn't know.
fn evaluate(expression: &str, surroundings: &Surroundings) -> Option<String> {
    let expression = expression.trim();
    if expression.is_empty() {
        return Some(String::new());
    }
    if let Some(text) = expression
        .strip_prefix('"')
        .and_then(|text| text.strip_suffix('"'))
        && !text.contains('"')
    {
        return Some(text.to_string());
    }
    let (name, inside) = expression.strip_suffix(')')?.split_once('(')?;
    let argument = || evaluate(inside, surroundings);
    let class = surroundings.class.as_str();
    Some(match name.trim() {
        "fileName" => surroundings.file_name.clone(),
        "fileNameWithoutExtension" => match surroundings.file_name.rsplit_once('.') {
            Some((name, _)) => name.to_string(),
            None => surroundings.file_name.clone(),
        },
        "className" | "phpClassName" => class.rsplit('\\').next().unwrap_or_default().to_string(),
        "phpClassFQN" | "classFQN" => class.to_string(),
        "phpNamespace" => surroundings.namespace.clone(),
        "date" => {
            let format = argument().unwrap_or_default();
            // Java's letters aren't those of `strftime`.
            if !format.is_empty() {
                return None;
            }
            chrono::Local::now().format("%Y-%m-%d").to_string()
        }
        "capitalize" => {
            let text = argument()?;
            let mut chars = text.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            }
        }
        "decapitalize" => {
            let text = argument()?;
            let mut chars = text.chars();
            match chars.next() {
                Some(first) => first.to_lowercase().chain(chars).collect(),
                None => String::new(),
            }
        }
        "camelCase" => {
            let mut text = String::new();
            for (ix, word) in words(&argument()?).into_iter().enumerate() {
                let mut chars = word.chars();
                if let Some(first) = chars.next() {
                    if ix == 0 {
                        text.extend(first.to_lowercase());
                    } else {
                        text.extend(first.to_uppercase());
                    }
                    text.extend(chars);
                }
            }
            text
        }
        "snakeCase" => words(&argument()?).join("_").to_lowercase(),
        "lowercaseAndDash" => words(&argument()?).join("-").to_lowercase(),
        "underscoresToSpaces" => argument()?.replace('_', " "),
        "toUpperCase" => argument()?.to_uppercase(),
        "toLowerCase" => argument()?.to_lowercase(),
        _ => return None,
    })
}

/// `listing-card item` and `ListingCard` are two and three words.
fn words(text: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut is_new = true;
    let mut was_small = false;
    for c in text.chars() {
        if !c.is_alphanumeric() {
            is_new = true;
            continue;
        }
        if is_new || (was_small && c.is_uppercase()) {
            words.push(String::new());
        }
        if let Some(word) = words.last_mut() {
            word.push(c);
        }
        is_new = false;
        was_small = c.is_lowercase();
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(text: &str, expression: &str, default: &str) -> String {
        let variables = BTreeMap::from([(
            "A".to_string(),
            Variable {
                expression: expression.into(),
                default: default.into(),
                skip: false,
            },
        )]);
        let surroundings = Surroundings {
            file_name: "listing-card.jsx".into(),
            class: "N\\Shop".into(),
            namespace: "N".into(),
        };
        snippet(text, &variables, &surroundings)
    }

    #[test]
    fn makes_snippets() {
        assert_eq!(
            with("print_r($A$);\n$form->b($_GET, $B$, $A$) }$END$\n", "", ""),
            "print_r(${1});\n\\$form->b(\\$_GET, ${2}, ${1}) \\}$0"
        );
        assert_eq!(
            with("private $$$A$ = $$x;", "", ""),
            "private \\$${1} = \\$x;"
        );
        let expression = "capitalize(camelCase(fileNameWithoutExtension()))";
        assert_eq!(with("$A$", expression, "\"\""), "${1:ListingCard}");
        assert_eq!(with("$A$", "", "\"MyComponent\""), "${1:MyComponent}");
        assert_eq!(with("$A$", "capitalize(String)", "BLOCK"), "${1:BLOCK}");
        assert_eq!(with("$A$", "phpClassName()", ""), "${1:Shop}");
        assert_eq!(blanks("$A$ $END$ $B$ $A$"), ["A", "B"]);
    }

    #[test]
    fn snippets_can_be_read() {
        let code = with("if (a) {\n  $A$\n} \\n $x $END$", "", "\"b}$c\"");
        let snippet = ::snippet::Snippet::parse(&code).unwrap();
        assert_eq!(snippet.text, "if (a) {\n  b}$c\n} \\n $x ");
        assert_eq!(snippet.tabstops.len(), 2);
    }
}
