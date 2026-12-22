//! The Languages bar of the About panel (D9, D10): which languages the files of one revision are written in, by their
//! names and sizes. The scan streams the whole tree, so it is shared by the requests that want it, bounded in time,
//! entries and how many run at once, and its result is kept per repository and revision. A page without a result
//! leaves the bar out, never shows a part of one, and is not marked partial.
//!
//! loreserver walks the whole tree before it answers and does not notice a cancelled call, so a scan that hits a
//! limit also pauses its repository ([`Limits::pause`]). Times are tokio's clock, which tests pause.
//!
//! The cache is keyed by repository and revision and holds no token: a caller asks only after its own read of that
//! revision's tree succeeded.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use lore_wire::lore::thin_client::v1::{NodeType, TreeNode};
use serde::Serialize;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::lore::{linked, LoreError, RepositoryId};

/// The scans that run at once; a further one is not queued.
const SCANS: usize = 2;

/// The languages the bar names before it sums the rest up as [`OTHER`].
const NAMED: usize = 6;

const OTHER: &str = "Other";

/// The segment colours by rank, the theme tokens of the mockup; [`OTHER`] takes [`OTHER_COLOUR`].
const COLOURS: [&str; NAMED] = [
    "var(--chart-1)",
    "var(--chart-2)",
    "var(--info)",
    "var(--warn)",
    "var(--ok)",
    "var(--err)",
];
const OTHER_COLOUR: &str = "var(--text-3)";

/// The files that are a language by their whole name, in any case.
const NAMES: [(&str, &str); 7] = [
    ("Dockerfile", "Dockerfile"),
    ("Containerfile", "Dockerfile"),
    ("Makefile", "Makefile"),
    ("GNUmakefile", "Makefile"),
    ("CMakeLists.txt", "CMake"),
    ("Rakefile", "Ruby"),
    ("Gemfile", "Ruby"),
];

/// The extensions of each language, in any case. A file with another extension, or none, is not counted; data and
/// prose formats are not languages.
const EXTENSIONS: [(&str, &[&str]); 40] = [
    ("Assembly", &["asm", "s"]),
    ("Batch", &["bat", "cmd"]),
    ("C", &["c", "h"]),
    ("C#", &["cs"]),
    (
        "C++",
        &[
            "cc", "cpp", "cxx", "c++", "hh", "hpp", "hxx", "h++", "inl", "ipp", "tpp",
        ],
    ),
    ("CMake", &["cmake"]),
    ("CSS", &["css"]),
    ("Dart", &["dart"]),
    ("Dockerfile", &["dockerfile"]),
    ("Elixir", &["ex", "exs"]),
    ("Erlang", &["erl", "hrl"]),
    ("GDScript", &["gd"]),
    ("GLSL", &["glsl", "vert", "frag", "geom", "comp", "tesc", "tese"]),
    ("Go", &["go"]),
    ("HLSL", &["hlsl", "hlsli", "usf", "ush", "fx"]),
    ("HTML", &["html", "htm"]),
    ("Haskell", &["hs"]),
    ("Java", &["java"]),
    ("JavaScript", &["js", "mjs", "cjs", "jsx"]),
    ("Kotlin", &["kt", "kts"]),
    ("Lua", &["lua"]),
    ("Metal", &["metal"]),
    ("Objective-C", &["m", "mm"]),
    ("PHP", &["php"]),
    ("PowerShell", &["ps1", "psm1", "psd1"]),
    ("Protocol Buffers", &["proto"]),
    ("Python", &["py", "pyw", "pyi"]),
    ("R", &["r"]),
    ("Ruby", &["rb"]),
    ("Rust", &["rs"]),
    ("SCSS", &["scss", "sass"]),
    ("SQL", &["sql"]),
    ("Scala", &["scala"]),
    ("ShaderLab", &["shader", "cginc"]),
    ("Shell", &["sh", "bash", "zsh"]),
    ("Swift", &["swift"]),
    ("TypeScript", &["ts", "tsx", "mts", "cts"]),
    ("Vue", &["vue"]),
    ("WGSL", &["wgsl"]),
    ("Zig", &["zig"]),
];

/// The language of the file at `path`, from its base name; none for one the tables do not know.
fn language(path: &str) -> Option<&'static str> {
    let name = path.rsplit('/').next().unwrap_or(path);
    if let Some((_, language)) = NAMES.iter().find(|(whole, _)| name.eq_ignore_ascii_case(whole)) {
        return Some(language);
    }
    // A name that is only an extension (`.profile`) has none.
    let (stem, extension) = name.rsplit_once('.')?;
    if stem.is_empty() {
        return None;
    }
    EXTENSIONS
        .iter()
        .find(|(_, known)| known.iter().any(|known| extension.eq_ignore_ascii_case(known)))
        .map(|(language, _)| *language)
}

/// How a scan ended.
pub(crate) enum Walk {
    /// The tree was read whole.
    Whole(Tally),
    /// It has more stream messages than [`Limits::entries`].
    TooMany,
    /// It was not read within [`Limits::time`].
    TooSlow,
}

/// The bytes counted per language.
#[derive(Debug, Default)]
pub(crate) struct Tally(HashMap<&'static str, u128>);

impl Tally {
    /// Counts `node` when it is a file of this repository in a known language: links, what lies under them and
    /// folders (whose size is their files') are left out.
    pub(crate) fn add(&mut self, node: &TreeNode) {
        if node.node_type != NodeType::File as i32 || linked::is_linked(node.link_repository_index) {
            return;
        }
        if let Some(language) = language(&node.path) {
            *self.0.entry(language).or_default() += u128::from(node.size);
        }
    }

    /// The bar over the counted bytes; none when no byte was counted.
    fn bar(self) -> Option<Bar> {
        let mut rows: Vec<(&str, u128)> = self.0.into_iter().filter(|(_, bytes)| *bytes > 0).collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        let total: u128 = rows.iter().map(|(_, bytes)| bytes).sum();
        if total == 0 {
            return None;
        }
        if rows.len() > NAMED {
            let rest = rows.split_off(NAMED).iter().map(|(_, bytes)| bytes).sum();
            rows.push((OTHER, rest));
        }
        // Tenths of a percent by largest remainder, so the shown shares add up to 100.0.
        let mut tenths: Vec<u128> = rows.iter().map(|(_, bytes)| bytes * 1000 / total).collect();
        let mut by_remainder: Vec<usize> = (0..rows.len()).collect();
        by_remainder.sort_by_key(|&i| std::cmp::Reverse(rows[i].1 * 1000 % total));
        let left = 1000 - tenths.iter().sum::<u128>();
        for &i in by_remainder.iter().take(left as usize) {
            tenths[i] += 1;
        }
        let shares: Vec<Share> = rows
            .iter()
            .zip(tenths)
            .enumerate()
            .map(|(rank, (&(name, _), tenths))| Share {
                name: name.to_string(),
                percent: format!("{}.{}", tenths / 10, tenths % 10),
                colour: COLOURS.get(rank).filter(|_| name != OTHER).unwrap_or(&OTHER_COLOUR),
            })
            .collect();
        let named: Vec<String> = shares.iter().map(|s| format!("{} {}%", s.name, s.percent)).collect();
        Some(Bar {
            label: format!("Languages: {}", named.join(", ")),
            shares,
        })
    }
}

/// The bar a page draws.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Bar {
    label: String,
    shares: Vec<Share>,
}

#[derive(Clone, Debug, Serialize)]
struct Share {
    name: String,
    /// "62.4".
    percent: String,
    colour: &'static str,
}

/// The bounds of D10; tests shrink them.
#[derive(Clone, Copy)]
pub(crate) struct Limits {
    /// How long a page waits for a scan.
    pub(crate) wait: Duration,
    /// How long a scan reads before the revision counts as too large.
    pub(crate) time: Duration,
    /// The most stream messages a scan reads before the revision counts as too large.
    pub(crate) entries: usize,
    /// How long a failed scan is not tried again.
    pub(crate) retry: Duration,
    /// The most results kept, the oldest dropped first; as many paused repositories.
    pub(crate) kept: usize,
    /// How long a repository starts no new scan after one hit a limit.
    pub(crate) pause: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            wait: Duration::from_millis(500),
            time: Duration::from_secs(20),
            entries: 200_000,
            retry: Duration::from_secs(60),
            kept: 1000,
            pause: Duration::from_secs(600),
        }
    }
}

/// A repository and the signature of one of its revisions.
type Key = (RepositoryId, Vec<u8>);

enum Entry {
    /// The revision was read whole; none when no file of it is in a counted language.
    Done(Option<Bar>),
    /// The revision is past the message cap: it is not scanned again while this is kept.
    TooLarge,
    /// A scan failed then.
    Failed(Instant),
}

#[derive(Default)]
struct State {
    results: HashMap<Key, Entry>,
    /// The keys of `results`, the oldest first.
    order: VecDeque<Key>,
    /// The running scans; each channel closes when its result is kept.
    running: HashMap<Key, watch::Receiver<()>>,
    /// The repositories that start no new scan, each until when.
    paused: HashMap<RepositoryId, Instant>,
}

impl State {
    /// Starts no new scan of `repository` for `limits.pause`.
    fn pause(&mut self, repository: RepositoryId, limits: Limits) {
        let now = Instant::now();
        self.paused.retain(|_, until| *until > now);
        if self.paused.len() >= limits.kept {
            let first = self.paused.iter().min_by_key(|(_, until)| **until).map(|(id, _)| *id);
            first.and_then(|id| self.paused.remove(&id));
        }
        self.paused.insert(repository, now + limits.pause);
    }

    fn is_paused(&self, repository: &RepositoryId) -> bool {
        self.paused.get(repository).is_some_and(|until| *until > Instant::now())
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The scans of the portal and what they found.
#[derive(Default)]
pub(crate) struct Languages {
    state: Arc<Mutex<State>>,
    pub(crate) limits: Limits,
}

impl Languages {
    /// The bar of `revision` of `repository`, waiting at most [`Limits::wait`] for it; none when there is nothing to
    /// draw: no counted file, a limit hit, failed, still running, or not scanned. `scan` reads the whole tree; it runs
    /// on after this call stops waiting. None is started when `start` is false, while the repository is paused or
    /// while [`SCANS`] others run.
    pub(crate) async fn bar<F>(
        &self,
        repository: RepositoryId,
        revision: &[u8],
        start: bool,
        scan: impl FnOnce() -> F,
    ) -> Option<Bar>
    where
        F: Future<Output = Result<Walk, LoreError>> + Send + 'static,
    {
        let key: Key = (repository, revision.to_vec());
        let mut finished = {
            let mut state = lock(&self.state);
            match state.results.get(&key) {
                Some(Entry::Done(bar)) => return bar.clone(),
                Some(Entry::TooLarge) => return None,
                Some(Entry::Failed(at)) if at.elapsed() < self.limits.retry => return None,
                Some(Entry::Failed(_)) | None => {}
            }
            match state.running.get(&key) {
                Some(running) => running.clone(),
                None if !start || state.is_paused(&repository) || state.running.len() >= SCANS => return None,
                None => {
                    let (done, running) = watch::channel(());
                    state.running.insert(key.clone(), running.clone());
                    let place = Running {
                        state: Arc::clone(&self.state),
                        key: key.clone(),
                        entry: Some(Entry::Failed(Instant::now())),
                        limits: self.limits,
                        _done: done,
                    };
                    tokio::spawn(place.run(scan()));
                    running
                }
            }
        };
        // Nothing is ever sent: the change waited for is the channel closing.
        let _closed = tokio::time::timeout(self.limits.wait, finished.changed()).await;
        match lock(&self.state).results.get(&key) {
            Some(Entry::Done(bar)) => bar.clone(),
            _ => None,
        }
    }
}

/// One running scan. Dropping it keeps the result and frees its place.
struct Running {
    state: Arc<Mutex<State>>,
    key: Key,
    /// What is kept: a failure until the scan answers (so for a panic too), none after it ran out of time.
    entry: Option<Entry>,
    limits: Limits,
    /// Closed after [`Drop::drop`] ran, which wakes the waiting pages.
    _done: watch::Sender<()>,
}

impl Running {
    async fn run(mut self, scan: impl Future<Output = Result<Walk, LoreError>>) {
        let repository = self.key.0.hex();
        self.entry = match scan.await {
            Ok(Walk::Whole(tally)) => Some(Entry::Done(tally.bar())),
            Ok(Walk::TooMany) => {
                tracing::info!("repository {repository} is too large for its languages to be counted");
                lock(&self.state).pause(self.key.0, self.limits);
                Some(Entry::TooLarge)
            }
            Ok(Walk::TooSlow) => {
                tracing::info!("the languages of repository {repository} were not counted in time");
                lock(&self.state).pause(self.key.0, self.limits);
                None
            }
            Err(error) => {
                tracing::warn!("the languages of repository {repository} could not be read: {error}");
                Some(Entry::Failed(Instant::now()))
            }
        };
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut state = lock(&self.state);
        state.running.remove(&self.key);
        let Some(entry) = self.entry.take() else {
            // A failure kept from an earlier scan of this revision gives way too.
            if state.results.remove(&self.key).is_some() {
                state.order.retain(|key| *key != self.key);
            }
            return;
        };
        if state.results.insert(self.key.clone(), entry).is_none() {
            state.order.push_back(self.key.clone());
        }
        while state.results.len() > self.limits.kept {
            let Some(oldest) = state.order.pop_front() else { break };
            state.results.remove(&oldest);
        }
    }
}

#[cfg(test)]
#[path = "languages_tests.rs"]
mod tests;
