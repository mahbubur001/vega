//! The templates that come with VEGA. The abbreviations are those that
//! PhpStorm users know.

use std::sync::LazyLock;

use super::{Applies, Template, Variable};

type Row = (&'static str, &'static str, &'static str, &'static [Applies]);

use Applies::{Php, PhpClass, PhpExpression, PhpInterface, PhpStatement};

const PHP: &[Row] = &[
    (
        "fore",
        "foreach ( … as $value )",
        "foreach ( $LIST$ as $$$VALUE$ ) {\n\t$END$\n}",
        &[PhpStatement],
    ),
    (
        "forek",
        "foreach ( … as $key => $value )",
        "foreach ( $LIST$ as $$$KEY$ => $$$VALUE$ ) {\n\t$END$\n}",
        &[PhpStatement],
    ),
    (
        "fori",
        "for loop that counts",
        "for ( $$$I$ = 0; $$$I$ < $LIMIT$; $$$I$++ ) {\n\t$END$\n}",
        &[PhpStatement],
    ),
    ("thr", "throw new", "throw new $END$", &[PhpExpression]),
    ("eco", "echo", "echo '$END$';", &[PhpStatement]),
    ("inc", "include", "include '$END$';", &[PhpStatement]),
    (
        "inco",
        "include_once",
        "include_once '$END$';",
        &[PhpStatement],
    ),
    ("rqr", "require", "require '$END$';", &[PhpStatement]),
    (
        "rqro",
        "require_once",
        "require_once '$END$';",
        &[PhpStatement],
    ),
    (
        "fun",
        "function",
        "function $NAME$( $PARAMETERS$ ) {\n\t$END$\n}",
        &[PhpStatement, PhpClass],
    ),
    (
        "pubf",
        "public function",
        "public function $NAME$( $PARAMETERS$ ) {\n\t$END$\n}",
        &[PhpClass],
    ),
    (
        "pubsf",
        "public static function",
        "public static function $NAME$( $PARAMETERS$ ) {\n\t$END$\n}",
        &[PhpClass],
    ),
    (
        "prof",
        "protected function",
        "protected function $NAME$( $PARAMETERS$ ) {\n\t$END$\n}",
        &[PhpClass],
    ),
    (
        "prosf",
        "protected static function",
        "protected static function $NAME$( $PARAMETERS$ ) {\n\t$END$\n}",
        &[PhpClass],
    ),
    (
        "prif",
        "private function",
        "private function $NAME$( $PARAMETERS$ ) {\n\t$END$\n}",
        &[PhpClass],
    ),
    (
        "prisf",
        "private static function",
        "private static function $NAME$( $PARAMETERS$ ) {\n\t$END$\n}",
        &[PhpClass],
    ),
    (
        "ctor",
        "constructor",
        "public function __construct( $PARAMETERS$ ) {\n\t$END$\n}",
        &[PhpClass],
    ),
    ("className", "name of this class", "$CLASS$", &[Php]),
    (
        "classFQN",
        "name of this class with its namespace",
        "$CLASS_WITH_NAMESPACE$",
        &[Php],
    ),
];

const INTERFACE: &[Row] = &[
    (
        "fun",
        "function",
        "function $NAME$( $PARAMETERS$ );",
        &[PhpInterface],
    ),
    (
        "pubf",
        "public function",
        "public function $NAME$( $PARAMETERS$ );",
        &[PhpInterface],
    ),
    (
        "pubsf",
        "public static function",
        "public static function $NAME$( $PARAMETERS$ );",
        &[PhpInterface],
    ),
];

const WORDPRESS: &[Row] = &[
    (
        "wpaction",
        "add_action()",
        "add_action( '$HOOK$', '$FUNCTION$' );",
        &[PhpStatement],
    ),
    (
        "wpfilter",
        "add_filter() with its function",
        "add_filter( '$HOOK$', function ( $$$VALUE$ ) {\n\t$END$\n\treturn $$$VALUE$;\n} );",
        &[PhpStatement],
    ),
    (
        "wpajax",
        "AJAX action for users and visitors",
        "add_action( 'wp_ajax_$ACTION$', '$FUNCTION$' );\nadd_action( 'wp_ajax_nopriv_$ACTION$', '$FUNCTION$' );",
        &[PhpStatement],
    ),
    (
        "wpnonce",
        "check the nonce of a form",
        "if ( ! isset( $_POST['$FIELD$'] ) || ! wp_verify_nonce( sanitize_text_field( wp_unslash( $_POST['$FIELD$'] ) ), '$ACTION$' ) ) {\n\twp_die( esc_html__( 'The link has expired.', '$DOMAIN$' ) );\n}\n$END$",
        &[PhpStatement],
    ),
    (
        "wpcan",
        "check what the user may do",
        "if ( ! current_user_can( '$CAPABILITY$' ) ) {\n\treturn;\n}\n$END$",
        &[PhpStatement],
    ),
    (
        "wpquery",
        "loop over a WP_Query",
        "$query = new WP_Query( array( 'post_type' => '$TYPE$' ) );\nwhile ( $query->have_posts() ) {\n\t$query->the_post();\n\t$END$\n}\nwp_reset_postdata();",
        &[PhpStatement],
    ),
    (
        "wpexit",
        "stop when opened directly",
        "if ( ! defined( 'ABSPATH' ) ) {\n\texit;\n}\n$END$",
        &[PhpStatement],
    ),
];

/// Those with a value to start with.
const VALUES: &[(&str, &str, &str, bool)] = &[
    ("VALUE", "", "value", false),
    ("KEY", "", "key", false),
    ("I", "", "i", false),
    ("LIMIT", "", "10", false),
    ("CAPABILITY", "", "manage_options", false),
    ("TYPE", "", "post", false),
    ("CLASS", "phpClassName()", "", true),
    ("CLASS_WITH_NAMESPACE", "phpClassFQN()", "", true),
];

static ALL: LazyLock<Vec<Template>> = LazyLock::new(|| {
    [
        ("PHP", PHP),
        ("PHP Interfaces", INTERFACE),
        ("WordPress", WORDPRESS),
    ]
    .into_iter()
    .flat_map(|(group, rows)| {
        rows.iter()
            .map(move |(abbreviation, description, text, applies)| Template {
                group: group.into(),
                abbreviation: abbreviation.to_string(),
                description: description.to_string(),
                text: text.to_string(),
                applies: applies.to_vec(),
                variables: super::expand::blanks(text)
                    .into_iter()
                    .filter_map(|name| {
                        let (_, expression, default, skip) =
                            VALUES.iter().find(|(of, ..)| *of == name)?;
                        Some((
                            name,
                            Variable {
                                expression: expression.to_string(),
                                default: default.to_string(),
                                skip: *skip,
                            },
                        ))
                    })
                    .collect(),
                enabled: true,
            })
    })
    .collect()
});

pub fn built_in() -> &'static [Template] {
    &ALL
}

pub fn is_built_in(template: &Template) -> bool {
    ALL.iter()
        .any(|own| own.key() == template.key() && own.text == template.text)
}

/// `if ( $a )` as `if ($a)`, for files that have it so.
pub fn without_padding(text: &str) -> String {
    text.replace("( ", "(")
        .replace(" )", ")")
        .replace("(! ", "(!")
        .replace("|| ! ", "|| !")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_can_be_read() {
        for template in built_in() {
            for text in [template.text.clone(), without_padding(&template.text)] {
                let code =
                    super::super::expand::snippet(&text, &template.variables, &Default::default());
                snippet::Snippet::parse(&code).unwrap();
            }
            let same = built_in()
                .iter()
                .filter(|other| other.key() == template.key())
                .count();
            assert_eq!(same, 1, "{}", template.abbreviation);
        }
        assert_eq!(without_padding("if ( ! isset( $a ) )"), "if (!isset($a))");
    }
}
