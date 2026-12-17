//! Fake verifiers, providers and control-plane faces the admin tests answer their panels from.

use super::*;

#[derive(Default)]
pub(in crate::tests) struct RecordingVerifier {
    pub(in crate::tests) calls: Mutex<Vec<(String, String)>>,
}

impl PasswordVerifier for RecordingVerifier {
    fn verify(&self, encoded: &str, password: &str) -> bool {
        self.calls
            .lock()
            .unwrap()
            .push((encoded.to_string(), password.to_string()));
        false
    }
}

pub(in crate::tests) struct SlowVerifier;

impl PasswordVerifier for SlowVerifier {
    fn verify(&self, _encoded: &str, _password: &str) -> bool {
        std::thread::sleep(Duration::from_millis(150));
        false
    }
}

/// A verifier that reports when `verify` has started and then blocks until the test
/// releases it — lets the test freeze a login mid-Argon2 deterministically.
pub(in crate::tests) struct GatedVerifier {
    pub(in crate::tests) started: std::sync::mpsc::Sender<()>,
    pub(in crate::tests) release: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl PasswordVerifier for GatedVerifier {
    fn verify(&self, _encoded: &str, _password: &str) -> bool {
        self.started.send(()).expect("test alive");
        let _ = self.release.lock().unwrap().recv();
        false
    }
}

#[derive(Clone)]
pub(in crate::tests) enum Answer {
    Body(Box<Primitive>),
    Fail(opsapi::Error),
}

pub(in crate::tests) fn answer(primitive: Primitive) -> Answer {
    Answer::Body(Box::new(primitive))
}

/// A provider that records every `PanelQuery` it is asked and answers by contribution id; it
/// answers every search with its set hits, counts and records invokes and refuses each.
pub(in crate::tests) struct Recording {
    manifest: Manifest,
    answers: Mutex<BTreeMap<String, Answer>>,
    calls: Mutex<Vec<PanelQuery>>,
    hits: Mutex<Vec<SearchHit>>,
    pub(in crate::tests) invokes: AtomicU32,
    pub(in crate::tests) invoked: Mutex<Vec<InvokeCall>>,
}

impl Recording {
    pub(in crate::tests) fn new(manifest: Manifest, answers: &[(&str, Answer)]) -> Arc<Recording> {
        let answers = answers.iter().map(|(id, a)| (id.to_string(), a.clone())).collect();
        let (answers, calls, invokes) = (Mutex::new(answers), Mutex::new(Vec::new()), AtomicU32::new(0));
        let (hits, invoked) = (Mutex::new(Vec::new()), Mutex::new(Vec::new()));
        Arc::new(Recording {
            manifest,
            answers,
            calls,
            hits,
            invokes,
            invoked,
        })
    }

    pub(in crate::tests) fn hits(&self, hits: Vec<SearchHit>) {
        *self.hits.lock().unwrap() = hits;
    }

    pub(in crate::tests) fn answer(&self, contribution: &str, answer: Answer) {
        self.answers.lock().unwrap().insert(contribution.to_string(), answer);
    }

    pub(in crate::tests) fn calls(&self) -> Vec<PanelQuery> {
        self.calls.lock().unwrap().clone()
    }

    /// The action of every invoke, in order.
    pub(in crate::tests) fn invoked_actions(&self) -> Vec<String> {
        self.invoked
            .lock()
            .unwrap()
            .iter()
            .map(|call| call.action.clone())
            .collect()
    }
}

#[async_trait::async_trait]
impl controlplane::Provider for Recording {
    fn manifest(&self) -> Manifest {
        self.manifest.clone()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, opsapi::Error> {
        self.calls.lock().unwrap().push(req.clone());
        match self.answers.lock().unwrap().get(&req.contribution).cloned() {
            Some(Answer::Body(primitive)) => Ok(PanelBody::new(*primitive)),
            Some(Answer::Fail(error)) => Err(error),
            None => Err(opsapi::Error::internal(format!("no answer for {}", req.contribution))),
        }
    }

    async fn search(&self, _req: SearchQuery) -> Result<Vec<SearchHit>, opsapi::Error> {
        Ok(self.hits.lock().unwrap().clone())
    }

    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, opsapi::Error> {
        self.invokes.fetch_add(1, Ordering::SeqCst);
        self.invoked.lock().unwrap().push(req);
        Err(opsapi::Error::forbidden("a recording provider writes nothing"))
    }
}

/// A provider whose every panel call never answers.
pub(in crate::tests) struct Hung {
    manifest: Manifest,
}

#[async_trait::async_trait]
impl controlplane::Provider for Hung {
    fn manifest(&self) -> Manifest {
        self.manifest.clone()
    }

    async fn panel(&self, _req: PanelQuery) -> Result<PanelBody, opsapi::Error> {
        std::future::pending().await
    }

    async fn search(&self, _req: SearchQuery) -> Result<Vec<SearchHit>, opsapi::Error> {
        Ok(Vec::new())
    }

    async fn invoke(&self, _req: InvokeCall) -> Result<InvokeOutcome, opsapi::Error> {
        Err(opsapi::Error::forbidden("a hung provider writes nothing"))
    }
}

/// A `user` list column, the only contribution of module `name`, that never answers
/// within its 50 ms deadline.
pub(in crate::tests) fn hung_column(name: &str, order: i32) -> Arc<dyn controlplane::Provider> {
    let decl = ContributionDecl {
        deadline_ms: 50,
        ..list_column(name, "user", name, Role::Viewer, order)
    };
    Arc::new(Hung {
        manifest: module(name, vec![decl], Vec::new(), false),
    })
}

#[derive(Clone, Copy)]
pub(in crate::tests) enum ChunkAnswer {
    Cells,
    Fail,
    Wrong,
}

/// A provider whose one `user` list column, under a 100 ms deadline, answers each call
/// after the delay and with the answer planned for the call's first ref (none and a cell per
/// ref by default); it records each call's refs and the instant it started.
pub(in crate::tests) struct Chunked {
    manifest: Manifest,
    plan: BTreeMap<String, (Duration, ChunkAnswer)>,
    calls: Mutex<Vec<Vec<String>>>,
    starts: Mutex<Vec<tokio::time::Instant>>,
}

pub(in crate::tests) const CHUNKED_DEADLINE: Duration = Duration::from_millis(100);

impl Chunked {
    pub(in crate::tests) fn new(plan: &[(&str, Duration, ChunkAnswer)]) -> Arc<Chunked> {
        let decl = ContributionDecl {
            deadline_ms: 100,
            ..list_column("level", "user", "Level", Role::Viewer, 0)
        };
        Chunked::serving(module("levels", vec![decl], Vec::new(), false), plan)
    }

    /// The provider of `manifest`, answering each of its contributions as `new`'s column.
    pub(in crate::tests) fn serving(manifest: Manifest, plan: &[(&str, Duration, ChunkAnswer)]) -> Arc<Chunked> {
        let plan = plan
            .iter()
            .map(|(id, delay, answer)| (id.to_string(), (*delay, *answer)))
            .collect();
        Arc::new(Chunked {
            manifest,
            plan,
            calls: Mutex::new(Vec::new()),
            starts: Mutex::new(Vec::new()),
        })
    }

    pub(in crate::tests) fn starts(&self) -> Vec<tokio::time::Instant> {
        self.starts.lock().unwrap().clone()
    }

    pub(in crate::tests) fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl controlplane::Provider for Chunked {
    fn manifest(&self) -> Manifest {
        self.manifest.clone()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, opsapi::Error> {
        self.calls.lock().unwrap().push(req.refs.clone());
        self.starts.lock().unwrap().push(tokio::time::Instant::now());
        let first = req.refs.first().cloned().unwrap_or_default();
        let (delay, answer) = self
            .plan
            .get(&first)
            .copied()
            .unwrap_or((Duration::ZERO, ChunkAnswer::Cells));
        tokio::time::sleep(delay).await;
        match answer {
            ChunkAnswer::Cells => {
                let cells = req.refs.iter().map(|id| (id.clone(), text(id))).collect();
                Ok(PanelBody::new(Primitive::ColumnCells(cells)))
            }
            ChunkAnswer::Fail => Err(opsapi::Error::unavailable(format!("chunk at {first} failed"))),
            ChunkAnswer::Wrong => Ok(PanelBody::new(Primitive::KpiTiles(Vec::new()))),
        }
    }

    async fn search(&self, _req: SearchQuery) -> Result<Vec<SearchHit>, opsapi::Error> {
        Ok(Vec::new())
    }

    async fn invoke(&self, _req: InvokeCall) -> Result<InvokeOutcome, opsapi::Error> {
        Err(opsapi::Error::forbidden("a chunked provider writes nothing"))
    }
}

/// A face whose `cp.manifests` fails once `down` is set, as a peer that stopped answering.
pub(in crate::tests) struct Flaky {
    pub(in crate::tests) inner: controlplane::LocalFace,
    pub(in crate::tests) down: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl controlplane::ControlPlane for Flaky {
    async fn manifests(&self) -> Result<Vec<Manifest>, opsapi::Error> {
        if self.down.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(opsapi::Error::unavailable("peer down"));
        }
        self.inner.manifests().await
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, opsapi::Error> {
        self.inner.panel(req).await
    }

    async fn search(&self, req: SearchQuery) -> Result<Vec<SearchHit>, opsapi::Error> {
        self.inner.search(req).await
    }

    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, opsapi::Error> {
        self.inner.invoke(req).await
    }

    async fn prepare(&self, req: controlplane::PrepareCall) -> Result<Then, opsapi::Error> {
        self.inner.prepare(req).await
    }
}

/// A face over `modules`, one provider each, that the test can take down.
pub(in crate::tests) fn flaky(modules: Vec<Arc<Recording>>) -> Arc<Flaky> {
    let providers = modules
        .into_iter()
        .map(|m| m as Arc<dyn controlplane::Provider>)
        .collect();
    Arc::new(Flaky {
        inner: controlplane::LocalFace::new(providers),
        down: std::sync::atomic::AtomicBool::new(false),
    })
}

/// A provider whose invokes all answer `outcome`, recorded in order; a set `failure` is the
/// answer of the next invoke only, and a set `form` answers every panel. Setting `hold` holds
/// the next invoke only: it signals `entered` and waits on `release`, so competing requests
/// overlap structurally, while any later invoke answers at once and fails its assertion
/// instead of hanging.
pub(in crate::tests) struct Held {
    manifest: Manifest,
    pub(in crate::tests) outcome: Mutex<InvokeOutcome>,
    pub(in crate::tests) failure: Mutex<Option<opsapi::Error>>,
    pub(in crate::tests) form: Mutex<Option<Primitive>>,
    pub(in crate::tests) hold: std::sync::atomic::AtomicBool,
    entered: tokio::sync::Notify,
    pub(in crate::tests) release: tokio::sync::Notify,
    invoked: Mutex<Vec<InvokeCall>>,
    pub(in crate::tests) prepared: Mutex<Result<Then, opsapi::Error>>,
    pub(in crate::tests) prepares: AtomicU32,
}

impl Held {
    /// `mark` is the message of every `Ok` outcome, which scopes the test's flash rows.
    pub(in crate::tests) fn new(manifest: Manifest, mark: &str) -> Arc<Held> {
        Arc::new(Held {
            manifest,
            outcome: Mutex::new(done(mark)),
            failure: Mutex::new(None),
            form: Mutex::new(None),
            hold: std::sync::atomic::AtomicBool::new(false),
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
            invoked: Mutex::new(Vec::new()),
            prepared: Mutex::new(Err(opsapi::Error::not_found("nothing prepared"))),
            prepares: AtomicU32::new(0),
        })
    }

    pub(in crate::tests) fn calls(&self) -> Vec<InvokeCall> {
        self.invoked.lock().unwrap().clone()
    }

    /// The `request_id` of the last invoke.
    pub(in crate::tests) fn last_request_id(&self) -> String {
        let calls = self.calls();
        calls
            .last()
            .and_then(|c| c.request_id.clone())
            .expect("an invoke with a request id")
    }

    /// Waits until a held invoke has started; a guard, not a clock: the wait ends on the signal.
    pub(in crate::tests) async fn wait_entered(&self) {
        tokio::time::timeout(Duration::from_secs(10), self.entered.notified())
            .await
            .expect("the first POST reaches the provider");
    }
}

pub(in crate::tests) fn done(message: &str) -> InvokeOutcome {
    InvokeOutcome::Ok {
        message: message.to_string(),
        reveal: None,
        redirect: None,
    }
}

#[async_trait::async_trait]
impl controlplane::Provider for Held {
    fn manifest(&self) -> Manifest {
        self.manifest.clone()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, opsapi::Error> {
        match self.form.lock().unwrap().clone() {
            Some(form) => Ok(PanelBody::new(form)),
            None => Err(opsapi::Error::internal(format!("no panel {}", req.contribution))),
        }
    }

    async fn search(&self, _req: SearchQuery) -> Result<Vec<SearchHit>, opsapi::Error> {
        Ok(Vec::new())
    }

    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, opsapi::Error> {
        self.invoked.lock().unwrap().push(req);
        if self.hold.swap(false, Ordering::SeqCst) {
            self.entered.notify_one();
            self.release.notified().await;
        }
        if let Some(error) = self.failure.lock().unwrap().take() {
            return Err(error);
        }
        Ok(self.outcome.lock().unwrap().clone())
    }

    async fn prepare(&self, _req: controlplane::PrepareCall) -> Result<Then, opsapi::Error> {
        self.prepares.fetch_add(1, Ordering::SeqCst);
        self.prepared.lock().unwrap().clone()
    }
}
