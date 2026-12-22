//! The Settings tab's panels over a repository's `review.rules`: the Merge rules (`review.setRules`), the Required
//! checks (`review.setRequiredChecks`) and the Branch cleanup (`review.setBranchCleanup`), each form with its save.

use super::merged::{merged, merged_banner, Merged};
use super::*;

/// The Branch cleanup panel as drawn.
#[derive(Default, Serialize)]
pub(super) struct CleanupForm {
    /// The stored rule, `on` or `off`; empty when it was not read.
    meta: &'static str,
    /// The checkbox: the stored rule, or what a refused save sent.
    enabled: bool,
    /// The revision the form sends back.
    revision: i64,
    banner: Option<Banner>,
    /// The rule could not be read: there is no form.
    unreadable: bool,
}

/// What a refused save of the branch cleanup rule leaves for the panel.
pub(super) struct RefusedCleanup {
    enabled: bool,
    revision: i64,
    text: String,
    /// The rule changed since it was shown.
    conflict: bool,
}

/// The panel over the stored rule in `rules` (none: the rules were not read) and a refused save.
pub(super) fn cleanup_form(rules: Option<&RepositoryRules>, refused: Option<RefusedCleanup>) -> Option<CleanupForm> {
    let stored = match rules {
        Some(rules) => Some(rules.branch_cleanup?),
        None => None,
    };
    let mut form = CleanupForm::default();
    if let Some(stored) = stored {
        form.meta = if stored.enabled { "on" } else { "off" };
        form.enabled = stored.enabled;
        form.revision = stored.revision;
    }
    match refused {
        // Only a conflict moves the form to the stored rule; any other refusal keeps what was sent.
        Some(refused) if refused.conflict && stored.is_some() => {
            form.banner = Some(Banner::err(refused.text));
        }
        Some(refused) => {
            form.enabled = refused.enabled;
            form.revision = refused.revision;
            form.banner = Some(Banner::err(refused.text));
        }
        None if stored.is_none() => {
            form.banner = Some(Banner::err(CLEANUP_UNAVAILABLE));
            form.unreadable = true;
        }
        None => {}
    }
    Some(form)
}

pub(super) const CLEANUP_UNAVAILABLE: &str = "Branch cleanup is unavailable right now. Try again later.";

/// The Required checks panel as drawn.
#[derive(Default, Serialize)]
pub(super) struct ChecksForm {
    /// The box, one name per line: the stored list, or what a refused save sent.
    text: String,
    /// The list the box is typed over, one name per line, and its revision; the form sends both back.
    shown: String,
    revision: i64,
    /// How many checks are required now, when the list was read.
    required: Option<usize>,
    max: usize,
    /// The stored list, shown under the box after a conflict.
    stored: Option<Vec<String>>,
    /// What is wrong with a name in the box.
    error: Option<String>,
    /// The banner of a refusal that names no line.
    banner: Option<Banner>,
    /// The list could not be read: there is no form.
    unreadable: bool,
}

/// What a refused save of the required checks leaves for the panel.
#[derive(Default)]
pub(super) struct RefusedChecks {
    typed: String,
    /// The names the box was typed over; none when the form did not send a list of names.
    shown: Vec<String>,
    error: Option<String>,
    banner: Option<Banner>,
    /// The list changed since it was shown.
    conflict: bool,
    /// The revision the refused save was posted with.
    revision: i64,
}

/// Moves a save refused by a Conflict onto the `stored` list, keeping the names the user added and took out.
fn merge_checks(refused: &mut RefusedChecks, stored: &RequiredChecks) {
    let typed = check_names(&refused.typed).unwrap_or_default();
    let (shown, now) = (&refused.shown, &stored.contexts);
    let names: Vec<&str> = typed
        .iter()
        .chain(now.iter().filter(|name| !typed.contains(name)))
        .filter(|name| {
            let (typed, stored) = (typed.contains(name), now.contains(name));
            match merged(&shown.contains(name), &typed, &stored) {
                Merged::Stored => stored,
                Merged::Typed { .. } => typed,
            }
        })
        .map(String::as_str)
        .collect();
    let added = now.iter().filter(|name| !shown.contains(name));
    let removed = shown.iter().filter(|name| !now.contains(name));
    let changes: Vec<String> = added
        .map(|name| format!("{name} added"))
        .chain(removed.map(|name| format!("{name} removed")))
        .collect();
    refused.banner = Some(merged_banner(
        "the required checks",
        &changes,
        "The box",
        (names.len() > MAX_REQUIRED_CHECKS).then_some((names.len(), MAX_REQUIRED_CHECKS, "checks")),
    ));
    refused.typed = names.join("\n");
    refused.shown = now.clone();
    refused.revision = stored.revision;
}

/// The panel over the stored list in `rules` (none: the rules were not read) and a refused save.
pub(super) fn checks_form(rules: Option<&RepositoryRules>, refused: Option<RefusedChecks>) -> Option<ChecksForm> {
    const UNAVAILABLE: &str = "Required checks are unavailable right now. Try again later.";
    let stored = match rules {
        Some(rules) => Some(rules.required_checks.as_ref()?),
        None => None,
    };
    let mut form = ChecksForm {
        max: MAX_REQUIRED_CHECKS,
        ..ChecksForm::default()
    };
    if let Some(stored) = stored {
        form.text = stored.contexts.join("\n");
        form.shown = form.text.clone();
        form.revision = stored.revision;
        form.required = Some(stored.contexts.len());
    }
    match refused {
        Some(mut refused) => {
            // Any other refusal keeps the list and the revision the box was typed over.
            if let Some(stored) = stored.filter(|_| refused.conflict) {
                merge_checks(&mut refused, stored);
            }
            form.revision = refused.revision;
            form.shown = refused.shown.join("\n");
            form.text = refused.typed;
            form.error = refused.error;
            form.banner = refused.banner;
            form.stored = stored
                .filter(|_| refused.conflict)
                .map(|stored| stored.contexts.clone());
        }
        None if stored.is_none() => {
            form.banner = Some(Banner::err(UNAVAILABLE));
            form.unreadable = true;
        }
        None => {}
    }
    Some(form)
}

/// `reviewapi::MAX_REQUIRED_CHECKS`.
pub(super) const MAX_REQUIRED_CHECKS: usize = 20;

/// `reviewapi::MAX_STATUS_CONTEXT_BYTES`.
pub(super) const MAX_CHECK_NAME_BYTES: usize = 100;

/// The names of `text`, one per line, empty lines left out; else what is wrong, naming the line. Review checks the
/// rest of what makes a name.
pub(super) fn check_names(text: &str) -> Result<Vec<String>, String> {
    let mut names: Vec<String> = Vec::new();
    let mut lines = Vec::new();
    for (number, line) in (1..).zip(text.split('\n')) {
        let name = line.strip_suffix('\r').unwrap_or(line);
        if !name.is_empty() {
            lines.push((number, name));
        }
    }
    if lines.len() > MAX_REQUIRED_CHECKS {
        return Err(format!(
            "At most {MAX_REQUIRED_CHECKS} checks can be required; this list has {}.",
            lines.len()
        ));
    }
    for (number, name) in lines {
        if name.trim() != name || name.len() > MAX_CHECK_NAME_BYTES || name.chars().any(char::is_control) {
            return Err(format!(
                "Line {number}: a name has no space at either end and is 1 to {MAX_CHECK_NAME_BYTES} bytes of \
                 printable text."
            ));
        }
        if names.iter().any(|known| known == name) {
            return Err(format!("Line {number}: this name is listed twice."));
        }
        names.push(name.to_string());
    }
    Ok(names)
}

/// The Merge rules form: a checkbox is present when checked; `shown_revision` is the revision the page showed.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct RulesForm {
    csrf: Option<String>,
    review_required: Option<String>,
    override_allowed: Option<String>,
    round_limit: String,
    approvals_required: String,
    shown_revision: Option<i64>,
}

/// The Required checks form; `shown` is the list the page showed, one name per line, and `shown_revision` its revision.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct ChecksPost {
    csrf: Option<String>,
    contexts: String,
    shown: String,
    shown_revision: Option<i64>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct CleanupPost {
    csrf: Option<String>,
    /// Sent only when the box is ticked.
    enabled: Option<String>,
    shown_revision: Option<i64>,
}

/// The banner and status of a refused save of the merge rules; `None` for an error that is the error page.
pub(super) fn rules_refused(error: &OpError) -> Option<(StatusCode, Banner)> {
    Some(match error {
        OpError::Conflict(_) => (
            StatusCode::CONFLICT,
            Banner::err("The merge rules changed since you loaded this page. Reload and try again."),
        ),
        OpError::Forbidden(_) => (
            StatusCode::FORBIDDEN,
            Banner::err("Only a lorehub admin or owner may change the merge rules."),
        ),
        OpError::Invalid(reason) => (
            StatusCode::BAD_REQUEST,
            Banner::err(format!("The merge rules are refused: {reason}.")),
        ),
        _ => return None,
    })
}

/// Saves the merge rules the form chose against the revision the page showed and goes back to the Settings tab; a
/// refusal is the Settings tab again with its banner on the Merge rules panel.
pub(super) async fn set_rules(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<RulesForm>,
) -> Response {
    let (session, repository) =
        match checked_write(&portal, session, form.csrf.as_deref(), &id, "set merge rules").await {
            Ok(write) => write,
            Err(response) => return *response,
        };
    let (Some(revision), Ok(round_limit), Ok(approvals_required)) = (
        form.shown_revision,
        form.round_limit.trim().parse::<i64>(),
        form.approvals_required.trim().parse::<i64>(),
    ) else {
        tracing::warn!("set merge rules on {id} refused: the form does not carry the shown revision and two numbers");
        return StatusCode::BAD_REQUEST.into_response();
    };
    let rules = RepositoryRules {
        review_required: form.review_required.is_some(),
        round_limit,
        approvals_required,
        override_allowed: form.override_allowed.is_some(),
        revision: 0,
        required_checks: None,
        branch_cleanup: None,
        branch_approvals: None,
        path_owners: None,
    };
    let token = session.login.lock().await.access_token.clone();
    let error = match portal
        .gateway
        .review(&token)
        .set_rules(&repository.hex(), &rules, revision)
        .await
    {
        Ok(_) => return Redirect::to(&format!("/r/{}/settings", repository.hex())).into_response(),
        Err(error) => error,
    };
    let Some((status, banner)) = rules_refused(&error) else {
        return failed(&portal, Some(&session), &BrowseError::from(error)).await;
    };
    tracing::warn!("set merge rules on {id} refused: {error}");
    settings_page(
        &portal,
        &session,
        &id,
        Forms {
            rules_banner: Some(banner),
            ..Forms::default()
        },
        status,
    )
    .await
}

/// Saves the required checks the form names, one per line, against the revision of the list the page showed and goes
/// back to the Settings tab; a refusal is the Settings tab again with what was typed, a Conflict with the changes of
/// the stored list merged into it.
pub(super) async fn set_required_checks(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<ChecksPost>,
) -> Response {
    let (session, repository) =
        match checked_write(&portal, session, form.csrf.as_deref(), &id, "set required checks").await {
            Ok(write) => write,
            Err(response) => return *response,
        };
    let Some(revision) = form.shown_revision else {
        tracing::warn!("set required checks on {id} refused: the form does not carry the shown revision");
        return StatusCode::BAD_REQUEST.into_response();
    };
    let mut refused = RefusedChecks {
        typed: form.contexts.clone(),
        shown: check_names(&form.shown).unwrap_or_default(),
        revision,
        ..RefusedChecks::default()
    };
    let status = match check_names(&form.contexts) {
        Err(reason) => {
            refused.error = Some(reason);
            StatusCode::BAD_REQUEST
        }
        Ok(names) => {
            let token = session.login.lock().await.access_token.clone();
            let error = match portal
                .gateway
                .review(&token)
                .set_required_checks(&repository.hex(), &names, revision)
                .await
            {
                Ok(_) => return Redirect::to(&format!("/r/{}/settings", repository.hex())).into_response(),
                Err(error) => error,
            };
            let (status, text) = match &error {
                // Merging writes its own banner; this one stays when the stored list cannot be read.
                OpError::Conflict(_) => (
                    StatusCode::CONFLICT,
                    "Someone changed the required checks since you opened this page. Nothing was saved. The stored \
                     list cannot be read right now: try again later."
                        .to_string(),
                ),
                OpError::Forbidden(_) => (
                    StatusCode::FORBIDDEN,
                    "Only a lore admin or owner may change the required checks.".to_string(),
                ),
                OpError::Invalid(reason) => (
                    StatusCode::BAD_REQUEST,
                    format!("The required checks are refused: {reason}."),
                ),
                OpError::Unavailable(_) => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Required checks are unavailable right now. Try again later.".to_string(),
                ),
                _ => return failed(&portal, Some(&session), &BrowseError::from(error)).await,
            };
            tracing::warn!("set required checks on {id} refused: {error}");
            refused.conflict = matches!(error, OpError::Conflict(_));
            refused.banner = Some(Banner::err(text));
            status
        }
    };
    let forms = Forms {
        checks: Some(refused),
        ..Forms::default()
    };
    settings_page(&portal, &session, &id, forms, status).await
}

/// Saves the branch cleanup rule against the revision the page showed and goes back to the Settings tab; a refusal is
/// the Settings tab again with its banner, a Conflict with the stored rule in the form.
pub(super) async fn set_branch_cleanup(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<CleanupPost>,
) -> Response {
    let (session, repository) =
        match checked_write(&portal, session, form.csrf.as_deref(), &id, "set branch cleanup").await {
            Ok(write) => write,
            Err(response) => return *response,
        };
    let Some(revision) = form.shown_revision else {
        tracing::warn!("set branch cleanup on {id} refused: the form does not carry the shown revision");
        return StatusCode::BAD_REQUEST.into_response();
    };
    let enabled = form.enabled.is_some();
    let token = session.login.lock().await.access_token.clone();
    let error = match portal
        .gateway
        .review(&token)
        .set_branch_cleanup(&repository.hex(), enabled, revision)
        .await
    {
        Ok(_) => return Redirect::to(&format!("/r/{}/settings", repository.hex())).into_response(),
        Err(error) => error,
    };
    let (status, text) = match &error {
        OpError::Conflict(_) => (
            StatusCode::CONFLICT,
            "Someone changed this rule since you opened this page. Nothing was saved. The form now shows the stored \
             value: make your change again and save."
                .to_string(),
        ),
        OpError::Forbidden(_) => (
            StatusCode::FORBIDDEN,
            "Only a lore admin or owner may change this rule.".to_string(),
        ),
        OpError::Invalid(reason) => (StatusCode::BAD_REQUEST, format!("The rule is refused: {reason}.")),
        OpError::Unavailable(_) => (StatusCode::SERVICE_UNAVAILABLE, CLEANUP_UNAVAILABLE.to_string()),
        _ => return failed(&portal, Some(&session), &BrowseError::from(error)).await,
    };
    tracing::warn!("set branch cleanup on {id} refused: {error}");
    let forms = Forms {
        cleanup: Some(RefusedCleanup {
            enabled,
            revision,
            text,
            conflict: matches!(error, OpError::Conflict(_)),
        }),
        ..Forms::default()
    };
    settings_page(&portal, &session, &id, forms, status).await
}
