//! TLS for RDP. The certificate chain is not validated (RDP servers mostly use self-signed
//! certificates); instead the server key is pinned by fingerprint, like SSH. Unlike
//! `ironrdp-tls`, the handshake signature IS verified, so a peer that merely replays a
//! server's public certificate cannot complete the handshake (without this, pinning is moot).

use std::io;
use std::sync::Arc;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::crypto::{self, WebPkiSupportedAlgorithms};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{self, DigitallySignedStruct, SignatureScheme};
use x509_cert::der::Decode as _;

#[derive(Debug)]
pub struct PinnedKeyVerifier(pub WebPkiSupportedAlgorithms);

impl ServerCertVerifier for PinnedKeyVerifier {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        // The key is checked against the pinned fingerprint right after the handshake,
        // before any credential is sent.
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        crypto::verify_tls12_signature(message, cert, dss, &self.0)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        crypto::verify_tls13_signature(message, cert, dss, &self.0)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_schemes()
    }
}

/// TLS handshake; returns the stream and the server's public key (the contents of the
/// certificate's subjectPublicKey BIT STRING, without the algorithm identifier, as CredSSP uses it).
#[expect(
    deprecated,
    reason = "ring has no post-quantum key exchange; the other provider needs a C compiler"
)]
pub async fn upgrade<S>(stream: S, host: &str) -> io::Result<(TlsStream<S>, Vec<u8>)>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(PinnedKeyVerifier(
        provider.signature_verification_algorithms,
    ));
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    // CredSSP does not support TLS session resumption.
    config.resumption = rustls::client::Resumption::disabled();
    // A zone (fe80::1%eth0) is for the socket only; TLS knows no zones.
    let host = host.split_once('%').map_or(host, |(ip, _)| ip);
    let name = ServerName::try_from(host.to_owned()).map_err(io::Error::other)?;
    let mut tls = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, stream)
        .await?;
    tls.flush().await?;
    let der = tls
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|c| c.first())
        .ok_or_else(|| io::Error::other("server sent no certificate"))?;
    let cert = x509_cert::Certificate::from_der(der).map_err(io::Error::other)?;
    let key = cert
        .tbs_certificate()
        .subject_public_key_info()
        .subject_public_key
        .as_bytes()
        .ok_or_else(|| io::Error::other("unusable server public key"))?
        .to_vec();
    Ok((tls, key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::PrivateKeyDer;
    use rustls::pki_types::pem::PemObject as _;
    use rustls::server::{ClientHello, ResolvesServerCert};
    use rustls::sign::CertifiedKey;

    /// Serves the fixture certificate but signs the handshake with `key_file`.
    #[derive(Debug)]
    struct Fixed(Arc<CertifiedKey>);
    impl ResolvesServerCert for Fixed {
        fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
            Some(self.0.clone())
        }
    }

    #[expect(
        deprecated,
        reason = "ring has no post-quantum key exchange; the other provider needs a C compiler"
    )]
    async fn server(key_file: &str) -> u16 {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
        let cert = CertificateDer::from_pem_file(format!("{dir}/cert.pem")).unwrap();
        let key = PrivateKeyDer::from_pem_file(format!("{dir}/{key_file}")).unwrap();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let signer = provider.key_provider.load_private_key(key).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(Fixed(Arc::new(CertifiedKey::new(
                vec![cert],
                signer,
            )))));
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let _ = acceptor.accept(s).await;
                });
            }
        });
        port
    }

    async fn handshake(port: u16) -> io::Result<Vec<u8>> {
        let s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
        upgrade(s, "127.0.0.1").await.map(|(_, key)| key)
    }

    #[tokio::test]
    async fn handshake_requires_the_certificates_private_key() {
        let genuine = handshake(server("key.pem").await).await;
        assert!(genuine.is_ok(), "{genuine:?}");
        // Replaying a server's public certificate without its private key must fail,
        // otherwise pinning the certificate's key proves nothing.
        assert!(handshake(server("other_key.pem").await).await.is_err());
    }
}
