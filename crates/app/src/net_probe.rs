//! Проверка HTTPS-стека (Задача 0.2, DECISIONS D-009):
//! `reqwest` + `rustls` (провайдер `ring`) + `webpki-roots` + `tokio` (2 рабочих потока).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{Resumption, WebPkiServerVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, DigitallySignedStruct, DistinguishedName, RootCertStore, SignatureScheme,
};

pub const NET_WORKER_THREADS: usize = 2;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const POOL_MAX_IDLE_PER_HOST: usize = 4;
const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_PROBE_BODY_BYTES: usize = 16 * 1024 * 1024;

pub const PROBE_URLS: [&str; 3] = [
    "https://www.youtube.com/",
    "https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg",
    "https://api.github.com/repos/yt-dlp/yt-dlp-nightly-builds/releases/latest",
];

/// Прозрачная обёртка над `WebPkiServerVerifier`, которая фиксирует
/// фактически согласованную версию TLS (1.3 / 1.2) без ослабления проверки сертификатов
/// и без доступа к секретным ключам сессии.
#[derive(Debug)]
struct TlsVersionObserver {
    inner: Arc<dyn ServerCertVerifier>,
    last_version: Arc<Mutex<Option<&'static str>>>,
}

impl TlsVersionObserver {
    fn record_version(&self, version: &'static str) {
        if let Ok(mut guard) = self.last_version.lock() {
            *guard = Some(version);
        }
    }
}

impl ServerCertVerifier for TlsVersionObserver {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        self.inner
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let valid = self.inner.verify_tls12_signature(message, cert, dss)?;
        self.record_version("TLSv1.2");
        Ok(valid)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let valid = self.inner.verify_tls13_signature(message, cert, dss)?;
        self.record_version("TLSv1.3");
        Ok(valid)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }

    fn requires_raw_public_keys(&self) -> bool {
        self.inner.requires_raw_public_keys()
    }

    fn root_hint_subjects(&self) -> Option<&[DistinguishedName]> {
        self.inner.root_hint_subjects()
    }
}

struct ProbeClient {
    client: reqwest::Client,
    last_tls_version: Arc<Mutex<Option<&'static str>>>,
}

fn build_probe_client(app_version: &str) -> Result<ProbeClient, String> {
    // Задача 0.2 / D-009 явно фиксирует провайдер `ring` (собирается под i686-win7-windows-msvc без CMake/NASM/Perl).
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());

    let mut root_store = RootCertStore::empty();
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

    let webpki_verifier =
        WebPkiServerVerifier::builder_with_provider(Arc::new(root_store), Arc::clone(&provider))
            .build()
            .map_err(|e| format!("WebPkiServerVerifier build failed: {e}"))?;

    let last_tls_version: Arc<Mutex<Option<&'static str>>> = Arc::new(Mutex::new(None));
    let observer = Arc::new(TlsVersionObserver {
        inner: webpki_verifier,
        last_version: Arc::clone(&last_tls_version),
    });

    let mut tls_config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("rustls protocol versions failed: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(observer)
        .with_no_client_auth();
    tls_config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    // Отключаем TLS session resumption в режиме диагностики, чтобы каждый запрос
    // проходил полный handshake и детерминированно фиксировал версию TLS.
    tls_config.resumption = Resumption::disabled();

    let client = reqwest::Client::builder()
        .use_preconfigured_tls(tls_config)
        .https_only(true)
        .user_agent(format!("Yutate/{app_version}"))
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .pool_max_idle_per_host(POOL_MAX_IDLE_PER_HOST)
        .pool_idle_timeout(POOL_IDLE_TIMEOUT)
        .build()
        .map_err(|e| format!("reqwest client build failed: {e}"))?;

    Ok(ProbeClient {
        client,
        last_tls_version,
    })
}

fn build_net_runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(NET_WORKER_THREADS)
        .thread_name("yutate-net")
        .enable_all()
        .build()
        .map_err(|e| format!("failed to build tokio runtime: {e}"))
}

fn url_without_query(url: &reqwest::Url) -> String {
    let mut sanitized = url.clone();
    sanitized.set_query(None);
    sanitized.set_fragment(None);
    sanitized.to_string()
}

/// Выполняет диагностическую проверку 3 эталонных HTTPS-URL без создания окна.
/// Возвращает `Ok(())`, если все 3 запроса завершились со статусом HTTP 200.
pub fn run_probe_net<F>(app_version: &str, mut emit: F) -> Result<(), String>
where
    F: FnMut(&str),
{
    emit(&format!(
        "probe_net_config tls_backend=rustls crypto_provider=ring root_store=webpki-roots root_certs={} tokio_workers={}",
        webpki_roots::TLS_SERVER_ROOTS.len(),
        NET_WORKER_THREADS
    ));

    if let Some(mem) = platform::query_memory_stats() {
        emit(&format!(
            "memory_before working_set_mib={:.2} peak_working_set_mib={:.2} commit_mib={:.2} working_set_bytes={} peak_working_set_bytes={}",
            mem.working_set_mib(),
            mem.peak_working_set_mib(),
            mem.commit_mib(),
            mem.working_set_bytes,
            mem.peak_working_set_bytes
        ));
    }

    let rt = build_net_runtime()?;
    let probe = build_probe_client(app_version)?;

    let mut passed = 0usize;
    let total = PROBE_URLS.len();

    for url in PROBE_URLS {
        if let Ok(mut guard) = probe.last_tls_version.lock() {
            *guard = None;
        }

        let started = Instant::now();
        let outcome = rt.block_on(async {
            let mut resp = probe
                .client
                .get(url)
                .send()
                .await
                .map_err(|e| e.to_string())?;
            let status = resp.status().as_u16();
            let http_version = format!("{:?}", resp.version());
            let final_url = url_without_query(resp.url());

            let mut total_bytes = 0usize;
            while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
                total_bytes = total_bytes.saturating_add(chunk.len());
                if total_bytes > MAX_PROBE_BODY_BYTES {
                    return Err(format!(
                        "response body exceeded {} byte safety cap",
                        MAX_PROBE_BODY_BYTES
                    ));
                }
            }

            Ok::<(u16, String, String, usize), String>((
                status,
                http_version,
                final_url,
                total_bytes,
            ))
        });

        let elapsed_ms = started.elapsed().as_millis();
        let tls_version = probe
            .last_tls_version
            .lock()
            .ok()
            .and_then(|g| *g)
            .unwrap_or("unknown");

        match outcome {
            Ok((status, http_version, final_url, bytes)) => {
                if status == 200 {
                    passed += 1;
                }
                let redirect_note = if final_url != url {
                    format!(" final_url={final_url}")
                } else {
                    String::new()
                };
                emit(&format!(
                    "probe_net url={url} status={status} tls={tls_version} http={http_version} elapsed_ms={elapsed_ms} bytes={bytes}{redirect_note}"
                ));
            }
            Err(err) => {
                emit(&format!(
                    "probe_net url={url} status=ERR tls={tls_version} elapsed_ms={elapsed_ms} bytes=0 error={err}"
                ));
            }
        }
    }

    // Замер памяти при живом tokio-рантайме (2 потока) и HTTP-клиенте.
    if let Some(mem) = platform::query_memory_stats() {
        emit(&format!(
            "memory_after working_set_mib={:.2} peak_working_set_mib={:.2} commit_mib={:.2} working_set_bytes={} peak_working_set_bytes={}",
            mem.working_set_mib(),
            mem.peak_working_set_mib(),
            mem.commit_mib(),
            mem.working_set_bytes,
            mem.peak_working_set_bytes
        ));
    }

    // Явно держим runtime и client до замера памяти выше.
    drop(probe);
    drop(rt);

    if passed == total {
        emit(&format!("status=probe_net_ok passed={passed}/{total}"));
        Ok(())
    } else {
        emit(&format!("status=probe_net_failed passed={passed}/{total}"));
        Err(format!(
            "probe_net failed: {passed}/{total} returned HTTP 200"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webpki_roots_bundle_is_embedded() {
        assert!(
            webpki_roots::TLS_SERVER_ROOTS.len() > 100,
            "expected embedded Mozilla root CA bundle"
        );
    }

    #[test]
    fn builds_rustls_ring_client_and_two_worker_runtime() {
        let probe = build_probe_client("26.12.16.1").expect("build probe client");
        assert!(probe.last_tls_version.lock().unwrap().is_none());

        let rt = build_net_runtime().expect("build 2-worker tokio runtime");
        let sum = rt.block_on(async { 2usize + 2usize });
        assert_eq!(sum, 4);
    }

    #[test]
    fn url_sanitization_strips_query_and_fragment() {
        let u = reqwest::Url::parse("https://example.com/path?token=secret#frag").unwrap();
        assert_eq!(url_without_query(&u), "https://example.com/path");
    }
}
