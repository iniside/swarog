//! Build checks as the pages show them: the Checks panel of a merge request and of a revision, and what each
//! required check says of a merge. Everything comes from the structured fields review answers, never from the text of
//! its merge blockers.

use serde::Serialize;

use crate::gateway::review::RevisionStatus;
use crate::merge_request_pages::when;

/// The reporter shown for a status whose account is deleted.
const UNKNOWN_REPORTER: &str = "unknown user";

/// Where a check stands. Only [`State::Passed`] ever reads as passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Passed,
    Failed,
    Errored,
    Pending,
    /// Required, with no report for the revision.
    Missing,
    /// A state this build does not know.
    Unknown,
}

impl State {
    fn of(state: &str) -> State {
        match state {
            "success" => State::Passed,
            "failure" => State::Failed,
            "error" => State::Errored,
            "pending" => State::Pending,
            _ => State::Unknown,
        }
    }

    /// The badge tone.
    fn class(self) -> &'static str {
        match self {
            State::Passed => "ok",
            State::Failed | State::Errored => "err",
            State::Pending | State::Unknown => "warn",
            State::Missing => "",
        }
    }

    fn label(self) -> &'static str {
        match self {
            State::Passed => "Passed",
            State::Failed => "Failed",
            State::Errored => "Error",
            State::Pending => "Pending",
            State::Missing => "Missing",
            State::Unknown => "Unknown",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            State::Passed => "passed",
            State::Failed => "failed",
            State::Errored | State::Unknown => "error",
            State::Pending => "pending",
            State::Missing => "missing",
        }
    }
}

/// Each of `required` with where its report in `statuses` stands, in the order the repository lists them.
pub(crate) fn required(required: &[String], statuses: &[RevisionStatus]) -> Vec<(String, State)> {
    required
        .iter()
        .map(|context| {
            let state = statuses
                .iter()
                .find(|status| &status.context == context)
                .map_or(State::Missing, |status| State::of(&status.state));
            (context.clone(), state)
        })
        .collect()
}

/// A status URL, a link only when it is `http` or `https`.
#[derive(Serialize)]
struct Address {
    link: bool,
    href: String,
    text: String,
}

impl Address {
    fn of(url: &str) -> Option<Address> {
        if url.is_empty() {
            return None;
        }
        let rest = ["https://", "http://"]
            .iter()
            .find_map(|scheme| url.strip_prefix(scheme));
        Some(Address {
            link: rest.is_some(),
            href: url.to_string(),
            text: rest.unwrap_or(url).to_string(),
        })
    }
}

#[derive(Serialize)]
struct Row {
    class: &'static str,
    label: &'static str,
    icon: &'static str,
    context: String,
    required: bool,
    description: String,
    address: Option<Address>,
    /// Empty for a required check nothing reported.
    when: String,
    reporter: String,
}

/// What `templates/checks-panel.html` draws.
#[derive(Serialize)]
pub(crate) struct Panel {
    meta: String,
    /// What the checks were read of: `head` or `revision`.
    subject: &'static str,
    unavailable: bool,
    /// The reader may not see who reported, what was said or where: the rows hold none of it.
    public: bool,
    rows: Vec<Row>,
}

impl Panel {
    /// The panel over `statuses`, the `required_contexts` first. With `public`, a row holds only the check's name,
    /// state and time, whatever `statuses` carry.
    pub(crate) fn of(
        subject: &'static str,
        statuses: &[RevisionStatus],
        required_contexts: &[String],
        public: bool,
        now: u64,
    ) -> Panel {
        let row = |context: &str, state: State, required: bool, status: Option<&RevisionStatus>| {
            let shown = status.filter(|_| !public);
            Row {
                class: state.class(),
                label: state.label(),
                icon: state.icon(),
                context: context.to_string(),
                required,
                description: shown.map(|s| s.description.clone()).unwrap_or_default(),
                address: shown.and_then(|s| Address::of(&s.url)),
                when: status.map(|s| when(&s.updated_at, now)).unwrap_or_default(),
                reporter: shown.map_or_else(String::new, |s| {
                    if s.reporter_handle.is_empty() {
                        UNKNOWN_REPORTER.to_string()
                    } else {
                        s.reporter_handle.clone()
                    }
                }),
            }
        };
        let gate = required(required_contexts, statuses);
        let others: Vec<&RevisionStatus> = statuses
            .iter()
            .filter(|s| !required_contexts.contains(&s.context))
            .collect();
        let mut rows: Vec<Row> = gate
            .iter()
            .map(|(context, state)| {
                let status = statuses.iter().find(|s| &s.context == context);
                row(context, *state, true, status)
            })
            .collect();
        rows.extend(
            others
                .iter()
                .map(|s| row(&s.context, State::of(&s.state), false, Some(s))),
        );
        let states: Vec<State> = gate
            .iter()
            .map(|(_, state)| *state)
            .chain(others.iter().map(|s| State::of(&s.state)))
            .collect();
        Panel {
            meta: summary(&states),
            subject,
            unavailable: false,
            public,
            rows,
        }
    }

    /// The panel of a read that failed: nothing is shown as passed, or at all.
    pub(crate) fn unavailable(subject: &'static str) -> Panel {
        Panel {
            meta: "unavailable".to_string(),
            subject,
            unavailable: true,
            public: true,
            rows: Vec::new(),
        }
    }
}

/// "1 failed, 1 error, 1 passed"; only a required check can be missing.
fn summary(states: &[State]) -> String {
    let parts: Vec<String> = [
        (State::Failed, "failed"),
        (State::Errored, "error"),
        (State::Pending, "pending"),
        (State::Unknown, "unknown"),
        (State::Missing, "required missing"),
        (State::Passed, "passed"),
    ]
    .into_iter()
    .filter_map(|(state, word)| {
        let count = states.iter().filter(|s| **s == state).count();
        (count > 0).then(|| format!("{count} {word}"))
    })
    .collect();
    if parts.is_empty() {
        "none reported".to_string()
    } else {
        parts.join(", ")
    }
}
