//! Sends the ERP's media lists to the store: apart from the catalogue, under a claim and a time
//! budget of its own, and only a list that differs from the one the store last took.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use opsapi::{Error, Status};
use sha2::{Digest, Sha256};
use storeapi::{
    MediaDecl, MediaListOutcome, MediaType, MAX_MEDIA_ALT_BYTES, MAX_MODEL_BYTES, MAX_PRODUCT_IMAGES,
    MAX_PRODUCT_MODELS,
};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::adapter::ErpMedia;
use crate::projection::SOURCE;
use crate::service::{internal, Service};
use crate::sync::{erp_error, Lease, SYNC_LEASE, SYNC_TICK};
use crate::worker::CALL_TIMEOUT;

/// The row of `erp.sync_state` that holds the media pass's claim and last error.
pub(crate) const MEDIA_CLAIM: &str = "erp-media";

/// The place of a product no pass has tried, before every other.
const NEVER_TRIED: usize = 0;

/// A pass starts no further product after this long; the rest wait for the next tick.
pub(crate) const MEDIA_BUDGET: Duration = Duration::from_secs(60);

// One product may still be sent whole after the budget: two replaces and two calls per file.
const _: () = assert!(
    MEDIA_BUDGET.as_secs() + CALL_TIMEOUT.as_secs() * (2 + 2 * (MAX_PRODUCT_IMAGES + MAX_PRODUCT_MODELS) as u64)
        < SYNC_LEASE.as_secs()
);

const SYNCED_SQL: &str = "SELECT external_ref FROM erp.synced_products WHERE retired_at IS NULL";

const SENT_SQL: &str = "\
SELECT external_ref, fingerprint FROM erp.media_sent WHERE source = $1 ORDER BY tried_at, external_ref";

// The fingerprint is cleared before the send: a call whose answer is lost may still land.
const TRYING_SQL: &str = "\
INSERT INTO erp.media_sent (source, external_ref) VALUES ($1, $2) \
ON CONFLICT (source, external_ref) DO UPDATE SET fingerprint = NULL, tried_at = now()";

const SENT_DONE_SQL: &str = "UPDATE erp.media_sent SET fingerprint = $3 WHERE source = $1 AND external_ref = $2";

const FILES_SQL: &str = "SELECT key, sha256, kind FROM erp.media_files WHERE source = $1 AND key = ANY($2::text[])";

const KEEP_FILE_SQL: &str = "\
INSERT INTO erp.media_files (source, key, sha256, kind, refused) VALUES ($1, $2, $3, $4, $5) \
ON CONFLICT (source, key) DO UPDATE SET sha256 = EXCLUDED.sha256, kind = EXCLUDED.kind, refused = EXCLUDED.refused";

const FORGET_FILES_SQL: &str = "DELETE FROM erp.media_files WHERE source = $1 AND NOT (key = ANY($2::text[]))";

const MARK_DUE_SQL: &str = "UPDATE erp.sync_state SET due = true WHERE source = $1";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MediaReport {
    /// Products whose list the store took.
    pub(crate) sent: usize,
    /// Files whose bytes were sent.
    pub(crate) uploaded: usize,
    /// What failed first; the other products are sent all the same.
    pub(crate) error: Option<String>,
}

/// A file as the store knows it; `None` for one it refused, which is left out of every list until
/// the ERP gives it another key.
#[derive(Clone)]
struct Stored {
    sha256: String,
    model: bool,
}

type Files = HashMap<String, Option<Stored>>;

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn fingerprint(list: &[ErpMedia]) -> Result<String, Error> {
    let parts: Vec<_> = list.iter().map(|m| (&m.key, &m.alt.pl, &m.alt.en)).collect();
    Ok(sha256_hex(&serde_json::to_vec(&parts).map_err(internal)?))
}

/// The list the store takes: each stored file once, within its limits.
fn declarations(list: &[ErpMedia], files: &Files) -> Vec<MediaDecl> {
    let mut seen = HashSet::new();
    let (mut images, mut models) = (0, 0);
    let mut notes = Vec::new();
    let decls = list
        .iter()
        .filter_map(|m| {
            let file = files.get(&m.key)?.as_ref()?;
            if !seen.insert(file.sha256.clone()) {
                return None;
            }
            let (count, cap) = match file.model {
                true => (&mut models, MAX_PRODUCT_MODELS),
                false => (&mut images, MAX_PRODUCT_IMAGES),
            };
            if *count == cap {
                return None;
            }
            *count += 1;
            Some(MediaDecl {
                sha256: file.sha256.clone(),
                alt: crate::feed::line(&m.alt, MAX_MEDIA_ALT_BYTES, "alt text", &mut notes),
            })
        })
        .collect();
    if !notes.is_empty() {
        tracing::debug!(?notes, "erp: alt texts fitted to the store's limits");
    }
    decls
}

impl Service {
    /// One media pass when it is due and no other holds its claim; `None` otherwise.
    pub(crate) async fn run_media(&self) -> Result<Option<MediaReport>, Error> {
        self.run_media_within(MEDIA_BUDGET).await
    }

    pub(crate) async fn run_media_within(&self, budget: Duration) -> Result<Option<MediaReport>, Error> {
        let Some(lease) = self.claim(MEDIA_CLAIM, Instant::now()).await? else {
            return Ok(None);
        };
        let result = self.media_pass(&lease, budget).await;
        let error = match &result {
            Ok(report) => report.error.clone(),
            Err(e) => Some(e.msg.clone()),
        };
        self.release(MEDIA_CLAIM, &lease, error).await?;
        result.map(Some)
    }

    pub(crate) async fn mark_media_due(&self) -> Result<(), Error> {
        sqlx::query(MARK_DUE_SQL)
            .bind(MEDIA_CLAIM)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }

    async fn media_pass(&self, lease: &Lease, budget: Duration) -> Result<MediaReport, Error> {
        let lists = lease
            .call("list media", async {
                self.adapter().product_media().await.map_err(erp_error)
            })
            .await?;
        let keys: Vec<&str> = lists.values().flatten().map(|m| m.key.as_str()).collect();
        sqlx::query(FORGET_FILES_SQL)
            .bind(SOURCE)
            .bind(&keys)
            .execute(&self.pool)
            .await
            .map_err(internal)?;

        let mut report = MediaReport::default();
        for (place, external_ref, list) in self.changed_lists(&lists).await? {
            if lease.elapsed() >= budget {
                // A pass that sent nothing and has only failed products left would repeat every
                // tick: they wait for the next sync.
                if report.sent > 0 || place == NEVER_TRIED {
                    self.mark_media_due().await?;
                }
                break;
            }
            match self.send_media(lease, &external_ref, list, &mut report).await {
                Ok(()) => report.sent += 1,
                // An older store answers this for a method it does not have, too.
                Err(e) if e.status == Status::NotFound => {
                    tracing::debug!(%external_ref, "erp: the store takes no media for this product yet");
                }
                Err(e) => {
                    tracing::warn!(%external_ref, error = %e.msg, "erp: sending a product's media failed");
                    report.error.get_or_insert_with(|| format!("{external_ref}: {}", e.msg));
                }
            }
            if lease.timed_out() {
                break;
            }
        }
        Ok(report)
    }

    /// The synced products whose list the store has not taken: the never tried first, then the one
    /// tried longest ago, so a failing product holds up no other. Each comes with its place there.
    async fn changed_lists<'a>(
        &self,
        lists: &'a BTreeMap<String, Vec<ErpMedia>>,
    ) -> Result<Vec<(usize, String, &'a [ErpMedia])>, Error> {
        let synced: Vec<String> = sqlx::query_scalar(SYNCED_SQL)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let synced: HashSet<String> = synced.into_iter().collect();
        let sent: Vec<(String, Option<String>)> = sqlx::query_as(SENT_SQL)
            .bind(SOURCE)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let tried: HashMap<&str, (usize, Option<&str>)> = sent
            .iter()
            .enumerate()
            .map(|(place, (r, f))| (r.as_str(), (place + 1, f.as_deref())))
            .collect();
        let mut changed = Vec::new();
        for (external_ref, list) in lists.iter().filter(|(r, _)| synced.contains(*r)) {
            let place = match tried.get(external_ref.as_str()) {
                // A product that never had media has nothing to clear.
                None if list.is_empty() => continue,
                None => NEVER_TRIED,
                Some((_, Some(taken))) if *taken == fingerprint(list)? => continue,
                Some((place, _)) => *place,
            };
            changed.push((place, external_ref.clone(), list.as_slice()));
        }
        changed.sort_by_key(|(place, ..)| *place);
        Ok(changed)
    }

    async fn send_media(
        &self,
        lease: &Lease,
        external_ref: &str,
        list: &[ErpMedia],
        report: &mut MediaReport,
    ) -> Result<(), Error> {
        sqlx::query(TRYING_SQL)
            .bind(SOURCE)
            .bind(external_ref)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        let keys: Vec<&str> = list.iter().map(|m| m.key.as_str()).collect();
        let known: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(FILES_SQL)
            .bind(SOURCE)
            .bind(&keys)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let mut files: Files = known
            .into_iter()
            .map(|(key, sha256, kind)| {
                let stored = sha256.map(|sha256| Stored {
                    sha256,
                    model: kind.as_deref() == Some("model"),
                });
                (key, stored)
            })
            .collect();
        for m in list {
            if !files.contains_key(&m.key) {
                let stored = match &m.unusable {
                    Some(why) => {
                        let refusal = Err(why.clone());
                        self.keep_file(external_ref, &m.key, refusal, report).await?
                    }
                    None => self.upload(lease, external_ref, &m.key, report).await?,
                };
                files.insert(m.key.clone(), stored);
            }
        }

        if let MediaListOutcome::Missing(missing) = self.replace(lease, external_ref, list, &files).await? {
            for m in list {
                let gone = files[&m.key].as_ref().is_some_and(|f| missing.contains(&f.sha256));
                if gone {
                    let stored = self.upload(lease, external_ref, &m.key, report).await?;
                    files.insert(m.key.clone(), stored);
                }
            }
            if let MediaListOutcome::Missing(_) = self.replace(lease, external_ref, list, &files).await? {
                return Err(Error::unavailable("erp: the store lacks a file just uploaded"));
            }
        }
        sqlx::query(SENT_DONE_SQL)
            .bind(SOURCE)
            .bind(external_ref)
            .bind(fingerprint(list)?)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }

    async fn replace(
        &self,
        lease: &Lease,
        external_ref: &str,
        list: &[ErpMedia],
        files: &Files,
    ) -> Result<MediaListOutcome, Error> {
        let catalog = self.catalog()?;
        lease
            .call(
                "replace media",
                catalog.replace_media(SOURCE.into(), external_ref.into(), declarations(list, files)),
            )
            .await
    }

    /// Fetches one file from the ERP and sends it; `None` when the store refuses it.
    async fn upload(
        &self,
        lease: &Lease,
        external_ref: &str,
        key: &str,
        report: &mut MediaReport,
    ) -> Result<Option<Stored>, Error> {
        let bytes = lease
            .call("media file", async {
                self.adapter().media_file(key).await.map_err(erp_error)
            })
            .await?;
        // No type takes more than a model, and a larger file would not fit one call.
        let answer = if bytes.len() > MAX_MODEL_BYTES {
            Err(Error::invalid("the file is over the size cap of its type"))
        } else {
            let data = STANDARD.encode(&bytes);
            lease.call("upload media", self.catalog()?.upload_media(data)).await
        };
        let taken = match answer {
            Ok(file) => {
                report.uploaded += 1;
                Ok(Stored {
                    model: file.media_type == MediaType::Glb,
                    sha256: file.sha256,
                })
            }
            Err(e) if e.status == Status::Invalid => Err(e.msg),
            Err(e) => return Err(e),
        };
        self.keep_file(external_ref, key, taken, report).await
    }

    /// Remembers what became of a file: how the store knows it, or why it is not to be asked for
    /// again.
    async fn keep_file(
        &self,
        external_ref: &str,
        key: &str,
        taken: Result<Stored, String>,
        report: &mut MediaReport,
    ) -> Result<Option<Stored>, Error> {
        if let Err(why) = &taken {
            tracing::warn!(%external_ref, %key, error = %why, "erp: a media file is refused");
            report
                .error
                .get_or_insert_with(|| format!("{external_ref}: file {key}: {why}"));
        }
        let (stored, refused) = match taken {
            Ok(stored) => (Some(stored), None),
            Err(why) => (None, Some(why)),
        };
        sqlx::query(KEEP_FILE_SQL)
            .bind(SOURCE)
            .bind(key)
            .bind(stored.as_ref().map(|s| s.sha256.as_str()))
            .bind(stored.as_ref().map(|s| if s.model { "model" } else { "image" }))
            .bind(refused)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(stored)
    }
}

pub(crate) fn spawn_media_worker(svc: Arc<Service>, mut stop: watch::Receiver<bool>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(SYNC_TICK);
        loop {
            tokio::select! {
                _ = ticker.tick() => {}
                changed = stop.changed() => {
                    if changed.is_err() || *stop.borrow() {
                        return;
                    }
                }
            }
            match svc.run_media().await {
                Ok(Some(report)) => tracing::debug!(?report, "erp: media pass done"),
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e.msg, "erp: a media pass failed"),
            }
        }
    })
}
