//! Hybrid signatures: every signature is an Ed25519 signature AND an ML-DSA-65
//! (FIPS 204) signature over the same message, and checking requires both.
//! Each use (tokens, reports, devices) signs under its own name, so a signature made for
//! one can never be replayed as the other.

use anyhow::{Result, anyhow, ensure};
use aws_lc_rs::signature::{
    ED25519, Ed25519KeyPair, KeyPair, ML_DSA_65, ML_DSA_65_SIGNING, PqdsaKeyPair, UnparsedPublicKey,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

const ED_SEED: usize = 32;
const ED_PUBLIC: usize = 32;
const ED_SIGNATURE: usize = 64;

pub fn encode(b: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(b)
}

/// The usual form, as terminals want it.
pub fn encode_standard(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

pub fn decode(s: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(s).ok()
}

/// What a signature is for.
#[derive(Clone, Copy)]
pub enum Use {
    /// The control server's access tokens.
    Token,
    /// A model PC's reports.
    Report,
    /// A user's device showing who it is.
    Device,
}

/// The bytes that are signed: the use, a zero byte (no name contains one), the message.
fn framed(what: Use, msg: &[u8]) -> Vec<u8> {
    let name: &[u8] = match what {
        Use::Token => b"fleet-token-v2\0",
        Use::Report => b"fleet-report-v2\0",
        Use::Device => b"fleet-device-v2\0",
    };
    [name, msg].concat()
}

/// A private key, stored as the two 32-byte seeds.
#[derive(Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SigningKey {
    seeds: [u8; 64],
    ed: Ed25519KeyPair,
    ml: PqdsaKeyPair,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct VerifyingKey(Vec<u8>);

impl SigningKey {
    pub fn generate() -> Self {
        Self::from_seeds(crate::random()).expect("new key")
    }

    fn from_seeds(seeds: [u8; 64]) -> Result<Self> {
        let (ed, ml) = seeds.split_at(ED_SEED);
        Ok(Self {
            ed: Ed25519KeyPair::from_seed_unchecked(ed).map_err(|_| anyhow!("bad Ed25519 seed"))?,
            ml: PqdsaKeyPair::from_seed(&ML_DSA_65_SIGNING, ml).map_err(|_| anyhow!("bad ML-DSA seed"))?,
            seeds,
        })
    }

    pub fn public(&self) -> VerifyingKey {
        VerifyingKey([self.ed.public_key().as_ref(), self.ml.public_key().as_ref()].concat())
    }

    pub fn sign(&self, what: Use, msg: &[u8]) -> String {
        let msg = framed(what, msg);
        let mut sig = vec![0; ED_SIGNATURE + ML_DSA_65_SIGNING.signature_len()];
        sig[..ED_SIGNATURE].copy_from_slice(self.ed.sign(&msg).as_ref());
        self.ml.sign(&msg, &mut sig[ED_SIGNATURE..]).expect("ML-DSA signing");
        encode(&sig)
    }

    /// Shows the other end of one TLS connection that we hold this key. `binding` is
    /// the connection's own value, so a proof is useless on any other connection.
    pub fn prove(&self, binding: &[u8]) -> String {
        format!("{}.{}", String::from(self.public()), self.sign(Use::Device, binding))
    }

    /// A token is "<claims>.<signature>".
    pub fn token(&self, claims: &impl Serialize) -> String {
        let payload = encode(&serde_json::to_vec(claims).expect("claims"));
        let sig = self.sign(Use::Token, payload.as_bytes());
        format!("{payload}.{sig}")
    }
}

/// The ID of the device that made a proof for this connection.
pub fn proven_device(proof: &str, binding: &[u8]) -> Option<String> {
    let (key, sig) = proof.split_once('.')?;
    let key = VerifyingKey::try_from(key.to_string()).ok()?;
    key.verify(Use::Device, binding, sig).then(|| key.id())
}

impl VerifyingKey {
    /// A short name for the key.
    pub fn id(&self) -> String {
        crate::sha256(&self.0)
    }

    /// Checks both halves; either one failing is a failure.
    pub fn verify(&self, what: Use, msg: &[u8], sig: &str) -> bool {
        let msg = framed(what, msg);
        let Some((ed, ml)) =
            decode(sig).and_then(|s| Some((s.get(..ED_SIGNATURE)?.to_vec(), s[ED_SIGNATURE..].to_vec())))
        else {
            return false;
        };
        let (ed_key, ml_key) = self.0.split_at(ED_PUBLIC);
        UnparsedPublicKey::new(&ED25519, ed_key).verify(&msg, &ed).is_ok()
            && UnparsedPublicKey::new(&ML_DSA_65, ml_key).verify(&msg, &ml).is_ok()
    }

    /// The claims of a token whose signatures are good. Expiry and the
    /// rest are up to the caller.
    pub fn open_token<T: DeserializeOwned>(&self, token: &str) -> Option<T> {
        let (payload, sig) = token.split_once('.')?;
        if !self.verify(Use::Token, payload.as_bytes(), sig) {
            return None;
        }
        serde_json::from_slice(&decode(payload)?).ok()
    }
}

impl TryFrom<String> for SigningKey {
    type Error = anyhow::Error;
    fn try_from(s: String) -> Result<Self> {
        let seeds = decode(&s).and_then(|b| b.try_into().ok()).ok_or_else(|| anyhow!("not a signing key"))?;
        Self::from_seeds(seeds)
    }
}

impl From<SigningKey> for String {
    fn from(k: SigningKey) -> String {
        encode(&k.seeds)
    }
}

impl Clone for SigningKey {
    fn clone(&self) -> Self {
        Self::from_seeds(self.seeds).expect("existing key")
    }
}

impl TryFrom<String> for VerifyingKey {
    type Error = anyhow::Error;
    fn try_from(s: String) -> Result<Self> {
        let b = decode(&s).ok_or_else(|| anyhow!("not a public key"))?;
        ensure!(b.len() == ED_PUBLIC + ML_DSA_65_SIGNING.public_key_len(), "not a public key");
        Ok(Self(b))
    }
}

impl From<VerifyingKey> for String {
    fn from(k: VerifyingKey) -> String {
        encode(&k.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn halves(sig: &str) -> (Vec<u8>, Vec<u8>) {
        let mut s = decode(sig).unwrap();
        let ml = s.split_off(ED_SIGNATURE);
        (s, ml)
    }

    #[test]
    fn tokens_need_both_signatures() {
        let key = SigningKey::generate();
        let public = key.public();
        let token = key.token(&"alice");
        assert_eq!(public.open_token::<String>(&token).as_deref(), Some("alice"));

        let (payload, sig) = token.split_once('.').unwrap();
        let other = key.token(&"mallory");
        let (other_payload, other_sig) = other.split_once('.').unwrap();
        let ((ed, ml), (other_ed, other_ml)) = (halves(sig), halves(other_sig));
        let with = |p: &str, ed: &[u8], ml: &[u8]| format!("{p}.{}", encode(&[ed, ml].concat()));
        for (what, bad) in [
            ("other claims", with(other_payload, &ed, &ml)),
            ("bad ML-DSA half", with(payload, &ed, &other_ml)),
            ("bad Ed25519 half", with(payload, &other_ed, &ml)),
            ("no ML-DSA half", with(payload, &ed, &[])),
            ("no signature", format!("{payload}.")),
            ("nothing", String::new()),
        ] {
            assert!(public.open_token::<String>(&bad).is_none(), "accepted: {what}");
        }
        assert!(SigningKey::generate().public().open_token::<String>(&token).is_none(), "accepted under another key");
    }

    #[test]
    fn a_signature_is_good_for_one_use() {
        let key = SigningKey::generate();
        let sig = key.sign(Use::Report, b"x");
        assert!(key.public().verify(Use::Report, b"x", &sig));
        assert!(!key.public().verify(Use::Token, b"x", &sig));
    }

    #[test]
    fn a_proof_is_good_for_one_connection() {
        let key = SigningKey::generate();
        let proof = key.prove(b"this connection");
        assert_eq!(proven_device(&proof, b"this connection"), Some(key.public().id()));
        assert_eq!(proven_device(&proof, b"another connection"), None);
        let (_, sig) = proof.split_once('.').unwrap();
        let theirs = String::from(SigningKey::generate().public());
        assert_eq!(proven_device(&format!("{theirs}.{sig}"), b"this connection"), None);
        assert_eq!(proven_device("", b""), None);
    }

    #[test]
    fn keys_survive_storage() {
        let key = SigningKey::generate();
        let again: SigningKey = serde_json::from_str(&serde_json::to_string(&key).unwrap()).unwrap();
        let public: VerifyingKey = serde_json::from_str(&serde_json::to_string(&key.public()).unwrap()).unwrap();
        assert!(public.verify(Use::Token, b"m", &again.sign(Use::Token, b"m")));
        assert!(serde_json::from_str::<VerifyingKey>("\"AAAA\"").is_err());
        assert!(serde_json::from_str::<SigningKey>("\"AAAA\"").is_err());
    }
}
