//! The TLS settings every connection uses.
//!
//! TLS 1.3 with the hybrid X25519MLKEM768 key exchange and nothing else, so a
//! classical-only peer fails the handshake instead of silently downgrading.
//! Certificates (the CA's and the servers') are ML-DSA-65 (FIPS 204), so server
//! authentication is post-quantum too: no other kind of signature is understood.
//!
//! Servers send their CA certificate along with their own. Clients know only the
//! CA's fingerprint, from the invite or the bundle, and trust that CA alone.

use anyhow::{Context, Result};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore, ServerConfig, SignatureScheme,
    client::{
        WebPkiServerVerifier,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    crypto::{CryptoProvider, WebPkiSupportedAlgorithms, aws_lc_rs as lc, verify_tls13_signature},
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime, pem::PemObject},
    version::TLS13,
};
use std::sync::Arc;

fn provider() -> Arc<CryptoProvider> {
    static ML_DSA_65: WebPkiSupportedAlgorithms = WebPkiSupportedAlgorithms {
        all: &[webpki::aws_lc_rs::ML_DSA_65],
        mapping: &[(SignatureScheme::ML_DSA_65, &[webpki::aws_lc_rs::ML_DSA_65])],
    };
    Arc::new(CryptoProvider {
        cipher_suites: vec![
            lc::cipher_suite::TLS13_AES_256_GCM_SHA384,
            lc::cipher_suite::TLS13_CHACHA20_POLY1305_SHA256,
        ],
        kx_groups: vec![lc::kx_group::X25519MLKEM768],
        signature_verification_algorithms: ML_DSA_65,
        ..lc::default_provider()
    })
}

/// "sha256:<hex>" of a certificate.
pub fn fingerprint(cert: &[u8]) -> String {
    format!("sha256:{}", crate::sha256(cert))
}

/// The fingerprint of the first certificate in PEM text.
pub fn pem_fingerprint(pem: &str) -> Result<String> {
    Ok(fingerprint(&CertificateDer::from_pem_slice(pem.as_bytes()).context("certificate")?))
}

/// Settings for a server with this certificate chain (its own, then the CA's).
pub fn server(chain_pem: &str, key_pem: &str) -> Result<Arc<ServerConfig>> {
    let chain =
        CertificateDer::pem_slice_iter(chain_pem.as_bytes()).collect::<Result<Vec<_>, _>>().context("certificate")?;
    let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes()).context("private key")?;
    let config = ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&TLS13])?
        .with_no_client_auth()
        .with_single_cert(chain, key)?;
    Ok(Arc::new(config))
}

/// Settings for a client that trusts only the CA with this fingerprint.
pub fn client(ca: &str) -> Result<Arc<ClientConfig>> {
    let provider = provider();
    let verifier = PinnedCa { fingerprint: ca.trim().to_lowercase(), provider: provider.clone() };
    let config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])?
        .dangerous() // the name for "with a verifier of your own"
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// The standard checks (chain, name, dates, purpose), against the one CA with the
/// right fingerprint.
#[derive(Debug)]
struct PinnedCa {
    fingerprint: String,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedCa {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer,
        others: &[CertificateDer],
        name: &ServerName,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let ca = others.iter().find(|c| fingerprint(c) == self.fingerprint).ok_or(CertificateError::UnknownIssuer)?;
        let mut roots = RootCertStore::empty();
        roots.add(ca.clone().into_owned())?;
        WebPkiServerVerifier::builder_with_provider(Arc::new(roots), self.provider.clone())
            .build()
            .map_err(|e| rustls::Error::General(e.to_string()))?
            .verify_server_cert(cert, &[], name, ocsp, now)
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 is not allowed".into()))
    }

    fn verify_tls13_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(msg, cert, sig, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{
        BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, PKCS_ECDSA_P256_SHA256, PKCS_ML_DSA_65,
        SignatureAlgorithm,
    };
    use rustls::{ClientConnection, NamedGroup, ServerConnection, Stream};
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
    };

    struct Made {
        chain: String,
        key: String,
        ca: CertificateDer<'static>,
    }

    /// A CA and a certificate for `host`, each with the given kind of key.
    fn made(ca_alg: &'static SignatureAlgorithm, alg: &'static SignatureAlgorithm, host: &str) -> Made {
        let ca_key = KeyPair::generate_for(ca_alg).unwrap();
        let mut params = CertificateParams::new(vec![]).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        let ca = params.self_signed(&ca_key).unwrap();
        let key = KeyPair::generate_for(alg).unwrap();
        let cert =
            CertificateParams::new(vec![host.into()]).unwrap().signed_by(&key, &Issuer::new(params, ca_key)).unwrap();
        Made { chain: cert.pem() + &ca.pem(), key: key.serialize_pem(), ca: ca.der().clone() }
    }

    /// One exchange over real sockets; the negotiated group, or the client's error.
    fn connect(server: Arc<ServerConfig>, client: Arc<ClientConfig>) -> Result<NamedGroup> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        std::thread::spawn(move || {
            let mut tcp = listener.accept().unwrap().0;
            let mut tls = ServerConnection::new(server).unwrap();
            let _ = Stream::new(&mut tls, &mut tcp).write_all(b"ok");
        });
        let mut tls = ClientConnection::new(client, "127.0.0.1".try_into()?)?;
        let mut tcp = TcpStream::connect(addr)?;
        Stream::new(&mut tls, &mut tcp).read_exact(&mut [0; 2])?;
        Ok(tls.negotiated_key_exchange_group().unwrap().name())
    }

    fn with_groups(groups: Vec<&'static dyn rustls::crypto::SupportedKxGroup>) -> Arc<CryptoProvider> {
        Arc::new(CryptoProvider { kx_groups: groups, ..lc::default_provider() })
    }

    #[test]
    fn hybrid_key_exchange_and_post_quantum_certificates_only() {
        let m = made(&PKCS_ML_DSA_65, &PKCS_ML_DSA_65, "127.0.0.1");
        let srv = server(&m.chain, &m.key).unwrap();
        let ca = fingerprint(&m.ca);
        assert_eq!(connect(srv.clone(), client(&ca).unwrap()).unwrap(), NamedGroup::X25519MLKEM768);

        // A classical-only client is refused, even one that trusts the CA.
        let mut roots = RootCertStore::empty();
        roots.add(m.ca.clone()).unwrap();
        for groups in [vec![lc::kx_group::X25519], vec![lc::kx_group::SECP256R1, lc::kx_group::SECP384R1]] {
            let classical = ClientConfig::builder_with_provider(with_groups(groups))
                .with_protocol_versions(&[&TLS13])
                .unwrap()
                .with_root_certificates(roots.clone())
                .with_no_client_auth();
            assert!(connect(srv.clone(), Arc::new(classical)).is_err());
        }

        // A classical-only server is refused.
        let chain = CertificateDer::pem_slice_iter(m.chain.as_bytes()).map(Result::unwrap).collect();
        let classical = ServerConfig::builder_with_provider(with_groups(vec![lc::kx_group::X25519]))
            .with_protocol_versions(&[&TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, PrivateKeyDer::from_pem_slice(m.key.as_bytes()).unwrap())
            .unwrap();
        assert!(connect(Arc::new(classical), client(&ca).unwrap()).is_err());
    }

    #[test]
    fn only_the_pinned_ca_is_trusted() {
        let good = made(&PKCS_ML_DSA_65, &PKCS_ML_DSA_65, "127.0.0.1");
        let evil = made(&PKCS_ML_DSA_65, &PKCS_ML_DSA_65, "127.0.0.1");
        let evil_server = server(&evil.chain, &evil.key).unwrap();
        assert!(connect(evil_server, client(&fingerprint(&good.ca)).unwrap()).is_err());

        // Sending the real CA's certificate along does not help.
        let both = evil.chain.clone() + &good.chain;
        let evil_server = server(&both, &evil.key).unwrap();
        assert!(connect(evil_server, client(&fingerprint(&good.ca)).unwrap()).is_err());

        // A certificate for another address is refused.
        let moved = made(&PKCS_ML_DSA_65, &PKCS_ML_DSA_65, "192.0.2.1");
        assert!(connect(server(&moved.chain, &moved.key).unwrap(), client(&fingerprint(&moved.ca)).unwrap()).is_err());
    }

    #[test]
    fn classical_certificates_are_refused_even_from_the_pinned_ca() {
        for (ca, leaf) in [
            (&PKCS_ECDSA_P256_SHA256, &PKCS_ECDSA_P256_SHA256),
            (&PKCS_ECDSA_P256_SHA256, &PKCS_ML_DSA_65),
            (&PKCS_ML_DSA_65, &PKCS_ECDSA_P256_SHA256),
        ] {
            let m = made(ca, leaf, "127.0.0.1");
            assert!(connect(server(&m.chain, &m.key).unwrap(), client(&fingerprint(&m.ca)).unwrap()).is_err());
        }
    }
}
