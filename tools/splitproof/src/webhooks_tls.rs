//! The TLS files of the `[WH*]` HTTPS receivers (`processctl::ProofWebhooksTls`), minted before the
//! fleet boots: a CA, which the proof fleet's webhooks trusts as its one extra root, and a leaf for
//! `127.0.0.1` it signed, which the receivers serve ([`acceptor`]).

use std::sync::Arc;

use anyhow::{Context, Result};
use processctl::ProofWebhooksTls;
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair, KeyUsagePurpose};
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::TlsAcceptor;

/// Writes a fresh CA and leaf to `tls`'s paths, replacing an earlier run's.
pub(crate) fn mint(tls: &ProofWebhooksTls) -> Result<()> {
    let ca_key = KeyPair::generate().context("generate the CA key")?;
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).context("the CA parameters")?;
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    ca_params
        .distinguished_name
        .push(DnType::CommonName, "splitproof webhook receivers CA");
    let ca = ca_params.self_signed(&ca_key).context("sign the CA")?;

    let leaf_key = KeyPair::generate().context("generate the leaf key")?;
    let mut leaf_params = CertificateParams::new(vec!["127.0.0.1".to_string()]).context("the leaf parameters")?;
    leaf_params
        .distinguished_name
        .push(DnType::CommonName, "splitproof webhook receiver");
    let leaf = leaf_params
        .signed_by(&leaf_key, &ca, &ca_key)
        .context("sign the leaf")?;

    for (path, pem) in [
        (&tls.ca_cert, ca.pem()),
        (&tls.leaf_cert, leaf.pem()),
        (&tls.leaf_key, leaf_key.serialize_pem()),
    ] {
        std::fs::write(path, pem).with_context(|| format!("write {}", path.display()))?;
    }
    Ok(())
}

/// A TLS server identity from the leaf [`mint`] wrote, read back from its files as a receiver
/// would. The ring provider is named explicitly, as `core/outbound`'s testing receiver does, so no
/// process-wide default is installed.
pub(crate) fn acceptor(tls: &ProofWebhooksTls) -> Result<TlsAcceptor> {
    let read = |path: &std::path::Path| std::fs::read(path).with_context(|| format!("read {}", path.display()));
    let cert = CertificateDer::from_pem_slice(&read(&tls.leaf_cert)?).context("parse the receivers' leaf")?;
    let key = PrivateKeyDer::from_pem_slice(&read(&tls.leaf_key)?).context("parse the receivers' leaf key")?;
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .context("the ring provider's protocol versions")?
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .context("the leaf and its key form a server identity")?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}
