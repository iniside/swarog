use super::*;

fn compiled(patterns: &[&str], case: Case) -> Patterns {
    Patterns::compile(patterns, case).expect("the patterns compile")
}

fn hit(pattern: &str, path: &str) -> bool {
    compiled(&[pattern], Case::Sensitive).is_match(path)
}

fn below_folder(pattern: &str, folder: &str) -> bool {
    !compiled(&[pattern], Case::Insensitive)
        .may_match_below(folder)
        .is_empty()
}

#[test]
fn a_star_stays_within_one_folder() {
    assert!(hit("Content/*", "Content/a.umap"));
    assert!(!hit("Content/*", "Content/Maps/a.umap"));
    assert!(!hit("*.umap", "Content/a.umap"));
    assert!(hit("Content/*/x", "Content/a/x"));
}

#[test]
fn a_double_star_crosses_folders() {
    for path in ["a.umap", "Content/a.umap", "Content/Maps/a.umap"] {
        assert!(hit("**/*.umap", path), "{path}");
    }
    assert!(hit("Content/**/x", "Content/x"));
    assert!(hit("Content/**/x", "Content/a/b/x"));
    assert!(!hit("**/*.umap", "a.uasset"));
}

#[test]
fn a_trailing_slash_is_everything_below() {
    assert!(hit("Content/Maps/", "Content/Maps/a"));
    assert!(hit("Content/Maps/", "Content/Maps/deep/a"));
    assert!(!hit("Content/Maps/", "Content/Maps"));
    assert!(!hit("Content/Maps/", "Content/MapsOld/a"));
}

#[test]
fn each_matching_pattern_is_named() {
    let patterns = compiled(&["Content/", "Docs/", "**/*.umap"], Case::Sensitive);
    assert_eq!(patterns.matches("Content/a.umap"), [0, 2]);
    assert_eq!(patterns.matches("Source/a.cpp"), Vec::<usize>::new());
}

#[test]
fn case_is_kept_or_ignored() {
    assert!(!hit("Content/Maps/", "content/maps/a"));
    let ignoring = compiled(&["Content/Maps/"], Case::Insensitive);
    assert!(ignoring.is_match("content/MAPS/a"));
    assert!(!hit("Grafika/Łódź/", "grafika/łÓDŹ/a"));
    let ignoring = compiled(&["Grafika/Łódź/"], Case::Insensitive);
    assert!(ignoring.is_match("grafika/łÓDŹ/a"));
    assert!(!compiled(&["groß"], Case::Insensitive).is_match("GROSS"));
}

#[test]
fn the_syntax_refuses_what_is_no_relative_path() {
    let long = "a".repeat(MAX_PATTERN_BYTES + 1);
    let cases = [
        ("", SyntaxError::Length),
        (long.as_str(), SyntaxError::Length),
        ("/a", SyntaxError::NotRelative),
        ("\\a", SyntaxError::NotRelative),
        ("C:a", SyntaxError::NotRelative),
        ("a\\b", SyntaxError::Backslash),
        ("a/../b", SyntaxError::ParentSegment),
        ("a\nb", SyntaxError::Control),
    ];
    for (pattern, error) in cases {
        assert_eq!(check_syntax(pattern), Err(error), "{pattern:?}");
    }
    assert_eq!(check_syntax(&long[1..]), Ok(()));
    assert_eq!(check_syntax("Content/**/a..b"), Ok(()));
}

#[test]
fn a_hostile_pattern_is_an_error_not_a_panic() {
    let nested = format!("{}a{}", "{".repeat(120), "}".repeat(120));
    for pattern in ["[", "{a", "a}", "[z-a]", "[ł-z]", nested.as_str()] {
        for case in [Case::Sensitive, Case::Insensitive] {
            let err = Patterns::compile(&["ok", pattern], case).expect_err(pattern);
            assert_eq!(err.index, 1, "{pattern}");
        }
    }
    // The dearest patterns the length bound lets through still compile and match.
    for unit in ["{a,b}", "*a", "**/", "[!a]", "?"] {
        let pattern = unit.repeat(MAX_PATTERN_BYTES / unit.len());
        let patterns = vec![pattern.as_str(); 50];
        let compiled = compiled(&patterns, Case::Insensitive);
        compiled.is_match(&"a/".repeat(2000));
        compiled.may_match_below(&"a/".repeat(2000));
    }
}

#[test]
fn a_folder_that_could_hold_a_match_is_answered() {
    let yes = [
        ("**/*.umap", "Content"),
        ("**/*.umap", "Docs/deep"),
        ("Content/*/x", "Content"),
        ("Content/*/x", "Content/a"),
        ("Content/Maps/", "Content"),
        ("Content/Maps/", "Content/Maps"),
        ("Content/Maps/", "content/MAPS/deep"),
        ("Content/Maps/a.umap", "Content/Maps"),
        ("Cont*/a", "Content"),
        ("Grafika/Łódź/a", "grafika/ŁÓDŹ"),
        ("{Content/Maps,Docs}/a", "Content/Maps"),
        ("Content/[a/]b", "Content/x"),
        ("a**/b", "x/y"),
        ("*.umap", ""),
    ];
    for (pattern, folder) in yes {
        assert!(below_folder(pattern, folder), "{pattern} below {folder:?}");
    }
    let no = [
        ("Docs/", "Content"),
        ("Content/Maps/", "Content/Audio"),
        ("Content/Maps/", "ContentOld"),
        ("*.umap", "Content"),
        ("Content", "Content"),
        ("Content/*/x", "Content/a/b"),
        ("Content/a.umap", "Content/a.umap"),
    ];
    for (pattern, folder) in no {
        assert!(!below_folder(pattern, folder), "{pattern} below {folder:?}");
    }
}

#[test]
fn no_matched_path_is_left_out_by_the_folder_question() {
    let patterns = compiled(
        &[
            "a/*/c",
            "a/b/",
            "**/c",
            "*/b/**",
            "a?/[bc]/{d,e/f}",
            "a/**/e",
            "{a,b/c}",
            "a[!x]/*",
        ],
        Case::Sensitive,
    );
    let names = ["a", "ab", "b", "c", "d", "e", "f"];
    let mut paths: Vec<String> = vec![String::new()];
    let mut matched = 0;
    for _ in 0..4 {
        paths = paths
            .iter()
            .flat_map(|path| names.iter().map(move |name| format!("{path}{name}/")))
            .collect();
        for path in paths.iter().map(|path| path.trim_end_matches('/')) {
            for index in patterns.matches(path) {
                matched += 1;
                for (cut, _) in path.match_indices('/') {
                    let folder = &path[..cut];
                    assert!(
                        patterns.may_match_below(folder).contains(&index),
                        "{index} matches {path} but not below {folder}"
                    );
                }
            }
        }
    }
    assert!(matched > 100);
}
