//! `lorehubapi::User::update_details`: a repository's description and topics, set together by a
//! caller holding `admin` or `owner` while the stored ones are still those the caller was shown.

use authzapi::Principal;
use lorehubapi::{MAX_DESCRIPTION_BYTES, MAX_TOPICS, MAX_TOPIC_BYTES};
use opsapi::Error;

use crate::members::may_manage;
use crate::service::{internal, UNKNOWN_REPOSITORY};
use crate::store::{Details, Edited};
use crate::user::{LorehubUser, MALFORMED_DESCRIPTION};

pub(crate) use lorehubapi::reasons::{DETAILS_CHANGED, MALFORMED_TOPIC, MAY_NOT_EDIT_DETAILS, TOO_MANY_TOPICS};

/// `text` with every line ending as LF. The cap counts the LF text: a browser's textarea sends a
/// stored description back with CRLF, which must not take it over.
fn description(text: &str) -> Result<String, Error> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    if text.len() > MAX_DESCRIPTION_BYTES || text.contains('\0') {
        return Err(Error::invalid(MALFORMED_DESCRIPTION));
    }
    Ok(text)
}

/// `text` as a topic is stored, in lower case.
pub(crate) fn topic(text: &str) -> Result<String, Error> {
    let allowed = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
    if text.is_empty()
        || text.len() > MAX_TOPIC_BYTES
        || !text.bytes().all(allowed)
        || text.starts_with('-')
        || text.ends_with('-')
    {
        return Err(Error::invalid(MALFORMED_TOPIC));
    }
    Ok(text.to_ascii_lowercase())
}

/// `given` as stored: each [`topic`] once, in the order given.
fn topics(given: &[String]) -> Result<Vec<String>, Error> {
    let mut topics: Vec<String> = Vec::new();
    for text in given {
        let topic = topic(text)?;
        if topics.contains(&topic) {
            continue;
        }
        if topics.len() == MAX_TOPICS {
            return Err(Error::invalid(TOO_MANY_TOPICS));
        }
        topics.push(topic);
    }
    Ok(topics)
}

/// A description and topics as the caller sends them.
pub(crate) struct Given {
    pub(crate) description: Option<String>,
    pub(crate) topics: Vec<String>,
}

impl Given {
    fn checked(self) -> Result<Given, Error> {
        Ok(Given {
            description: self.description.as_deref().map(description).transpose()?,
            topics: topics(&self.topics)?,
        })
    }

    fn details(&self) -> Details<'_> {
        Details {
            description: self.description.as_deref(),
            topics: &self.topics,
        }
    }
}

impl LorehubUser {
    pub(crate) async fn edit_details(
        &self,
        caller: Principal,
        repository: String,
        new: Given,
        shown: Given,
    ) -> Result<(), Error> {
        let (new, shown) = (new.checked()?, shown.checked()?);
        let (id, held) = self.held_by_reader(&caller, &repository).await?;
        if !may_manage(&held) {
            return Err(Error::forbidden(MAY_NOT_EDIT_DETAILS));
        }
        let edited = self.store.update_details(&id, shown.details(), new.details());
        match edited.await.map_err(internal)? {
            Edited::Now => {
                tracing::info!(repository = %repository, by = %caller.id, "lorehub: repository details set");
                Ok(())
            }
            Edited::Changed => Err(Error::conflict(DETAILS_CHANGED)),
            Edited::Gone => Err(Error::not_found(UNKNOWN_REPOSITORY)),
        }
    }
}
