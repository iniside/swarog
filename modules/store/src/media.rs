use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use opsapi::Error;
use sqlx::PgConnection;
use storeapi::{MediaFile, MediaType, MAX_MEDIA_BASE64_BYTES};

use crate::media_types::recognise;
use crate::service::{internal, Service};

/// How long a file no product links is kept, counted from `idle_since`: its last upload or unlink.
pub(crate) const MEDIA_GRACE: Duration = Duration::from_secs(24 * 60 * 60);

/// Most files one sweep deletes.
pub(crate) const MEDIA_SWEEP_BATCH: i64 = 16;

/// Whoever removes a `product_media` row sets `idle_since` of its file in the same transaction.
pub(crate) const MEDIA_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.media_files (
	sha256     text        CONSTRAINT media_files_pkey PRIMARY KEY CHECK (sha256 ~ '^[0-9a-f]{64}$'),
	media_type text        NOT NULL,
	data       bytea       NOT NULL,
	idle_since timestamptz NOT NULL DEFAULT now(),
	created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS store.product_media (
	product_id text    NOT NULL REFERENCES store.products (id),
	position   integer NOT NULL CHECK (position >= 0),
	sha256     text    NOT NULL CONSTRAINT product_media_file_fkey REFERENCES store.media_files (sha256),
	kind       text    NOT NULL,
	alt_pl     text,
	alt_en     text,
	CONSTRAINT product_media_pkey PRIMARY KEY (product_id, position)
);
"#;

pub(crate) const MEDIA_FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION store.sweep_media(
	p_grace_seconds double precision, p_limit bigint, OUT deleted bigint, OUT failure text
)
LANGUAGE plpgsql VOLATILE SET lock_timeout = '1s' AS $fn$
DECLARE
	v_files text[];
BEGIN
	deleted := 0;
	-- The inner block is a savepoint: its failure is answered, and the caller's transaction goes on.
	BEGIN
		SELECT array_agg(c.sha256) INTO v_files
		  FROM (SELECT f.sha256 FROM store.media_files f
		         WHERE f.idle_since < now() - make_interval(secs => p_grace_seconds)
		           AND NOT EXISTS (SELECT 1 FROM store.product_media m WHERE m.sha256 = f.sha256)
		         ORDER BY f.idle_since LIMIT p_limit
		           FOR UPDATE OF f SKIP LOCKED) c;
		-- A second statement has a new snapshot: it sees a link committed before the lock was taken.
		DELETE FROM store.media_files f
		 WHERE f.sha256 = ANY (v_files)
		   AND NOT EXISTS (SELECT 1 FROM store.product_media m WHERE m.sha256 = f.sha256);
		GET DIAGNOSTICS deleted = ROW_COUNT;
	EXCEPTION WHEN OTHERS THEN
		deleted := 0;
		failure := SQLERRM;
	END;
END
$fn$;
"#;

const UPLOAD_SQL: &str = "\
INSERT INTO store.media_files (sha256, media_type, data) VALUES ($1, $2, $3) \
ON CONFLICT (sha256) DO UPDATE SET idle_since = now()";

/// Deletes one batch of files no product links, idle for longer than `MEDIA_GRACE`. A failure
/// inside the sweep is logged and leaves the caller's transaction usable.
pub(crate) async fn sweep_media_on(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    let (deleted, failure): (i64, Option<String>) =
        sqlx::query_as("SELECT deleted, failure FROM store.sweep_media($1, $2)")
            .bind(MEDIA_GRACE.as_secs_f64())
            .bind(MEDIA_SWEEP_BATCH)
            .fetch_one(conn)
            .await?;
    match failure {
        Some(error) => tracing::warn!(%error, "store: the media sweep failed; retrying next fire"),
        None if deleted > 0 => tracing::info!(deleted, "store: deleted media files no product links"),
        None => {}
    }
    Ok(())
}

struct Checked {
    sha256: String,
    media_type: MediaType,
    bytes: Vec<u8>,
}

fn check_upload(data: &str) -> Result<Checked, Error> {
    let bytes = STANDARD
        .decode(data)
        .map_err(|_| Error::invalid("data is not standard base64"))?;
    let media_type = recognise(&bytes).map_err(Error::invalid)?;
    let digest = ring::digest::digest(&ring::digest::SHA256, &bytes);
    let sha256 = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    Ok(Checked {
        sha256,
        media_type,
        bytes,
    })
}

impl Service {
    /// `CatalogFeed::upload_media`.
    pub(crate) async fn upload_media(&self, data: String) -> Result<MediaFile, Error> {
        if data.len() > MAX_MEDIA_BASE64_BYTES {
            return Err(Error::invalid(format!(
                "data must be at most {MAX_MEDIA_BASE64_BYTES} bytes of base64"
            )));
        }
        // Megabytes of decoding and hashing would hold up an async worker thread.
        let file = tokio::task::spawn_blocking(move || check_upload(&data))
            .await
            .map_err(internal)??;
        sqlx::query(UPLOAD_SQL)
            .bind(&file.sha256)
            .bind(file.media_type.mime())
            .bind(&file.bytes)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(MediaFile {
            sha256: file.sha256,
            media_type: file.media_type,
        })
    }
}

#[cfg(test)]
#[path = "media_tests.rs"]
pub(crate) mod tests;
