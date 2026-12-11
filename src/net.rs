//! The TLS settings every HTTPS client of the app shares: rustls with the
//! ring provider (no aws-lc, no OpenSSL), the system's root certificates and
//! HTTP/1.1 only.

use std::sync::Arc;

/// A rustls client configuration for `reqwest`'s `use_preconfigured_tls`.
pub fn tls_config() -> Result<rustls::ClientConfig, String> {
    let mut roots = rustls::RootCertStore::empty();
    let loaded = rustls_native_certs::load_native_certs();
    roots.add_parsable_certificates(loaded.certs);
    // rustls 0.23.48 deprecates the ring provider for lacking post-quantum
    // key exchange; aws-lc-rs is the one that has it, and it is kept out of
    // the build on purpose (it needs cmake and a C toolchain).
    #[expect(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    // No `http2` feature: HTTP/1.1 only.
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(tls)
}
