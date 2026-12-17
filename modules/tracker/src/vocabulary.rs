//! The vocabulary read of `trackerapi::User`: every type, flag and priority, archived ones
//! included, for any signed-in caller. The writes are the operator's, in the admin portal.

use opsapi::Error;
use trackerapi::{Vocabulary, VocabularyValue};

use crate::service::{internal, Projects};
use crate::vocabulary_store::{self, Kind, ValueRow};

fn value(row: ValueRow) -> VocabularyValue {
    VocabularyValue {
        name: row.name,
        description: row.description,
        position: row.position,
        archived: row.archived,
    }
}

impl Projects {
    /// One statement per kind, so the lists are not one snapshot: an edit between them
    /// shows in the later lists only.
    pub(crate) async fn vocabulary_read(&self) -> Result<Vocabulary, Error> {
        let read = |kind| async move {
            let rows = vocabulary_store::values(&self.pipe, kind).await.map_err(internal)?;
            Ok::<_, Error>(rows.into_iter().map(value).collect::<Vec<_>>())
        };
        let read_doc_types = async {
            let rows = vocabulary_store::doc_types(&self.pipe).await.map_err(internal)?;
            Ok::<_, Error>(rows.into_iter().map(value).collect::<Vec<_>>())
        };
        let (types, flags, priorities, doc_types) =
            tokio::try_join!(read(Kind::Type), read(Kind::Flag), read(Kind::Priority), read_doc_types)?;
        Ok(Vocabulary {
            types,
            flags,
            priorities,
            doc_types,
        })
    }
}
