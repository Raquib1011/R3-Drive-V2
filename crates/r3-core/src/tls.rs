//! TLS with a self-signed certificate created on first run.
//!
//! There is no certificate authority on an offline LAN, so clients trust a
//! server by its certificate's SHA-256 fingerprint: the sharer reads it off
//! their screen (or a QR code), and the client pins it. Passwords are never
//! part of this; they're only ever told in person.

use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
};

use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider},
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
    DigitallySignedStruct, SignatureScheme,
};
use sha2::{Digest, Sha256};

pub type Fingerprint = [u8; 32];

// rustls marks the ring provider deprecated because it lacks post-quantum
// key exchange. Classic ECDHE is fine for an offline LAN, and ring builds
// with plain GCC (aws-lc-rs would need CMake + NASM).
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// The server's certificate and private key (DER).
pub struct TlsIdentity {
    cert_der: Vec<u8>,
    key_der: Vec<u8>,
}

impl TlsIdentity {
    /// Loads `<data_dir>/tls/{cert,key}.der`, generating them the first time.
    pub fn load_or_create(data_dir: &Path) -> std::io::Result<Self> {
        let dir = data_dir.join("tls");
        let cert_path = dir.join("cert.der");
        let key_path = dir.join("key.der");
        if cert_path.is_file() && key_path.is_file() {
            return Ok(Self { cert_der: fs::read(&cert_path)?, key_der: fs::read(&key_path)? });
        }
        fs::create_dir_all(&dir)?;
        let id = Self::generate()?;
        fs::write(&key_path, &id.key_der)?;
        fs::write(&cert_path, &id.cert_der)?;
        Ok(id)
    }

    /// A fresh in-memory identity (tests, or a throwaway server).
    pub fn generate() -> std::io::Result<Self> {
        let ck = rcgen::generate_simple_self_signed(vec!["r3-drive.local".to_string()])
            .map_err(std::io::Error::other)?;
        Ok(Self { cert_der: ck.cert.der().to_vec(), key_der: ck.key_pair.serialize_der() })
    }

    pub fn fingerprint(&self) -> Fingerprint {
        Sha256::digest(&self.cert_der).into()
    }

    pub fn server_config(&self) -> Result<Arc<rustls::ServerConfig>, rustls::Error> {
        let mut cfg = rustls::ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(self.cert_der.clone())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key_der.clone())),
            )?;
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Arc::new(cfg))
    }
}

/// `AB:CD:...` (32 groups).
pub fn format_fingerprint(fp: &Fingerprint) -> String {
    fp.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

/// Accepts the formatted form or plain hex, any case, with `:`/spaces/`-`.
pub fn parse_fingerprint(s: &str) -> Option<Fingerprint> {
    let hex: String = s.chars().filter(|c| !matches!(c, ':' | ' ' | '-')).collect();
    if hex.len() != 64 || !hex.is_ascii() {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

// ---------- client side ----------

/// Accepts exactly one certificate: the pinned one. `seen` records what the
/// server presented (or, when `pinned` is `None`, just records it and fails
/// the handshake, which is how a client reads a fingerprint without sending
/// anything).
#[derive(Debug)]
struct PinnedVerifier {
    pinned: Option<Fingerprint>,
    seen: Arc<Mutex<Option<Fingerprint>>>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let fp: Fingerprint = Sha256::digest(end_entity.as_ref()).into();
        *self.seen.lock().unwrap_or_else(|e| e.into_inner()) = Some(fp);
        match self.pinned {
            Some(p) if p == fp => Ok(ServerCertVerified::assertion()),
            Some(_) => Err(rustls::Error::General("server certificate fingerprint does not match".into())),
            None => Err(rustls::Error::General("fingerprint probe only".into())),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// Client config that only accepts `pinned` (or, with `None`, accepts
/// nothing but records the fingerprint in the returned slot).
pub fn client_config(pinned: Option<Fingerprint>) -> (Arc<rustls::ClientConfig>, Arc<Mutex<Option<Fingerprint>>>) {
    let seen = Arc::new(Mutex::new(None));
    let provider = provider();
    let verifier = PinnedVerifier { pinned, seen: seen.clone(), provider: provider.clone() };
    let mut cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("ring provider supports the default TLS versions")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    (Arc::new(cfg), seen)
}
