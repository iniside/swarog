//! `lorehubapi::Changes::build_suggestion`: who may, what is malformed, how the branch's history tells an applied
//! suggestion and how each refusal is named. On a real loreserver: `live_suggestions.rs`.

use super::activity::parents;
use super::blobs::client_over;
use super::fake_lore::FakeLore;
use super::merges::{merges, merges_with, silent, verifier, EXPIRED, OTHER_AUDIENCE, P1, P2, SERVICE};
use super::metadata::blob;
use super::revisions::{chain, sig, REPO};
use super::*;
use crate::client::LoreClient;
use crate::suggest::{applied, line_refusal};
use lore_wire::lore::model::v1::{Fragment, RevisionItem};
use loreclient::{LineError, Reason};
use lorehubapi::{
    BuildSuggestion, Changes, FileRefusal, RefusedFile, SuggestionOutcome, SuggestionRefusal, MAX_CHANGE_BYTES,
    MAX_CHANGE_PATH_BYTES,
};
use tokio::time::Instant;

const NAMED: &str = "Applied in the portal from review comment 1.";

pub(super) fn suggest_as(person: &str, token: &str) -> BuildSuggestion {
    BuildSuggestion {
        repository: "7".repeat(32),
        person: person.into(),
        token: token.into(),
        branch: "3".repeat(32),
        head: "a".repeat(64),
        path: "a.txt".into(),
        seen: "b".repeat(64),
        line: 1,
        lines: vec!["new".into()],
        message: format!("Apply\n\n{NAMED}"),
    }
}

#[tokio::test]
async fn only_a_person_with_their_own_token_for_lore_builds_a_suggestion() {
    let (url, taken) = silent().await;
    let verifier = verifier();
    let refused = async |merges: &crate::merges::LorehubMerges, token: &str| match merges
        .build_suggestion(suggest_as("p1", token))
        .await
        .unwrap()
    {
        SuggestionOutcome::Refused(refusal) => refusal,
        built => panic!("{built:?}"),
    };
    let person = merges(&url, verifier.clone(), Duration::from_secs(1));
    for token in [P2, OTHER_AUDIENCE, SERVICE, EXPIRED] {
        assert_eq!(refused(&person, token).await, SuggestionRefusal::TokenRefused);
    }
    let agents = parents(&[("p1", "p2")]);
    let agent = merges_with(&url, verifier, agents, "service", Duration::from_secs(1));
    assert_eq!(refused(&agent, P1).await, SuggestionRefusal::Agent);
    assert_eq!(taken.load(Ordering::SeqCst), 0, "loreserver was dialled");
    assert_eq!(refused(&person, P1).await, SuggestionRefusal::TooSlow);
}

#[tokio::test]
async fn a_malformed_suggestion_is_invalid_before_the_token_is_checked() {
    let verifier = verifier();
    let merges = merges("http://127.0.0.1:1", verifier.clone(), Duration::from_secs(1));
    let changes: [fn(&mut BuildSuggestion); 11] = [
        |s| s.repository = String::new(),
        |s| s.token = String::new(),
        |s| s.branch = "x".into(),
        |s| s.head = "x".into(),
        |s| s.seen = String::new(),
        |s| s.path = String::new(),
        |s| s.path = "p".repeat(MAX_CHANGE_PATH_BYTES + 1),
        |s| s.line = 0,
        |s| s.lines = vec!["a\nb".into()],
        |s| s.lines = vec!["a\r".into()],
        |s| s.message = " \n".into(),
    ];
    for (at, change) in changes.iter().enumerate() {
        let mut suggestion = suggest_as("p1", P1);
        change(&mut suggestion);
        let e = merges.build_suggestion(suggestion).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{at}: {e:?}");
    }
    assert_eq!(verifier.asked.load(Ordering::SeqCst), 0);
}

/// A line of `count` revisions, each with a message of its own, and those at `marked` with the one given.
async fn history(count: u64, marked: &[(usize, &str)]) -> (Vec<RevisionItem>, FakeLore, LoreClient) {
    let mut line = chain(count);
    let fake = FakeLore::default();
    {
        let mut state = fake.state.lock().unwrap();
        for (at, revision) in line.iter_mut().enumerate() {
            let named = marked.iter().find(|(marked, _)| *marked == at);
            let message = named.map_or_else(|| format!("change {at}"), |(_, message)| (*message).to_owned());
            let bytes = blob(&[(b"message", 6, message.as_bytes())]);
            let hash = [&(at as u64 + 1).to_le_bytes()[..], &[1; 24]].concat();
            let fragment = Fragment {
                flags: 0,
                size_payload: bytes.len() as u32,
                size_content: bytes.len() as u64,
            };
            revision.metadata = hash.clone().into();
            state.blobs.insert(hash, (fragment, bytes));
        }
        state.revisions = line.clone();
    }
    let lore = client_over(&fake).await;
    (line, fake, lore)
}

async fn found(lore: &LoreClient, head: &RevisionItem, seen: [u8; 32]) -> Result<Option<Vec<u8>>, SuggestionRefusal> {
    let deadline = Instant::now() + Duration::from_secs(20);
    applied(lore, &REPO, sig(head), seen, NAMED, deadline).await
}

#[tokio::test]
async fn an_applied_suggestion_is_found_by_the_last_line_of_its_message() {
    let ours = format!("Apply\n\nSuggested by Ada#0001.\n{NAMED}\n");
    let quoted = format!("{NAMED}\n\nmore text");
    let (line, _fake, lore) = history(130, &[(20, &ours), (125, &quoted)]).await;
    let head = &line[129];
    let revision = Some(line[20].signature.to_vec());
    assert_eq!(
        found(&lore, head, sig(&line[19])).await,
        Ok(revision),
        "on the second page"
    );
    assert_eq!(
        found(&lore, head, sig(&line[20])).await,
        Ok(None),
        "not at or below the comment's"
    );
    assert_eq!(found(&lore, head, sig(head)).await, Ok(None));
}

#[tokio::test]
async fn a_history_that_is_not_read_whole_is_no_answer() {
    let unread = Err(SuggestionRefusal::HistoryUnread);
    let (line, fake, lore) = history(600, &[]).await;
    let head = &line[599];
    assert_eq!(found(&lore, head, sig(&line[0])).await, unread, "too long");
    assert_eq!(
        found(&lore, &line[5], sig(&line[9])).await,
        unread,
        "seen is not on the line"
    );
    let hash = line[598].metadata.to_vec();
    fake.state.lock().unwrap().blobs.remove(&hash);
    assert_eq!(
        found(&lore, head, sig(&line[590])).await,
        unread,
        "a message is missing"
    );
}

#[test]
fn every_refusal_of_a_suggestion_has_its_name() {
    let text = || "text".to_owned();
    let limit = MAX_CHANGE_BYTES as u64;
    let missing = RefusedFile {
        path: "a".into(),
        reason: FileRefusal::Missing,
        at: None,
    };
    for (answer, refusal) in [
        (LineError::LineChanged, SuggestionRefusal::LineChanged),
        (LineError::NoLine, SuggestionRefusal::NoLine),
        (LineError::NotText, SuggestionRefusal::NotText),
        (LineError::TooLarge, SuggestionRefusal::TooLarge { limit }),
        (LineError::File(Reason::Missing), SuggestionRefusal::File(missing)),
        (LineError::NothingToChange, SuggestionRefusal::NothingChanged),
        (LineError::Busy, SuggestionRefusal::Busy),
        (
            LineError::Failed(loreclient::Error::Refused(text())),
            SuggestionRefusal::NotAllowed,
        ),
        (
            LineError::Failed(loreclient::Error::Unavailable(text())),
            SuggestionRefusal::Unreachable,
        ),
    ] {
        assert_eq!(line_refusal(answer, "a".into()), refusal);
    }
}
