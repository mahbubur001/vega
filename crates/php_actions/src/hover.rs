//! phpactor's documentation in the order PhpStorm has it: signature,
//! description, parameters, return value, link and source.

use std::{path::Path, sync::Arc};

use editor::HoverDocumentation;
use fs::Fs;
use gpui::{App, AppContext as _, Task};
use language::{BufferSnapshot, ToOffset as _};
use project::{Hover, HoverBlockKind};
use tree_sitter::Node;

pub struct PhpDocumentation;

impl HoverDocumentation for PhpDocumentation {
    fn documented_at(
        &self,
        snapshot: &BufferSnapshot,
        position: text::Anchor,
    ) -> Option<text::Anchor> {
        let offset = position.to_offset(snapshot);
        let layer = snapshot
            .syntax_layers()
            .find(|layer| layer.language.name().as_ref() == "PHP")?;
        let at = called_function(layer.node(), offset)?;
        Some(snapshot.anchor_after(at))
    }

    fn arranged(
        &self,
        snapshot: &BufferSnapshot,
        mut hovers: Vec<Hover>,
        cx: &App,
    ) -> Task<Vec<Hover>> {
        let is_php = snapshot
            .language()
            .is_some_and(|language| language.name().as_ref() == "PHP");
        if !is_php {
            return Task::ready(hovers);
        }
        let fs = <dyn Fs>::global(cx);
        cx.background_spawn(async move {
            for hover in &mut hovers {
                for block in &mut hover.contents {
                    if block.kind == HoverBlockKind::Markdown
                        && let Some(documentation) = Documentation::parse(&block.text)
                    {
                        let source = match documentation.function() {
                            Some(name) => stub_source(&fs, name).await,
                            None => None,
                        };
                        block.text = documentation.markdown(source.as_ref());
                    }
                }
            }
            hovers
        })
    }
}

/// For a position in an argument that is a plain value: where the name of the
/// function is that takes it.
fn called_function(root: Node, offset: usize) -> Option<usize> {
    let mut node = root.descendant_for_byte_range(offset, offset)?;
    while !matches!(
        node.kind(),
        "string" | "encapsed_string" | "integer" | "float" | "boolean" | "null"
    ) {
        // Not from a variable in a string: that has a meaning of its own.
        if !matches!(
            node.kind(),
            "string_content" | "escape_sequence" | "'" | "\""
        ) {
            return None;
        }
        node = node.parent()?;
    }
    let argument = node.parent().filter(|node| node.kind() == "argument")?;
    let call = argument
        .parent()
        .filter(|node| node.kind() == "arguments")?
        .parent()?;
    let name = match call.kind() {
        "function_call_expression" => call.child_by_field_name("function")?,
        "member_call_expression" | "nullsafe_member_call_expression" | "scoped_call_expression" => {
            call.child_by_field_name("name")?
        }
        "object_creation_expression" => call.named_child(0)?,
        _ => return None,
    };
    // The last letter: `\Vendor\name` starts with its namespace.
    matches!(name.kind(), "name" | "qualified_name").then(|| name.end_byte() - 1)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Documentation {
    title: String,
    signature: String,
    description: String,
    /// Name, type and description.
    parameters: Vec<(String, String, String)>,
    returned: Option<(String, String)>,
}

/// Where VEGA's PHP stubs have a function, and its page on php.net.
#[derive(Debug, PartialEq, Eq)]
struct StubSource {
    /// `Core/Core.php`
    file: String,
    url: String,
    link: Option<String>,
}

impl Documentation {
    /// Takes phpactor's Markdown apart, if it has a signature.
    fn parse(markdown: &str) -> Option<Self> {
        let (body, code) = markdown.rsplit_once("```php\n<?php ")?;
        let (signature, rest) = code.rsplit_once("```")?;
        let (title, body) = body.trim_start().strip_prefix("### ")?.split_once('\n')?;
        if !rest.trim().is_empty() {
            return None;
        }
        let mut found = Self {
            title: title.trim().to_string(),
            signature: signature.trim().to_string(),
            ..Self::default()
        };
        for line in body.trim().lines() {
            if let Some((name, rest)) = line
                .strip_prefix("- **")
                .and_then(|line| line.split_once("**: "))
                && name.starts_with('$')
            {
                let (kind, text) = type_and_text(rest);
                found.parameters.push((name.to_string(), kind, text));
            } else if let Some(rest) = line
                .strip_prefix("**Return** ")
                .filter(|rest| rest.starts_with('*'))
            {
                let (kind, text) = type_and_text(rest);
                found.returned = Some((kind, text.trim_start_matches(':').trim().to_string()));
            } else if let Some((_, text)) = &mut found.returned {
                push_line(text, line);
            } else if let Some((_, _, text)) = found.parameters.last_mut() {
                push_line(text, line);
            } else {
                found.description.push_str(line);
                found.description.push('\n');
            }
        }
        found.description = found.description.trim().to_string();
        Some(found)
    }

    /// The name, if this is a function and not a method.
    fn function(&self) -> Option<&str> {
        let is_name = self.title.chars().all(|c| c.is_alphanumeric() || c == '_');
        (is_name && self.signature.starts_with("function ")).then_some(self.title.as_str())
    }

    fn markdown(&self, source: Option<&StubSource>) -> String {
        // phpactor names the class only in the title.
        let class = self.title.split_once(' ').map(|(class, _)| class);
        let mut text = String::new();
        if let Some(class) = class {
            text.push_str(&format!("`{class}`\n\n"));
        }
        text.push_str(&format!(
            "```php-snippet\n{}\n```",
            one_parameter_per_line(&self.signature)
        ));
        if !self.description.is_empty() || !self.parameters.is_empty() || self.returned.is_some() {
            text.push_str("\n\n---");
        }
        if !self.description.is_empty() {
            text.push_str("\n\n");
            text.push_str(&self.description);
        }
        if !self.parameters.is_empty() {
            text.push_str("\n\n**Parameters:**\n");
            for (name, kind, about) in &self.parameters {
                text.push_str(&format!("\n- `{}`", format!("{kind} {name}").trim()));
                if !about.is_empty() {
                    text.push_str(&format!(" – {about}"));
                }
            }
        }
        if let Some((kind, about)) = &self.returned {
            text.push_str(&format!("\n\n**Returns:** `{kind}` {about}"));
        }
        if let Some(source) = source {
            if let Some(link) = &source.link {
                text.push_str(&format!("\n\n**Links:** [{link}]({link})"));
            }
            text.push_str(&format!(
                "\n\n**Source:** [{}]({})",
                source.file, source.url
            ));
        }
        text
    }
}

fn push_line(text: &mut String, line: &str) {
    if !line.trim().is_empty() {
        text.push(' ');
        text.push_str(line.trim());
    }
}

/// `*string* The name.`
fn type_and_text(written: &str) -> (String, String) {
    written
        .strip_prefix('*')
        .and_then(|rest| rest.split_once('*'))
        .map(|(kind, text)| (kind.to_string(), text.trim().to_string()))
        .unwrap_or_else(|| (String::new(), written.trim().to_string()))
}

/// `function a(int $b, int $c): int` with a line for `$b` and one for `$c`.
fn one_parameter_per_line(signature: &str) -> String {
    let (Some(open), Some(close)) = (signature.find('('), signature.rfind(')')) else {
        return signature.to_string();
    };
    // A class, with a line for each of its members.
    if signature.contains('\n') || close <= open + 1 {
        return signature.to_string();
    }
    let mut lines = vec![String::new()];
    let mut depth = 0i32;
    for c in signature[open + 1..close].chars() {
        match c {
            '(' | '[' | '<' | '{' => depth += 1,
            ')' | ']' | '>' | '}' => depth -= 1,
            _ => {}
        }
        if c == ',' && depth == 0 {
            lines.push(String::new());
        } else if let Some(line) = lines.last_mut() {
            line.push(c);
        }
    }
    let lines: Vec<_> = lines
        .iter()
        .map(|line| format!("    {}", line.trim()))
        .collect();
    format!(
        "{}(\n{}\n{}",
        &signature[..open],
        lines.join(",\n"),
        &signature[close..]
    )
}

async fn stub_source(fs: &Arc<dyn Fs>, function: &str) -> Option<StubSource> {
    let folder = php_settings::stubs::downloaded_stubs_dir(fs.as_ref()).await?;
    let map = fs.load(&folder.join("PhpStormStubsMap.php")).await.ok()?;
    let file = mapped_file(&map, function)?.to_string();
    let path = folder.join(&file);
    let text = fs.load(&path).await.ok()?;
    source_in(&text, &path, &file, function)
}

fn mapped_file<'a>(map: &'a str, function: &str) -> Option<&'a str> {
    let functions = &map[map.find("const FUNCTIONS")?..];
    let functions = &functions[..functions.find(");")?];
    let entry = format!("\n  '{function}' => '");
    let file = &functions[functions.find(&entry)? + entry.len()..];
    file.split_once('\'').map(|(file, _)| file)
}

fn source_in(text: &str, path: &Path, file: &str, function: &str) -> Option<StubSource> {
    let declaration = format!("function {function}(");
    let at = text.find(&declaration)?;
    let line = text[..at].matches('\n').count() + 1;
    // The comment right above, not one of an earlier function.
    let above = &text[..at];
    let comment = above
        .rfind("/**")
        .map(|start| &above[start..])
        .filter(|comment| !comment.contains("\nfunction ") && !comment.contains("}\n"));
    let link = comment.and_then(|comment| {
        comment
            .split_once("@link ")?
            .1
            .split_whitespace()
            .next()
            .filter(|link| link.starts_with("https://") || link.starts_with("http://"))
            .map(str::to_string)
    });
    let url = lsp::Uri::from_file_path(path).ok()?;
    Some(StubSource {
        file: file.to_string(),
        url: format!("{}#L{line}", url.as_str()),
        link,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFINED: &str = "### defined\n\nChecks whether a given named constant exists\n\n\
        - **$constant_name**: *string*  The constant name. \n\n\
        **Return** *bool*: true if it has been defined, false otherwise.\n\n\
        ```php\n<?php function defined(string $constant_name): bool\n```";

    #[test]
    fn arranges_like_phpstorm() {
        let source = StubSource {
            file: "Core/Core.php".into(),
            url: "file:///stubs/Core/Core.php#L5".into(),
            link: Some("https://php.net/defined".into()),
        };
        let documentation = Documentation::parse(DEFINED).unwrap();
        assert_eq!(documentation.function(), Some("defined"));
        assert_eq!(
            documentation.markdown(Some(&source)),
            "```php-snippet\nfunction defined(\n    string $constant_name\n): bool\n```\n\n---\n\n\
             Checks whether a given named constant exists\n\n\
             **Parameters:**\n\n- `string $constant_name` – The constant name.\n\n\
             **Returns:** `bool` true if it has been defined, false otherwise.\n\n\
             **Links:** [https://php.net/defined](https://php.net/defined)\n\n\
             **Source:** [Core/Core.php](file:///stubs/Core/Core.php#L5)"
        );
    }

    #[test]
    fn keeps_what_it_does_not_know() {
        assert_eq!(Documentation::parse("string string: `\"a\"`\n"), None);
        assert_eq!(Documentation::parse("variable c: `Cart`\n"), None);
        let method =
            "### Cart # put\n\nPuts one in.\n\n```php\n<?php public function put(): void\n```";
        let method = Documentation::parse(method).unwrap();
        assert_eq!(method.function(), None);
        assert_eq!(
            method.markdown(None),
            "`Cart`\n\n```php-snippet\npublic function put(): void\n```\n\n---\n\nPuts one in."
        );
    }

    #[test]
    fn splits_parameters() {
        assert_eq!(
            one_parameter_per_line("function a(array<string,int> $b, int $c = f(1, 2)): int"),
            "function a(\n    array<string,int> $b,\n    int $c = f(1, 2)\n): int"
        );
        assert_eq!(one_parameter_per_line("const A = 1;"), "const A = 1;");
    }

    #[test]
    fn finds_a_function_in_the_stubs() {
        let map = "const CLASSES = array (\n  'defined' => 'no.php',\n);\n\
            const FUNCTIONS = array (\n  'define' => 'a.php',\n  'defined' => 'Core/Core.php',\n);";
        assert_eq!(mapped_file(map, "defined"), Some("Core/Core.php"));
        assert_eq!(mapped_file(map, "missing"), None);
        let stub = "<?php\n/**\n * @link https://php.net/a\n */\nfunction a(): void {}\n\
            function b(): void {}\n";
        let find = |name| source_in(stub, Path::new("/s/x.php"), "x.php", name).unwrap();
        assert_eq!(find("a").link.as_deref(), Some("https://php.net/a"));
        assert_eq!(find("a").url, "file:///s/x.php#L5");
        assert_eq!(find("b").link, None);
    }

    #[test]
    fn finds_the_called_function() {
        let called = |code: &str| {
            let offset = code.find('|').unwrap();
            let code = code.replacen('|', "", 1);
            let mut parser = tree_sitter::Parser::new();
            parser
                .set_language(&tree_sitter_php::LANGUAGE_PHP.into())
                .unwrap();
            let tree = parser.parse(&code, None).unwrap();
            let at = called_function(tree.root_node(), offset)?;
            let start = code[..=at].rfind(|c: char| !c.is_alphanumeric() && c != '_')? + 1;
            Some(code[start..=at].to_string())
        };
        assert_eq!(
            called("<?php defined( 'ABS|PATH' );").as_deref(),
            Some("defined")
        );
        assert_eq!(called("<?php \\A\\foo( 1, |23 );").as_deref(), Some("foo"));
        assert_eq!(called("<?php $a->put( \"x|\" );").as_deref(), Some("put"));
        assert_eq!(called("<?php new Cart( |'x' );").as_deref(), Some("Cart"));
        assert_eq!(called("<?php foo( $b|ar );"), None);
        assert_eq!(called("<?php foo( \"a $b|ar\" );"), None);
        assert_eq!(called("<?php $a = 'x|';"), None);
        assert_eq!(called("<?php foo( array( 'x|' ) );"), None);
    }
}
