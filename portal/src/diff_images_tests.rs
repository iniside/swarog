//! The image pairs of the revision, compare and Files changed pages over the fake loreserver.

use axum::http::StatusCode;
use lore_wire::lore::model::v1::{Address, Branch, BranchPoint, Fragment};
use lore_wire::lore::thin_client::v1::revision_diff_response::Payload;
use lore_wire::lore::thin_client::v1::revision_tree_request::Query;
use lore_wire::lore::thin_client::v1::revision_tree_response::Payload as Node;
use lore_wire::lore::thin_client::v1::{
    Action, DiffChange, NodeType, Revision, RevisionDiffResponse, RevisionTreeResponse,
};
use tonic::codegen::Bytes;

use crate::lore::fake_lore::diff_header;
use crate::lore::LISTING_CAP;
use crate::media::MAX_IMAGE;
use crate::merge_request_pages::tests::{branch_id, fixture, sig, sig_hex, Fixture, REPO};

/// A GIF, which is text: the page helper reads a body as text.
const GIF: &[u8] = b"GIF89a diffed";

/// The revisions the diff goes from and to.
const FROM: u8 = 2;
const TO: u8 = 5;

fn address(bytes: &[u8]) -> Option<Address> {
    Some(Address {
        hash: Bytes::copy_from_slice(blake3::hash(bytes).as_bytes()),
        context: Bytes::new(),
    })
}

fn diffed(path: &str, from: &str, action: Action) -> RevisionDiffResponse {
    let change = DiffChange {
        path: path.to_string(),
        path_from: from.to_string(),
        action: action as i32,
        node_type: NodeType::File as i32,
        content_from: address(GIF).filter(|_| action != Action::Add),
        content_to: address(GIF).filter(|_| action != Action::Delete),
        ..Default::default()
    };
    RevisionDiffResponse {
        payload: Some(Payload::Change(change)),
    }
}

fn node(path: &str, size: u64) -> RevisionTreeResponse {
    let mut node = crate::browse_pages::tests::node_of(path, *blake3::hash(GIF).as_bytes(), 0);
    if let Some(Node::Node(node)) = &mut node.payload {
        node.size = size;
    }
    node
}

/// `mine` and the branch `topic` at revision [`TO`], forked from main at [`FROM`], their diff `changes`, and the folder
/// levels `levels`, the same at every revision.
async fn setup(changes: Vec<RevisionDiffResponse>, levels: &[(&str, &[(&str, u64)])]) -> Fixture {
    let f = fixture().await;
    f.chain(1, TO);
    f.source(TO, Some(("main", FROM)));
    f.set(&f.mine, "base_head", serde_json::json!(sig_hex(1)));
    let mut state = f.lore.state.lock().unwrap();
    state.branches.push(Branch {
        id: Bytes::from_static(b"topic-id"),
        name: "topic".to_string(),
        latest: sig(TO),
        stack: vec![BranchPoint {
            branch_id: branch_id("main"),
            revision_signature: sig(FROM),
        }],
        ..Default::default()
    });
    for n in [FROM, TO] {
        let parent_self = (n == TO).then(|| lore_wire::lore::thin_client::v1::revision::Parent {
            signature: sig(FROM),
            ..Default::default()
        });
        let revision = Revision {
            signature: sig(n),
            number: u64::from(n),
            parent_self,
            ..Default::default()
        };
        state.revisions.insert(sig(n).to_vec(), revision);
    }
    state.diff = changes;
    let base = diff_header((sig(1), 1), (sig(TO), TO.into()), Some(sig(FROM)));
    state.diffs.insert((sig(1).to_vec(), sig(TO).to_vec()), vec![base]);
    state.blobs.insert(
        blake3::hash(GIF).as_bytes().to_vec(),
        (
            Fragment {
                flags: 0,
                size_payload: GIF.len() as _,
                size_content: GIF.len() as _,
            },
            GIF.to_vec(),
        ),
    );
    for (folder, files) in levels {
        let files = files.iter().map(|(path, size)| node(path, *size)).collect();
        state.levels.insert(folder.to_string(), files);
    }
    let folders = levels
        .iter()
        .map(|(folder, _)| crate::browse_pages::tests::typed(folder, NodeType::Directory, 0));
    state.levels.insert(String::new(), folders.collect());
    drop(state);
    f
}

fn paths(f: &Fixture) -> [(&'static str, String); 3] {
    [
        ("revision", format!("/r/{REPO}/rev/{}", sig_hex(TO))),
        ("compare", format!("/r/{REPO}/compare?base=main&head=topic")),
        ("files", format!("{}/files", f.path(&f.mine))),
    ]
}

async fn shown(f: &Fixture, path: &str) -> String {
    let (status, body) = f.page(path).await;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    body.replace("&#x2f;", "/")
}

/// The revision, compare and Files changed pages of the diff.
async fn pages(f: &Fixture) -> [(&'static str, String); 3] {
    let mut pages = Vec::new();
    for (name, path) in paths(f) {
        pages.push((name, shown(f, &path).await));
    }
    pages.try_into().unwrap()
}

/// The new merge request form of the diff.
fn form() -> String {
    format!("/r/{REPO}/mr/new?base=main&head=topic")
}

/// The files of a folder `ui` that fill its listing, so that a file after them is past the cut.
fn fillers() -> Vec<String> {
    (0..=LISTING_CAP).map(|i| format!("ui/filler{i}.txt")).collect()
}

/// The diff block of the file whose head names `path`.
fn block<'a>(body: &'a str, path: &str) -> &'a str {
    let head = format!(r#"<span class="path grow">{path}</span>"#);
    let at = body.find(&head).unwrap_or_else(|| panic!("no diff of {path}: {body}"));
    let rest = &body[at..];
    &rest[..rest.find(r#"<div class="dfile">"#).unwrap_or(rest.len())]
}

fn image(side: &str, n: u8, alt: &str) -> String {
    let (blob, media) = (format!("/r/{REPO}/blob/{side}"), format!("/r/{REPO}/media/{side}"));
    let rev = sig_hex(n);
    format!(r#"<a href="{blob}?rev={rev}"><img src="{media}?rev={rev}" alt="{alt}" loading="lazy""#)
}

#[tokio::test]
async fn image_pairs_show_each_side_at_its_own_revision_without_reading_content() {
    let changes = vec![
        diffed("ui/changed.gif", "", Action::Keep),
        diffed("ui/added.gif", "", Action::Add),
        diffed("ui/deleted.gif", "", Action::Delete),
        diffed("ui/new name.gif", "ui/old.gif", Action::Move),
    ];
    let files: &[(&str, u64)] = &[
        ("ui/changed.gif", 2048),
        ("ui/added.gif", 1024),
        ("ui/deleted.gif", 512),
        ("ui/new name.gif", 100),
        ("ui/old.gif", 90),
    ];
    let f = setup(changes, &[("ui", files)]).await;
    for (name, body) in pages(&f).await {
        let changed = block(&body, "ui/changed.gif");
        assert!(
            changed.contains(&image("ui/changed.gif", FROM, "ui/changed.gif before")),
            "{name}: {changed}"
        );
        assert!(
            changed.contains(&image("ui/changed.gif", TO, "ui/changed.gif after")),
            "{name}: {changed}"
        );
        assert!(
            changed.contains("<dt>Size</dt><dd>2.0 KB</dd><dt>Content hash</dt>"),
            "{name}: {changed}"
        );
        assert!(!changed.contains("Binary file"), "{name}: {changed}");

        let added = block(&body, "ui/added.gif");
        assert_eq!(added.matches("<img ").count(), 1, "{name}: {added}");
        assert!(
            added.contains(&image("ui/added.gif", TO, "ui/added.gif after")),
            "{name}: {added}"
        );
        assert!(added.contains("Not present."), "{name}: {added}");

        let deleted = block(&body, "ui/deleted.gif");
        assert_eq!(deleted.matches("<img ").count(), 1, "{name}: {deleted}");
        assert!(
            deleted.contains(&image("ui/deleted.gif", FROM, "ui/deleted.gif before")),
            "{name}: {deleted}"
        );

        let moved = block(&body, "ui/old.gif → ui/new name.gif");
        assert!(
            moved.contains(&image("ui/old.gif", FROM, "ui/old.gif before")),
            "{name}: {moved}"
        );
        assert!(
            moved.contains(&image("ui/new%20name.gif", TO, "ui/new name.gif after")),
            "{name}: {moved}"
        );
        assert!(!body.contains("could not be read"), "{name}: {body}");
    }
    {
        let state = f.lore.state.lock().unwrap();
        assert!(state.gets.is_empty(), "no content was read: {:?}", state.gets);
        let asked: Vec<_> = state.trees.iter().filter_map(|tree| tree.query.clone()).collect();
        for n in [FROM, TO] {
            assert!(
                asked.contains(&Query::Signature(sig(n))),
                "the sizes of revision {n}: {asked:?}"
            );
        }
    }

    // The before side's link names no branch and is served as it is written.
    let link = format!("/r/{REPO}/media/ui/changed.gif?rev={}", sig_hex(FROM));
    let (status, body) = f.page(&link).await;
    assert_eq!((status, body.as_bytes()), (StatusCode::OK, GIF), "{body}");
}

#[tokio::test]
async fn a_side_past_the_size_limit_says_so_and_links_its_file() {
    let changes = vec![diffed("new/key.gif", "old/key.gif", Action::Move)];
    let f = setup(
        changes,
        &[
            ("old", &[("old/key.gif", MAX_IMAGE)]),
            ("new", &[("new/key.gif", MAX_IMAGE + 1)]),
        ],
    )
    .await;
    for (name, body) in pages(&f).await {
        let diff = block(&body, "old/key.gif → new/key.gif");
        assert_eq!(diff.matches("<img ").count(), 1, "{name}: {diff}");
        assert!(
            diff.contains(&image("old/key.gif", FROM, "old/key.gif before")),
            "{name}: {diff}"
        );
        assert!(diff.contains("No preview: larger than 32 MiB"), "{name}: {diff}");
        let open = format!(
            r#"<a href="/r/{REPO}/blob/new/key.gif?rev={}">Open the file</a>"#,
            sig_hex(TO)
        );
        assert!(diff.contains(&open), "{name}: {diff}");
    }
}

#[tokio::test]
async fn images_past_the_diffed_files_are_rows_that_link_them() {
    let paths: Vec<String> = (0..22).map(|i| format!("ui/{i:02}.gif")).collect();
    let mut changes: Vec<_> = paths.iter().map(|path| diffed(path, "", Action::Keep)).collect();
    changes.push(diffed("ui/notes.txt", "", Action::Keep));
    let files: Vec<(&str, u64)> = paths.iter().map(|path| (path.as_str(), 2048)).collect();
    let f = setup(changes, &[("ui", &files)]).await;
    for (name, body) in pages(&f).await {
        assert_eq!(body.matches("<img ").count(), 40, "{name}: 20 pairs");
        for path in &paths[20..] {
            let row = block(&body, path);
            let open = format!(r#"href="/r/{REPO}/blob/{path}?rev={}">Open the file</a>"#, sig_hex(TO));
            assert!(row.contains(&open), "{name}: {row}");
            assert!(!row.contains("<img ") && !row.contains("adiff"), "{name}: {row}");
        }
        assert!(
            !body.contains(r#"<span class="path grow">ui/notes.txt</span>"#),
            "{name}: {body}"
        );
        let sized = block(&body, "ui/21.gif");
        assert_eq!(sized.contains("2.0 KB → 2.0 KB"), name == "files", "{name}: {sized}");
    }
    assert!(f.lore.state.lock().unwrap().gets.is_empty());
}

#[tokio::test]
async fn images_past_a_folders_cut_share_one_scan_of_it_for_each_side() {
    let paths: Vec<String> = (0..22).map(|i| format!("ui/{i:02}.gif")).collect();
    let changes = paths.iter().map(|path| diffed(path, "", Action::Keep)).collect();
    let fillers = fillers();
    let files: Vec<(&str, u64)> = fillers.iter().chain(&paths).map(|path| (path.as_str(), 2048)).collect();
    let f = setup(changes, &[("ui", &files)]).await;
    let scans = || {
        let trees = std::mem::take(&mut f.lore.state.lock().unwrap().trees);
        trees
            .iter()
            .filter(|tree| tree.path_prefix.as_deref() == Some("ui"))
            .count()
    };
    for (name, path) in self::paths(&f) {
        scans();
        let body = shown(&f, &path).await;
        assert_eq!(scans(), 2, "{name}: one for each side");
        for path in [&paths[0], &paths[19]] {
            let diff = block(&body, path);
            assert_eq!(
                diff.matches("<dt>Size</dt><dd>2.0 KB</dd>").count(),
                2,
                "{name}: {diff}"
            );
        }
        let row = block(&body, &paths[21]);
        assert_eq!(row.contains("2.0 KB → 2.0 KB"), name == "files", "{name}: {row}");
    }
    let body = shown(&f, &form()).await;
    assert!(body.contains("2.0 KB → 2.0 KB"), "{body}");
    assert_eq!(scans(), 2, "the form's first files");
    shown(&f, &f.path(&f.mine)).await;
    assert_eq!(
        scans(),
        0,
        "the Conversation page has no binary total past the diffed files"
    );
}

#[tokio::test]
async fn a_folder_too_slow_to_scan_leaves_sizes_unknown_and_keeps_the_text_diffs() {
    let paths: Vec<String> = (0..19).map(|i| format!("ui/{i:02}.gif")).collect();
    let mut changes: Vec<_> = paths.iter().map(|path| diffed(path, "", Action::Keep)).collect();
    changes.push(diffed("docs/notes.txt", "", Action::Add));
    let fillers = fillers();
    let files: Vec<(&str, u64)> = fillers.iter().map(|path| (path.as_str(), 1)).collect();
    let f = setup(changes, &[("ui", &files)]).await;
    f.lore.state.lock().unwrap().endless_tree = true;
    for (name, body) in pages(&f).await {
        let picture = block(&body, &paths[0]);
        assert_eq!(
            picture.matches("<dt>Size</dt><dd>unknown</dd>").count(),
            2,
            "{name}: {picture}"
        );
        assert_eq!(picture.matches("<img ").count(), 2, "{name}: {picture}");
        let text = block(&body, "docs/notes.txt");
        assert!(text.contains("GIF89a diffed"), "{name}: {text}");
    }
    let body = shown(&f, &form()).await;
    assert!(body.contains("20 files") && body.contains("+1</span>"), "{body}");
    let body = shown(&f, &f.path(&f.mine)).await;
    let files = body.find(">Files changed").map(|at| &body[at..at + 80]);
    assert!(files.is_some_and(|tab| tab.contains("20")), "{files:?}");
}
