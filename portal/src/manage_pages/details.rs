//! The Settings tab's Details panel: the description and topics form and its save (`lorehub.updateDetails`).

use super::*;

/// The Details form as drawn: what its fields hold and what it sends back as the values lorehub stored.
#[derive(Serialize)]
pub(super) struct DetailsForm {
    description: String,
    /// Space-separated, as typed.
    topics: String,
    /// None: lorehub stores no description, and the form sends none back.
    shown_description: Option<String>,
    shown_topics: String,
    /// The banner of a refusal that names no field.
    pub(super) banner: Option<Banner>,
    description_error: Option<String>,
    topics_error: Option<String>,
    max_description_bytes: usize,
    max_topics: usize,
    max_topic_bytes: usize,
}

impl DetailsForm {
    /// The form over the description the page shows and what lorehub stores.
    pub(super) fn stored(description: &str, (stored, topics): (Option<&str>, &[String])) -> DetailsForm {
        DetailsForm::new(
            description.to_string(),
            topics.join(" "),
            stored.map(str::to_string),
            topics.join(" "),
        )
    }

    pub(super) fn new(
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
pub(super) fn topics_of(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|topic| !topic.is_empty())
        .map(str::to_string)
        .collect()
}

/// Why `topics`, which lorehub refused as malformed, are: the first one too long or holding what a topic may not.
pub(super) fn topic_refusal(topics: &[String]) -> String {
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
pub(super) fn details_refused(error: &OpError, form: &mut DetailsForm) -> Option<StatusCode> {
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

/// The Details form: the fields, and the stored values it was drawn from (`shown_description` is not sent when
/// lorehub stored none).
#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct DetailsPost {
    csrf: Option<String>,
    description: String,
    topics: String,
    shown_description: Option<String>,
    shown_topics: String,
}

/// Saves the description and topics against the stored values the form was drawn from and goes back to the Settings
/// tab; a refusal is the Settings tab again with the values sent and its message, a Conflict with the stored ones.
pub(super) async fn set_details(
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
