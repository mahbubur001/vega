//! The functions a file declares, with what their documentation says.

use crate::tokens::{Kind, Token, tokens};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Function {
    pub name: Box<str>,
    /// Without a `\` in front; empty for most.
    pub namespace: Box<str>,
    /// `text: string, [mode: int = 0]`
    pub parameters: Box<str>,
    pub returns: Box<str>,
    /// The first sentence of the documentation.
    pub summary: Box<str>,
    pub is_deprecated: bool,
}

const SUMMARY_LEN: usize = 200;

/// `level` is the PHP version, `8.4`: JetBrains' stubs have parameters and
/// functions that only some versions know.
pub fn functions(text: &str, level: &str) -> Vec<Function> {
    let mut found = Vec::new();
    // Most files of a class library have none.
    if !text.contains("function") {
        return found;
    }
    let tokens = tokens(text);
    let reader = Reader {
        text,
        tokens: &tokens,
        level: version(level),
    };
    let mut namespace = String::new();
    let mut doc = None;
    let mut is_available = true;
    let mut at = 0;
    while at < tokens.len() {
        let token = &tokens[at];
        match token.kind {
            Kind::DocComment => {
                doc = Some(at);
                is_available = true;
            }
            Kind::Attribute => {
                let end = reader.matching(at);
                is_available &= reader.is_available(at, end);
                at = end;
            }
            Kind::Sign if matches!(reader.code(at), ";" | "{" | "}") => {
                doc = None;
                is_available = true;
            }
            Kind::Name => {
                let word = reader.code(at).to_ascii_lowercase();
                let previous = at.checked_sub(1).map_or("", |at| reader.code(at));
                let is_member = matches!(previous, "->" | "?->" | "::");
                let next = tokens.get(at + 1);
                let has_name = next.is_some_and(|next| next.kind == Kind::Name);
                match word.as_str() {
                    _ if is_member => {}
                    "namespace" => {
                        namespace = if has_name {
                            reader.code(at + 1).to_string()
                        } else {
                            String::new()
                        };
                    }
                    "class" | "interface" | "trait" | "enum"
                        if has_name || previous.eq_ignore_ascii_case("new") =>
                    {
                        at = reader.skip_body(at);
                        doc = None;
                        is_available = true;
                    }
                    "function" if !previous.eq_ignore_ascii_case("use") => {
                        let mut name = at + 1;
                        if name < tokens.len() && reader.code(name) == "&" {
                            name += 1;
                        }
                        if tokens.get(name).is_some_and(|name| name.kind == Kind::Name)
                            && name + 1 < tokens.len()
                            && reader.code(name + 1) == "("
                        {
                            if is_available {
                                found.push(reader.function(name, doc, &namespace));
                            }
                            at = reader.skip_body(name);
                            doc = None;
                            is_available = true;
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        at += 1;
    }
    found
}

fn version(text: &str) -> (u32, u32) {
    let mut parts = text.split('.').map(|part| part.trim().parse().unwrap_or(0));
    (
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
    )
}

struct Reader<'a> {
    text: &'a str,
    tokens: &'a [Token],
    level: (u32, u32),
}

impl<'a> Reader<'a> {
    fn code(&self, at: usize) -> &'a str {
        &self.text[self.tokens[at].range.clone()]
    }

    fn is_opening(&self, at: usize) -> bool {
        match self.tokens[at].kind {
            Kind::Attribute => true,
            Kind::Sign => matches!(self.code(at), "(" | "[" | "{"),
            _ => false,
        }
    }

    fn is_closing(&self, at: usize) -> bool {
        self.tokens[at].kind == Kind::Sign && matches!(self.code(at), ")" | "]" | "}")
    }

    /// The closing one for the bracket at `at`, or the last token.
    fn matching(&self, at: usize) -> usize {
        let mut depth = 0;
        for ix in at..self.tokens.len() {
            if self.is_opening(ix) {
                depth += 1;
            } else if self.is_closing(ix) {
                depth -= 1;
                if depth == 0 {
                    return ix;
                }
            }
        }
        self.tokens.len() - 1
    }

    /// The end of a declaration: of its `{ … }`, or its `;`.
    fn skip_body(&self, mut at: usize) -> usize {
        while at < self.tokens.len() {
            match self.code(at) {
                "{" => return self.matching(at),
                ";" => return at,
                "(" => at = self.matching(at),
                _ => {}
            }
            at += 1;
        }
        self.tokens.len() - 1
    }

    /// `#[PhpStormStubsElementAvailable(from: '8.0', to: '8.3')]`
    fn is_available(&self, from: usize, to: usize) -> bool {
        let mut is_ours = false;
        let mut bound = "from";
        let mut is_available = true;
        for at in from..=to {
            let code = self.code(at);
            match self.tokens[at].kind {
                Kind::Name if code.ends_with("PhpStormStubsElementAvailable") => is_ours = true,
                Kind::Name if matches!(code, "from" | "to") => bound = code,
                Kind::Text if is_ours => {
                    let version = version(code.trim_matches(['\'', '"']));
                    is_available &= if bound == "to" {
                        self.level <= version
                    } else {
                        self.level >= version
                    };
                }
                Kind::Sign if code == "]" => is_ours = false,
                _ => {}
            }
        }
        is_available
    }

    fn function(&self, name: usize, doc: Option<usize>, namespace: &str) -> Function {
        let doc = doc.map(|at| Doc::parse(self.code(at))).unwrap_or_default();
        let open = name + 1;
        let close = self.matching(open);
        let mut parameters = Vec::new();
        let mut start = open + 1;
        let mut at = start;
        while at <= close {
            if at == close || self.code(at) == "," {
                if start < at {
                    parameters.extend(self.parameter(start, at, &doc));
                }
                start = at + 1;
            } else if self.is_opening(at) {
                at = self.matching(at);
            }
            at += 1;
        }
        let mut returns = String::new();
        if close + 1 < self.tokens.len() && self.code(close + 1) == ":" {
            for at in close + 2..self.tokens.len() {
                if matches!(self.code(at), "{" | ";") {
                    break;
                }
                returns.push_str(self.code(at));
            }
        }
        // The documentation knows more than `array` or nothing.
        if returns.is_empty() {
            returns = doc.returns;
        }
        Function {
            name: self.code(name).into(),
            namespace: namespace.into(),
            parameters: parameters.join(", ").into(),
            returns: returns.into(),
            summary: doc.summary.into(),
            is_deprecated: doc.is_deprecated,
        }
    }

    fn parameter(&self, start: usize, end: usize, doc: &Doc) -> Option<String> {
        let mut kind = String::new();
        let mut dots = "";
        let mut at = start;
        while at < end && self.tokens[at].kind != Kind::Variable {
            match self.tokens[at].kind {
                Kind::Attribute => {
                    let close = self.matching(at);
                    if !self.is_available(at, close) {
                        return None;
                    }
                    at = close;
                }
                Kind::Comment | Kind::DocComment => {}
                _ => match self.code(at) {
                    "..." => dots = "...",
                    // `A&B $a`, but not `&$a`.
                    "&" if self.tokens[at + 1].kind != Kind::Name => {}
                    code => kind.push_str(code),
                },
            }
            at += 1;
        }
        if at >= end {
            return None;
        }
        let name = self.code(at).trim_start_matches('$');
        if kind.is_empty()
            && let Some((_, documented)) = doc.parameters.iter().find(|(of, _)| of == name)
        {
            kind = documented.clone();
        }
        let mut written = format!("{dots}{name}");
        if !kind.is_empty() {
            written.push_str(": ");
            written.push_str(&kind);
        }
        if at + 1 < end && self.code(at + 1) == "=" && at + 2 < end {
            let default =
                &self.text[self.tokens[at + 2].range.start..self.tokens[end - 1].range.end];
            let default = default.split_whitespace().collect::<Vec<_>>().join(" ");
            return Some(format!("[{written} = {default}]"));
        }
        Some(if dots.is_empty() {
            written
        } else {
            format!("[{written}]")
        })
    }
}

#[derive(Default)]
struct Doc {
    summary: String,
    parameters: Vec<(String, String)>,
    returns: String,
    is_deprecated: bool,
}

impl Doc {
    fn parse(comment: &str) -> Self {
        let mut doc = Self::default();
        let mut is_summary = true;
        let inner = comment.trim_start_matches("/**").trim_end_matches("*/");
        for line in inner.lines() {
            let line = line.trim().trim_start_matches('*').trim();
            if let Some(tag) = line.strip_prefix('@') {
                is_summary = false;
                let (tag, rest) = tag
                    .split_once(|c: char| c.is_whitespace())
                    .unwrap_or((tag, ""));
                match tag {
                    "param" => {
                        let (kind, rest) = first_type(rest);
                        let name = rest
                            .trim_start()
                            .trim_start_matches(['&', '.'])
                            .strip_prefix('$')
                            .map(|name| {
                                let end = name
                                    .bytes()
                                    .position(|byte| !crate::tokens::is_name(byte))
                                    .unwrap_or(name.len());
                                &name[..end]
                            });
                        if let Some(name) = name {
                            doc.parameters.push((name.into(), kind.into()));
                        }
                    }
                    "return" if doc.returns.is_empty() => doc.returns = first_type(rest).0.into(),
                    "deprecated" => doc.is_deprecated = true,
                    _ => {}
                }
            } else if is_summary {
                if line.is_empty() {
                    is_summary = doc.summary.is_empty();
                } else if doc.summary.len() < SUMMARY_LEN {
                    if !doc.summary.is_empty() {
                        doc.summary.push(' ');
                    }
                    doc.summary.push_str(line);
                }
            }
        }
        doc.summary = without_tags(&doc.summary);
        if doc.summary.len() > SUMMARY_LEN {
            let end = doc.summary[..doc.summary.floor_char_boundary(SUMMARY_LEN)]
                .rfind(' ')
                .unwrap_or(0);
            doc.summary.truncate(end);
            doc.summary.push('…');
        }
        doc
    }
}

/// `array<int, string> $a` is `array<int, string>` and the rest.
fn first_type(text: &str) -> (&str, &str) {
    let text = text.trim_start();
    let mut depth = 0;
    for (at, c) in text.char_indices() {
        match c {
            '<' | '(' | '{' | '[' => depth += 1,
            '>' | ')' | '}' | ']' => depth -= 1,
            _ if c.is_whitespace() && depth <= 0 => return (&text[..at], &text[at..]),
            _ => {}
        }
    }
    // Never closed: a description, not a type.
    if depth > 0 {
        let end = text.find(char::is_whitespace).unwrap_or(text.len());
        return (&text[..end], &text[end..]);
    }
    (text, "")
}

/// PHP's own documentation is HTML.
fn without_tags(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        let is_tag = rest[start + 1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/');
        match rest[start..].find('>') {
            Some(end) if is_tag => {
                plain.push_str(&rest[..start]);
                rest = &rest[start + end + 1..];
            }
            _ => {
                plain.push_str(&rest[..start + 1]);
                rest = &rest[start + 1..];
            }
        }
    }
    plain.push_str(rest);
    plain.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(code: &str) -> Vec<String> {
        functions(&format!("<?php\n{code}"), "8.4")
            .into_iter()
            .map(|function| {
                format!(
                    "{}({}): {}",
                    function.name, function.parameters, function.returns
                )
            })
            .collect()
    }

    #[test]
    fn reads_functions() {
        assert_eq!(
            written("function a( ?int $b, A&B $c = [ 1, 2 ], &...$d ): string|false {}"),
            ["a(b: ?int, [c: A&B = [ 1, 2 ]], [...d]): string|false"]
        );
        assert_eq!(
            written(
                "/**\n * Does it.\n *\n * More.\n * @param string|bool|null $force Optional.\n * @param array<int, string> $b\n * @return bool True.\n */\nfunction a( $force = null, $b = array() ) { function c() {} }"
            ),
            ["a([force: string|bool|null = null], [b: array<int, string> = array()]): bool"]
        );
        assert_eq!(
            written(
                "if ( ! function_exists( 'a' ) ) { function &a() { return \"{$b['}']}\"; } }\nclass A { function no() {} }\n$x = new class( 1 ) extends B { function no() {} };\n$y = function () {}; A::class; use function b\\c; function d() {}"
            ),
            ["a(): ", "d(): "]
        );
        let found = functions(
            "<?php namespace A\\B; /** <b>Old</b> one. @x\n * @deprecated 1.0 */ function a() {}",
            "8.4",
        );
        assert_eq!(&*found[0].namespace, "A\\B");
        assert!(found[0].is_deprecated);
        assert_eq!(&*found[0].summary, "Old one. @x");
    }

    #[test]
    fn knows_php_versions() {
        let code = "<?php function a( #[PhpStormStubsElementAvailable(from: '5.3', to: '7.4')] $old, #[PhpStormStubsElementAvailable(from: '8.0')] int $new ) {}\n#[PhpStormStubsElementAvailable('8.5')]\nfunction b() {}\nfunction c() {}";
        let names = |level: &str| -> Vec<String> {
            functions(code, level)
                .iter()
                .map(|function| format!("{}({})", function.name, function.parameters))
                .collect()
        };
        assert_eq!(names("8.4"), ["a(new: int)", "c()"]);
        assert_eq!(names("7.4"), ["a(old)", "c()"]);
        assert_eq!(names("8.5"), ["a(new: int)", "b()", "c()"]);
    }

    /// Against PHP itself: `PHP_FILES=folder cargo test -p php_completion -- --ignored`
    #[test]
    #[ignore]
    #[allow(clippy::disallowed_methods)]
    fn finds_what_php_finds() {
        let folder = std::env::var("PHP_FILES").expect("PHP_FILES");
        let script = r#"
foreach (new RecursiveIteratorIterator(new RecursiveDirectoryIterator($argv[1])) as $f) {
  if ($f->getExtension() != 'php') continue;
  $t = array_values(array_filter(@token_get_all(file_get_contents($f)), fn($x) => !is_array($x) || !in_array($x[0], [T_WHITESPACE, T_COMMENT, T_DOC_COMMENT])));
  $names = []; $depth = 0; $class = []; $pending = false; $n = count($t);
  for ($i = 0; $i < $n; $i++) {
    $x = $t[$i]; $id = is_array($x) ? $x[0] : $x; $p = $i ? (is_array($t[$i-1]) ? $t[$i-1][0] : $t[$i-1]) : null;
    if (in_array($id, [T_CLASS, T_INTERFACE, T_TRAIT, T_ENUM]) && $p != T_DOUBLE_COLON) $pending = true;
    if ($id === '{' || $id === T_CURLY_OPEN || $id === T_DOLLAR_OPEN_CURLY_BRACES) { $depth++; if ($pending && $id === '{') { $class[] = $depth; $pending = false; } }
    if ($id === '}') { if ($class && end($class) == $depth) array_pop($class); $depth--; }
    if ($id === T_FUNCTION && !$class && !$pending && $p != T_USE) { $j = $i + 1; $y = $t[$j]; if ((is_array($y) ? $y[1] : $y) === '&') $y = $t[++$j]; if (is_array($y) && ($t[$j+1] ?? '') === '(') $names[] = $y[1]; }
  }
  echo $f, "\t", implode(',', $names), "\n";
}"#;
        let output = std::process::Command::new("php")
            .args(["-r", script, "--", &folder])
            .output()
            .unwrap();
        let output = String::from_utf8_lossy(&output.stdout);
        let (mut files, mut count, mut wrong) = (0, 0, 0);
        let mut spent = std::time::Duration::ZERO;
        for line in output.lines() {
            let Some((path, names)) = line.split_once('\t') else {
                continue;
            };
            let Ok(text) = std::fs::read_to_string(path) else {
                continue;
            };
            let started = std::time::Instant::now();
            // Of any version, so without the attributes.
            let found = functions(&text.replace("PhpStormStubsElementAvailable", "X"), "8.4");
            spent += started.elapsed();
            let found: Vec<&str> = found.iter().map(|function| &*function.name).collect();
            files += 1;
            count += found.len();
            let theirs: Vec<&str> = names.split(',').filter(|name| !name.is_empty()).collect();
            // Those inside of another function aren't there until it runs.
            if !found.iter().all(|name| theirs.contains(name)) || found.len() != theirs.len() {
                wrong += 1;
                let missing: Vec<_> = theirs.iter().filter(|name| !found.contains(name)).collect();
                println!(
                    "{path}: {} for {}, missing {missing:?}",
                    found.len(),
                    theirs.len()
                );
            }
        }
        println!("{files} files, {count} functions, {wrong} files differ, {spent:?}");
        assert!(count > 0);
    }
}
