use opsapi::Error;
use storeapi::MAX_RETURN_URL_BYTES;

/// The storefront origins a `begin_payment` return URL may point at: comma-separated
/// `scheme://host[:port]`. Unset or empty refuses every return URL.
pub const RETURN_ORIGINS_ENV: &str = "STORE_RETURN_ORIGINS";

/// The allowlist of `RETURN_ORIGINS_ENV`; a return URL passes only when its origin is one of
/// these exactly.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReturnOrigins(returnorigins::ReturnOrigins);

impl ReturnOrigins {
    pub fn parse(value: Option<&str>) -> anyhow::Result<ReturnOrigins> {
        let origins = returnorigins::ReturnOrigins::parse(value.unwrap_or_default()).map_err(|entry| {
            anyhow::anyhow!("{RETURN_ORIGINS_ENV}: {entry:?} is not an origin (scheme://host[:port])")
        })?;
        Ok(ReturnOrigins(origins))
    }

    pub(crate) fn check(&self, url: &str) -> Result<(), Error> {
        self.0.check(url, MAX_RETURN_URL_BYTES).map_err(Error::invalid)
    }
}
