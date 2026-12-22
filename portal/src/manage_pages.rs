//! The repository management routes, every one behind a signed-in session: the New repository page
//! and its create (`lorehub.create`), a repository's Settings tab with its members (`lorehub.members`,
//! `lorehub.addMember`, `lorehub.changeMember`, `lorehub.removeMember`), its description and topics
//! (`lorehub.updateDetails`), its branch protection (`lorehub.protect`),
//! its visibility (`lorehub.setVisibility`), its Issues & Docs project (`tracker.create` with the repository) and its
//! delete (`lorehub.delete`). Each
//! POST carries the session's CSRF token, checked before anything is read or called; every rule is
//! the op's, the page only renders its answer.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Extension, Form, Router};
use serde::{Deserialize, Serialize};

use crate::auth::routes::same;
use crate::browse_pages::{self, failed, page, signed_in};
use crate::gateway::review::RepositoryRules;
use crate::gateway::{Members, OpError, Visibility};
use crate::limits::{MAX_DESCRIPTION_BYTES, MAX_TOPICS, MAX_TOPIC_BYTES};
use crate::lore::browse::BrowseError;
use crate::lore::RepositoryId;
use crate::pages::RepoView;
use crate::reasons::{
    ALREADY_MEMBER, DETAILS_CHANGED, LAST_OWNER, MALFORMED_BRANCH, MALFORMED_DESCRIPTION, MALFORMED_NAME,
    MALFORMED_TOPIC, MAY_NOT_EDIT_DETAILS, MAY_NOT_REGISTER, MEMBER_CHANGED, NAME_MISMATCH, NAME_TAKEN, NO_SUCH_BRANCH,
    PUBLIC_NOT_CONFIGURED, PUBLIC_ROLE_MISSING, PUBLIC_ROLE_TOO_BROAD, ROLE_NOT_HELD, SEVERAL_BRANCHES,
    TOO_MANY_TOPICS, UNKNOWN_HANDLE, VISIBILITY_CHANGED, VISIBILITY_UNCHANGED,
};
use crate::session::Session;
use crate::tracker_pages::{banner_of, valid_project_key};
use crate::views::User;
use crate::Portal;

/// `GET`/`POST /new`, `GET /r/{id}/settings`, `POST /r/{id}/details`, `POST /r/{id}/members`, `POST
/// /r/{id}/members/change`, `POST /r/{id}/members/remove`, `POST /r/{id}/protect`, `POST
/// /r/{id}/visibility`, `POST /r/{id}/rules`, `POST /r/{id}/settings/tracker/create` and `POST /r/{id}/delete`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/new", get(new_page).post(create))
        .route("/r/{id}/settings", get(settings))
        .route("/r/{id}/details", axum::routing::post(set_details))
        .route("/r/{id}/members", axum::routing::post(add_member))
        .route("/r/{id}/members/change", axum::routing::post(change_member))
        .route("/r/{id}/members/remove", axum::routing::post(remove_member))
        .route("/r/{id}/protect", axum::routing::post(protect))
        .route("/r/{id}/visibility", axum::routing::post(set_visibility))
        .route("/r/{id}/rules", axum::routing::post(set_rules))
        .route("/r/{id}/required-checks", axum::routing::post(set_required_checks))
        .route("/r/{id}/branch-cleanup", axum::routing::post(set_branch_cleanup))
        .route("/r/{id}/settings/tracker/create", axum::routing::post(create_tracker))
        .route("/r/{id}/delete", axum::routing::post(delete))
}

/// One banner of a form: `lead`, then `name` in mono, then `tail`.
#[derive(PartialEq, Serialize)]
pub(crate) struct Banner {
    class: &'static str,
    lead: &'static str,
    name: Option<String>,
    tail: String,
}

impl Banner {
    pub(crate) fn err(text: impl Into<String>) -> Banner {
        Banner {
            class: "err",
            lead: "",
            name: None,
            tail: text.into(),
        }
    }
}

#[derive(Serialize)]
struct NewPage {
    title: &'static str,
    user: Option<User>,
    name: String,
    description: String,
    public: bool,
    banner: Option<Banner>,
}

#[derive(Serialize)]
struct SettingsPage {
    title: String,
    user: Option<User>,
    repo: RepoView,
    tab: &'static str,
    /// The caller holds `owner` there, which `lorehub.delete` needs: the danger zone is drawn.
    owns: bool,
    members: Vec<MemberRow>,
    /// The roles the caller may give, as `lorehub.members` answered them.
    grantable: Vec<String>,
    /// The banner of a refused change or remove.
    member_banner: Option<Banner>,
    /// The banner of a refused add.
    add_banner: Option<Banner>,
    /// The handle the add form was sent with.
    add_handle: String,
    /// The role the add form selects.
    add_role: String,
    /// The caller holds `set-protected` there, which `lorehub.protect` needs: the Branch protection
    /// panel is drawn.
    protects: bool,
    /// The banner of a refused protect or unprotect.
    protect_banner: Option<Banner>,
    /// The branch the protection form was sent with.
    branch: String,
    /// The caller holds `owner` there, which `lorehub.setVisibility` needs, and the page knows the
    /// visibility (`Opened::visibility_known`): the Visibility panel is drawn.
    visibility: bool,
    /// The anonymous client's list names the repository: the visibility the panel shows and its
    /// form sends as `shown_public`.
    public: bool,
    /// The banner of a refused visibility change.
    visibility_banner: Option<Banner>,
    /// The Details panel: the description and topics form.
    details: DetailsForm,
    /// The delete form's error banner.
    error: Option<String>,
    /// The name the delete form was sent with.
    confirm: String,
    /// The repository's merge rules (`review.rules`): the Merge rules panel is drawn; none while review does not answer.
    rules: Option<RepositoryRules>,
    /// `rules` are review's defaults: nothing is stored yet.
    rules_default: bool,
    /// The banner of a refused save of the merge rules.
    rules_banner: Option<Banner>,
    /// The Required checks panel; none from a gateway without checks.
    checks: Option<ChecksForm>,
    /// The Branch cleanup panel; none from a gateway without the rule.
    cleanup: Option<CleanupForm>,
    /// The repository's tracker project when one is linked and the caller reads it; none draws the create form.
    tracker: Option<TrackerPanel>,
    /// The banner of a refused create of the tracker project.
    tracker_banner: Option<Banner>,
    /// The key the create form was sent with.
    tracker_key: String,
}

/// The Branch cleanup panel as drawn.
#[derive(Default, Serialize)]
struct CleanupForm {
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
struct RefusedCleanup {
    enabled: bool,
    revision: i64,
    text: String,
    /// The rule changed since it was shown.
    conflict: bool,
}

/// The panel over the stored rule in `rules` (none: the rules were not read) and a refused save.
fn cleanup_form(rules: Option<&RepositoryRules>, refused: Option<RefusedCleanup>) -> Option<CleanupForm> {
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

const CLEANUP_UNAVAILABLE: &str = "Branch cleanup is unavailable right now. Try again later.";

/// The Required checks panel as drawn.
#[derive(Default, Serialize)]
struct ChecksForm {
    /// The box, one name per line: the stored list, or what a refused save sent.
    text: String,
    /// The revision of the stored list, which the form sends back.
    revision: i64,
    /// How many checks are required now, when the list was read.
    required: Option<usize>,
    max: usize,
    /// The stored list, shown beside what was typed after a conflict.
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
struct RefusedChecks {
    typed: String,
    error: Option<String>,
    banner: Option<Banner>,
    /// The list changed since it was shown.
    conflict: bool,
    /// The revision the refused save was posted with.
    revision: i64,
}

/// The panel over the stored list in `rules` (none: the rules were not read) and a refused save.
fn checks_form(rules: Option<&RepositoryRules>, refused: Option<RefusedChecks>) -> Option<ChecksForm> {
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
        form.revision = stored.revision;
        form.required = Some(stored.contexts.len());
    }
    match refused {
        Some(refused) => {
            // The box holds what was typed, so it keeps the revision it was typed against: only a conflict, which
            // shows the stored list, moves to the stored one.
            if !(refused.conflict && stored.is_some()) {
                form.revision = refused.revision;
            }
            form.text = refused.typed;
            form.error = refused.error;
            form.banner = refused.banner;
            form.stored = stored
                .filter(|_| refused.conflict)
                .map(|stored| stored.contexts.clone());
            if refused.conflict && stored.is_none() {
                form.banner = Some(Banner::err(
                    "Someone changed the required checks since you opened this page. Nothing was saved. The stored \
                     list cannot be read right now: try again later.",
                ));
            }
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
const MAX_REQUIRED_CHECKS: usize = 20;
/// `reviewapi::MAX_STATUS_CONTEXT_BYTES`.
const MAX_CHECK_NAME_BYTES: usize = 100;

/// The names of `text`, one per line, empty lines left out; else what is wrong, naming the line. Review checks the
/// rest of what makes a name.
fn check_names(text: &str) -> Result<Vec<String>, String> {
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

/// The Details form as drawn: what its fields hold and what it sends back as the values lorehub stored.
#[derive(Serialize)]
struct DetailsForm {
    description: String,
    /// Space-separated, as typed.
    topics: String,
    /// None: lorehub stores no description, and the form sends none back.
    shown_description: Option<String>,
    shown_topics: String,
    /// The banner of a refusal that names no field.
    banner: Option<Banner>,
    description_error: Option<String>,
    topics_error: Option<String>,
    max_description_bytes: usize,
    max_topics: usize,
    max_topic_bytes: usize,
}

impl DetailsForm {
    /// The form over the description the page shows and what lorehub stores.
    fn stored(description: &str, (stored, topics): (Option<&str>, &[String])) -> DetailsForm {
        DetailsForm::new(
            description.to_string(),
            topics.join(" "),
            stored.map(str::to_string),
            topics.join(" "),
        )
    }

    fn new(
        description: String,
        topics: String,
        shown_description: Option<String>,
        shown_topics: String,
    ) -> DetailsForm {
        DetailsForm {
            description,
            topics,
            shown_description,
            shown_topics,
            banner: None,
            description_error: None,
            topics_error: None,
            max_description_bytes: MAX_DESCRIPTION_BYTES,
            max_topics: MAX_TOPICS,
            max_topic_bytes: MAX_TOPIC_BYTES,
        }
    }
}

/// The topics a topics field names, separated by spaces or commas.
fn topics_of(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|topic| !topic.is_empty())
        .map(str::to_string)
        .collect()
}

/// Why `topics`, which lorehub refused as malformed, are: the first one too long or holding what a topic may not.
fn topic_refusal(topics: &[String]) -> String {
    let bad = topics.iter().find(|t| {
        t.len() > MAX_TOPIC_BYTES
            || !t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || t.starts_with('-')
            || t.ends_with('-')
    });
    match bad {
        Some(topic) if topic.len() > MAX_TOPIC_BYTES => format!("A topic is at most {MAX_TOPIC_BYTES} characters."),
        Some(topic) => {
            format!("\"{topic}\" is not a topic: use a-z, 0-9 and -, not starting or ending with -.")
        }
        None => "A topic is not allowed: use a-z, 0-9 and -, not starting or ending with -.".to_string(),
    }
}

/// The status of a refused save of the details, with its message put on `form`; none for an error that is the error
/// page.
fn details_refused(error: &OpError, form: &mut DetailsForm) -> Option<StatusCode> {
    Some(match error {
        OpError::Invalid(reason) if reason == MALFORMED_TOPIC => {
            form.topics_error = Some(topic_refusal(&topics_of(&form.topics)));
            StatusCode::BAD_REQUEST
        }
        OpError::Invalid(reason) if reason == TOO_MANY_TOPICS => {
            form.topics_error = Some(format!("A repository has at most {MAX_TOPICS} topics."));
            StatusCode::BAD_REQUEST
        }
        OpError::Invalid(reason) if reason == MALFORMED_DESCRIPTION => {
            form.description_error = Some(if form.description.contains('\0') {
                "The description holds a NUL character.".to_string()
            } else {
                format!("The description is over {MAX_DESCRIPTION_BYTES} bytes.")
            });
            StatusCode::BAD_REQUEST
        }
        _ => return None,
    })
}

/// The Issues & Docs panel of a repository linked to a tracker project.
#[derive(Serialize)]
struct TrackerPanel {
    key: String,
    name: String,
    public: bool,
    settings_href: String,
}

/// One member row of the Settings tab.
#[derive(Serialize)]
struct MemberRow {
    user: String,
    handle: String,
    role: String,
    /// The badge class of `role`.
    badge: &'static str,
    /// The member is the signed-in user.
    you: bool,
    /// The caller may grant `role`: only then does the row offer Change role and Remove.
    changeable: bool,
    /// The Change role choices: the grantable roles.
    choices: Vec<String>,
}

/// What the Settings tab's forms show besides the op answers: a refusal's banner and the values
/// sent.
#[derive(Default)]
struct Forms {
    member_banner: Option<Banner>,
    add_banner: Option<Banner>,
    add_handle: String,
    add_role: String,
    protect_banner: Option<Banner>,
    branch: String,
    visibility_banner: Option<Banner>,
    delete_error: Option<String>,
    confirm: String,
    /// The Details form of a refused save, holding what was sent; none draws it from the stored values.
    details: Option<DetailsForm>,
    /// The banner of a save refused because the stored values changed.
    details_changed: bool,
    rules_banner: Option<Banner>,
    checks: Option<RefusedChecks>,
    cleanup: Option<RefusedCleanup>,
    tracker_banner: Option<Banner>,
    tracker_key: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct NewForm {
    csrf: Option<String>,
    name: String,
    description: String,
    visibility: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AddMemberForm {
    csrf: Option<String>,
    handle: String,
    role: String,
}

/// The form of a member row: Change role sends `role`, Remove the same form to another action.
#[derive(Default, Deserialize)]
#[serde(default)]
struct MemberForm {
    csrf: Option<String>,
    user: String,
    role: String,
    /// The role the row showed.
    shown_role: String,
}

/// The Branch protection form: Protect sends `protected=true`, Unprotect `protected=false`.
#[derive(Default, Deserialize)]
#[serde(default)]
struct ProtectForm {
    csrf: Option<String>,
    branch: String,
    protected: Option<bool>,
}

/// The Visibility form: the visibility chosen and the one the page showed.
#[derive(Default, Deserialize)]
#[serde(default)]
struct VisibilityForm {
    csrf: Option<String>,
    /// `public` or `private`.
    visibility: String,
    shown_public: Option<bool>,
}

/// The Merge rules form: a checkbox is present when checked; `shown_revision` is the revision the page showed.
#[derive(Default, Deserialize)]
#[serde(default)]
struct RulesForm {
    csrf: Option<String>,
    review_required: Option<String>,
    override_allowed: Option<String>,
    round_limit: String,
    approvals_required: String,
    shown_revision: Option<i64>,
}

/// The Required checks form; `shown_revision` is the revision of the list the page showed.
#[derive(Default, Deserialize)]
#[serde(default)]
struct ChecksPost {
    csrf: Option<String>,
    contexts: String,
    shown_revision: Option<i64>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CleanupPost {
    csrf: Option<String>,
    /// Sent only when the box is ticked.
    enabled: Option<String>,
    shown_revision: Option<i64>,
}

/// The Issues & Docs create form: only the key; the name and visibility follow the repository.
#[derive(Default, Deserialize)]
#[serde(default)]
struct TrackerCreateForm {
    csrf: Option<String>,
    key: String,
}

/// The Details form: the fields, and the stored values it was drawn from (`shown_description` is not sent when
/// lorehub stored none).
#[derive(Default, Deserialize)]
#[serde(default)]
struct DetailsPost {
    csrf: Option<String>,
    description: String,
    topics: String,
    shown_description: Option<String>,
    shown_topics: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct DeleteForm {
    csrf: Option<String>,
    confirm_name: String,
}

/// Whether `csrf` is the session's CSRF token.
pub(crate) fn csrf_ok(session: &Session, csrf: Option<&str>) -> bool {
    csrf.is_some_and(|csrf| same(csrf, &session.csrf))
}

async fn new_page(State(portal): State<Arc<Portal>>, Extension(session): Extension<Arc<Session>>) -> Response {
    let model = NewPage {
        title: "New repository",
        user: signed_in(&portal, Some(&session)).await,
        name: String::new(),
        description: String::new(),
        public: false,
        banner: None,
    };
    page(&portal, "repo-new.html", &model)
}

/// The banner and status of a refused create; `None` for an error that is the error page.
fn create_refused(error: &OpError, name: &str) -> Option<(StatusCode, Banner)> {
    Some(match error {
        OpError::Conflict(reason) if reason == NAME_TAKEN => {
            let banner = Banner {
                class: "err",
                lead: "A repository named ",
                name: Some(name.to_string()),
                tail: " already exists.".to_string(),
            };
            (StatusCode::CONFLICT, banner)
        }
        OpError::Invalid(reason) if reason == MALFORMED_NAME => (
            StatusCode::BAD_REQUEST,
            Banner::err("Name may contain only lowercase letters, digits and dashes."),
        ),
        OpError::Invalid(reason) if reason == MALFORMED_DESCRIPTION => {
            (StatusCode::BAD_REQUEST, Banner::err(MALFORMED_DESCRIPTION))
        }
        OpError::Invalid(reason) if reason == PUBLIC_NOT_CONFIGURED => (
            StatusCode::BAD_REQUEST,
            Banner::err("Public repositories are not available on this server."),
        ),
        OpError::Forbidden(reason) if reason == MAY_NOT_REGISTER => (
            StatusCode::FORBIDDEN,
            Banner::err("You are not allowed to create repositories."),
        ),
        OpError::Unavailable(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Banner::err("Repository creation is unavailable right now. Try again later."),
        ),
        OpError::Conflict(_)
        | OpError::Invalid(_)
        | OpError::Forbidden(_)
        | OpError::Unauthorized
        | OpError::NotFound
        | OpError::Failed(_) => return None,
    })
}

/// Creates the repository the form names and goes to it; a refusal is the form again with its
/// banner and the values sent. A repository created but left private against the request, or
/// whose visibility is unknown, is the form with the warning naming it.
async fn create(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Form(form): Form<NewForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("create refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let public = form.visibility == "public";
    let token = session.login.lock().await.access_token.clone();
    let (status, banner) = match portal
        .gateway
        .create(&token, &form.name, &form.description, public)
        .await
    {
        Ok(created) if RepositoryId::parse(&created.id).is_none() => {
            let error = BrowseError::Failed(format!("lorehub.create answered the id {:?}", created.id));
            return failed(&portal, Some(&session), &error).await;
        }
        Ok(created) if !public || created.visibility == Visibility::Public => {
            return Redirect::to(&format!("/r/{}", created.id)).into_response();
        }
        Ok(created) => {
            tracing::warn!(
                "repository {} was created but not public: {:?}",
                created.id,
                created.visibility
            );
            let tail = match created.visibility {
                Visibility::Unknown => " was created but its visibility is unknown. Check it in its Settings.",
                _ => " was created but could not be made public. It stays private. Change it in its Settings.",
            };
            let banner = Banner {
                class: "warn",
                lead: "Repository ",
                name: Some(created.name),
                tail: tail.to_string(),
            };
            (StatusCode::OK, banner)
        }
        Err(error) => match create_refused(&error, &form.name) {
            Some(refused) => {
                tracing::warn!("create refused: {error}");
                refused
            }
            None => return failed(&portal, Some(&session), &BrowseError::from(error)).await,
        },
    };
    let model = NewPage {
        title: "New repository",
        user: signed_in(&portal, Some(&session)).await,
        name: form.name,
        description: form.description,
        public,
        banner: Some(banner),
    };
    let mut response = page(&portal, "repo-new.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

/// The badge class of a member's `role`.
fn badge(role: &str) -> &'static str {
    match role {
        "viewer" | "developer" => "plain",
        "lead" => "accent",
        _ => "ok",
    }
}

/// The member rows of `members` for the user whose user id is `user_id`; "you" compares the
/// member's user id with it, never the handle.
fn member_rows(members: &Members, user_id: &str) -> Vec<MemberRow> {
    members
        .members
        .iter()
        .map(|member| MemberRow {
            user: member.user.clone(),
            handle: member.handle.clone(),
            role: member.role.clone(),
            badge: badge(&member.role),
            you: member.user == user_id,
            changeable: members.grantable.contains(&member.role),
            choices: members.grantable.clone(),
        })
        .collect()
}

/// The Settings tab of `id` with its members and `forms`, answered with `status`; a caller
/// without `admin` or `owner` there finds no such page.
async fn settings_page(portal: &Portal, session: &Session, id: &str, forms: Forms, status: StatusCode) -> Response {
    let opened = match browse_pages::open(portal, Some(session), id).await {
        Ok(opened) => opened,
        Err(error) => return failed(portal, Some(session), &error).await,
    };
    if !opened.manages() {
        tracing::warn!("the Settings tab of {id} refused: the caller holds neither admin nor owner there");
        return failed(portal, Some(session), &BrowseError::NotFound).await;
    }
    let Some(repository) = RepositoryId::parse(id) else {
        return failed(portal, Some(session), &BrowseError::NotFound).await;
    };
    let token = session.login.lock().await.access_token.clone();
    let members = match portal.gateway.members(&token, &repository).await {
        Ok(members) => members,
        Err(error) => return failed(portal, Some(session), &BrowseError::from(error)).await,
    };
    // The role the add form selects: the one it was sent with, else developer when grantable.
    let add_role = if !forms.add_role.is_empty() {
        forms.add_role
    } else if members.grantable.iter().any(|role| role == "developer") {
        "developer".to_string()
    } else {
        members.grantable.first().cloned().unwrap_or_default()
    };
    // A review that does not answer leaves the Merge rules panel out; the rest of the tab is not review's.
    let rules = match portal.gateway.review(&token).rules(&repository.hex()).await {
        Ok(rules) => Some(rules),
        Err(error) => {
            tracing::warn!("the merge rules of {id} are not shown: {error}");
            None
        }
    };
    let repo = opened.view(portal);
    let tracker = opened.project.as_ref().map(|project| TrackerPanel {
        key: project.key.clone(),
        name: project.name.clone(),
        public: project.public,
        settings_href: repo.tracker_settings_href(),
    });
    let owns = opened.owns();
    let protects = opened.protects();
    let public = opened.public();
    let mut details = forms
        .details
        .unwrap_or_else(|| DetailsForm::stored(opened.description(), opened.stored_details()));
    if forms.details_changed {
        details.banner = Some(Banner::err(
            "Someone changed these details since you opened this page. Nothing was saved. The form now shows the \
             stored values: make your change again and save.",
        ));
    }
    let model = SettingsPage {
        title: format!("{} settings", repo.name),
        user: signed_in(portal, Some(session)).await,
        repo,
        tab: "settings",
        owns,
        members: member_rows(&members, &session.user_id),
        grantable: members.grantable,
        member_banner: forms.member_banner,
        add_banner: forms.add_banner,
        add_handle: forms.add_handle,
        add_role,
        protects,
        protect_banner: forms.protect_banner,
        branch: forms.branch,
        // A visibility the page does not know is not drawn: a public repository shown private
        // would refuse both changes.
        visibility: owns && opened.visibility_known(),
        public,
        visibility_banner: forms.visibility_banner,
        details,
        error: forms.delete_error,
        confirm: forms.confirm,
        rules_default: rules.as_ref().is_some_and(|rules| rules.revision == 0),
        checks: checks_form(rules.as_ref(), forms.checks),
        cleanup: cleanup_form(rules.as_ref(), forms.cleanup),
        rules,
        rules_banner: forms.rules_banner,
        tracker,
        tracker_banner: forms.tracker_banner,
        tracker_key: forms.tracker_key,
    };
    let mut response = page(portal, "repo-settings.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

async fn settings(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
) -> Response {
    settings_page(&portal, &session, &id, Forms::default(), StatusCode::OK).await
}

/// Saves the description and topics against the stored values the form was drawn from and goes back to the Settings
/// tab; a refusal is the Settings tab again with the values sent and its message, a Conflict with the stored ones.
async fn set_details(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<DetailsPost>,
) -> Response {
    let (session, repository) = match checked_write(&portal, session, form.csrf.as_deref(), &id, "set details").await {
        Ok(write) => write,
        Err(response) => return *response,
    };
    let token = session.login.lock().await.access_token.clone();
    let saved = portal
        .gateway
        .update_details(
            &token,
            &repository,
            &form.description,
            &topics_of(&form.topics),
            form.shown_description.as_deref(),
            &topics_of(&form.shown_topics),
        )
        .await;
    let error = match saved {
        Ok(()) => return Redirect::to(&format!("/r/{}/settings", repository.hex())).into_response(),
        Err(error) => error,
    };
    let mut forms = Forms::default();
    let status = if matches!(&error, OpError::Conflict(reason) if reason == DETAILS_CHANGED) {
        forms.details_changed = true;
        StatusCode::CONFLICT
    } else if matches!(&error, OpError::Forbidden(reason) if reason == MAY_NOT_EDIT_DETAILS) {
        // The role was lost since the form was drawn: the tab answers for the role the caller holds now.
        StatusCode::FORBIDDEN
    } else {
        let mut details = DetailsForm::new(form.description, form.topics, form.shown_description, form.shown_topics);
        let Some(status) = details_refused(&error, &mut details) else {
            return failed(&portal, Some(&session), &BrowseError::from(error)).await;
        };
        forms.details = Some(details);
        status
    };
    tracing::warn!("set details on {id} refused: {error}");
    settings_page(&portal, &session, &id, forms, status).await
}

/// The banner refusing to give `role`.
fn may_not_grant(role: &str) -> Banner {
    Banner {
        class: "err",
        lead: "You may not grant ",
        name: Some(role.to_string()),
        tail: ": it holds actions you do not hold.".to_string(),
    }
}

/// The banner and status of a refused add; `None` for an error that is the error page.
fn add_refused(error: &OpError, handle: &str, role: &str) -> Option<(StatusCode, Banner)> {
    Some(match error {
        OpError::Invalid(reason) if reason == UNKNOWN_HANDLE => {
            let banner = Banner {
                class: "err",
                lead: "No account has the handle ",
                name: Some(handle.to_string()),
                tail: ".".to_string(),
            };
            (StatusCode::BAD_REQUEST, banner)
        }
        OpError::Conflict(reason) if reason == ALREADY_MEMBER => {
            let banner = Banner {
                class: "err",
                lead: "",
                name: Some(handle.to_string()),
                tail: " is already a member of this repository.".to_string(),
            };
            (StatusCode::CONFLICT, banner)
        }
        OpError::Forbidden(reason) if reason == ROLE_NOT_HELD => (StatusCode::FORBIDDEN, may_not_grant(role)),
        _ => return None,
    })
}

/// The banner and status of a refused change (`role` is the role asked for) or remove (`None`);
/// `None` for an error that is the error page.
fn member_refused(error: &OpError, role: Option<&str>) -> Option<(StatusCode, Banner)> {
    Some(match (error, role) {
        (OpError::Forbidden(reason), Some(role)) if reason == ROLE_NOT_HELD => {
            (StatusCode::FORBIDDEN, may_not_grant(role))
        }
        (OpError::Conflict(reason), _) if reason == LAST_OWNER => (
            StatusCode::CONFLICT,
            Banner::err("The last holder of owner cannot be removed or demoted."),
        ),
        (OpError::Conflict(reason), _) if reason == MEMBER_CHANGED => (
            StatusCode::CONFLICT,
            Banner::err("The member's role changed since you loaded this page. Reload and try again."),
        ),
        _ => return None,
    })
}

/// The session of a Settings tab write and the repository its URL names; `Err` is the answer:
/// a CSRF refusal or not found.
async fn checked_write(
    portal: &Portal,
    session: Arc<Session>,
    csrf: Option<&str>,
    id: &str,
    what: &str,
) -> Result<(Arc<Session>, RepositoryId), Box<Response>> {
    if !csrf_ok(&session, csrf) {
        tracing::warn!("{what} refused: the form does not carry the session's CSRF token");
        return Err(Box::new(StatusCode::FORBIDDEN.into_response()));
    }
    let Some(repository) = RepositoryId::parse(id) else {
        tracing::warn!("the repository id {id:?} in the URL is not a repository id");
        return Err(Box::new(failed(portal, Some(&session), &BrowseError::NotFound).await));
    };
    Ok((session, repository))
}

/// Gives the handle the form names the role it chose and goes back to the Settings tab; a refusal
/// is the Settings tab again with its banner on the add form and the values sent.
async fn add_member(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<AddMemberForm>,
) -> Response {
    let (session, repository) = match checked_write(&portal, session, form.csrf.as_deref(), &id, "add member").await {
        Ok(write) => write,
        Err(response) => return *response,
    };
    let token = session.login.lock().await.access_token.clone();
    let error = match portal
        .gateway
        .add_member(&token, &repository, &form.handle, &form.role)
        .await
    {
        Ok(()) => return Redirect::to(&format!("/r/{}/settings", repository.hex())).into_response(),
        Err(error) => error,
    };
    let Some((status, banner)) = add_refused(&error, &form.handle, &form.role) else {
        return failed(&portal, Some(&session), &BrowseError::from(error)).await;
    };
    tracing::warn!("add member on {id} refused: {error}");
    let forms = Forms {
        add_banner: Some(banner),
        add_handle: form.handle,
        add_role: form.role,
        ..Forms::default()
    };
    settings_page(&portal, &session, &id, forms, status).await
}

/// Changes the row's member from the role the row showed to the one chosen and goes back to the
/// Settings tab; a refusal is the Settings tab again with its banner on the members.
async fn change_member(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<MemberForm>,
) -> Response {
    let (session, repository) = match checked_write(&portal, session, form.csrf.as_deref(), &id, "change member").await
    {
        Ok(write) => write,
        Err(response) => return *response,
    };
    let token = session.login.lock().await.access_token.clone();
    let changed = portal
        .gateway
        .change_member(&token, &repository, &form.user, &form.role, &form.shown_role)
        .await;
    member_answered(&portal, &session, &id, &repository, changed, Some(&form.role)).await
}

/// Takes the role the row showed away from its member and goes back to the Settings tab; a refusal
/// is the Settings tab again with its banner on the members.
async fn remove_member(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<MemberForm>,
) -> Response {
    let (session, repository) = match checked_write(&portal, session, form.csrf.as_deref(), &id, "remove member").await
    {
        Ok(write) => write,
        Err(response) => return *response,
    };
    let token = session.login.lock().await.access_token.clone();
    let removed = portal
        .gateway
        .remove_member(&token, &repository, &form.user, &form.shown_role)
        .await;
    member_answered(&portal, &session, &id, &repository, removed, None).await
}

/// The answer of a change (`role` is the role asked for) or a remove (`None`) that `answered`.
async fn member_answered(
    portal: &Portal,
    session: &Session,
    id: &str,
    repository: &RepositoryId,
    answered: Result<(), OpError>,
    role: Option<&str>,
) -> Response {
    let error = match answered {
        Ok(()) => return Redirect::to(&format!("/r/{}/settings", repository.hex())).into_response(),
        Err(error) => error,
    };
    let Some((status, banner)) = member_refused(&error, role) else {
        return failed(portal, Some(session), &BrowseError::from(error)).await;
    };
    tracing::warn!("a member write on {id} refused: {error}");
    settings_page(
        portal,
        session,
        id,
        Forms {
            member_banner: Some(banner),
            ..Forms::default()
        },
        status,
    )
    .await
}

/// The banner and status of a refused protect or unprotect of `branch`; `None` for an error that
/// is the error page.
fn protect_refused(error: &OpError, branch: &str) -> Option<(StatusCode, Banner)> {
    let named = |lead: &'static str| Banner {
        class: "err",
        lead,
        name: Some(branch.to_string()),
        tail: ".".to_string(),
    };
    Some(match error {
        OpError::Invalid(reason) if reason == NO_SUCH_BRANCH => {
            (StatusCode::BAD_REQUEST, named("No branch of this repository is named "))
        }
        OpError::Invalid(reason) if reason == SEVERAL_BRANCHES => (
            StatusCode::BAD_REQUEST,
            named("Several branches of this repository are named "),
        ),
        OpError::Invalid(reason) if reason == MALFORMED_BRANCH => {
            (StatusCode::BAD_REQUEST, Banner::err("Type a branch name."))
        }
        // Without a loreserver lorehub answers every protect Unavailable.
        OpError::Unavailable(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Banner::err("Protection is unavailable right now. Try again later."),
        ),
        _ => return None,
    })
}

/// Protects or unprotects the branch the form names and goes back to the Settings tab; a refusal
/// is the Settings tab again with its banner on the Branch protection panel and the name sent.
async fn protect(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<ProtectForm>,
) -> Response {
    let (session, repository) = match checked_write(&portal, session, form.csrf.as_deref(), &id, "protect").await {
        Ok(write) => write,
        Err(response) => return *response,
    };
    let Some(protected) = form.protected else {
        tracing::warn!("protect on {id} refused: the form names neither Protect nor Unprotect");
        return StatusCode::BAD_REQUEST.into_response();
    };
    let token = session.login.lock().await.access_token.clone();
    let error = match portal
        .gateway
        .protect(&token, &repository, &form.branch, protected)
        .await
    {
        Ok(()) => return Redirect::to(&format!("/r/{}/settings", repository.hex())).into_response(),
        Err(error) => error,
    };
    let Some((status, banner)) = protect_refused(&error, &form.branch) else {
        return failed(&portal, Some(&session), &BrowseError::from(error)).await;
    };
    tracing::warn!("protect on {id} refused: {error}");
    let forms = Forms {
        protect_banner: Some(banner),
        branch: form.branch,
        ..Forms::default()
    };
    settings_page(&portal, &session, &id, forms, status).await
}

/// The banner and status of a refused visibility change; `None` for an error that is the error
/// page.
fn visibility_refused(error: &OpError) -> Option<(StatusCode, Banner)> {
    Some(match error {
        OpError::Conflict(reason) if reason == VISIBILITY_CHANGED => (
            StatusCode::CONFLICT,
            Banner::err("The visibility changed since you loaded this page. Reload and try again."),
        ),
        OpError::Invalid(reason) if reason == VISIBILITY_UNCHANGED => (
            StatusCode::BAD_REQUEST,
            Banner::err("Choose the other visibility to change it."),
        ),
        OpError::Invalid(reason) if reason == PUBLIC_ROLE_MISSING || reason == PUBLIC_ROLE_TOO_BROAD => (
            StatusCode::BAD_REQUEST,
            Banner::err(
                "Making a repository public is refused right now: an operator must fix lorehub's public-viewer role.",
            ),
        ),
        OpError::Invalid(reason) if reason == PUBLIC_NOT_CONFIGURED => (
            StatusCode::BAD_REQUEST,
            Banner::err("Public repositories are not available on this server."),
        ),
        _ => return None,
    })
}

/// Sets the visibility chosen against the one the page showed and goes back to the Settings tab; a
/// refusal is the Settings tab again with its banner on the Visibility panel.
async fn set_visibility(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<VisibilityForm>,
) -> Response {
    let (session, repository) = match checked_write(&portal, session, form.csrf.as_deref(), &id, "set visibility").await
    {
        Ok(write) => write,
        Err(response) => return *response,
    };
    let public = match form.visibility.as_str() {
        "public" => true,
        "private" => false,
        _ => {
            tracing::warn!("set visibility on {id} refused: the form chose no visibility");
            return StatusCode::BAD_REQUEST.into_response();
        }
    };
    let Some(shown_public) = form.shown_public else {
        tracing::warn!("set visibility on {id} refused: the form names no shown visibility");
        return StatusCode::BAD_REQUEST.into_response();
    };
    let token = session.login.lock().await.access_token.clone();
    let error = match portal
        .gateway
        .set_visibility(&token, &repository, public, shown_public)
        .await
    {
        Ok(()) => return Redirect::to(&format!("/r/{}/settings", repository.hex())).into_response(),
        Err(error) => error,
    };
    let Some((status, banner)) = visibility_refused(&error) else {
        return failed(&portal, Some(&session), &BrowseError::from(error)).await;
    };
    tracing::warn!("set visibility on {id} refused: {error}");
    settings_page(
        &portal,
        &session,
        &id,
        Forms {
            visibility_banner: Some(banner),
            ..Forms::default()
        },
        status,
    )
    .await
}

/// The banner and status of a refused save of the merge rules; `None` for an error that is the error page.
fn rules_refused(error: &OpError) -> Option<(StatusCode, Banner)> {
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
async fn set_rules(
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
/// back to the Settings tab; a refusal is the Settings tab again with what was typed, a Conflict with the stored list
/// beside it.
async fn set_required_checks(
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
                OpError::Conflict(_) => (
                    StatusCode::CONFLICT,
                    "Someone changed the required checks since you opened this page. Nothing was saved. What you \
                     typed is still in the box, the stored list is under it: make your change again and save."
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
async fn set_branch_cleanup(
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

/// Creates the repository's tracker project with the key the form names, the repository's name, and its visibility
/// when known, else private (decision 2 of the tracker-repo-project plan), then goes to its Issues; a refusal is the
/// Settings tab again with its banner on the Issues & Docs panel and the key sent.
async fn create_tracker(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<TrackerCreateForm>,
) -> Response {
    let (session, repository) =
        match checked_write(&portal, session, form.csrf.as_deref(), &id, "create tracker project").await {
            Ok(write) => write,
            Err(response) => return *response,
        };
    let opened = match browse_pages::open(&portal, Some(&session), &id).await {
        Ok(opened) => opened,
        Err(error) => return failed(&portal, Some(&session), &error).await,
    };
    if !opened.manages() {
        tracing::warn!("create tracker project on {id} refused: the caller holds neither admin nor owner there");
        return failed(&portal, Some(&session), &BrowseError::NotFound).await;
    }
    let name = opened.view(&portal).name;
    let public = opened.visibility_known() && opened.public();
    let token = session.login.lock().await.access_token.clone();
    let key = form.key.trim();
    let created = portal
        .gateway
        .tracker(Some(&token))
        .create_project(key, &name, "", public, &repository.hex())
        .await;
    let error = match created {
        Ok(created) if valid_project_key(&created.key) => {
            return Redirect::to(&format!("/r/{}/issues", repository.hex())).into_response();
        }
        Ok(created) => {
            let error = BrowseError::Failed(format!("tracker.create answered invalid key {:?}", created.key));
            return failed(&portal, Some(&session), &error).await;
        }
        Err(error) => error,
    };
    let Some((status, banner)) = banner_of(
        &error,
        "Creating the project is unavailable right now. Try again later.",
    ) else {
        return failed(&portal, Some(&session), &BrowseError::from(error)).await;
    };
    tracing::warn!("create tracker project on {id} refused: {error}");
    let forms = Forms {
        tracker_banner: Some(banner),
        tracker_key: form.key,
        ..Forms::default()
    };
    settings_page(&portal, &session, &id, forms, status).await
}

/// Deletes repository `id` when the typed name is its name and goes back to the list; a refusal
/// is the Settings tab again with its banner.
async fn delete(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<DeleteForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("delete refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(repository) = RepositoryId::parse(&id) else {
        tracing::warn!("the repository id {id:?} in the URL is not a repository id");
        return failed(&portal, Some(&session), &BrowseError::NotFound).await;
    };
    let token = session.login.lock().await.access_token.clone();
    let (status, error) = match portal.gateway.delete(&token, &repository, &form.confirm_name).await {
        Ok(()) => return Redirect::to("/repositories").into_response(),
        Err(OpError::Invalid(reason)) if reason == NAME_MISMATCH || reason == MALFORMED_NAME => (
            StatusCode::BAD_REQUEST,
            "Type the repository name exactly to delete it.".to_string(),
        ),
        Err(OpError::Conflict(reason)) => (StatusCode::CONFLICT, reason),
        Err(error) => return failed(&portal, Some(&session), &BrowseError::from(error)).await,
    };
    tracing::warn!("delete of {id} refused: {error}");
    let forms = Forms {
        delete_error: Some(error),
        confirm: form.confirm_name,
        ..Forms::default()
    };
    settings_page(&portal, &session, &id, forms, status).await
}

#[cfg(test)]
#[path = "manage_pages_tests.rs"]
mod tests;
#[cfg(test)]
#[path = "manage_tracker_tests.rs"]
mod tracker_tests;
#[cfg(test)]
#[path = "webhooks_pages_tests.rs"]
mod webhooks_tests;
