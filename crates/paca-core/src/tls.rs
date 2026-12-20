//! HTTPS: certificates and keys from PEM files, rustls with the aws-lc-rs
//! provider, ALPN `h2` then `http/1.1` (doc 03 G2).
//!
//! Several certificate pairs can be configured. The server picks the first
//! whose certificate covers the name the client sent (SNI, wildcards
//! included) and falls back to the first pair. Files are checked for changes
//! on an interval and reloaded in place; a broken new pair is logged and the
//! old one keeps serving, so a half-written renewal never takes HTTPS down.
//! ACME comes later.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::SystemTime;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::crypto::{CryptoProvider, aws_lc_rs};
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use tokio_rustls::rustls::server::{ClientHello, ResolvesServerCert};
use tokio_rustls::rustls::sign::CertifiedKey;

#[derive(Clone, Debug)]
pub(crate) struct TlsFiles {
    pub cert: PathBuf,
    pub key: PathBuf,
}

/// File identity used to notice a change: modification time and length.
type Stamp = Option<(SystemTime, u64)>;

fn stamp(path: &Path) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

#[derive(Debug)]
struct Entry {
    files: TlsFiles,
    key: Arc<CertifiedKey>,
    /// Stamps of the last attempt, good or bad, so a broken file is logged
    /// once and retried only when it changes again.
    seen: (Stamp, Stamp),
}

/// Certificate pairs shared by the handshake resolver and the reload task.
#[derive(Debug)]
pub(crate) struct CertStore {
    provider: Arc<CryptoProvider>,
    entries: RwLock<Vec<Entry>>,
}

impl CertStore {
    pub(crate) fn load(files: &[TlsFiles]) -> Result<Arc<Self>, String> {
        let provider = Arc::new(aws_lc_rs::default_provider());
        let mut entries = Vec::with_capacity(files.len());
        for f in files {
            let seen = (stamp(&f.cert), stamp(&f.key));
            let key = Arc::new(load_pair(f, &provider)?);
            entries.push(Entry {
                files: f.clone(),
                key,
                seen,
            });
        }
        if entries.is_empty() {
            return Err("TLS: no certificate configured".to_owned());
        }
        Ok(Arc::new(Self {
            provider,
            entries: RwLock::new(entries),
        }))
    }

    pub(crate) fn acceptor(self: &Arc<Self>) -> Result<TlsAcceptor, String> {
        let mut config = ServerConfig::builder_with_provider(self.provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("TLS: {e}"))?
            .with_no_client_auth()
            .with_cert_resolver(self.clone());
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        Ok(TlsAcceptor::from(Arc::new(config)))
    }

    /// Reloads every pair whose files changed since the last attempt.
    /// Returns how many pairs were replaced. Blocking file I/O: call it off
    /// the async workers.
    pub(crate) fn reload_changed(&self) -> usize {
        let pending: Vec<(usize, TlsFiles, (Stamp, Stamp))> = {
            let entries = self.entries.read().unwrap_or_else(|p| p.into_inner());
            entries
                .iter()
                .enumerate()
                .filter_map(|(i, e)| {
                    let now = (stamp(&e.files.cert), stamp(&e.files.key));
                    (now != e.seen).then(|| (i, e.files.clone(), now))
                })
                .collect()
        };
        let mut replaced = 0;
        for (i, files, now) in pending {
            let result = load_pair(&files, &self.provider);
            let mut entries = self.entries.write().unwrap_or_else(|p| p.into_inner());
            let entry = &mut entries[i];
            entry.seen = now;
            match result {
                Ok(key) => {
                    entry.key = Arc::new(key);
                    replaced += 1;
                    tracing::info!(cert = %files.cert.display(), "TLS certificate reloaded");
                }
                Err(error) => {
                    tracing::warn!(%error, "TLS certificate not reloaded; still serving the previous one");
                }
            }
        }
        replaced
    }
}

impl ResolvesServerCert for CertStore {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let entries = self.entries.read().unwrap_or_else(|p| p.into_inner());
        if entries.len() > 1
            && let Some(name) = hello.server_name()
            && let Ok(name) = ServerName::try_from(name)
        {
            let covering = entries.iter().find(|e| covers(&e.key, &name));
            if let Some(entry) = covering {
                return Some(entry.key.clone());
            }
        }
        entries.first().map(|e| e.key.clone())
    }
}

fn covers(key: &CertifiedKey, name: &ServerName<'_>) -> bool {
    key.cert.first().is_some_and(|der| {
        webpki::EndEntityCert::try_from(der)
            .is_ok_and(|cert| cert.verify_is_valid_for_subject_name(name).is_ok())
    })
}

fn load_pair(files: &TlsFiles, provider: &CryptoProvider) -> Result<CertifiedKey, String> {
    let certs = CertificateDer::pem_file_iter(&files.cert)
        .and_then(|iter| iter.collect::<Result<Vec<_>, _>>())
        .map_err(|e| format!("TLS certificate {}: {e}", files.cert.display()))?;
    if certs.is_empty() {
        return Err(format!(
            "TLS certificate {}: no certificate found",
            files.cert.display()
        ));
    }
    let key = PrivateKeyDer::from_pem_file(&files.key)
        .map_err(|e| format!("TLS key {}: {e}", files.key.display()))?;
    CertifiedKey::from_der(certs, key, provider).map_err(|e| {
        format!(
            "TLS certificate {} and key {} do not match: {e}",
            files.cert.display(),
            files.key.display()
        )
    })
}
