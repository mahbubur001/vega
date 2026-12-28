//! Texts that upstream keeps in one large file or in doc comments say "Zed".
//! They are changed when they are shown, so that merges from upstream don't
//! conflict with a changed name on every other line.

const UPSTREAM_NAME: &str = "Zed";
const NAME: &str = "VEGA";

/// `text` with VEGA's name in place of upstream's, except where "Zed" is a
/// setting's value, a file name, or really means Zed.
pub fn product_name(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(UPSTREAM_NAME) {
        let (before, found) = rest.split_at(start);
        let after = &found[UPSTREAM_NAME.len()..];
        let part_of_a_word_before = before
            .chars()
            .next_back()
            .or_else(|| result.chars().next_back())
            .is_some_and(|c| c.is_alphanumeric() || "_-./\"`{,\\".contains(c));
        let part_of_a_word_after = after
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || "_/\"`}\\".contains(c));
        let means_zed = [" (Default)", " Industries", "'s extension registry", ".app"]
            .iter()
            .any(|suffix| after.starts_with(suffix));
        result.push_str(before);
        result.push_str(
            if part_of_a_word_before || part_of_a_word_after || means_zed {
                UPSTREAM_NAME
            } else {
                NAME
            },
        );
        rest = after;
    }
    result.push_str(rest);
    result
}

/// [`product_name`] for the comments of a JSON file; its values stay.
pub fn product_name_in_comments(json: &str) -> String {
    json.split_inclusive('\n')
        .map(|line| {
            if line.trim_start().starts_with("//") {
                product_name(line)
            } else {
                line.to_string()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_product_is_renamed() {
        for (text, expected) in [
            (
                "Whether to confirm before quitting Zed.",
                "Whether to confirm before quitting VEGA.",
            ),
            (
                "Zed's Prettier, in Zed Preview",
                "VEGA's Prettier, in VEGA Preview",
            ),
            ("1. \"Zed\"", "1. \"Zed\""),
            ("`Zed` and Zed", "`Zed` and VEGA"),
            (
                "\".ZedMono\" aliases to Lilex",
                "\".ZedMono\" aliases to Lilex",
            ),
            ("Zed (Default)", "Zed (Default)"),
            (
                "from Zed's extension registry",
                "from Zed's extension registry",
            ),
            ("ZedZed", "ZedZed"),
        ] {
            assert_eq!(product_name(text), expected);
        }
    }

    #[test]
    fn values_stay() {
        assert_eq!(
            product_name_in_comments("  // Zed theme\n  \"base_keymap\": \"Zed\",\n"),
            "  // VEGA theme\n  \"base_keymap\": \"Zed\",\n"
        );
    }
}
