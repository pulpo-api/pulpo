//! Company licences (B12.1): a key signed with Pulpo's licence key (Ed25519) that Pulpo
//! checks without a connection. Pulpo is complete and free for everyone; a licence only
//! changes what About says. Nothing is ever blocked, not even with an expired licence.
//!
//! A key is `PULPO1-<terms>.<signature>`, both in base64url: the terms are JSON, the
//! signature is over the terms' bytes as they travel. Spaces and line breaks are ignored,
//! so a key copied from an e-mail still works.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ring::signature::{self, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

const PREFIX: &str = "PULPO1-";
const LICENSE_FILE: &str = "license.txt";

/// Public half of Pulpo's licence key; the private half never leaves the owner's computer.
const PUBLIC_KEY: &str = "AArwiK8sLfwGkn5r8rsue1L0Tyw4o5NhP6pi5orGtqc";

/// What a licence says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Terms {
    /// Short id for support and renewals.
    pub id: String,
    pub company: String,
    /// People who use Pulpo at the company.
    pub seats: u32,
    /// `YYYY-MM-DD`.
    pub issued: String,
    /// `YYYY-MM-DD`, the last day it is valid.
    pub expires: String,
    /// Bugs from the company go first.
    #[serde(default)]
    pub priority_support: bool,
}

/// A checked licence and whether it is still in time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct License {
    #[serde(flatten)]
    pub terms: Terms,
    pub expired: bool,
}

/// Turns a 32-byte seed into Pulpo's signing key and the public key that checks it.
pub fn keypair(seed: &[u8]) -> Result<(Ed25519KeyPair, Vec<u8>), String> {
    let pair = Ed25519KeyPair::from_seed_unchecked(seed)
        .map_err(|_| "the licence seed must be 32 bytes")?;
    let public = pair.public_key().as_ref().to_vec();
    Ok((pair, public))
}

/// A licence key for these terms (only the owner's licence tool calls this).
pub fn issue(terms: &Terms, signer: &Ed25519KeyPair) -> String {
    let body = URL_SAFE_NO_PAD.encode(serde_json::to_vec(terms).unwrap_or_default());
    let sig = URL_SAFE_NO_PAD.encode(signer.sign(body.as_bytes()).as_ref());
    format!("{PREFIX}{body}.{sig}")
}

/// The terms of a key signed by the holder of `public_key`.
pub fn verify_with(key: &str, public_key: &[u8]) -> Result<Terms, String> {
    let key: String = key.chars().filter(|c| !c.is_whitespace()).collect();
    let rest = key
        .strip_prefix(PREFIX)
        .ok_or("This is not a Pulpo licence key: it starts with PULPO1-")?;
    let (body, sig) = rest
        .split_once('.')
        .ok_or("The licence key is cut: copy all of it")?;
    let sig = URL_SAFE_NO_PAD
        .decode(sig)
        .map_err(|_| "The licence key is cut: copy all of it")?;
    UnparsedPublicKey::new(&signature::ED25519, public_key)
        .verify(body.as_bytes(), &sig)
        .map_err(|_| "This licence key was not issued by Pulpo or was changed")?;
    let json = URL_SAFE_NO_PAD
        .decode(body)
        .map_err(|_| "The licence key is cut: copy all of it")?;
    serde_json::from_slice(&json).map_err(|e| format!("The licence key cannot be read: {e}"))
}

/// The licence in `key`, checked against Pulpo's public key, as of `today` (`YYYY-MM-DD`).
pub fn check(key: &str, today: &str) -> Result<License, String> {
    let public = URL_SAFE_NO_PAD
        .decode(PUBLIC_KEY)
        .map_err(|_| "Pulpo's licence key is damaged")?;
    Ok(as_of(verify_with(key, &public)?, today))
}

fn as_of(terms: Terms, today: &str) -> License {
    let expired = terms.expires.as_str() < today;
    License { terms, expired }
}

/// Today's date (UTC), `YYYY-MM-DD`.
pub fn today() -> String {
    crate::docs::today()
}

/// The date `days` from today (UTC), `YYYY-MM-DD`, for the licence tool.
pub fn in_days(days: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    let (y, m, d) = crate::docs::civil((now / 86_400) as i64 + days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The licence saved on this computer, if any (checked as of today).
pub fn load(config_dir: &Path) -> Option<Result<License, String>> {
    let key = fs::read_to_string(config_dir.join(LICENSE_FILE)).ok()?;
    let key = key.trim();
    (!key.is_empty()).then(|| check(key, &today()))
}

/// Checks `key` and keeps it on this computer (the app's config folder, not the repository).
pub fn save(config_dir: &Path, key: &str) -> Result<License, String> {
    let license = check(key, &today())?;
    fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let key: String = key.chars().filter(|c| !c.is_whitespace()).collect();
    fs::write(config_dir.join(LICENSE_FILE), key + "\n").map_err(|e| e.to_string())?;
    Ok(license)
}

/// Forgets the licence on this computer.
pub fn remove(config_dir: &Path) -> Result<(), String> {
    match fs::remove_file(config_dir.join(LICENSE_FILE)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terms() -> Terms {
        Terms {
            id: "L-0001".into(),
            company: "Acme".into(),
            seats: 12,
            issued: "2026-12-17".into(),
            expires: "2027-12-16".into(),
            priority_support: true,
        }
    }

    #[test]
    fn a_signed_key_gives_its_terms_and_ignores_line_breaks() {
        let (signer, public) = keypair(&[7; 32]).unwrap();
        let key = issue(&terms(), &signer);
        assert!(key.starts_with("PULPO1-"));
        let broken = format!("  {}\n{}  ", &key[..30], &key[30..]);
        assert_eq!(verify_with(&broken, &public).unwrap(), terms());
    }

    #[test]
    fn a_changed_or_foreign_key_is_refused() {
        let (signer, public) = keypair(&[7; 32]).unwrap();
        let key = issue(&terms(), &signer);
        let mut more = terms();
        more.seats = 500;
        let forged_body = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&more).unwrap());
        let sig = key.split_once('.').unwrap().1;
        let forged = format!("{PREFIX}{forged_body}.{sig}");
        assert!(verify_with(&forged, &public)
            .unwrap_err()
            .contains("not issued by Pulpo"));

        let (other, _) = keypair(&[9; 32]).unwrap();
        assert!(verify_with(&issue(&terms(), &other), &public).is_err());
        assert!(verify_with("hello", &public)
            .unwrap_err()
            .contains("PULPO1-"));
        assert!(verify_with("PULPO1-abc", &public)
            .unwrap_err()
            .contains("cut"));
    }

    #[test]
    fn a_licence_expires_after_its_last_day_and_blocks_nothing() {
        assert!(!as_of(terms(), "2027-12-16").expired);
        assert!(as_of(terms(), "2027-12-17").expired);
    }

    #[test]
    fn pulpos_public_key_is_a_real_key() {
        let public = URL_SAFE_NO_PAD.decode(PUBLIC_KEY).unwrap();
        assert_eq!(public.len(), 32);
        // A key from another signer is refused with Pulpo's own key.
        let (signer, _) = keypair(&[1; 32]).unwrap();
        assert!(check(&issue(&terms(), &signer), "2027-01-01").is_err());
    }

    #[test]
    fn keeps_the_key_on_this_computer_and_forgets_it() {
        let dir = std::env::temp_dir().join(format!("pulpo-license-{}", uuid::Uuid::new_v4()));
        assert!(load(&dir).is_none());
        assert!(save(&dir, "PULPO1-nope.nope").is_err());
        assert!(!dir.join(LICENSE_FILE).exists());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(LICENSE_FILE), "PULPO1-x.y\n").unwrap();
        assert!(load(&dir).unwrap().is_err());
        remove(&dir).unwrap();
        remove(&dir).unwrap();
        assert!(load(&dir).is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
