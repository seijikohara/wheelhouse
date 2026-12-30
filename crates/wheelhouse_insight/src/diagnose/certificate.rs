//! The expiry of certificates in Secrets.

use base64ct::{Base64, Encoding as _};
use jiff::{SignedDuration, Timestamp};
use serde_json::Value;
use x509_cert::Certificate;

use super::{Diagnosis, Draft};
use crate::{
    ObjectRef, Problem, Severity,
    age::long_duration,
    ingress::tls_secrets,
    object::{name, namespace, text},
};

/// A person needs some days to replace a certificate.
const WARNING_PERIOD: SignedDuration = SignedDuration::from_hours(14 * 24);

/// The part of its life that a certificate has left when the renewal is late.
///
/// `cert-manager` renews a certificate when one third of its life is left. A
/// certificate for one day thus gives no warning in its last 14 days.
const LATE_PART: i32 = 5;

/// The time in which a certificate is valid.
#[derive(Clone, Copy, Debug)]
struct Validity {
    start: Timestamp,
    end: Timestamp,
}

impl<'a> Diagnosis<'_, 'a> {
    pub(super) fn check_certificates(&mut self) {
        for secret in self.snapshot.of_kind("", "Secret") {
            if secret["type"] != "kubernetes.io/tls" {
                continue;
            }
            // The app shows no finding for a certificate that it cannot read, because
            // some programs create the Secret with an empty value first.
            if let Some(validity) = validity(text(&secret["data"]["tls.crt"]))
                && let Some(draft) = self.expiry(secret, validity)
            {
                self.drafts.add(draft);
            }
        }
    }

    fn expiry(&self, secret: &'a Value, validity: Validity) -> Option<Draft> {
        let Validity { start, end } = validity;
        let left = end.duration_since(self.now);
        let late = (end.duration_since(start) / LATE_PART).min(WARNING_PERIOD);
        if left > late && start <= self.now {
            return None;
        }
        let users: Vec<ObjectRef> = self
            .snapshot
            .of_kind("networking.k8s.io", "Ingress")
            .iter()
            .filter(|ingress| {
                namespace(ingress) == namespace(secret)
                    && tls_secrets(ingress).any(|used| used == name(secret))
            })
            .filter_map(|ingress| ObjectRef::of(ingress))
            .collect();
        let use_ = if users.is_empty() {
            "Programs that check the certificate then refuse the connection."
        } else {
            "Browsers then show a warning for the pages of the Ingress."
        };
        let is_expired = left <= SignedDuration::ZERO;
        let (severity, predicate, explanation) = if start > self.now {
            let wait = long_duration(start.duration_since(self.now));
            (
                Severity::Warning,
                "is not valid yet".to_owned(),
                format!("The certificate in the Secret becomes valid in {wait}. {use_}"),
            )
        } else if is_expired {
            let ago = long_duration(self.since(end));
            let severity = if users.is_empty() {
                Severity::Warning
            } else {
                Severity::Critical
            };
            (
                severity,
                format!("expired {ago} ago"),
                format!("The certificate in the Secret is no longer valid. {use_}"),
            )
        } else {
            let left = long_duration(left);
            (
                Severity::Warning,
                format!("expires in {left}"),
                format!(
                    "The certificate in the Secret is valid for only {left}, and nothing renewed it \
                     yet. {use_}"
                ),
            )
        };
        Some(
            Draft::new(
                Problem::Certificate,
                severity,
                ObjectRef::of(secret)?,
                predicate,
                explanation,
            )
            .step(
                "If cert-manager creates the certificate, check the state of its Certificate \
                 object.",
            )
            .step("Otherwise, get a new certificate, and replace `tls.crt` and `tls.key`.")
            .affects(users)
            .since(is_expired.then_some(end))
            .field(secret, "tls.crt: not after", &end.to_string().into()),
        )
    }
}

/// Reads the certificate of the server. The other certificates in the file belong to
/// its issuers.
fn validity(data: &str) -> Option<Validity> {
    let pem = Base64::decode_vec(data).ok()?;
    let chain = Certificate::load_pem_chain(&pem).ok()?;
    let validity = chain.first()?.tbs_certificate().validity();
    let point = |time: x509_cert::time::Time| {
        let seconds = i64::try_from(time.to_unix_duration().as_secs()).ok()?;
        Timestamp::from_second(seconds).ok()
    };
    Some(Validity {
        start: point(validity.not_before)?,
        end: point(validity.not_after)?,
    })
}
