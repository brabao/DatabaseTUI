//! The TLS of an HTTP endpoint: rustls with the ring provider (the one
//! sqlx, russh and the Anthropic client already use: no aws-lc, which
//! needs cmake and a C toolchain), the system's roots and the connection's
//! own CA; HTTP/1.1 only.
//!
//! `disable` speaks plain HTTP; `prefer` tries HTTPS and falls back to
//! plain HTTP when the handshake fails (the driver does that); `require`
//! does not check the certificate; `verify-ca` checks the chain against
//! the roots, not the name; `verify-full` checks both.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use reqwest::Client;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, SignatureVerificationAlgorithm, UnixTime};
use rustls::{DigitallySignedStruct, RootCertStore, SignatureScheme};

use crate::config::connections::TlsMode;

/// The signatures a certificate chain may use: the provider's.
type Algorithms = &'static [&'static dyn SignatureVerificationAlgorithm];

/// The HTTP client of a connection: no redirects (a redirect would carry
/// the credentials to another host), and the tunnel's socket instead of
/// `host:port` when there is a tunnel (the URL's host is still the name
/// TLS checks).
///
/// The TLS configuration is given even when TLS is disabled (the client is
/// then built for `http` only and never uses it): the build has no
/// process-wide crypto provider, and a client without a configuration
/// cannot be built.
pub(super) fn build_client(
    tls: TlsMode,
    ca: Option<&Path>,
    timeout: Duration,
    socket: Option<&Path>,
) -> Result<Client, String> {
    let mut builder = Client::builder()
        .connect_timeout(timeout)
        .redirect(reqwest::redirect::Policy::none());
    if let Some(socket) = socket {
        builder = builder.unix_socket(socket);
    }
    builder = builder.use_preconfigured_tls(config_for(tls, ca)?);
    builder.build().map_err(|e| e.to_string())
}

/// A rustls configuration for `mode`, trusting the system's roots and `ca`.
fn config_for(mode: TlsMode, ca: Option<&Path>) -> Result<rustls::ClientConfig, String> {
    let mut roots = RootCertStore::empty();
    let loaded = rustls_native_certs::load_native_certs();
    roots.add_parsable_certificates(loaded.certs);
    if let Some(ca) = ca {
        // The file the connection names is not skimmed: what does not read
        // as a certificate, or is not taken as a root, fails the connection.
        let pem = std::fs::read(ca).map_err(|e| format!("{}: {e}", ca.display()))?;
        for cert in CertificateDer::pem_slice_iter(&pem) {
            let cert = cert.map_err(|e| format!("{}: {e}", ca.display()))?;
            roots
                .add(cert)
                .map_err(|e| format!("{}: {e}", ca.display()))?;
        }
    }
    let ring = Arc::new(provider());
    let algs = ring.signature_verification_algorithms.all;
    let builder = rustls::ClientConfig::builder_with_provider(Arc::clone(&ring))
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?;
    let mut config = match mode {
        // The certificate is not checked: only the handshake's signatures.
        TlsMode::Require => builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AnyServer {
                provider: Arc::clone(&ring),
            }))
            .with_no_client_auth(),
        // The chain, against the roots; not the name.
        TlsMode::VerifyCa => {
            let webpki = rustls::client::WebPkiServerVerifier::builder_with_provider(
                Arc::new(roots.clone()),
                Arc::clone(&ring),
            )
            .build()
            .map_err(|e| e.to_string())?;
            builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(ChainOnly {
                    roots,
                    webpki,
                    algs,
                }))
                .with_no_client_auth()
        }
        _ => builder.with_root_certificates(roots).with_no_client_auth(),
    };
    // No `http2` feature: HTTP/1.1 only.
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

/// rustls' ring provider. rustls 0.23.48 deprecates it for lacking
/// post-quantum key exchange; aws-lc-rs has it and is kept out of the
/// build on purpose (it needs cmake and a C toolchain).
#[expect(deprecated)]
fn provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// Accepts every certificate (`tls = "require"`).
struct AnyServer {
    /// Whose signature algorithms check the handshake's.
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl std::fmt::Debug for AnyServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AnyServer")
    }
}

impl ServerCertVerifier for AnyServer {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Checks the chain against the roots, not the name (`tls = "verify-ca"`):
/// what the server's certificate was issued for is the tunnel's business,
/// what issued it is ours.
#[derive(Debug)]
struct ChainOnly {
    roots: RootCertStore,
    /// The verifier the handshake's signatures are checked with.
    webpki: Arc<rustls::client::WebPkiServerVerifier>,
    algs: Algorithms,
}

impl ServerCertVerifier for ChainOnly {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        // The type is published under `server` (it verifies client
        // certificates there): it is the same parsed certificate here.
        let cert = rustls::server::ParsedCertificate::try_from(end_entity)?;
        rustls::client::verify_server_cert_signed_by_trust_anchor(
            &cert,
            &self.roots,
            intermediates,
            now,
            self.algs,
        )?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.webpki.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.webpki.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.webpki.supported_verify_schemes()
    }
}
