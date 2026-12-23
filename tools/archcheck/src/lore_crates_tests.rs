use super::lore_crates::lore_crate_violations;

fn dependency(name: &str, source: Option<&str>) -> Vec<String> {
    let package = serde_json::json!({
        "manifest_path": "/repo/modules/m/Cargo.toml",
        "dependencies": [{ "name": name, "source": source }],
    });
    lore_crate_violations("/repo", &[package])
}

#[test]
fn lores_repository_is_known_under_every_spelling() {
    for source in [
        "git+https://github.com/EpicGames/lore?rev=5a7cf46c",
        "git+https://github.com/epicgames/Lore.git?tag=v0.16.0#5a7cf46c",
        "git+https://github.com/EpicGames/lore/",
        "git+ssh://git@github.com/EpicGames/lore.git",
        "git+ssh://git@github.com:EpicGames/LORE.GIT?branch=main",
        "git+https://git.example.com/someone/lore",
        "git+file:///G:/References/lore",
    ] {
        assert_eq!(dependency("some-new-crate", Some(source)).len(), 1, "{source}");
    }
}

#[test]
fn a_lore_package_is_known_by_name_from_any_source() {
    for source in [
        None,
        Some("git+https://github.com/someone/renamed"),
        Some("registry+https://github.com/rust-lang/crates.io-index"),
    ] {
        assert_eq!(dependency("lore-revision", source).len(), 1, "{source:?}");
    }
}

#[test]
fn our_own_crates_and_other_repositories_are_left_alone() {
    for (name, source) in [
        ("lore-wire", None),
        ("lorefragment", None),
        ("loreclient", None),
        ("explore", Some("git+https://github.com/someone/explore")),
        ("tool", Some("git+https://github.com/lore/tool")),
        ("lorem", Some("registry+https://example.com/lore")),
    ] {
        assert!(dependency(name, source).is_empty(), "{name}");
    }
}
