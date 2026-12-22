//! The pictures Odoo 19 keeps as attachments of its image fields: a variant's own under
//! `image_variant_*`, its template's under `image_*`. The variant's `image_1920` is computed from the
//! two and has no attachment.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::json;
use storeapi::{LocalText, MAX_IMAGE_BYTES};

use super::words::{known, missing};
use super::{external_ref, int, many2one, storable, text, unexpected, Call};
use crate::adapter::{ErpError, ErpMedia};

const MODEL: &str = "ir.attachment";
const PRODUCT: &str = "product.product";
const TEMPLATE: &str = "product.template";

/// One attachment, told apart from its later versions by Odoo's checksum.
struct Picture {
    id: i64,
    checksum: String,
    size: u64,
}

impl Picture {
    fn key(&self) -> String {
        format!("{}:{}:{}", self.id, self.checksum, self.size)
    }

    fn parse(key: &str) -> Option<Picture> {
        let mut parts = key.splitn(3, ':');
        Some(Picture {
            id: parts.next()?.parse().ok()?,
            checksum: parts.next()?.to_owned(),
            size: parts.next()?.parse().ok()?,
        })
    }

    fn fits(&self) -> bool {
        self.size <= MAX_IMAGE_BYTES as u64
    }
}

/// The picture of one record in the two sizes the shop can use.
#[derive(Default)]
struct Sizes {
    full: Option<Picture>,
    smaller: Option<Picture>,
}

impl Sizes {
    /// The full size, or the smaller one when the store would refuse it; `None` without a picture.
    fn listed(&self, alt: &LocalText) -> Option<ErpMedia> {
        let full = self.full.as_ref()?;
        let fitting = [Some(full), self.smaller.as_ref()]
            .into_iter()
            .flatten()
            .find(|p| p.fits());
        Some(ErpMedia {
            key: fitting.unwrap_or(full).key(),
            alt: alt.clone(),
            unusable: match fitting {
                Some(_) => None,
                None => Some(format!(
                    "the picture has {} bytes in Odoo, over the store's {MAX_IMAGE_BYTES}, and no smaller size that fits",
                    full.size
                )),
            },
        })
    }
}

impl Call<'_> {
    /// The pictures of the records of `model` that have one, from the attachments of the image
    /// fields `full` and `smaller`.
    async fn pictures(
        &self,
        model: &str,
        [full, smaller]: [&str; 2],
        ids: &BTreeSet<i64>,
    ) -> Result<HashMap<i64, Sizes>, ErpError> {
        // Odoo leaves attachments of record fields out of a search that does not name `res_field`.
        let found = self
            .search_read(
                MODEL,
                json!({
                    "domain": [["res_model", "=", model], ["res_field", "in", [full, smaller]], ["res_id", "in", ids]],
                    "fields": ["res_id", "res_field", "checksum", "file_size"],
                    "order": "id desc",
                }),
            )
            .await?;
        let mut pictures: HashMap<i64, Sizes> = HashMap::new();
        for row in &found {
            let number = |key: &str| int(row, key).ok_or_else(|| missing(MODEL, key));
            let size = u64::try_from(number("file_size")?).map_err(|_| missing(MODEL, "file_size"))?;
            // Odoo reads an attachment without content as no picture.
            if size == 0 {
                continue;
            }
            let picture = Picture {
                id: number("id")?,
                checksum: text(row, "checksum").ok_or_else(|| missing(MODEL, "checksum"))?,
                size,
            };
            let sizes = pictures.entry(number("res_id")?).or_default();
            // Of two attachments of one field Odoo shows the older, which comes last here.
            match text(row, "res_field") {
                Some(field) if field == full => sizes.full = Some(picture),
                Some(field) if field == smaller => sizes.smaller = Some(picture),
                _ => return Err(missing(MODEL, "res_field")),
            }
        }
        Ok(pictures)
    }

    /// One picture per storable product: its own, else its template's. Any call that fails fails the
    /// whole list, so an unread picture is never taken for a removed one.
    pub(super) async fn product_media(&self) -> Result<BTreeMap<String, Vec<ErpMedia>>, ErpError> {
        let languages = self.languages().await?;
        let rows = self
            .search_read(
                PRODUCT,
                json!({"domain": storable(), "fields": ["id", "default_code", "product_tmpl_id"], "order": "id"}),
            )
            .await?;
        let products = rows
            .iter()
            .map(|row| {
                known(row, "default_code", PRODUCT)?;
                Ok((
                    int(row, "id").ok_or_else(|| missing(PRODUCT, "id"))?,
                    external_ref(row).ok_or_else(|| missing(PRODUCT, "default_code"))?,
                    many2one(row, "product_tmpl_id").ok_or_else(|| missing(PRODUCT, "product_tmpl_id"))?,
                ))
            })
            .collect::<Result<Vec<(i64, String, i64)>, ErpError>>()?;
        if products.is_empty() {
            return Ok(BTreeMap::new());
        }
        let ids = products.iter().map(|(id, ..)| *id).collect();
        let templates = products.iter().map(|(.., template)| *template).collect();
        let names = self
            .translated(PRODUCT, &ids, &["display_name"], &[], &languages)
            .await?;
        let own = self
            .pictures(PRODUCT, ["image_variant_1920", "image_variant_1024"], &ids)
            .await?;
        let shared = self
            .pictures(TEMPLATE, ["image_1920", "image_1024"], &templates)
            .await?;

        let mut times: HashMap<&str, usize> = HashMap::new();
        for (_, external_ref, _) in &products {
            *times.entry(external_ref).or_default() += 1;
        }
        products
            .iter()
            // The sync sends neither of two products under one reference.
            .filter(|(_, external_ref, _)| times[external_ref.as_str()] == 1)
            .map(|(id, external_ref, template)| {
                let mut alt = names[id].words("display_name", PRODUCT, &languages)?.label();
                if alt.is_empty() {
                    alt.pl = Some(external_ref.clone());
                }
                let listed = [own.get(id), shared.get(template)]
                    .into_iter()
                    .flatten()
                    .find_map(|sizes| sizes.listed(&alt));
                Ok((external_ref.clone(), listed.into_iter().collect()))
            })
            .collect()
    }

    pub(super) async fn media_file(&self, key: &str) -> Result<Vec<u8>, ErpError> {
        let picture =
            Picture::parse(key).ok_or_else(|| ErpError::Rejected(format!("odoo: {key} is not a picture's key")))?;
        let found = self
            .search_read(
                MODEL,
                json!({
                    "domain": [["id", "=", picture.id], ["checksum", "=", picture.checksum]],
                    "fields": ["datas"],
                }),
            )
            .await?;
        let row = found.first().ok_or_else(|| {
            ErpError::Unavailable(format!(
                "odoo: picture {} was changed or removed after it was listed",
                picture.id
            ))
        })?;
        let data = known(row, "datas", MODEL)?.as_str().unwrap_or_default();
        let bytes = STANDARD
            .decode(data)
            .map_err(|_| unexpected("ir.attachment.search_read (datas)"))?;
        // Odoo answers an empty content for a file its filestore has lost.
        if bytes.len() as u64 != picture.size {
            return Err(ErpError::Unavailable(format!(
                "odoo: picture {} has {} bytes, listed with {}",
                picture.id,
                bytes.len(),
                picture.size
            )));
        }
        Ok(bytes)
    }
}
