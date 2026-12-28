//! The UI (plain JavaScript, no build step) and the backend only share strings: this test fails
//! when one side is renamed without the other, instead of leaving a button that does nothing.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn files(dir: &str, extension: &str) -> Vec<(PathBuf, String)> {
    fn walk(dir: &Path, extension: &str, out: &mut Vec<(PathBuf, String)>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, extension, out);
            } else if path.extension().is_some_and(|e| e == extension) {
                let text = fs::read_to_string(&path).unwrap();
                out.push((path, text));
            }
        }
    }
    let mut out = Vec::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(dir);
    walk(&root, extension, &mut out);
    assert!(!out.is_empty(), "aucun fichier .{extension} dans {dir}");
    out
}

/// The quoted words that directly follow each occurrence of `before`.
fn words_after(text: &str, before: &str) -> BTreeSet<String> {
    text.split(before)
        .skip(1)
        .filter_map(|rest| {
            let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            let word = rest[1..].split(quote).next()?;
            let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
            (!word.is_empty() && word.chars().all(plain)).then(|| word.to_string())
        })
        .collect()
}

/// `name` is matched somewhere in the backend (`"name" =>`, `"a" | "name"`, `cmd == "name"`).
fn is_handled(backend: &str, name: &str) -> bool {
    ["{q} =>", "{q} |", "| {q}", "== {q}", "({q}"]
        .iter()
        .any(|p| backend.contains(&p.replace("{q}", &format!("\"{name}\""))))
}

#[test]
fn every_command_the_ui_sends_exists_in_the_backend() {
    let backend: String = files("src/ui", "rs")
        .into_iter()
        .filter(|(p, _)| !p.ends_with("endpoint_tests.rs"))
        .map(|(_, text)| text)
        .collect();
    let mut sent = BTreeSet::new();
    for (_, text) in files("ui/js", "js") {
        for before in ["call(", "rpc("] {
            sent.extend(words_after(&text, before));
        }
    }
    assert!(sent.len() > 50, "commandes trouvées : {sent:?}");
    let unknown: Vec<_> = sent.iter().filter(|c| !is_handled(&backend, c)).collect();
    assert!(
        unknown.is_empty(),
        "Commandes de l'interface inconnues du moteur : {unknown:?}"
    );
}

#[test]
fn every_action_of_the_ui_has_a_handler() {
    let scripts: Vec<_> = files("ui/js", "js");
    let html = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/index.html"));
    let mut all: String = scripts.iter().map(|(_, t)| t.as_str()).collect();
    all.push_str(&html.unwrap());
    let mut missing = Vec::new();
    for attribute in ["data-act=", "data-change=", "data-input="] {
        for name in words_after(&all, attribute) {
            let handled = [
                format!("\"{name}\": "),
                format!("\n  {name}: "),
                format!("\"{name}\"("),
                format!("=== \"{name}\""),
            ];
            if !handled.iter().any(|h| all.contains(h.as_str())) {
                missing.push(format!("{attribute}{name}"));
            }
        }
    }
    assert!(missing.is_empty(), "Actions sans code : {missing:?}");
}

/// Files are embedded one by one: a script left out only fails once installed.
#[test]
fn every_script_is_embedded_in_the_executable() {
    let server = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui/mod.rs"));
    let server = server.unwrap();
    for (path, _) in files("ui/js", "js") {
        let path = path.to_string_lossy().replace('\\', "/");
        let (_, url) = path.rsplit_once("/ui/js/").unwrap();
        assert!(
            server.contains(&format!("\"/js/{url}\"")),
            "{url} n'est pas servi par src/ui/mod.rs"
        );
    }
}

/// Positions where `name` is used as a whole word, not as a property (`x.name`).
fn uses<'a>(text: &'a str, name: &'a str) -> impl Iterator<Item = usize> + 'a {
    let word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '$');
    text.match_indices(name)
        .map(|(at, _)| at)
        .filter(move |&at| {
            let before = text[..at].chars().next_back();
            let after = text[at + name.len()..].chars().next();
            let spread = text[..at].ends_with("...");
            !before.is_some_and(|c| word(c) || (c == '.' && !spread)) && !after.is_some_and(word)
        })
}

/// A function of another script called without importing it: valid syntax, but the page breaks the
/// day that line runs.
fn missing_imports(scripts: &[(String, String)]) -> Vec<String> {
    let functions: BTreeSet<&str> = scripts
        .iter()
        .flat_map(|(_, text)| text.lines())
        .filter_map(|line| {
            let line = line.strip_prefix("export ").unwrap_or(line);
            let line = line.strip_prefix("async ").unwrap_or(line);
            let rest = line
                .strip_prefix("function ")
                .or_else(|| line.strip_prefix("const ").filter(|_| line.contains("=>")))?;
            rest.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .next()
        })
        .collect();
    let mut missing = Vec::new();
    for (file, text) in scripts {
        let code: Vec<&str> = text
            .lines()
            .filter(|l| !l.trim_start().starts_with("//") && !l.trim_start().starts_with("/*"))
            .collect();
        let code = code.join("\n");
        for name in &functions {
            let called = uses(&code, name).any(|at| code[at + name.len()..].starts_with('('));
            let known = uses(&code, name).any(|at| {
                let line = code[..at].rfind('\n').map_or(0, |i| i + 1);
                let before = &code[line..at];
                // An import may take several lines: look from the end of the previous statement.
                let statement = code[..at].rfind(";\n").map_or(0, |i| i + 2);
                let statement = code[statement..at].trim_start();
                statement.starts_with("import ")
                    || ["function ", "const ", "let "]
                        .iter()
                        .any(|d| before.ends_with(d))
            });
            if called && !known {
                missing.push(format!("{file} : {name}"));
            }
        }
    }
    missing
}

#[test]
fn every_function_a_script_calls_is_imported() {
    let scripts: Vec<(String, String)> = files("ui/js", "js")
        .into_iter()
        .map(|(path, text)| (path.file_name().unwrap().to_string_lossy().into(), text))
        .collect();
    let missing = missing_imports(&scripts);
    assert!(missing.is_empty(), "Imports oubliés : {missing:?}");
}

#[test]
fn a_forgotten_import_is_seen_even_inside_a_template() {
    let script = |name: &str, text: &str| (name.to_string(), text.to_string());
    let utils = script("utils.js", "export function domId(x) {}\n");
    let bad = script("a.js", "const v = `<i id=\"${domId(1)}\">`;\n");
    let good = script(
        "b.js",
        "import {\n  domId,\n} from \"./utils.js\";\ndomId(1);\n",
    );
    assert_eq!(missing_imports(&[utils, bad, good]), ["a.js : domId"]);
}
