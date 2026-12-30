//! What fits at the cursor.

use crate::tokens::{Kind, Token, is_name, tokens};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClassKind {
    Class,
    Interface,
    Trait,
    Enum,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Place {
    /// In text, a comment or HTML, or where only a name of its own fits.
    #[default]
    Nothing,
    Statement,
    Expression,
    /// Directly in a class.
    Member,
    /// Behind a value or a declaration's name: only `words` fit.
    Behind,
    /// `\name`: only functions of no namespace.
    Global,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Context {
    pub place: Place,
    /// Where the word at the cursor starts.
    pub word_start: usize,
    /// The class around it, with its namespace.
    pub class: Option<(String, ClassKind)>,
    pub namespace: String,
    pub is_in_function: bool,
    pub is_in_loop: bool,
    pub is_in_switch: bool,
    pub is_in_match: bool,
    /// Those that only fit right here: `else`, `catch`, `extends`, `endif`.
    pub words: Vec<&'static str>,
}

#[derive(Clone, Debug, PartialEq)]
enum Frame {
    /// What stands in front of the `{`, in small letters.
    Block(String),
    Class(String, ClassKind),
    /// What stands in front of the `(`.
    Paren(String),
    Bracket,
    Attribute,
    /// `if ( … ):`
    Colon(String),
}

/// `offset` is where the cursor is.
pub fn context(text: &str, offset: usize) -> Context {
    let bytes = text.as_bytes();
    let mut word_start = offset;
    while word_start > 0 && is_name(bytes[word_start - 1]) {
        word_start -= 1;
    }
    let mut context = Context {
        word_start,
        ..Context::default()
    };
    if bytes.get(word_start).is_some_and(u8::is_ascii_digit) && word_start < offset {
        return context;
    }
    let mut before = word_start;
    match bytes[..word_start].last() {
        Some(b'$') => return context,
        Some(b'\\') => {
            before -= 1;
            if before > 0 && is_name(bytes[before - 1]) {
                return context;
            }
        }
        _ => {}
    }
    let tokens = tokens(&text[..before]);
    if tokens.last().is_none_or(|token| token.is_open) {
        return context;
    }
    let tokens: Vec<Token> = tokens
        .into_iter()
        .filter(|token| !matches!(token.kind, Kind::Comment | Kind::DocComment))
        .collect();
    let walk = Walk::new(text, &tokens);
    context.namespace = walk.namespace.clone();
    context.class = walk.stack.iter().rev().find_map(|frame| match frame {
        Frame::Class(name, kind) => Some((name.clone(), *kind)),
        _ => None,
    });
    // Up to the function around the cursor.
    for frame in walk.stack.iter().rev() {
        let (Frame::Block(head) | Frame::Colon(head)) = frame else {
            if matches!(frame, Frame::Class(..)) {
                break;
            }
            continue;
        };
        match head.as_str() {
            "function" => {
                context.is_in_function = true;
                break;
            }
            "for" | "foreach" | "while" | "do" => context.is_in_loop = true,
            "switch" => context.is_in_switch = true,
            _ => {}
        }
    }
    context.is_in_match = matches!(walk.stack.last(), Some(Frame::Block(head)) if head == "match");
    (context.place, context.words) = walk.place();
    if before < word_start && context.place != Place::Nothing {
        context.place = Place::Global;
        context.words.clear();
    }
    context
}

pub(crate) struct Walk<'a> {
    text: &'a str,
    tokens: &'a [Token],
    stack: Vec<Frame>,
    /// What was closed by the last token.
    closed: Option<Frame>,
    namespace: String,
    /// The start of the statement.
    pub(crate) head: usize,
}

impl<'a> Walk<'a> {
    pub(crate) fn new(text: &'a str, tokens: &'a [Token]) -> Self {
        let mut walk = Self {
            text,
            tokens,
            stack: Vec::new(),
            closed: None,
            namespace: String::new(),
            head: 0,
        };
        // What the next `{` belongs to.
        let mut pending: Option<Frame> = None;
        for (at, token) in tokens.iter().enumerate() {
            let closed = walk.closed.take();
            let code = walk.code(at);
            let previous = at.checked_sub(1).map_or("", |at| walk.code(at));
            match token.kind {
                Kind::Attribute => walk.stack.push(Frame::Attribute),
                Kind::Html | Kind::Open => walk.head = at + 1,
                Kind::Name if !matches!(previous, "->" | "?->" | "::") => {
                    let word = code.to_ascii_lowercase();
                    let next = tokens
                        .get(at + 1)
                        .filter(|next| next.kind == Kind::Name)
                        .map(|_| walk.code(at + 1));
                    let is_new = previous.eq_ignore_ascii_case("new");
                    match word.as_str() {
                        "namespace" => walk.namespace = next.unwrap_or_default().to_string(),
                        "class" | "interface" | "trait" | "enum" if next.is_some() || is_new => {
                            let name = match next {
                                Some(name) if !is_new && !walk.namespace.is_empty() => {
                                    format!("{}\\{name}", walk.namespace)
                                }
                                Some(name) if !is_new => name.to_string(),
                                _ => String::new(),
                            };
                            let kind = match word.as_str() {
                                "interface" => ClassKind::Interface,
                                "trait" => ClassKind::Trait,
                                "enum" => ClassKind::Enum,
                                _ => ClassKind::Class,
                            };
                            pending = Some(Frame::Class(name, kind));
                        }
                        "function" | "if" | "elseif" | "else" | "for" | "foreach" | "while"
                        | "do" | "switch" | "match" | "try" | "catch" | "finally" => {
                            pending = Some(Frame::Block(word));
                        }
                        "endif" | "endfor" | "endforeach" | "endwhile" | "endswitch"
                            if matches!(walk.stack.last(), Some(Frame::Colon(_))) =>
                        {
                            walk.stack.pop();
                        }
                        _ => {}
                    }
                }
                Kind::Sign => match code {
                    "{" => {
                        let frame = pending.take().unwrap_or(Frame::Block(String::new()));
                        walk.stack.push(frame);
                        walk.head = at + 1;
                    }
                    "(" => {
                        let owner = walk.owner(at);
                        walk.stack.push(Frame::Paren(owner));
                    }
                    "[" => walk.stack.push(Frame::Bracket),
                    ")" | "]" | "}" => {
                        walk.closed = walk.stack.pop();
                        if code == "}" && !matches!(walk.stack.last(), Some(Frame::Paren(_))) {
                            walk.head = at + 1;
                        }
                    }
                    ";" | "?>" => {
                        pending = None;
                        walk.head = at + 1;
                    }
                    ":" => {
                        let word = previous.to_ascii_lowercase();
                        let head = match &closed {
                            Some(Frame::Paren(owner)) if is_control(owner) => Some(owner.clone()),
                            _ if word == "else" => Some(word),
                            _ => None,
                        };
                        if let Some(head) = head {
                            if matches!(head.as_str(), "else" | "elseif")
                                && matches!(walk.stack.last(), Some(Frame::Colon(_)))
                            {
                                walk.stack.pop();
                            }
                            walk.stack.push(Frame::Colon(head));
                            walk.head = at + 1;
                            pending = None;
                        } else if walk
                            .word(walk.head)
                            .is_some_and(|word| matches!(word.as_str(), "case" | "default"))
                        {
                            walk.head = at + 1;
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        walk
    }

    fn code(&self, at: usize) -> &'a str {
        &self.text[self.tokens[at].range.clone()]
    }

    fn word(&self, at: usize) -> Option<String> {
        let token = self.tokens.get(at)?;
        (token.kind == Kind::Name).then(|| self.code(at).to_ascii_lowercase())
    }

    /// `function` for the parentheses with its parameters, else the word in
    /// front of the parenthesis at `at`.
    fn owner(&self, at: usize) -> String {
        let Some(mut before) = at.checked_sub(1) else {
            return String::new();
        };
        if self.code(before) == "&" && before > 0 {
            before -= 1;
        }
        let Some(word) = self.word(before) else {
            return String::new();
        };
        let mut above = before.checked_sub(1);
        if let Some(sign) = above
            && self.code(sign) == "&"
        {
            above = sign.checked_sub(1);
        }
        let is_declared = above
            .and_then(|above| self.word(above))
            .is_some_and(|word| word == "function");
        if is_declared || matches!(word.as_str(), "function" | "fn") {
            return "function".into();
        }
        // `$a->if( … )`
        let is_member = before
            .checked_sub(1)
            .is_some_and(|at| matches!(self.code(at), "->" | "?->" | "::"));
        if is_member { String::new() } else { word }
    }

    fn place(&self) -> (Place, Vec<&'static str>) {
        const NOTHING: (Place, Vec<&str>) = (Place::Nothing, Vec::new());
        if self.stack.contains(&Frame::Attribute) {
            return NOTHING;
        }
        let at = self.tokens.len() - 1;
        let last = &self.tokens[at];
        let code = self.code(at);
        let top = self.stack.last();
        let is_start = self.head > at;

        if let Some(Frame::Class(_, kind)) = top {
            if is_start {
                return (Place::Member, member_words(*kind));
            }
            // Behind modifiers, but not behind a type.
            let written: Vec<String> = (self.head..=at).filter_map(|at| self.word(at)).collect();
            let is_modifiers = written.len() == at + 1 - self.head
                && written
                    .iter()
                    .all(|word| MODIFIERS.contains(&word.as_str()));
            if is_modifiers {
                let is_visible = written
                    .iter()
                    .any(|word| matches!(word.as_str(), "public" | "protected" | "private"));
                let words = member_words(*kind)
                    .into_iter()
                    .filter(|word| !written.iter().any(|written| written == word))
                    .filter(|word| {
                        !matches!(*word, "public" | "protected" | "private") || !is_visible
                    })
                    .filter(|word| !matches!(*word, "use" | "case"))
                    .collect();
                return (Place::Behind, words);
            }
            return if matches!(code, "=" | "." | "?" | "|" | "+") {
                (Place::Expression, Vec::new())
            } else {
                NOTHING
            };
        }

        if is_start {
            return (Place::Statement, self.follow_ups());
        }
        if matches!(top, Some(Frame::Paren(owner)) if owner == "function") {
            return if code == "=" {
                (Place::Expression, Vec::new())
            } else {
                NOTHING
            };
        }

        match last.kind {
            Kind::Sign => match code {
                "->" | "?->" | "::" | "$" | "\\" => NOTHING,
                ")" => match &self.closed {
                    Some(Frame::Paren(owner)) if is_control(owner) => {
                        // `do { … } while ( … )` ends there.
                        (Place::Statement, Vec::new())
                    }
                    Some(Frame::Paren(owner)) if owner == "function" => {
                        (Place::Behind, vec!["use"])
                    }
                    _ => (Place::Behind, self.behind_value()),
                },
                "]" | "}" | "++" | "--" => (Place::Behind, self.behind_value()),
                ":" => {
                    // `function a():` wants a type.
                    let is_type = self.is_behind_parameters(at);
                    if is_type {
                        NOTHING
                    } else {
                        (Place::Expression, Vec::new())
                    }
                }
                "?" | "|" if self.is_in_return_type(at) => NOTHING,
                _ => (Place::Expression, Vec::new()),
            },
            Kind::Name => {
                let previous = at.checked_sub(1).map_or("", |at| self.code(at));
                if matches!(previous, "->" | "?->" | "::") {
                    return (Place::Behind, self.behind_value());
                }
                let word = code.to_ascii_lowercase();
                match word.as_str() {
                    "else" | "do" => (Place::Statement, vec!["if"]),
                    "return" | "echo" | "print" | "case" | "throw" | "yield" | "and" | "or"
                    | "xor" | "include" | "include_once" | "require" | "require_once" | "from"
                    | "clone" => (Place::Expression, Vec::new()),
                    "static" => (Place::Behind, vec!["function", "fn"]),
                    "abstract" | "final" | "readonly" => (
                        Place::Behind,
                        vec!["class", "abstract", "final", "readonly"],
                    ),
                    "use" if self.head == at => (Place::Behind, vec!["function", "const"]),
                    "new" => (Place::Behind, vec!["class", "self", "static", "parent"]),
                    "function" | "fn" | "class" | "interface" | "trait" | "enum" | "namespace"
                    | "const" | "goto" | "extends" | "implements" | "instanceof" | "insteadof"
                    | "use" | "as" | "global" | "break" | "continue" => NOTHING,
                    _ => {
                        let previous = previous.to_ascii_lowercase();
                        match previous.as_str() {
                            "class" => (Place::Behind, vec!["extends", "implements"]),
                            "enum" => (Place::Behind, vec!["implements"]),
                            "interface" => (Place::Behind, vec!["extends"]),
                            "extends" => (Place::Behind, vec!["implements"]),
                            _ => (Place::Behind, self.behind_value()),
                        }
                    }
                }
            }
            Kind::Variable | Kind::Number | Kind::Text => (Place::Behind, self.behind_value()),
            _ => NOTHING,
        }
    }

    fn behind_value(&self) -> Vec<&'static str> {
        match self.stack.last() {
            Some(Frame::Paren(owner)) if owner == "foreach" => vec!["as"],
            _ => vec!["instanceof", "and", "or", "xor"],
        }
    }

    fn is_behind_parameters(&self, colon: usize) -> bool {
        let Some(close) = colon.checked_sub(1).filter(|at| self.code(*at) == ")") else {
            return false;
        };
        let mut depth = 0;
        for at in (0..=close).rev() {
            match self.code(at) {
                ")" if self.tokens[at].kind == Kind::Sign => depth += 1,
                "(" if self.tokens[at].kind == Kind::Sign => {
                    depth -= 1;
                    if depth == 0 {
                        let owner = self.owner(at);
                        return owner == "function"
                            // `function () use ( $a ):`
                            || owner == "use";
                    }
                }
                _ => {}
            }
        }
        false
    }

    /// `function a(): ?` or `function a(): A|`
    fn is_in_return_type(&self, at: usize) -> bool {
        let mut at = at;
        while let Some(before) = at.checked_sub(1) {
            at = before;
            match self.code(at) {
                ":" => return self.is_behind_parameters(at),
                "?" | "|" => {}
                _ if self.tokens[at].kind == Kind::Name => {}
                _ => return false,
            }
        }
        false
    }

    /// `else` behind an `if { … }`, and so on.
    fn follow_ups(&self) -> Vec<&'static str> {
        let mut words = Vec::new();
        if let Some(Frame::Block(head)) = &self.closed {
            match head.as_str() {
                "if" | "elseif" => words.extend(["else", "elseif"]),
                "try" | "catch" => words.extend(["catch", "finally"]),
                "do" => words.push("while"),
                _ => {}
            }
        }
        if let Some(Frame::Colon(head)) = self.stack.last() {
            match head.as_str() {
                "if" | "elseif" => words.extend(["else", "elseif", "endif"]),
                "else" => words.push("endif"),
                "for" => words.push("endfor"),
                "foreach" => words.push("endforeach"),
                "while" => words.push("endwhile"),
                "switch" => words.push("endswitch"),
                _ => {}
            }
        }
        words
    }
}

fn is_control(owner: &str) -> bool {
    matches!(
        owner,
        "if" | "elseif" | "for" | "foreach" | "while" | "switch" | "declare"
    )
}

const MODIFIERS: &[&str] = &[
    "public",
    "protected",
    "private",
    "static",
    "abstract",
    "final",
    "readonly",
    "var",
];

fn member_words(kind: ClassKind) -> Vec<&'static str> {
    match kind {
        ClassKind::Interface => vec!["public", "static", "function", "const"],
        ClassKind::Enum => vec![
            "case",
            "public",
            "protected",
            "private",
            "static",
            "function",
            "const",
            "use",
        ],
        ClassKind::Class | ClassKind::Trait => vec![
            "public",
            "protected",
            "private",
            "static",
            "function",
            "const",
            "use",
            "abstract",
            "final",
            "readonly",
            "var",
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(code: &str) -> Context {
        let code = format!("<?php\n{code}");
        let offset = code.find('¦').expect("a cursor");
        context(&code.replacen('¦', "", 1), offset)
    }

    #[track_caller]
    fn check(code: &str, place: Place, words: &[&str]) {
        let context = at(code);
        assert_eq!(context.place, place, "{code}");
        for word in words {
            assert!(context.words.contains(word), "{code}: {:?}", context.words);
        }
    }

    #[test]
    fn finds_the_place() {
        use Place::*;
        check("for¦", Statement, &[]);
        check("a();\nfor¦", Statement, &[]);
        check("function a() { ret¦ }", Statement, &[]);
        check("$a = for¦", Expression, &[]);
        check("if ( is¦ ) {}", Expression, &[]);
        check("if ( $a ) ret¦", Statement, &[]);
        check("return str¦", Expression, &[]);
        check("a( 1, str¦ )", Expression, &[]);
        check("$a ? b¦ : 1;", Expression, &[]);
        check("$a ? 1 : b¦;", Expression, &[]);
        check("[ 'a' => b¦ ]", Expression, &[]);
        check("switch ( $a ) { case 1: br¦ }", Statement, &[]);
        check("$b = \\str¦", Global, &[]);
        check("echo 1; ?><b><?= es¦", Statement, &[]);
    }

    #[test]
    fn suggests_nothing_in_other_places() {
        for code in [
            "$fo¦",
            "$a->fo¦",
            "$a?->fo¦",
            "A::fo¦",
            "'a fo¦",
            "// fo¦",
            "/* fo¦",
            "<<<A\n fo¦",
            "function fo¦",
            "namespace fo¦",
            "function a( str¦",
            "function a( int $a, str¦",
            "function a(): str¦",
            "function a(): ?str¦",
            "$a = function () use ( $b ): str¦",
            "?> <b> fo¦",
            "1fo¦",
            "A\\fo¦",
            "#[Pu¦",
            "class A { private in¦ $a; private A $¦b; }",
            "class A { private int fo¦",
        ] {
            let context = at(code);
            let is_behind_only = context.place == Place::Behind;
            assert!(
                context.place == Place::Nothing || is_behind_only,
                "{code}: {context:?}"
            );
        }
    }

    #[test]
    fn knows_what_follows() {
        use Place::*;
        check("if ( $a ) {} el¦", Statement, &["else", "elseif"]);
        check("try {} ca¦", Statement, &["catch", "finally"]);
        check("do {} wh¦", Statement, &["while"]);
        check("if ( $a ): b(); e¦", Statement, &["endif", "else"]);
        check(
            "foreach ( $a as $b ): ?><i><?php e¦",
            Statement,
            &["endforeach"],
        );
        check("foreach ( $a a¦", Behind, &["as"]);
        check("if ( $a ins¦", Behind, &["instanceof"]);
        check("class A ex¦", Behind, &["extends"]);
        check("class A extends B im¦", Behind, &["implements"]);
        check("$a = function () u¦", Behind, &["use"]);
        assert!(!at("if ( $a ) {} b(); el¦").words.contains(&"else"));
    }

    #[test]
    fn knows_the_class() {
        let context = at("namespace N; class A { pub¦ }");
        assert_eq!(context.place, Place::Member);
        assert_eq!(context.class, Some(("N\\A".into(), ClassKind::Class)));
        let context = at("class A { public st¦ }");
        assert_eq!(context.place, Place::Behind);
        assert!(context.words.contains(&"static") && !context.words.contains(&"private"));
        assert_eq!(
            at("interface A { pu¦ }").class,
            Some(("A".into(), ClassKind::Interface))
        );
        let context = at("class A { function b() { foreach ( $a as $b ) { con¦ } } }");
        assert!(context.is_in_function && context.is_in_loop && context.class.is_some());
        let context = at("foreach ( $a as $b ) { c( function () { con¦ } ); }");
        assert!(context.is_in_function && !context.is_in_loop);
        let context = at("class A { function b() {} } fu¦");
        assert_eq!((context.place, context.class), (Place::Statement, None));
    }
}
