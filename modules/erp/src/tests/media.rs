use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use storeapi::{LocalText, MediaType, MAX_IMAGE_BYTES, MAX_MEDIA_ALT_BYTES, MAX_MODEL_BYTES};

use super::sync::SYNC_SERIAL;
use super::*;
use crate::demo_media::{DemoFile, DemoMedia};
use crate::media::{sha256_hex, MediaReport, MEDIA_CLAIM};

#[derive(Default)]
pub(super) struct StoreState {
    pub(super) files: HashSet<String>,
    uploads: Vec<String>,
    pub(super) lists: BTreeMap<String, Vec<MediaDecl>>,
    replaces: Vec<String>,
    unknown: HashSet<String>,
    pub(super) stock: HashSet<String>,
}

/// Store's media rules as far as a feeder sees them; a file starting with `bad` is refused.
#[derive(Default)]
pub(super) struct MediaStore {
    pub(super) state: Mutex<StoreState>,
    hang_upload: AtomicBool,
}

#[async_trait]
impl CatalogFeed for MediaStore {
    async fn upsert_products(&self, _: String, _: Vec<ProductDecl>) -> Result<(), Error> {
        Ok(())
    }

    async fn set_stock(&self, _: String, levels: Vec<StockLevel>, _: Vec<String>) -> Result<(), Error> {
        let mut s = self.state.lock().unwrap();
        s.stock.extend(levels.into_iter().map(|l| l.external_ref));
        Ok(())
    }

    async fn retire(&self, _: String, _: String) -> Result<(), Error> {
        Ok(())
    }

    async fn upload_media(&self, data: String) -> Result<MediaFile, Error> {
        if self.hang_upload.load(Ordering::Relaxed) {
            std::future::pending::<()>().await;
        }
        let bytes = STANDARD.decode(data).unwrap();
        let sha256 = sha256_hex(&bytes);
        let mut s = self.state.lock().unwrap();
        s.uploads.push(sha256.clone());
        if bytes.starts_with(b"bad") {
            return Err(Error::invalid("the file is not a PNG, JPEG, WebP or GLB"));
        }
        s.files.insert(sha256.clone());
        let media_type = if bytes.starts_with(b"glTF") {
            MediaType::Glb
        } else {
            MediaType::Webp
        };
        Ok(MediaFile { sha256, media_type })
    }

    async fn replace_media(
        &self,
        _: String,
        external_ref: String,
        media: Vec<MediaDecl>,
    ) -> Result<MediaListOutcome, Error> {
        let mut s = self.state.lock().unwrap();
        if s.unknown.contains(&external_ref) {
            return Err(Error::not_found("no such product"));
        }
        s.replaces.push(external_ref.clone());
        let missing: Vec<String> = media
            .iter()
            .filter(|m| !s.files.contains(&m.sha256))
            .map(|m| m.sha256.clone())
            .collect();
        if !missing.is_empty() {
            return Ok(MediaListOutcome::Missing(missing));
        }
        s.lists.insert(external_ref, media);
        Ok(MediaListOutcome::Replaced)
    }
}

pub(super) struct MediaKit {
    pub(super) k: Kit,
    pub(super) store: Arc<MediaStore>,
    pub(super) svc: Service,
    refs: Mutex<Vec<String>>,
}

async fn media_kit(pool: &PgPool) -> MediaKit {
    media_kit_of(pool, Arc::new(FakeErp::new(pool.clone()))).await
}

pub(super) async fn media_kit_of(pool: &PgPool, adapter: Arc<dyn ErpAdapter>) -> MediaKit {
    let k = kit(pool).await;
    let store = Arc::new(MediaStore::default());
    let svc = Service::new(pool.clone());
    let _ = svc.adapter.set(adapter);
    let _ = svc.shipments.set(k.shipments.clone());
    let _ = svc.catalog.set(store.clone());
    release_media_claim(pool).await;
    MediaKit {
        k,
        store,
        svc,
        refs: Mutex::default(),
    }
}

async fn release_media_claim(pool: &PgPool) {
    sqlx::query("UPDATE erp.sync_state SET lease_until = to_timestamp(0) WHERE source = $1")
        .bind(MEDIA_CLAIM)
        .execute(pool)
        .await
        .unwrap();
}

/// A file of this run alone: the fake ERP keeps files by their hash.
fn file(start: &str) -> &'static [u8] {
    format!("{start}-{}", uuid()).into_bytes().leak()
}

fn shown(external_ref: &str, files: &[&'static [u8]]) -> DemoMedia {
    DemoMedia {
        external_ref: external_ref.into(),
        files: files
            .iter()
            .map(|bytes| DemoFile {
                bytes,
                alt: LocalText {
                    pl: Some("Render".into()),
                    en: Some("Render".into()),
                },
            })
            .collect(),
    }
}

fn hashes(list: &[MediaDecl]) -> Vec<String> {
    list.iter().map(|m| m.sha256.clone()).collect()
}

impl MediaKit {
    /// A fake ERP product with these files.
    async fn product(&self, files: &[&'static [u8]]) -> String {
        let r = format!("media-{}", uuid());
        let p = ErpProduct {
            id: r.clone(),
            external_ref: r.clone(),
            title: "Pan".into(),
            description: String::new(),
            price: Some(100),
            currency: "PLN".into(),
            active: true,
            level: 1,
            details: Default::default(),
        };
        self.k.fake.put_product(&p).await.unwrap();
        let added = self.k.fake.load_media(&[shown(&r, files)]).await.unwrap();
        assert_eq!(added, u64::from(!files.is_empty()));
        self.refs.lock().unwrap().push(r.clone());
        r
    }

    pub(super) async fn sync(&self) {
        self.k.make_sync_due().await;
        assert!(matches!(self.svc.run_sync().await.unwrap(), SyncRun::Ran(_)));
    }

    pub(super) async fn media(&self) -> MediaReport {
        self.svc.run_media().await.unwrap().expect("the media pass is due")
    }

    pub(super) async fn pass(&self) -> MediaReport {
        self.sync().await;
        self.media().await
    }

    pub(super) fn list(&self, external_ref: &str) -> Option<Vec<String>> {
        let s = self.store.state.lock().unwrap();
        s.lists.get(external_ref).map(|l| hashes(l))
    }

    pub(super) fn uploads_of(&self, bytes: &[u8]) -> usize {
        let s = self.store.state.lock().unwrap();
        s.uploads.iter().filter(|h| **h == sha256_hex(bytes)).count()
    }

    pub(super) fn replaces_of(&self, external_ref: &str) -> usize {
        let s = self.store.state.lock().unwrap();
        s.replaces.iter().filter(|r| *r == external_ref).count()
    }

    async fn end(&self) {
        let refs = self.refs.lock().unwrap().clone();
        for r in refs {
            self.k.fake.remove_product(&r).await.unwrap();
        }
    }
}

#[tokio::test]
async fn media_reach_the_store_once_and_a_second_pass_sends_nothing() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let m = media_kit(&pool).await;
    let (one, shared, model) = (file("img"), file("img"), file("glTF"));
    let a = m.product(&[one, shared, model]).await;
    let b = m.product(&[shared]).await;

    let first = m.pass().await;
    assert_eq!(first.error, None);
    assert_eq!(m.list(&a), Some([one, shared, model].map(sha256_hex).to_vec()));
    assert_eq!(m.list(&b), Some(vec![sha256_hex(shared)]));
    assert_eq!(m.uploads_of(shared), 1);

    let (uploads, replaces) = (m.uploads_of(one), m.replaces_of(&a));
    let second = m.pass().await;
    assert_eq!((second.sent, second.uploaded), (0, 0));
    assert_eq!((m.uploads_of(one), m.replaces_of(&a)), (uploads, replaces));
    m.end().await;
}

#[tokio::test]
async fn a_refused_file_is_left_out_and_everything_else_is_sent() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let m = media_kit(&pool).await;
    let (good, bad, other) = (file("img"), file("bad"), file("img"));
    let a = m.product(&[bad, good]).await;
    let b = m.product(&[other]).await;

    let first = m.pass().await;
    assert_eq!(m.list(&a), Some(vec![sha256_hex(good)]));
    assert_eq!(m.list(&b), Some(vec![sha256_hex(other)]));
    assert!(first.error.expect("the refusal is reported").contains(&sha256_hex(bad)));

    m.pass().await;
    assert_eq!(m.uploads_of(bad), 1, "a refused file is not sent again");
    m.end().await;
}

#[tokio::test]
async fn a_product_the_store_does_not_know_is_tried_again() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let m = media_kit(&pool).await;
    let f = file("img");
    let a = m.product(&[f]).await;
    m.store.state.lock().unwrap().unknown.insert(a.clone());

    assert_eq!(m.pass().await.error, None);
    assert_eq!(m.list(&a), None);

    m.store.state.lock().unwrap().unknown.clear();
    m.pass().await;
    assert_eq!(m.list(&a), Some(vec![sha256_hex(f)]));
    assert_eq!(m.uploads_of(f), 1);
    m.end().await;
}

#[tokio::test]
async fn a_file_the_store_lost_is_uploaded_again_and_an_emptied_list_is_cleared() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let m = media_kit(&pool).await;
    let f = file("img");
    let a = m.product(&[f]).await;
    m.pass().await;

    m.store.state.lock().unwrap().files.clear();
    sqlx::query("UPDATE erp.fake_product_media SET alt_en = 'Render, side' WHERE external_ref = $1")
        .bind(&a)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(m.pass().await.error, None);
    assert_eq!(m.uploads_of(f), 2);
    assert_eq!(m.list(&a), Some(vec![sha256_hex(f)]));

    sqlx::query("DELETE FROM erp.fake_product_media WHERE external_ref = $1")
        .bind(&a)
        .execute(&pool)
        .await
        .unwrap();
    m.pass().await;
    assert_eq!(m.list(&a), Some(Vec::new()));
    m.end().await;
}

#[tokio::test]
async fn a_hung_media_call_leaves_the_stock_sync_running() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let m = media_kit(&pool).await;
    let a = m.product(&[file("img")]).await;
    m.store.hang_upload.store(true, Ordering::Relaxed);

    m.sync().await;
    let hung = m.media().await;
    m.store.state.lock().unwrap().stock.clear();
    m.sync().await;
    let stock = m.store.state.lock().unwrap().stock.contains(&a);
    let claimed = m.svc.run_media().await.unwrap();
    release_media_claim(&pool).await;

    assert!(hung.error.expect("the call timed out").contains("timed out"));
    assert!(stock, "the next pass still sends stock");
    assert_eq!(claimed, None, "the media claim outlives the timed-out call");
    m.end().await;
}

#[tokio::test]
async fn products_that_keep_failing_do_not_make_the_next_pass_due() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let m = media_kit(&pool).await;
    let a = m.product(&[file("img")]).await;
    let due = async || {
        sqlx::query_scalar::<_, bool>("SELECT due FROM erp.sync_state WHERE source = $1")
            .bind(MEDIA_CLAIM)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    m.sync().await;
    m.svc.run_media_within(Duration::ZERO).await.unwrap().unwrap();
    assert!(due().await, "a product no pass has tried waits one tick");

    sqlx::query("DELETE FROM erp.fake_media_files WHERE key IN (SELECT key FROM erp.fake_product_media WHERE external_ref = $1)")
        .bind(&a)
        .execute(&pool)
        .await
        .unwrap();
    assert!(m.media().await.error.expect("the file is gone").contains(&a));
    m.sync().await;
    m.svc.run_media_within(Duration::ZERO).await.unwrap().unwrap();
    assert!(!due().await, "a failed one waits for the next sync");
    m.end().await;
}

#[tokio::test]
async fn the_demo_media_are_added_once_to_products_already_in_the_fake_erp() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let m = media_kit(&pool).await;
    let a = m.product(&[]).await;
    let demo = [shown(&a, &[file("img")])];

    assert_eq!(m.k.fake.load_media(&demo).await.unwrap(), 1);
    assert_eq!(m.k.fake.load_media(&demo).await.unwrap(), 0);
    let lists = m.k.fake.product_media().await.unwrap();
    assert_eq!(lists[&a].len(), 1);
    m.end().await;
}

#[test]
fn every_demo_product_has_pictures_the_store_takes() {
    let media = crate::demo_media::media();
    let products = crate::demo::catalogue();
    assert_eq!(media.len(), products.len());
    let mut models = 0;
    for product in &media {
        for f in &product.files {
            let model = f.bytes.starts_with(b"glTF");
            models += usize::from(model);
            assert!(model || (f.bytes.starts_with(b"RIFF") && f.bytes[8..12] == *b"WEBP"));
            assert!(f.bytes.len() <= if model { MAX_MODEL_BYTES } else { MAX_IMAGE_BYTES });
            for alt in [&f.alt.pl, &f.alt.en] {
                assert!(alt.as_ref().is_some_and(|a| a.len() <= MAX_MEDIA_ALT_BYTES));
            }
        }
    }
    assert_eq!(models, 1);
}
