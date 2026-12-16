//! The fleet's private certificate authority: ML-DSA-65 certificates only.

use anyhow::Result;
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, PKCS_ML_DSA_65,
};
use time::{Duration, OffsetDateTime};

/// A certificate and its private key, as PEM text.
pub struct Pair {
    pub cert: String,
    pub key: String,
}

fn params(name: &str, days: i64) -> CertificateParams {
    let mut p = CertificateParams::default();
    p.distinguished_name = DistinguishedName::new();
    p.distinguished_name.push(DnType::CommonName, name);
    p.not_before = OffsetDateTime::now_utc() - Duration::hours(1);
    p.not_after = OffsetDateTime::now_utc() + Duration::days(days);
    p
}

fn ca_params() -> CertificateParams {
    let mut p = params("private CA", 3650);
    p.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    p.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    p
}

/// Makes a self-signed CA, valid for 10 years.
pub fn create() -> Result<Pair> {
    let key = KeyPair::generate_for(&PKCS_ML_DSA_65)?;
    Ok(Pair { cert: ca_params().self_signed(&key)?.pem(), key: key.serialize_pem() })
}

/// Makes a server certificate for an address or name, valid for 2 years. The CA's
/// certificate is appended, because clients know only its fingerprint. The names in
/// both say nothing: anyone who can connect sees them.
pub fn issue(ca: &Pair, host: &str) -> Result<Pair> {
    let key = KeyPair::generate_for(&PKCS_ML_DSA_65)?;
    let mut p = params("server", 730);
    p.subject_alt_names = CertificateParams::new(vec![host.trim_matches(['[', ']']).into()])?.subject_alt_names;
    p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let cert = p.signed_by(&key, &Issuer::new(ca_params(), KeyPair::from_pem(&ca.key)?))?;
    Ok(Pair { cert: cert.pem() + &ca.cert, key: key.serialize_pem() })
}
