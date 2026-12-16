use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD as BASE64;
use chrono::Utc;
use rsa::{BoxedUint, Pkcs1v15Sign, PublicKey};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};

/// The one way a proof is signed that is taken.
const ALGORITHM: &str = "RS256";

/// How far apart the clocks may be, in seconds.
const TOLERANCE: i64 = 5;

/// Who an account is.
pub struct Identity {
    pub subject: String,
    pub email: String,
}

/// Why it is not known whose a proof is.
#[derive(Debug, PartialEq, Eq)]
pub enum Unproven {
    /// The issuer's keys could not be fetched, which leaves the proof
    /// unchecked and not wrong.
    NoKeys,
    Invalid,
}

/// The public keys of an issuer.
#[derive(Deserialize)]
pub struct Keys {
    keys: Vec<Key>,
}

#[derive(Deserialize)]
struct Key {
    kty: String,
    #[serde(default)]
    kid: String,
    #[serde(default)]
    n: String,
    #[serde(default)]
    e: String,
}

#[derive(Deserialize)]
struct Header {
    alg: String,
    #[serde(default)]
    kid: String,
}

#[derive(Deserialize)]
struct Claims {
    iss: String,
    aud: Audience,
    azp: Option<String>,
    exp: i64,
    /// It has to be there, whatever it says.
    #[serde(rename = "iat")]
    _iat: i64,
    sub: String,
    nonce: Option<String>,
    #[serde(default)]
    email: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Several(Vec<String>),
}

/// Checks a proof of identity: that one of the issuer's keys signed it, that
/// it is the issuer's, for this client, and not expired, and, when a nonce is
/// given, that it is of the sign-in that has it.
pub fn verify(
    proof: &str,
    keys: &Keys,
    issuer: &str,
    client_id: &str,
    nonce: Option<&str>,
) -> Result<Identity, Unproven> {
    let claims = signed(proof, keys).ok_or(Unproven::Invalid)?;

    let is_for = match &claims.aud {
        Audience::One(one) => one == client_id,
        Audience::Several(all) => {
            all.iter().any(|each| each == client_id) && (all.len() == 1 || claims.azp.is_some())
        }
    };

    let is_valid = claims.iss == issuer
        && is_for
        && claims.azp.is_none_or(|party| party == client_id)
        && Utc::now().timestamp() <= claims.exp.saturating_add(TOLERANCE)
        && !claims.sub.is_empty()
        && nonce.is_none_or(|nonce| claims.nonce.as_deref() == Some(nonce));

    if !is_valid {
        return Err(Unproven::Invalid);
    }

    Ok(Identity {
        subject: claims.sub,
        email: claims.email,
    })
}

/// What a proof claims, when one of the keys signed it.
fn signed(proof: &str, keys: &Keys) -> Option<Claims> {
    let (content, signature) = proof.rsplit_once('.')?;
    let (header, claims) = content.split_once('.')?;

    let header: Header = part(header)?;

    if header.alg != ALGORITHM {
        return None;
    }

    // A proof that names no key can only be of an issuer with one.
    let key = keys.keys.iter().find(|key| {
        key.kty == "RSA"
            && (key.kid == header.kid || (header.kid.is_empty() && keys.keys.len() == 1))
    })?;

    key.public()?
        .verify(
            Pkcs1v15Sign::new::<Sha256>(),
            &Sha256::digest(content),
            &BASE64.decode(signature).ok()?,
        )
        .ok()?;

    part(claims)
}

impl Key {
    fn public(&self) -> Option<PublicKey> {
        let number = |written: &str| {
            let bytes = BASE64.decode(written).ok()?;

            Some(BoxedUint::from_be_slice_vartime(&bytes))
        };

        PublicKey::new(number(&self.n)?, number(&self.e)?).ok()
    }
}

/// Reads one part of a proof.
fn part<T: DeserializeOwned>(written: &str) -> Option<T> {
    serde_json::from_slice(&BASE64.decode(written).ok()?).ok()
}
