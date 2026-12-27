//! `lorehubapi::Merges`: whose token it takes, what it refuses before loreserver is asked, how Lore's
//! answers are named, a loreserver that never answers and a caller that gives up, and that no token
//! reaches a log. Merges on a real loreserver: `live_lore.rs`.

use super::activity::parents;
use super::bridge_config::{bridge_vars, config_of, TempFile, AUDIENCE};
use super::token_cache::{token, Mint};
use super::*;
use crate::bridge::{Bridge, CA_FILE_VAR};
use crate::merges::{build_refusal, listed, lore_server, push_outcome, until, LorehubMerges, LISTED_BYTES};
use accountsapi::{Agents, SubjectKind};
use loreclient::{BuildError, Clash, Landed, Push, PushError};
use lorehubapi::{
    BuildMerge, BuildOutcome, BuildRefusal, BuildUpdate, ClashKind, MergeClash, MergeLock, Merges, PushMerge,
    PushOutcome, PushRefusal, PushUpdate, MAX_MERGE_LISTED, MAX_MERGE_MESSAGE_BYTES, MAX_REPOSITORY_TOKEN_BYTES,
};
use std::sync::atomic::AtomicUsize;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;

/// The recorder of every tracing event and span of this test process down to debug level: it counts
/// them by target and keeps those that hold a watched token.
pub(super) struct Recorder {
    watched: Mutex<Vec<String>>,
    leaks: Mutex<Vec<String>>,
    targets: Mutex<HashMap<String, usize>>,
}

impl Recorder {
    /// The one recorder, watching `token` too, also for its last part alone.
    pub(super) fn watching(token: &str) -> &'static Recorder {
        static RECORDER: OnceLock<&'static Recorder> = OnceLock::new();
        let recorder = RECORDER.get_or_init(|| {
            let recorder: &'static Recorder = Box::leak(Box::new(Recorder {
                watched: Mutex::default(),
                leaks: Mutex::default(),
                targets: Mutex::default(),
            }));
            tracing::subscriber::set_global_default(recorder).expect("the only global subscriber");
            recorder
        });
        let last = token.rsplit('.').next().unwrap_or(token);
        recorder.watched.lock().unwrap().push(last.to_owned());
        recorder
    }

    fn see(&self, target: &str, fields: impl FnOnce(&mut Text)) {
        let mut text = Text(target.to_owned());
        fields(&mut text);
        *self.targets.lock().unwrap().entry(target.to_owned()).or_default() += 1;
        let watched = self.watched.lock().unwrap();
        if watched.iter().any(|token| text.0.contains(token)) {
            self.leaks.lock().unwrap().push(text.0);
        }
    }

    pub(super) fn leaks(&self) -> Vec<String> {
        self.leaks.lock().unwrap().clone()
    }

    /// Whether a crate that carries gRPC logged anything here.
    pub(super) fn heard_the_transport(&self) -> bool {
        let targets = self.targets.lock().unwrap();
        targets.keys().any(|target| target.starts_with("h2"))
    }
}

struct Text(String);

impl tracing::field::Visit for Text {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!(" {field}={value:?}"));
    }
}

impl tracing::Subscriber for &'static Recorder {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        *metadata.level() <= tracing::Level::DEBUG
    }
    fn max_level_hint(&self) -> Option<tracing::level_filters::LevelFilter> {
        Some(tracing::level_filters::LevelFilter::DEBUG)
    }
    fn new_span(&self, span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        self.see(span.metadata().target(), |text| span.record(text));
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, values: &tracing::span::Record<'_>) {
        self.see("span", |text| values.record(text));
    }
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        self.see(event.metadata().target(), |text| event.record(text));
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// A `TokenVerifier` that knows each token's subject and audience. A token it does not know, as an
/// expired one, and one for no asked audience are refused.
#[derive(Default)]
pub(super) struct Verifier {
    pub(super) known: HashMap<String, (SubjectKind, String, String)>,
    pub(super) down: AtomicBool,
    pub(super) asked: AtomicUsize,
}

impl Verifier {
    pub(super) fn knowing(tokens: &[(&str, SubjectKind, &str, &str)]) -> Arc<Verifier> {
        let known = tokens
            .iter()
            .map(|(token, kind, id, audience)| (token.to_string(), (*kind, id.to_string(), audience.to_string())))
            .collect();
        Arc::new(Verifier {
            known,
            ..Verifier::default()
        })
    }
}

#[async_trait]
impl TokenVerifier for Verifier {
    async fn verify_access_token(
        &self,
        token: String,
        audiences: Vec<String>,
    ) -> Result<Option<VerifiedSubject>, Error> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if self.down.load(Ordering::SeqCst) {
            return Err(Error::unavailable(format!("no answer about {token}")));
        }
        let known = self.known.get(&token);
        Ok(known
            .filter(|(_, _, audience)| audiences.contains(audience))
            .map(|(kind, id, _)| VerifiedSubject {
                kind: *kind,
                id: id.clone(),
            }))
    }
}

pub(super) const P1: &str = "header.payload.secret-of-p1";
pub(super) const P2: &str = "header.payload.secret-of-p2";
pub(super) const OTHER_AUDIENCE: &str = "header.payload.secret-for-swarog";
pub(super) const SERVICE: &str = "header.payload.secret-of-a-client";
pub(super) const EXPIRED: &str = "header.payload.secret-expired";

pub(super) fn verifier() -> Arc<Verifier> {
    Verifier::knowing(&[
        (P1, SubjectKind::User, "p1", AUDIENCE),
        (P2, SubjectKind::User, "p2", AUDIENCE),
        (OTHER_AUDIENCE, SubjectKind::User, "p1", LOGIN_AUDIENCE),
        (SERVICE, SubjectKind::Client, "p1", AUDIENCE),
    ])
}

/// `Merges` over the loreserver at `url`, whose builds may take `within`.
pub(super) fn merges(url: &str, verifier: Arc<Verifier>, within: Duration) -> LorehubMerges {
    merges_with(url, verifier, parents(&[]), "service", within)
}

/// [`merges`] with accounts' agents and the token lorehub reads histories with.
pub(super) fn merges_with(
    url: &str,
    verifier: Arc<Verifier>,
    agents: Arc<dyn Agents>,
    service: &str,
    within: Duration,
) -> LorehubMerges {
    let config = config_of(&bridge_vars(url)).unwrap().unwrap();
    let merges = LorehubMerges::building_within(within);
    let bridge = Bridge::new(config, Mint::answering(vec![token(service)]));
    merges.wire(Some(Arc::new(bridge)), verifier, agents).unwrap();
    merges
}

fn build_as(person: &str, token: &str) -> BuildMerge {
    BuildMerge {
        repository: "7".repeat(32),
        person: person.into(),
        token: token.into(),
        source_branch: "1".repeat(32),
        source_head: "a".repeat(64),
        target_branch: "2".repeat(32),
        message: "Merge topic: a title".into(),
        squash: false,
    }
}

pub(super) fn unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

fn push_as(person: &str, token: &str, start_within: u64) -> PushMerge {
    PushMerge {
        repository: "7".repeat(32),
        person: person.into(),
        token: token.into(),
        source_branch: "1".repeat(32),
        target_branch: "2".repeat(32),
        revision: "b".repeat(64),
        target_head: "c".repeat(64),
        squash_of: None,
        start_by: unix_ms() + start_within,
    }
}

async fn refused(merges: &LorehubMerges, merge: BuildMerge) -> BuildRefusal {
    match merges.build_merge(merge).await.unwrap() {
        BuildOutcome::Refused(refusal) => refusal,
        built => panic!("{built:?}"),
    }
}

/// A server that takes connections and never answers, with how many it took.
pub(super) async fn silent() -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let taken = Arc::new(AtomicUsize::new(0));
    let count = taken.clone();
    tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            count.fetch_add(1, Ordering::SeqCst);
            open.push(stream);
        }
    });
    (url, taken)
}

#[tokio::test]
async fn only_the_persons_own_token_for_lore_reaches_loreserver() {
    let (url, taken) = silent().await;
    let verifier = verifier();
    let merges = merges(&url, verifier.clone(), Duration::from_secs(1));
    for (what, person, token) in [
        ("another person's", "p1", P2),
        ("one for another audience", "p1", OTHER_AUDIENCE),
        ("a service token", "p1", SERVICE),
        ("an expired one", "p1", EXPIRED),
    ] {
        assert_eq!(
            refused(&merges, build_as(person, token)).await,
            BuildRefusal::TokenRefused,
            "{what}"
        );
        assert_eq!(
            merges.push_merge(push_as(person, token, 5000)).await.unwrap(),
            PushOutcome::NotSent(PushRefusal::TokenRefused),
            "{what}"
        );
    }
    verifier.down.store(true, Ordering::SeqCst);
    assert_eq!(refused(&merges, build_as("p1", P1)).await, BuildRefusal::Unreachable);
    assert_eq!(
        merges.push_merge(push_as("p1", P1, 5000)).await.unwrap(),
        PushOutcome::NotSent(PushRefusal::Unreachable)
    );
    assert_eq!(taken.load(Ordering::SeqCst), 0, "loreserver was dialled");

    verifier.down.store(false, Ordering::SeqCst);
    assert_eq!(refused(&merges, build_as("p1", P1)).await, BuildRefusal::TooSlow);
    assert!(taken.load(Ordering::SeqCst) > 0, "the right token was not used");
}

#[tokio::test]
async fn an_update_takes_only_the_persons_own_token_for_lore() {
    let (url, taken) = silent().await;
    let merges = merges(&url, verifier(), Duration::from_secs(1));
    let build = |token: &str| BuildUpdate {
        repository: "7".repeat(32),
        person: "p1".into(),
        token: token.into(),
        branch: "1".repeat(32),
        head: "a".repeat(64),
        from_branch: "2".repeat(32),
        message: "Merge main into topic".into(),
    };
    let push = |token: &str| PushUpdate {
        repository: "7".repeat(32),
        person: "p1".into(),
        token: token.into(),
        branch: "1".repeat(32),
        head: "a".repeat(64),
        revision: "b".repeat(64),
        start_by: unix_ms() + 700,
    };
    for token in [P2, OTHER_AUDIENCE, SERVICE, EXPIRED] {
        assert_eq!(
            merges.build_update(build(token)).await.unwrap(),
            BuildOutcome::Refused(BuildRefusal::TokenRefused)
        );
        assert_eq!(
            merges.push_update(push(token)).await.unwrap(),
            PushOutcome::NotSent(PushRefusal::TokenRefused)
        );
    }
    assert_eq!(taken.load(Ordering::SeqCst), 0, "loreserver was dialled");
    assert_eq!(
        merges.build_update(build(P1)).await.unwrap(),
        BuildOutcome::Refused(BuildRefusal::TooSlow)
    );
    assert_eq!(
        merges.push_update(push(P1)).await.unwrap(),
        PushOutcome::NotSent(PushRefusal::TooLate)
    );
}

#[tokio::test]
async fn a_malformed_field_is_invalid_before_the_token_is_checked() {
    let verifier = verifier();
    let merges = merges("http://127.0.0.1:1", verifier.clone(), Duration::from_secs(1));
    let builds: [fn(&mut BuildMerge); 9] = [
        |m| m.repository = "7".repeat(31),
        |m| m.person = String::new(),
        |m| m.token = String::new(),
        |m| m.token = "t".repeat(MAX_REPOSITORY_TOKEN_BYTES + 1),
        |m| m.source_branch = "TOPIC".into(),
        |m| m.source_head = "A".repeat(64),
        |m| m.target_branch = String::new(),
        |m| m.message = String::new(),
        |m| m.message = "m".repeat(MAX_MERGE_MESSAGE_BYTES + 1),
    ];
    for (at, change) in builds.iter().enumerate() {
        let mut merge = build_as("p1", P1);
        change(&mut merge);
        let e = merges.build_merge(merge).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "build {at}: {e:?}");
    }
    let pushes: [fn(&mut PushMerge); 3] = [
        |p| p.token = "t".repeat(MAX_REPOSITORY_TOKEN_BYTES + 1),
        |p| p.revision = "b".repeat(63),
        |p| p.target_head = String::new(),
    ];
    for (at, change) in pushes.iter().enumerate() {
        let mut push = push_as("p1", P1, 5000);
        change(&mut push);
        let e = merges.push_merge(push).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "push {at}: {e:?}");
    }
    assert_eq!(verifier.asked.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_person_builds_one_merge_at_a_time_and_a_caller_that_gives_up_frees_the_place() {
    let (url, taken) = silent().await;
    let merges = Arc::new(merges(&url, verifier(), Duration::from_secs(20)));
    let first = tokio::spawn({
        let merges = merges.clone();
        async move { merges.build_merge(build_as("p1", P1)).await }
    });
    while taken.load(Ordering::SeqCst) == 0 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let asked = Instant::now();
    assert_eq!(refused(&merges, build_as("p1", P1)).await, BuildRefusal::Busy);
    assert!(asked.elapsed() < Duration::from_secs(1), "waited {:?}", asked.elapsed());
    // Another person's build is not in the way of p1's: it hangs on the silent server instead.
    let other = tokio::time::timeout(Duration::from_millis(500), merges.build_merge(build_as("p2", P2))).await;
    assert!(other.is_err(), "{other:?}");

    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    let again = tokio::time::timeout(Duration::from_millis(500), merges.build_merge(build_as("p1", P1))).await;
    assert!(again.is_err(), "the place was kept: {again:?}");
}

#[tokio::test]
async fn no_push_starts_after_its_time() {
    let (url, _) = silent().await;
    let merges = merges(&url, verifier(), Duration::from_secs(1));
    let too_late = PushOutcome::NotSent(PushRefusal::TooLate);
    let mut push = push_as("p1", P1, 0);
    push.start_by -= 10_000;
    assert_eq!(merges.push_merge(push).await.unwrap(), too_late);
    let asked = Instant::now();
    assert_eq!(merges.push_merge(push_as("p1", P1, 700)).await.unwrap(), too_late);
    assert!(asked.elapsed() < Duration::from_secs(5), "took {:?}", asked.elapsed());

    let now = UNIX_EPOCH + Duration::from_secs(100);
    assert_eq!(until(100_250, now), Duration::from_millis(250));
    assert_eq!(until(99_000, now), Duration::ZERO);
}

#[tokio::test]
async fn a_setup_that_cannot_merge_is_refused_by_name() {
    let unset = LorehubMerges::default();
    unset.wire(None, verifier(), parents(&[])).unwrap();
    let ca = rcgen::generate_simple_self_signed(vec!["lore.example".to_owned()]).unwrap();
    let file = TempFile::new("merges-ca.pem", ca.cert.pem().as_bytes());
    let mut vars = bridge_vars("https://lore.example");
    vars.push((CA_FILE_VAR, file.path().into()));
    let config = config_of(&vars).unwrap().unwrap();
    let own_ca = LorehubMerges::default();
    let bridge = Bridge::new(config, Mint::answering(vec![]));
    own_ca.wire(Some(Arc::new(bridge)), verifier(), parents(&[])).unwrap();
    for (merges, variable) in [(unset, "LORE_GRPC_URL"), (own_ca, CA_FILE_VAR)] {
        match refused(&merges, build_as("p1", P1)).await {
            BuildRefusal::NotSetUp { reason } => assert!(reason.contains(variable), "{reason}"),
            refusal => panic!("{refusal:?}"),
        }
        match merges.push_merge(push_as("p1", P1, 5000)).await.unwrap() {
            PushOutcome::NotSent(PushRefusal::NotSetUp { reason }) => assert!(reason.contains(variable), "{reason}"),
            outcome => panic!("{outcome:?}"),
        }
    }
}

#[test]
fn the_address_for_lores_crates_keeps_host_and_port_and_tls() {
    for (grpc, lore) in [
        ("http://127.0.0.1:41337", "lore://127.0.0.1:41337"),
        ("https://lore.example:443", "lores://lore.example:443"),
        ("http://[::1]:41337", "lore://[::1]:41337"),
    ] {
        let config = config_of(&bridge_vars(grpc)).unwrap().unwrap();
        assert_eq!(lore_server(&config).expect(grpc).url(), lore);
    }
}

#[test]
fn every_refusal_of_a_build_has_its_name() {
    let failed = |e| BuildError::Failed(e);
    let text = || "text".to_owned();
    let clash = |path: &str, kind| Clash {
        path: path.into(),
        kind,
    };
    for (answer, refusal) in [
        (BuildError::NothingToMerge, BuildRefusal::NothingToMerge),
        (BuildError::NoCommonHistory, BuildRefusal::NoCommonHistory),
        (BuildError::Busy, BuildRefusal::Busy),
        (failed(loreclient::Error::Refused(text())), BuildRefusal::NotAllowed),
        (failed(loreclient::Error::NotFound(text())), BuildRefusal::NotFound),
        (
            failed(loreclient::Error::Unavailable(text())),
            BuildRefusal::Unreachable,
        ),
        (
            failed(loreclient::Error::Environment("LORE_NET_THREADS")),
            BuildRefusal::NotSetUp {
                reason: loreclient::Error::Environment("LORE_NET_THREADS").to_string(),
            },
        ),
        (
            BuildError::Clashes(vec![
                clash("a", loreclient::ClashKind::Conflict),
                clash("b", loreclient::ClashKind::Binary),
                clash("c", loreclient::ClashKind::Link),
            ]),
            BuildRefusal::Clashes {
                clashes: [
                    ("a", ClashKind::Conflict),
                    ("b", ClashKind::Binary),
                    ("c", ClashKind::Link),
                ]
                .map(|(path, kind)| MergeClash {
                    path: path.into(),
                    kind,
                })
                .into(),
                total: 3,
            },
        ),
    ] {
        assert_eq!(build_refusal(answer), refusal);
    }
}

#[test]
fn every_answer_to_a_push_keeps_its_case() {
    let push = Push {
        source_branch: Some([1; 16]),
        target_branch: [2; 16],
        revision: [3; 32],
        onto: [4; 32],
        squash_of: None,
        person: "p1".into(),
        start_by: tokio::time::Instant::now(),
        answer_within: Duration::ZERO,
    };
    let landed = |revision| Ok(Landed { revision, number: 9 });
    let text = || "text".to_owned();
    let lock = loreclient::Lock {
        path: "a.txt".into(),
        owner: "p2".into(),
        branch: [2; 16],
    };
    use loreclient::PushRefusal as Lore;
    for (answer, outcome) in [
        (landed([3; 32]), PushOutcome::Landed { number: 9 }),
        (
            landed([5; 32]),
            PushOutcome::LandedAs {
                revision: to_hex(&[5; 32]),
                number: 9,
            },
        ),
        (
            Err(PushError::NotSent(Lore::Moved)),
            PushOutcome::NotSent(PushRefusal::TargetMoved),
        ),
        (
            Err(PushError::Refused(Lore::Moved)),
            PushOutcome::Refused(PushRefusal::TargetMoved),
        ),
        (
            Err(PushError::Refused(Lore::NotAllowed(text()))),
            PushOutcome::Refused(PushRefusal::NotAllowed),
        ),
        (
            Err(PushError::Refused(Lore::Failed(loreclient::Error::NotFound(text())))),
            PushOutcome::Refused(PushRefusal::NotFound),
        ),
        (
            Err(PushError::NotSent(Lore::Failed(loreclient::Error::Unavailable(text())))),
            PushOutcome::NotSent(PushRefusal::Unreachable),
        ),
        (
            Err(PushError::NotSent(Lore::TooLate)),
            PushOutcome::NotSent(PushRefusal::TooLate),
        ),
        (
            Err(PushError::NotSent(Lore::NotAMerge(text()))),
            PushOutcome::NotSent(PushRefusal::NotTheMerge),
        ),
        (
            Err(PushError::NotSent(Lore::Locked(vec![lock]))),
            PushOutcome::NotSent(PushRefusal::Locked {
                locks: vec![MergeLock {
                    path: "a.txt".into(),
                    owner_id: "p2".into(),
                    branch: "02".repeat(16),
                }],
                total: 1,
            }),
        ),
        (
            Err(PushError::Unanswered(loreclient::Error::Unavailable(text()))),
            PushOutcome::Unanswered,
        ),
    ] {
        assert_eq!(push_outcome(&push, answer), outcome);
    }
}

#[test]
fn a_long_list_is_cut_by_count_and_by_bytes() {
    let many = vec!["a".to_owned(); MAX_MERGE_LISTED + 5];
    assert_eq!(listed(many, String::len).len(), MAX_MERGE_LISTED);
    let long = vec!["a".repeat(LISTED_BYTES / 4); 6];
    assert_eq!(listed(long, String::len).len(), 4);
}

#[tokio::test]
async fn a_peer_over_the_edge_gets_the_typed_answers() {
    let (ctx, _module) = try_wired(Arc::new(Silent), env(&[])).unwrap();
    let here = ctx
        .registry()
        .require::<dyn Merges>(lorehubapi::merges_rpc::REGISTRY_KEY);
    let ca = edge::DevCA::generate().unwrap();
    let mut server = edge::Server::new();
    for reg in ctx.contributions(edge::EDGE_SLOT) {
        reg.apply(&mut server);
    }
    let server = server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
    let caller: Arc<dyn opsapi::Caller> = Arc::new(edge::Client::dial(server.local_addr(), &ca).await.unwrap());
    // As a process where lorehub is a peer gets it.
    let peer = Context::new();
    for factory in lorehubrpc::remote_factories() {
        factory(&peer, caller.clone());
    }
    let there = peer
        .registry()
        .require::<dyn Merges>(lorehubapi::merges_rpc::REGISTRY_KEY);
    for merges in [here, there] {
        let built = merges.build_merge(build_as("p1", P1)).await.unwrap();
        assert!(
            matches!(&built, BuildOutcome::Refused(BuildRefusal::NotSetUp { .. })),
            "{built:?}"
        );
        let pushed = merges.push_merge(push_as("p1", P1, 5000)).await.unwrap();
        assert!(
            matches!(&pushed, PushOutcome::NotSent(PushRefusal::NotSetUp { .. })),
            "{pushed:?}"
        );
        let mut push = push_as("p1", P1, 5000);
        push.token = "t".repeat(MAX_REPOSITORY_TOKEN_BYTES + 1);
        let e = merges.push_merge(push).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{e:?}");
        assert!(!e.msg.contains("tttt"), "{e:?}");
    }
}

/// With the logs on at debug level, over a loreserver that is down, one that never answers and one
/// that answers its gRPC calls with errors.
#[tokio::test(flavor = "multi_thread")]
async fn no_token_reaches_a_log_or_an_answer() {
    const TOKEN: &str = "header.payload.signature-that-nobody-may-read";
    let recorder = Recorder::watching(TOKEN);
    let (silent, _) = silent().await;
    let fake = super::fake_lore::FakeLore::default();
    let answering = format!("http://{}", fake.serve(None).await);
    let mut answers = String::new();
    for url in ["http://127.0.0.1:1", &silent, &answering] {
        let verifier = Verifier::knowing(&[(TOKEN, SubjectKind::User, "p1", AUDIENCE)]);
        let merges = merges(url, verifier.clone(), Duration::from_secs(2));
        for down in [false, true] {
            verifier.down.store(down, Ordering::SeqCst);
            answers += &format!("{:?}", merges.build_merge(build_as("p1", TOKEN)).await);
            answers += &format!("{:?}", merges.push_merge(push_as("p1", TOKEN, 2000)).await);
            answers += &super::changes::every_call(&merges, "p1", TOKEN).await;
        }
    }
    assert!(!answers.contains("nobody-may-read"), "{answers}");
    assert!(recorder.heard_the_transport(), "nothing of the transport was logged");
    assert_eq!(recorder.leaks(), Vec::<String>::new());

    tracing::debug!(token = TOKEN, "a leak the recorder has to see");
    assert_eq!(recorder.leaks().len(), 1);
    recorder.leaks.lock().unwrap().clear();
}
