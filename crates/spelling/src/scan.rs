//! Finding the typos of a file: in comments, in strings and in the names it
//! declares. Names it only uses belong to someone else.

use std::ops::Range;

use collections::{HashMap, HashSet};
use language::BufferSnapshot;

use crate::{dictionary::Speller, words::words};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Comment,
    Text,
    Name,
    /// In Markdown or a commit message.
    Prose,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Typo {
    pub range: Range<usize>,
    pub place: Place,
    /// The whole name the word is part of, for a [`Place::Name`].
    pub name: Range<usize>,
}

#[derive(Clone, Copy, Debug)]
pub struct Places {
    pub comments: bool,
    pub strings: bool,
    pub names: bool,
}

/// A file with at least this many different words of which so many are unknown
/// is in another language, such as a translation.
const FOREIGN_MIN_WORDS: usize = 60;
const FOREIGN_UNKNOWN_PERCENT: usize = 25;

pub fn typos(snapshot: &BufferSnapshot, speller: &Speller, places: Places) -> Vec<Typo> {
    let mut parts = parts(snapshot);
    parts.sort_by_key(|(range, _)| (range.start, range.end));
    parts.dedup_by(|a, b| a.0 == b.0);

    let mut seen: HashSet<String> = HashSet::default();
    let mut unknown: HashSet<String> = HashSet::default();
    let mut typos: Vec<Typo> = Vec::new();
    for (part, place) in parts {
        let is_checked = match place {
            Place::Comment => places.comments,
            Place::Text => places.strings,
            Place::Name => places.names,
            Place::Prose => true,
        };
        if !is_checked {
            continue;
        }
        let text: String = snapshot.text_for_range(part.clone()).collect();
        if place == Place::Text && is_path(&text) {
            continue;
        }
        for word in words(&text, place == Place::Text) {
            let written = &text[word.clone()];
            let lower = written.to_lowercase();
            // Every word is looked up once.
            if seen.insert(lower.clone()) && speller.is_typo(written) {
                unknown.insert(lower.clone());
            }
            if unknown.contains(&lower) {
                typos.push(Typo {
                    range: part.start + word.start..part.start + word.end,
                    place,
                    name: part.clone(),
                });
            }
        }
    }
    if seen.len() >= FOREIGN_MIN_WORDS
        && unknown.len() * 100 >= seen.len() * FOREIGN_UNKNOWN_PERCENT
    {
        return Vec::new();
    }
    typos.dedup_by(|a, b| a.range == b.range);
    typos
}

/// Fewer unknown words than this can just be names.
const FOREIGN_PROSE_MIN_WORDS: usize = 12;
const FOREIGN_PROSE_UNKNOWN_PERCENT: usize = 50;

/// The typos among the `words` of a text that isn't code.
pub fn prose_typos(
    snapshot: &BufferSnapshot,
    speller: &Speller,
    words: Vec<Range<usize>>,
) -> Vec<Typo> {
    // Whether each different word is a typo.
    let mut seen: HashMap<String, bool> = HashMap::default();
    let mut typos = Vec::new();
    for word in words {
        let written: String = snapshot.text_for_range(word.clone()).collect();
        let is_typo = *seen
            .entry(written.to_lowercase())
            .or_insert_with(|| speller.is_typo(&written));
        if is_typo {
            typos.push(Typo {
                range: word.clone(),
                place: Place::Prose,
                name: word,
            });
        }
    }
    let unknown = seen.values().filter(|is_typo| **is_typo).count();
    if seen.len() >= FOREIGN_PROSE_MIN_WORDS
        && unknown * 100 >= seen.len() * FOREIGN_PROSE_UNKNOWN_PERCENT
    {
        return Vec::new();
    }
    typos
}

/// A path, a class name with its namespace, a file name.
fn is_path(text: &str) -> bool {
    !text.trim().contains(char::is_whitespace) && text.contains(['/', '\\', '.', ':'])
}

fn parts(snapshot: &BufferSnapshot) -> Vec<(Range<usize>, Place)> {
    let mut parts = Vec::new();
    for layer in snapshot.syntax_layers() {
        let mut cursor = layer.node().walk();
        let mut parents: Vec<&str> = Vec::new();
        'nodes: loop {
            let node = cursor.node();
            let kind = node.kind();
            let range = node.byte_range();
            let place = if kind.contains("comment") {
                Some(Place::Comment)
            } else if is_string(kind, node.named_child_count()) {
                Some(Place::Text)
            } else if parents
                .last()
                .is_some_and(|parent| is_declared(parent, kind, cursor.field_name()))
            {
                Some(Place::Name)
            } else {
                None
            };
            if let Some(place) = place
                && range.end <= snapshot.len()
            {
                parts.push((range, place));
            } else if cursor.goto_first_child() {
                parents.push(kind);
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    break 'nodes;
                }
                parents.pop();
            }
        }
    }
    parts
}

fn is_string(kind: &str, named_children: usize) -> bool {
    match kind {
        "string_content" | "string_fragment" | "string_value" | "nowdoc_string" => true,
        "string" | "string_literal" | "interpreted_string_literal" | "raw_string_literal" => {
            named_children == 0
        }
        _ => false,
    }
}

fn is_declared(parent: &str, kind: &str, field: Option<&str>) -> bool {
    let is_name = matches!(
        kind,
        "name"
            | "variable_name"
            | "identifier"
            | "type_identifier"
            | "field_identifier"
            | "property_identifier"
    );
    if !is_name {
        return false;
    }
    match field {
        Some("name") => {
            ["declaration", "definition", "declarator", "parameter", "property_element", "enum_case", "_item"]
                .iter()
                .any(|part| parent.contains(part))
                // PHP: `namespace Vendor\Package;` and arguments with a name.
                && !parent.starts_with("namespace")
        }
        Some("left") => matches!(parent, "assignment_expression" | "assignment"),
        Some("pattern") => matches!(parent, "let_declaration" | "parameter"),
        _ => parent == "const_element" && kind == "name",
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::dictionary::test_speller;
    use gpui::{AppContext as _, TestAppContext};
    use language::{Buffer, Language, LanguageConfig};
    use std::sync::Arc;

    const ALL: Places = Places {
        comments: true,
        strings: true,
        names: true,
    };

    pub(crate) fn php() -> Arc<Language> {
        Arc::new(Language::new(
            LanguageConfig {
                name: "PHP".into(),
                ..LanguageConfig::default()
            },
            Some(tree_sitter_php::LANGUAGE_PHP.into()),
        ))
    }

    fn found(text: &str, places: Places, cx: &mut TestAppContext) -> Vec<(String, Place, String)> {
        let buffer = cx.new(|cx| Buffer::local(text, cx).with_language(php(), cx));
        cx.run_until_parked();
        let snapshot = buffer.read_with(cx, |buffer, _| buffer.snapshot());
        typos(&snapshot, &test_speller(&[]), places)
            .into_iter()
            .map(|typo| {
                (
                    text[typo.range].to_string(),
                    typo.place,
                    text[typo.name].to_string(),
                )
            })
            .collect()
    }

    #[gpui::test]
    fn checks_comments_strings_and_declared_names(cx: &mut TestAppContext) {
        let text = "<?php\n// Users recieve mail.\nclass Lisitng {\n  const MAXX_COUNTT = 1;\n  \
            private $seperator;\n  public function getAdress( $usre ) {\n    $totel = othr_functoin( $usre );\n    \
            return \"Succesful {$totel}\" . 'wrnog word' . 'app/Pathh.php';\n  }\n}\n";
        let found = found(text, ALL, cx);
        let expected = [
            ("recieve", Place::Comment, "// Users recieve mail."),
            ("Lisitng", Place::Name, "Lisitng"),
            ("MAXX", Place::Name, "MAXX_COUNTT"),
            ("COUNTT", Place::Name, "MAXX_COUNTT"),
            ("seperator", Place::Name, "$seperator"),
            ("Adress", Place::Name, "getAdress"),
            ("usre", Place::Name, "$usre"),
            ("totel", Place::Name, "$totel"),
            ("Succesful", Place::Text, "Succesful "),
            ("wrnog", Place::Text, "wrnog word"),
        ];
        let expected: Vec<_> = expected
            .iter()
            .map(|(word, place, name)| (word.to_string(), *place, name.to_string()))
            .collect();
        assert_eq!(found, expected);
    }

    #[gpui::test]
    fn leaves_out_what_is_switched_off(cx: &mut TestAppContext) {
        let text = "<?php\n// recieve\n$seperator = 'wrnog';\n";
        let only_strings = Places {
            comments: false,
            strings: true,
            names: false,
        };
        let found = found(text, only_strings, cx);
        assert_eq!(found, [("wrnog".into(), Place::Text, "wrnog".into())]);
    }

    #[gpui::test]
    fn leaves_translations_alone(cx: &mut TestAppContext) {
        let words = "annonce votre pagamento anuncio nombre anzeigen kategorie bitte nicht \
            keine werden haben wurde einen eine oder auch sind wird nach beim sich ihre \
            ihren unsere diese dieser dieses welche immer schon mehr sehr ohne unter zwischen \
            gegen durch jetzt heute morgen gestern woche monat jahr stunde minute sekunde \
            erstellen bearbeiten speichern abbrechen suchen filtern sortieren anmelden \
            abmelden registrieren passwort benutzer nachricht";
        let text = format!("<?php\nreturn array( '{words}' );\n");
        assert_eq!(found(&text, ALL, cx), []);
    }
}
