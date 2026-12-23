//! The built model viewer is the build of the sources beside it, checked without Node: the host builds the portal
//! with cargo alone.

use std::path::Path;

use sha2::{Digest, Sha256};

const REBUILD: &str = "run `npm ci && npm run build` in portal/viewer and commit portal/viewer/built";
const SETTINGS: [&str; 4] = ["build.mjs", "package-lock.json", "package.json", "tsconfig.json"];

/// The hash of a text file, the same for a checkout with CRLF.
fn text_hash(bytes: &[u8]) -> String {
    let text = String::from_utf8(bytes.to_vec()).expect("a viewer file is UTF-8");
    format!("{:x}", Sha256::digest(text.replace("\r\n", "\n")))
}

/// The hash over the viewer's sources and settings, the recipe of `portal/viewer/build.mjs`.
fn sources_hash(files: &[(String, Vec<u8>)]) -> String {
    let mut lines: Vec<String> = files
        .iter()
        .map(|(path, bytes)| format!("{path} {}\n", text_hash(bytes)))
        .collect();
    lines.sort();
    text_hash(lines.concat().as_bytes())
}

/// Why `built` is not the build of `files`; none when it is.
fn stale(built: &str, files: &[(String, Vec<u8>)]) -> Option<String> {
    let built = built.replace("\r\n", "\n");
    let (line, code) = built.split_once('\n').unwrap_or_default();
    let expected = format!(
        "/*! sources {} code {} licence viewer.LICENSE.txt */",
        sources_hash(files),
        text_hash(code.as_bytes())
    );
    (line != expected).then(|| format!("built/viewer.js is not the build of its sources: {REBUILD}"))
}

fn viewer() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/viewer"))
}

fn files() -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<_> = SETTINGS
        .iter()
        .map(|name| (name.to_string(), std::fs::read(viewer().join(name)).unwrap()))
        .collect();
    collect(&viewer().join("src"), "src", &mut files);
    files
}

fn collect(folder: &Path, prefix: &str, files: &mut Vec<(String, Vec<u8>)>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        let path = format!("{prefix}/{name}");
        if entry.file_type().unwrap().is_dir() {
            collect(&entry.path(), &path, files);
        } else if !name.starts_with('.') {
            files.push((path, std::fs::read(entry.path()).unwrap()));
        }
    }
}

fn built() -> String {
    std::fs::read_to_string(viewer().join("built/viewer.js")).expect(REBUILD)
}

#[test]
fn the_built_viewer_is_the_build_of_its_sources() {
    let files = files();
    assert!(files.iter().any(|(path, _)| path == "src/index.ts"));
    assert_eq!(stale(&built(), &files), None);
    let licence = std::fs::read_to_string(viewer().join("built/viewer.LICENSE.txt")).expect(REBUILD);
    assert!(licence.contains("three.js authors") && licence.contains("Permission is hereby granted"));
}

#[test]
fn a_changed_added_or_removed_source_makes_the_built_viewer_stale() {
    let (built, files) = (built(), files());
    for at in 0..files.len() {
        let mut changed = files.clone();
        changed[at].1.push(b' ');
        let why = stale(&built, &changed).expect("a changed file is seen");
        assert!(why.contains("npm run build"), "{why}");
        let mut removed = files.clone();
        removed.remove(at);
        assert!(stale(&built, &removed).is_some());
    }
    let mut added = files.clone();
    added.push(("src/new.ts".to_string(), Vec::new()));
    assert!(stale(&built, &added).is_some());
}

#[test]
fn an_edited_built_viewer_is_stale_and_line_endings_are_not() {
    let (built, files) = (built(), files());
    assert!(stale(&format!("{built}//\n"), &files).is_some());
    let crlf = |text: &str| text.replace("\r\n", "\n").replace('\n', "\r\n");
    let windows: Vec<_> = files
        .iter()
        .map(|(path, bytes)| (path.clone(), crlf(std::str::from_utf8(bytes).unwrap()).into_bytes()))
        .collect();
    assert_ne!(windows, files);
    assert_eq!(stale(&crlf(&built), &windows), None);
}
