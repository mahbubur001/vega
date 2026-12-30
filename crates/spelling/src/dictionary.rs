//! Which words are right, and what a wrong one could have been.

use std::sync::Arc;

use anyhow::{Result, anyhow};
use collections::HashSet;

/// Built from SCOWL, see `dictionaries/en_US-LICENSE.txt`.
const ENGLISH_AFFIXES: &str = include_str!("../dictionaries/en_US.aff");
const ENGLISH_WORDS: &str = include_str!("../dictionaries/en_US.dic");
/// PHP, WordPress, web and tool names, and British spellings.
const TECHNICAL_WORDS: &str = include_str!("../dictionaries/technical.txt");

pub const MAX_SUGGESTIONS: usize = 3;

pub struct Dictionary {
    english: spellbook::Dictionary,
    technical: HashSet<&'static str>,
}

impl Dictionary {
    /// Takes some 15 ms: call it in the background.
    pub fn load() -> Result<Self> {
        Ok(Self {
            english: spellbook::Dictionary::new(ENGLISH_AFFIXES, ENGLISH_WORDS)
                .map_err(|error| anyhow!("couldn't read the English dictionary: {error}"))?,
            technical: TECHNICAL_WORDS.lines().collect(),
        })
    }

    fn knows(&self, word: &str, technical: bool) -> bool {
        let word = word.replace('’', "'");
        let lower = word.to_lowercase();
        let lower = lower.strip_suffix("'s").unwrap_or(&lower);
        self.english.check(&word)
            || self.english.check(lower)
            // `friday` as an array key, `EUROPEAN` in a constant.
            || self.english.check(&capitalized(lower))
            || (technical
                && (self.technical.contains(lower)
                    || lower
                        .strip_suffix('s')
                        .is_some_and(|singular| self.technical.contains(singular))))
    }
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// A dictionary together with the words the user accepted.
#[derive(Clone)]
pub struct Speller {
    pub dictionary: Arc<Dictionary>,
    /// In lower case.
    pub accepted: Arc<HashSet<String>>,
    pub technical: bool,
}

impl Speller {
    pub fn is_typo(&self, word: &str) -> bool {
        // The dictionary is English: it can't judge words with accents or
        // from other alphabets.
        word.chars().all(|c| c.is_ascii() || c == '’')
            && !self.accepted.contains(&word.to_lowercase())
            && !self.dictionary.knows(word, self.technical)
    }

    /// The closest right words, best first. Takes some 10 ms.
    pub fn suggestions(&self, word: &str, for_name: bool) -> Vec<String> {
        let mut suggestions = Vec::new();
        self.dictionary.english.suggest(word, &mut suggestions);
        suggestions
            .retain(|suggestion| !for_name || suggestion.chars().all(|c| c.is_ascii_alphabetic()));
        suggestions.truncate(MAX_SUGGESTIONS);
        suggestions
    }
}

#[cfg(test)]
pub(crate) fn test_speller(accepted: &[&str]) -> Speller {
    Speller {
        dictionary: Arc::new(Dictionary::load().unwrap()),
        accepted: Arc::new(accepted.iter().map(|word| word.to_string()).collect()),
        technical: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_typos_from_words() {
        let speller = test_speller(&["rtcl"]);
        for word in [
            "receive",
            "Receive",
            "RECEIVE",
            "doesn't",
            "doesn’t",
            "ABSPATH",
            "wpdb",
            "URLs",
            "shortcodes",
            "colour",
            "RTCL",
            "friday",
            "widget's",
            "está",
            "привет",
        ] {
            assert!(!speller.is_typo(word), "{word}");
        }
        for word in ["recieve", "seperator", "Successfull", "LISITNG"] {
            assert!(speller.is_typo(word), "{word}");
        }
    }

    #[test]
    fn suggests_in_the_same_case() {
        let mut speller = test_speller(&[]);
        assert_eq!(speller.suggestions("recieve", false)[0], "receive");
        assert_eq!(speller.suggestions("Recieve", true)[0], "Receive");
        speller.technical = false;
        assert!(speller.is_typo("ABSPATH"));
        assert_eq!(
            speller.suggestions("ABSPATH", false)[..2],
            ["ABS PATH", "ABS-PATH"]
        );
        assert!(
            !speller
                .suggestions("ABSPATH", true)
                .contains(&"ABS PATH".to_string())
        );
    }
}
