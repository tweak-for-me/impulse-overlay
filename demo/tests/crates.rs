//! Who knows whom: the crates by Cargo, the DLL's folders by its sources.
#![allow(clippy::unwrap_used, reason = "a test that fails says where")]

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// Each name and what it may know.
type Rows = [(&'static str, &'static [&'static str])];

const CRATES: &Rows = &[
    ("sdk", &["camera", "gpu", "types", "host", "window", "inject", "scan"]),
    ("host", &["gpu", "protocol", "types"]),
    ("window", &["gpu", "types"]),
    ("gpu", &["types"]),
    ("protocol", &["types"]),
    ("dll", &["protocol", "camera"]),
    ("scan", &["camera"]),
    ("inject", &[]),
    ("camera", &[]),
    ("shader", &["types"]),
    ("types", &[]),
];

const DLL: &Rows = &[
    ("present", &["overlay", "draw", "world", "process", "error"]),
    ("overlay", &["draw", "world", "input", "link", "process", "error"]),
    ("draw", &["process", "error"]),
    ("world", &["draw", "process"]),
    ("input", &["link", "process", "error"]),
    ("link", &["error"]),
    ("process", &["error"]),
    ("error", &[]),
];

fn check(rows: &Rows, owner: &str, known: &str) {
    let (_, row) = rows.iter().find(|(name, _)| *name == owner).unwrap_or_else(|| panic!("no row for {owner}"));
    assert!(known == owner || row.contains(&known), "{owner} knows {known}, the table says {row:?}");
}

fn tree(options: &[&str]) -> String {
    let options = [&["tree", "--edges", "normal", "--prefix", "depth", "--no-dedupe", "--offline"], options].concat();
    let tree = Command::new(env!("CARGO")).args(options).output().unwrap();
    assert!(tree.status.success(), "{}", String::from_utf8_lossy(&tree.stderr));
    String::from_utf8(tree.stdout).unwrap()
}

#[test]
fn an_app_builds_only_the_way_it_takes() {
    let of = |features| tree(&["--package", "overlay-sdk", "--no-default-features", "--features", features]);
    let (over, inside) = (of("over"), of("inside"));
    for (built, known, others) in [
        (&over, "overlay-window", &["overlay-host", "overlay-protocol", "overlay-inject"][..]),
        (&inside, "overlay-host", &["overlay-window", "overlay-inject"][..]),
    ] {
        assert!(built.contains(known) && !others.iter().any(|other| built.contains(other)), "{built}");
    }
}

#[test]
fn a_crate_knows_only_what_the_table_says() {
    let tree = tree(&["--workspace", "--all-features", "--depth", "1"]);
    let (mut owner, mut seen) = (None, 0);
    for line in tree.lines() {
        // `1overlay-protocol v0.1.0 (D:\impulse-overlay\crates\protocol)`
        let folder = line.split_once(r"\crates\").and_then(|(_, rest)| rest.split(')').next());
        if line.starts_with('0') {
            owner = folder;
            seen += usize::from(folder.is_some());
        } else if let (Some(owner), Some(known)) = (owner, folder) {
            check(CRATES, owner, known);
        }
    }
    assert!(seen > 5, "{tree}");
}

#[test]
fn a_folder_of_the_dll_knows_only_what_the_table_says() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/dll/src");
    for path in sources(&root) {
        let inside = path.strip_prefix(&root).unwrap().with_extension("");
        let owner = inside.iter().next().unwrap().to_str().unwrap();
        if owner != "lib" {
            names(&fs::read_to_string(&path).unwrap()).into_iter().for_each(|known| check(DLL, owner, known));
        }
    }
}

fn sources(folder: &Path) -> Vec<PathBuf> {
    let paths = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path());
    paths
        .flat_map(|path| if path.is_dir() { sources(&path) } else { vec![path] })
        .filter(|path| path.extension().is_some_and(|e| e == "rs"))
        .collect()
}

/// The first name after each `crate::`, or all of them inside its braces.
fn names(source: &str) -> Vec<&str> {
    let mut names = Vec::new();
    for rest in source.split("crate::").skip(1) {
        let (mut depth, mut starts) = (0, true);
        for (at, c) in rest.char_indices() {
            match c {
                '{' => (depth, starts) = (depth + 1, depth == 0),
                '}' => (depth, starts) = (depth - 1, false),
                ',' if depth == 1 => starts = true,
                _ if starts && c.is_alphabetic() => {
                    names.extend(rest[at..].split(|c: char| !c.is_alphanumeric() && c != '_').next());
                    starts = false;
                }
                _ => {}
            }
            if depth == 0 && !starts {
                break;
            }
        }
    }
    names
}
