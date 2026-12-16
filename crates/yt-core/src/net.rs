//! Общий HTTP-клиент (D-009: reqwest + rustls/ring + webpki-roots).

use std::sync::Arc;
use std::time::Duration;

use rustls::{ClientConfig, RootCertStore};

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

pub fn tls_config() -> Result<ClientConfig, String> {
    // D-009: `ring` + встроенные корни Mozilla. Единственное место с этим allow (ревью 0.2).
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let mut cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("rustls: {e}"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(cfg)
}

/// Клиент для всего приложения: один на процесс, пул соединений общий.
pub fn build_http_client(app_version: &str) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .use_preconfigured_tls(tls_config()?)
        .https_only(true)
        .gzip(true)
        .user_agent(format!("Yutate/{app_version}"))
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .pool_max_idle_per_host(4)
        .pool_idle_timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("reqwest: {e}"))
}

/// Читает тело ответа, обрывая на `cap` байтах (защита памяти, AGENTS.md правило 4).
pub async fn read_capped(mut resp: reqwest::Response, cap: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if out.len().saturating_add(chunk.len()) > cap {
            return Err(format!("response exceeded {cap} bytes"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}
