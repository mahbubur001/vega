use std::{collections::BTreeMap, path::Path};

use super::*;
use crate::apply;

fn files(list: &[(&str, &str)]) -> Vec<SourceFile> {
    list.iter()
        .map(|(path, text)| SourceFile {
            path: path.to_string(),
            text: text.to_string(),
        })
        .collect()
}

fn app() -> Vec<Psr4> {
    read_psr4(r#"{"autoload": {"psr-4": {"App\\": "src/"}}}"#)
}

/// The files after the move.
fn done(files: &[SourceFile], plan: &Plan) -> BTreeMap<String, String> {
    files
        .iter()
        .map(|file| {
            let edits = plan
                .changes
                .iter()
                .find(|change| change.path == file.path)
                .map(|change| change.edits.as_slice())
                .unwrap_or_default();
            let path = match &plan.moved_file {
                Some((from, to)) if *from == file.path => to.clone(),
                _ => file.path.clone(),
            };
            (path, apply(&file.text, edits))
        })
        .collect()
}

#[track_caller]
fn check_user(user: &str, new: &str, expected: &str) {
    let files = files(&[
        (
            "src/Old/Foo.php",
            "<?php\nnamespace App\\Old;\nclass Foo {}\n",
        ),
        ("src/user.php", user),
    ]);
    let plan = plan(&files, "src/Old/Foo.php", new, &app()).unwrap();
    assert_eq!(done(&files, &plan)["src/user.php"], expected);
}

#[test]
fn changes_imports() {
    check_user(
        "<?php\nuse App\\Old\\Foo;\nnew Foo;\n/** @var Foo $a not Foo */\n",
        "App\\New\\Bar",
        "<?php\nuse App\\New\\Bar;\nnew Bar;\n/** @var Bar $a not Bar */\n",
    );
    check_user(
        "<?php\nuse App\\Old\\Foo as F;\nnew F;\n",
        "App\\New\\Bar",
        "<?php\nuse App\\New\\Bar as F;\nnew F;\n",
    );
    check_user(
        "<?php\nuse App\\Old\\{A, Foo, B};\nnew Foo;\n",
        "App\\New\\Foo",
        "<?php\nuse App\\Old\\{A, B};\nuse App\\New\\Foo;\nnew Foo;\n",
    );
    check_user(
        "<?php\nuse App\\Old\\{A, Foo};\nnew Foo;\n",
        "App\\New\\Foo",
        "<?php\nuse App\\Old\\{A};\nuse App\\New\\Foo;\nnew Foo;\n",
    );
    // `Bar` is something else here.
    check_user(
        "<?php\nuse App\\Old\\Foo;\nuse X\\Bar;\nnew Foo( new Bar );\n",
        "App\\New\\Bar",
        "<?php\nuse App\\New\\Bar as Foo;\nuse X\\Bar;\nnew Foo( new Bar );\n",
    );
}

#[test]
fn changes_other_names() {
    check_user(
        "<?php\nnamespace App\\Old;\n\nclass User extends Foo {}\n",
        "App\\New\\Foo",
        "<?php\nnamespace App\\Old;\n\nuse App\\New\\Foo;\n\nclass User extends Foo {}\n",
    );
    check_user(
        "<?php\nuse App\\Old;\nnew Old\\Foo; new \\App\\Old\\Foo; \\App\\Old\\Food::x(); foo();\n",
        "App\\New\\Foo",
        "<?php\nuse App\\Old;\nnew \\App\\New\\Foo; new \\App\\New\\Foo; \\App\\Old\\Food::x(); foo();\n",
    );
    check_user(
        r#"<?php
f('App\Old\Foo', "\\App\\Old\\Foo::make", 'App\Old\Foo is');
"#,
        "App\\New\\Foo",
        r#"<?php
f('App\New\Foo', "\\App\\New\\Foo::make", 'App\Old\Foo is');
"#,
    );
    // A `Foo` of its own.
    check_user(
        "<?php\nnamespace Other;\nnew Foo;\n",
        "App\\New\\Foo",
        "<?php\nnamespace Other;\nnew Foo;\n",
    );
}

#[test]
fn changes_the_class_itself() {
    let files = files(&[
        (
            "src/Old/Foo.php",
            "<?php\nnamespace App\\Old;\n\nuse X\\Y;\n\nclass Foo extends Near implements Y, Sub\\Z {\n\tfunction a( Foo $b ) { help(); strlen( LIMIT ); return new self; }\n}\n",
        ),
        (
            "src/Old/Near.php",
            "<?php\nnamespace App\\Old;\nclass Near {}\n",
        ),
        (
            "src/Old/functions.php",
            "<?php\nnamespace App\\Old;\nconst LIMIT = 1;\nfunction help() {}\n",
        ),
    ]);
    let plan = plan(&files, "src/Old/Foo.php", "App\\New\\Deep\\Bar", &app()).unwrap();
    assert_eq!(
        done(&files, &plan)["src/New/Deep/Bar.php"],
        "<?php\nnamespace App\\New\\Deep;\n\nuse X\\Y;\nuse App\\Old\\Near;\n\nclass Bar extends Near implements Y, \\App\\Old\\Sub\\Z {\n\tfunction a( Bar $b ) { \\App\\Old\\help(); strlen( \\App\\Old\\LIMIT ); return new self; }\n}\n",
    );
}

#[test]
fn refuses_what_it_cannot_do() {
    let files = files(&[
        ("src/Foo.php", "<?php\nnamespace App;\nclass Foo {}\n"),
        ("src/Bar.php", "<?php\nnamespace App;\nclass Bar {}\n"),
        (
            "src/Uses.php",
            "<?php\nnamespace App;\nuse App\\Bar;\nclass Uses {}\n",
        ),
        (
            "src/Two.php",
            "<?php\nnamespace App;\nclass A {}\nclass B {}\n",
        ),
    ]);
    let problem = |path, new| plan(&files, path, new, &app()).unwrap_err().to_string();
    assert_eq!(
        problem("src/Foo.php", "App\\Bar"),
        "src/Bar.php already has a class App\\Bar"
    );
    assert_eq!(
        problem("src/Foo.php", "App\\Foo"),
        "That is its name already"
    );
    assert_eq!(
        problem("src/Foo.php", "App\\Class"),
        "PHP uses this word itself"
    );
    assert!(problem("src/Foo.php", "App\\1").starts_with("Not a class name"));
    assert!(problem("src/Uses.php", "Else\\Bar").contains("imports App\\Bar"));
    assert!(problem("src/Two.php", "App\\C").contains("one class"));
    let plan = plan(&files, "src/Foo.php", "Else\\Foo", &app()).unwrap();
    assert_eq!(plan.moved_file, None);
    assert_eq!(plan.warnings.len(), 1);
}

fn read_project(root: &Path) -> Vec<SourceFile> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap().flatten() {
            let (path, name) = (entry.path(), entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                if !["vendor", "node_modules", ".git"]
                    .iter()
                    .any(|skip| name == *skip)
                {
                    folders.push(path);
                }
            } else if path.extension().is_some_and(|extension| extension == "php")
                && let Ok(text) = std::fs::read_to_string(&path)
            {
                let path = path.strip_prefix(root).unwrap().to_string_lossy();
                found.push(SourceFile {
                    path: path.into_owned(),
                    text,
                });
            }
        }
    }
    found
}

/// All classes a file names, in order; the moved one under its new name.
fn meaning(text: &str, old: &str, new: &str) -> Vec<String> {
    let names = FileNames::read(text).unwrap();
    names
        .references
        .iter()
        .filter(|found| found.place != Place::Comment)
        .map(|found| {
            let class = names.resolve(&found.written);
            if is_same(&class, old) {
                new.to_string()
            } else {
                class
            }
        })
        .collect()
}

/// `PHP_REPORT=~/project cargo test -p php_refactor real_project -- --ignored --nocapture`
#[test]
#[ignore = "needs a project"]
fn moves_classes_of_a_real_project() {
    let root = std::path::PathBuf::from(std::env::var("PHP_REPORT").unwrap());
    let files = read_project(&root);
    let map = read_psr4(&std::fs::read_to_string(root.join("composer.json")).unwrap());
    let mut classes: Vec<_> = files
        .iter()
        .filter_map(|file| {
            let names = FileNames::read(&file.text)?;
            let [class] = names.classes.as_slice() else {
                return None;
            };
            (!names.namespace.is_empty())
                .then(|| (file.path.clone(), join(&names.namespace, &class.name)))
        })
        .collect();
    classes.sort();
    let step = (classes.len() / 12).max(1);
    let (mut moved, mut changed, mut slowest) = (0, 0, std::time::Duration::ZERO);
    for (path, old) in classes.iter().step_by(step) {
        let (namespace, short) = split(old);
        for new in [
            format!("{namespace}\\Moved\\{short}"),
            format!("{namespace}\\{short}Renamed"),
        ] {
            let start = std::time::Instant::now();
            let plan = match plan(&files, path, &new, &map) {
                Ok(plan) => plan,
                Err(error) => {
                    println!("{path}: {error}");
                    continue;
                }
            };
            slowest = slowest.max(start.elapsed());
            moved += 1;
            changed += plan.changes.len();
            for change in &plan.changes {
                let file = files.iter().find(|file| file.path == change.path).unwrap();
                let text = apply(&file.text, &change.edits);
                let had_errors = FileNames::read(&file.text).unwrap().has_errors;
                assert_eq!(
                    FileNames::read(&text).unwrap().has_errors,
                    had_errors,
                    "{path} to {new}: {}",
                    file.path
                );
                assert_eq!(
                    meaning(&text, old, &new),
                    meaning(&file.text, old, &new),
                    "{path} to {new}: {}",
                    file.path
                );
            }
            // Nothing may be left.
            let short = split(old).1.to_lowercase();
            for (path, text) in done(&files, &plan) {
                if !text.to_lowercase().contains(&short) {
                    continue;
                }
                let names = FileNames::read(&text).unwrap();
                let left = names
                    .references
                    .iter()
                    .find(|found| is_same(&names.resolve(&found.written), old));
                assert!(left.is_none(), "{old} left in {path}: {left:?}");
            }
        }
    }
    println!("{moved} moves, {changed} changed files, slowest {slowest:?}");
}

/// Runs a small project with PHP before and after moves:
/// `cargo test -p php_refactor runs_the_same -- --ignored`
#[test]
#[ignore = "needs PHP"]
#[allow(clippy::disallowed_methods)]
fn runs_the_same_in_php() {
    let files = files(&[
        (
            "src/Models/Item.php",
            "<?php\nnamespace App\\Models;\n\nuse App\\Contracts\\{Named, Priced as HasPrice};\n\n#[Mark(Item::class)]\nclass Item extends Base implements Named, HasPrice {\n\tuse Helps;\n\tconst KIND = 'item' . LIMIT;\n\tpublic static $made = 0;\n\tpublic function __construct( public ?Item $next = null ) { self::$made++; }\n\tpublic function name(): string { return short( $this->help( 'name' ) ) . strtoupper( self::KIND ); }\n\tpublic function price(): int { return $this->next instanceof Item ? 2 : 1; }\n\tpublic static function make( ?Base $of = null ): static { return new static( $of instanceof self ? $of : null ); }\n}\n",
        ),
        (
            "src/Models/Base.php",
            "<?php\nnamespace App\\Models;\nabstract class Base { public function copy(): Item { return new Item( $this instanceof Item ? $this : null ); } }\n",
        ),
        (
            "src/Models/Mark.php",
            "<?php\nnamespace App\\Models;\n#[\\Attribute]\nclass Mark { public function __construct( public string $of ) {} }\n",
        ),
        (
            "src/Models/Helps.php",
            "<?php\nnamespace App\\Models;\ntrait Helps { private function help( $a ) { return $a . Item::$made; } }\n",
        ),
        (
            "src/Models/functions.php",
            "<?php\nnamespace App\\Models;\nconst LIMIT = 5;\nfunction short( $a ) { return substr( $a, 0, 3 ); }\n",
        ),
        (
            "src/Contracts/Named.php",
            "<?php\nnamespace App\\Contracts;\ninterface Named { public function name(): string; }\n",
        ),
        (
            "src/Contracts/Priced.php",
            "<?php\nnamespace App\\Contracts;\ninterface Priced { public function price(): int; }\n",
        ),
        (
            "src/Shop.php",
            "<?php\nnamespace App;\n\nuse App\\Models;\nuse App\\Models\\{Base, Item};\nuse App\\Models\\Item as Thing;\n\nclass Shop {\n\tprivate Item|Base|null $item = null;\n\tpublic function run(): array {\n\t\t$this->item = Item::make( new Thing );\n\t\t$class = 'App\\Models\\Item';\n\t\t$made = call_user_func( \"\\\\App\\\\Models\\\\Item::make\" );\n\t\ttry { throw new \\RuntimeException( 'x' ); } catch ( Models\\Item | \\RuntimeException $e ) {}\n\t\treturn [ $this->item->name(), $this->item->price(), $made->price(), ( new $class )->name(), Models\\Item::KIND, namespace\\Models\\Item::$made, $this->item instanceof Contracts\\Named, $this->item->copy()->price(), count( ( new \\ReflectionClass( $class ) )->getAttributes() ), ( new \\ReflectionClass( Thing::class ) )->getAttributes()[0]->newInstance()->of === $class ];\n\t}\n}\n",
        ),
    ]);
    let root = std::env::temp_dir().join(format!("vega_php_refactor_{}", std::process::id()));
    let run = |files: &BTreeMap<String, String>, name: &str| {
        let folder = root.join(name);
        for (path, text) in files {
            let path = folder.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let functions = files
            .keys()
            .find(|path| path.ends_with("functions.php"))
            .unwrap();
        let script = format!(
            "error_reporting(E_ALL); spl_autoload_register(function ($c) {{ \
             $f = 'src/' . str_replace('\\\\', '/', substr($c, 4)) . '.php'; if (is_file($f)) require $f; }}); \
             require '{functions}'; echo json_encode((new App\\Shop)->run());"
        );
        let output = std::process::Command::new("php")
            .args(["-r", &script])
            .current_dir(&folder)
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
            + &String::from_utf8_lossy(&output.stderr)
    };
    let before = run(&done(&files, &Plan::default()), "before");
    assert!(before.starts_with('['), "{before}");
    let mut failed = Vec::new();
    for (count, (path, new)) in [
        ("src/Models/Item.php", "App\\Shop\\Things\\Item"),
        ("src/Models/Item.php", "App\\Models\\Product"),
        ("src/Models/Item.php", "App\\Item"),
        ("src/Models/Item.php", "App\\Contracts\\Product"),
        ("src/Models/Item.php", "App\\Other\\Base"),
        ("src/Models/Base.php", "App\\Core\\Model"),
        ("src/Models/Base.php", "App\\Core\\Item"),
        ("src/Models/Helps.php", "App\\Traits\\Helps"),
        ("src/Models/Mark.php", "App\\Marks\\Mark"),
        ("src/Contracts/Named.php", "App\\Models\\Named"),
        ("src/Contracts/Named.php", "App\\Contracts\\Titled"),
        ("src/Contracts/Priced.php", "App\\Models\\Deep\\Priced"),
    ]
    .into_iter()
    .enumerate()
    {
        let plan = plan(&files, path, new, &app()).unwrap();
        let after = done(&files, &plan);
        let result = run(&after, &count.to_string());
        if result != before {
            let changed: Vec<_> = plan.changes.iter().map(|c| c.path.as_str()).collect();
            let text: String = after
                .iter()
                .filter(|(path, _)| {
                    changed.contains(&path.as_str())
                        || plan.moved_file.as_ref().is_some_and(|(_, to)| to == *path)
                })
                .map(|(path, text)| format!("--- {path}\n{text}"))
                .collect();
            failed.push(format!("{path} to {new}\n{before}\n{result}\n{text}"));
        }
    }
    std::fs::remove_dir_all(&root).unwrap();
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));
}
