//! Codes of authenticator apps as in RFC 6238 (SHA-1, 6 digits, 30 seconds), and recovery codes.

use anyhow::anyhow;
use kurogane_core::{account::TwoFactorSetup, branding::NAME};
use qrcodegen::{QrCode, QrCodeEcc};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use totp_rs::{Builder, Secret, Totp};

use super::secrets::random;

const RECOVERY_CODES: usize = 10;

/// What someone typed as a code.
pub enum Code {
    /// Six digits from an app.
    App(String),
    /// The SHA-256 of a recovery code.
    Recovery(Vec<u8>),
}

/// Spaces, hyphens and letter case do not matter.
pub fn parse(typed: &str) -> Code {
    let code: String = typed
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .flat_map(char::to_lowercase)
        .collect();
    if code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()) {
        Code::App(code)
    } else {
        Code::Recovery(Sha256::digest(code).to_vec())
    }
}

fn totp(secret: &[u8], account: &str, panel: &str) -> anyhow::Result<Totp> {
    Builder::new()
        .with_secret(secret.to_vec())
        // A colon ends the issuer in the address, so one in the name cannot stay.
        .with_issuer(Some(panel.replace(':', " ")))
        .with_account_name(account)
        .build()
        .map_err(|error| anyhow!("not a two-factor secret: {error}"))
}

/// The step that `code` is for, if it is the one of now, the one before or the one after.
pub fn step_of(secret: &[u8], code: &str, now: OffsetDateTime) -> anyhow::Result<Option<i64>> {
    let now = u64::try_from(now.unix_timestamp())?;
    Ok(totp(secret, "account", NAME)?
        .check(code, now)
        .and_then(|step| i64::try_from(step).ok()))
}

/// A new secret, and what the person needs to add it to their app.
pub fn setup(account: &str, panel: &str) -> anyhow::Result<([u8; 20], TwoFactorSetup)> {
    let secret = random::<20>()?;
    let totp = totp(&secret, account, panel)?;
    let otpauth_url = totp
        .to_url()
        .map_err(|error| anyhow!("no address for the app: {error}"))?;
    let qr = qr(&otpauth_url)?;
    let shown = TwoFactorSetup {
        secret: totp.secret().to_base32(),
        otpauth_url,
        qr,
    };
    Ok((secret, shown))
}

fn qr(text: &str) -> anyhow::Result<Vec<String>> {
    let code = QrCode::encode_text(text, QrCodeEcc::Medium)
        .map_err(|_| anyhow!("too long for a QR code"))?;
    Ok((0..code.size())
        .map(|y| {
            (0..code.size())
                .map(|x| if code.get_module(x, y) { '1' } else { '0' })
                .collect()
        })
        .collect())
}

/// Ten codes of 80 random bits to show once, and the hashes to keep.
pub fn recovery_codes() -> anyhow::Result<(Vec<String>, Vec<Vec<u8>>)> {
    let mut codes = Vec::new();
    let mut hashes = Vec::new();
    for _ in 0..RECOVERY_CODES {
        let plain = Secret::new(Box::new(random::<10>()?))
            .to_base32()
            .to_lowercase();
        hashes.push(Sha256::digest(&plain).to_vec());
        let groups: Vec<&str> = [0, 4, 8, 12].map(|at| &plain[at..at + 4]).to_vec();
        codes.push(groups.join("-"));
    }
    Ok((codes, hashes))
}

#[cfg(test)]
mod tests {
    use time::OffsetDateTime;

    use super::{Code, NAME, parse, recovery_codes, setup, step_of};

    /// The secret and vectors of RFC 6238, appendix B, cut to six digits.
    #[test]
    fn codes_are_those_of_the_rfc_one_step_either_way() {
        let secret = b"12345678901234567890";
        let at = |time| OffsetDateTime::from_unix_timestamp(time).expect("time");
        for now in [59 - 30, 59, 59 + 30] {
            assert_eq!(
                step_of(secret, "287082", at(now)).expect("checked"),
                Some(1)
            );
        }
        assert_eq!(step_of(secret, "287082", at(120)).expect("checked"), None);
        assert_eq!(
            step_of(secret, "081804", at(1_111_111_109)).expect("checked"),
            Some(37_037_036)
        );
    }

    #[test]
    fn spaces_hyphens_and_case_do_not_matter() {
        assert!(matches!(parse(" 123 -456 "), Code::App(code) if code == "123456"));
        let (codes, hashes) = recovery_codes().expect("codes");
        assert_eq!((codes.len(), hashes.len()), (10, 10));
        for (code, hash) in codes.iter().zip(&hashes) {
            assert_eq!(code.len(), 19, "{code}");
            for typed in [code.to_uppercase(), code.replace('-', " ")] {
                assert!(matches!(parse(&typed), Code::Recovery(found) if found == *hash));
            }
        }
    }

    #[test]
    fn a_setup_names_the_account_and_draws_a_square() {
        let (_, named) = setup("ada", "Iron: Works").expect("setup");
        assert!(
            named
                .otpauth_url
                .starts_with("otpauth://totp/Iron%20%20Works:ada?")
        );
        let (_, shown) = setup("ada", NAME).expect("setup");
        assert!(
            shown
                .otpauth_url
                .starts_with("otpauth://totp/Kurogane:ada?")
        );
        assert!(shown.otpauth_url.contains(&shown.secret));
        assert!(shown.qr.iter().all(|row| row.len() == shown.qr.len()));
        assert!(shown.qr[0].starts_with("1111111"));
    }
}
