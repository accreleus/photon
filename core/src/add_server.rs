//! The add-server trust flow (ADR-0003, ACC-131): what a submitted address leads to, what a
//! certificate review leads to, the transport trust built from what the person accepts, and what
//! of it is kept. Moved out of the GPUI shell (#332): every shell walks the same steps.
//!
//! Pure decisions: nothing here opens a connection or touches storage. The shell supplies what it
//! knows (whether the address is already saved, the review's outcome) and acts on the step.

use crate::control::CertificateOffer;
use crate::media_candidate::{ServerPin, TrustPolicy};
use crate::server_url::{self, ServerUrlError};
use crate::storage::{ServerId, StoredTrust};

/// The label over the fingerprint in a certificate review.
pub const FINGERPRINT_LABEL: &str = "SHA-256 fingerprint";

/// What a certificate review asks the person to do (#332, every shell's words): `base_url` is the
/// server under review, `device` this device as the screens name it ("this Mac").
pub fn fingerprint_comparison(base_url: &str, device: &str) -> String {
    format!(
        "{base_url} uses a certificate that {device} does not trust on its own. Compare the \
         fingerprint below with the one the Quasar server logs when it starts. Trust it only if \
         they match exactly."
    )
}

/// What submitting an address on the add-server form leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddressStep {
    /// The address is already saved, however it is spelt (`Storage::saved_at`): open that entry
    /// with its stored trust and sign-in. One entry per origin: no second review, no second entry.
    OpenSaved(ServerId),
    /// An explicit `http://` address: the LAN-only acknowledgement comes first
    /// ([`server_url::LAN_ACKNOWLEDGEMENT_MESSAGE`]).
    LanWarning,
    /// Not a usable server address: say why, and keep the field editable.
    Refused(ServerUrlError),
    /// Review the certificate of this normalised `https://` base URL.
    Review(String),
}

/// The step for `input` (trimmed by the caller), given the saved entry at that address, if any.
pub fn address_step(input: &str, saved: Option<ServerId>) -> AddressStep {
    if let Some(id) = saved {
        return AddressStep::OpenSaved(id);
    }
    match server_url::connect_candidates(input, false) {
        Err(ServerUrlError::InsecureNotAcknowledged) => AddressStep::LanWarning,
        Err(error) => AddressStep::Refused(error),
        Ok(candidates) => AddressStep::Review(candidates.into_iter().next().unwrap_or_default()),
    }
}

/// What opening a saved server whose stored trust is for another address leads to
/// (`Opening::trust_for_another_address`): the person decides again, as for a new server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReopenStep {
    /// Its listed origin is plain HTTP: the LAN acknowledgement again.
    LanWarning,
    /// Its listed origin is `https://`: the certificate review again.
    Review,
}

/// The step for a saved server listed at `origin` (storage's normalised origin).
pub fn reopen_step(origin: &str) -> ReopenStep {
    if origin.starts_with("http://") {
        ReopenStep::LanWarning
    } else {
        ReopenStep::Review
    }
}

/// What a certificate review leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewStep {
    /// The public roots already trust the server: connect with this trust, no pin, nothing to
    /// accept.
    Connect(TrustPolicy),
    /// Show the offer, and pin it only if the person compares and trusts it ([`pinned_trust`]).
    Offer,
}

/// The step after a review whose public roots verdict is `system_trusted`.
pub fn review_step(system_trusted: bool) -> ReviewStep {
    if system_trusted {
        ReviewStep::Connect(TrustPolicy::system_roots_only())
    } else {
        ReviewStep::Offer
    }
}

/// The trust for a certificate the person compared and trusted: its leaf pinned, no plain HTTP.
pub fn pinned_trust(offer: &CertificateOffer) -> TrustPolicy {
    TrustPolicy {
        pin: ServerPin::Leaf {
            sha256: offer.sha256,
        },
        allow_insecure_http: false,
    }
}

/// The trust for a plain-HTTP server the person acknowledged as LAN only: no pin.
pub fn lan_trust() -> TrustPolicy {
    TrustPolicy {
        pin: ServerPin::None,
        allow_insecure_http: true,
    }
}

impl StoredTrust {
    /// What is kept of `trust` for a server: a pinned leaf and the plain-HTTP acknowledgement.
    /// Anything else (public roots, a CA pin) keeps nothing.
    pub fn from_policy(trust: &TrustPolicy) -> Self {
        StoredTrust {
            leaf_sha256: trust.pin.leaf_sha256(),
            lan_http_acknowledged: trust.allow_insecure_http,
        }
    }

    /// For a saved server whose trust was accepted again: what the person accepted, or `None`
    /// when it was public-root trust and there is nothing to store.
    pub fn accepted(trust: &TrustPolicy) -> Option<Self> {
        let stored = StoredTrust::from_policy(trust);
        (stored != StoredTrust::default()).then_some(stored)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #332: the certificate review's request is core's words, with the device's name.
    #[test]
    fn the_fingerprint_comparison_names_the_server_and_the_device() {
        assert_eq!(
            fingerprint_comparison("https://quasar.example:8443", "this Mac"),
            "https://quasar.example:8443 uses a certificate that this Mac does not trust on its \
             own. Compare the fingerprint below with the one the Quasar server logs when it \
             starts. Trust it only if they match exactly."
        );
    }

    fn offer(sha: u8) -> CertificateOffer {
        CertificateOffer {
            sha256: [sha; 32],
            sha256_hex: String::new(),
            sha256_display: String::new(),
            der: Vec::new(),
            pem: String::new(),
            subject: String::new(),
            subject_alt_names: Vec::new(),
            not_after_unix: 0,
        }
    }

    #[test]
    fn a_saved_address_opens_its_entry_before_anything_else() {
        let id = ServerId::from_u128(7);
        assert_eq!(
            address_step("http://192.0.2.10:8080", Some(id)),
            AddressStep::OpenSaved(id),
            "even an http address that would need the warning"
        );
        assert_eq!(
            address_step("nonsense://", Some(id)),
            AddressStep::OpenSaved(id)
        );
    }

    #[test]
    fn plain_http_needs_the_lan_acknowledgement() {
        assert_eq!(
            address_step("http://192.0.2.10:8080", None),
            AddressStep::LanWarning
        );
        assert_eq!(
            address_step("HTTP://192.0.2.10", None),
            AddressStep::LanWarning
        );
    }

    #[test]
    fn a_scheme_less_or_https_address_is_reviewed_at_its_https_base() {
        assert_eq!(
            address_step("quasar.example:8443", None),
            AddressStep::Review("https://quasar.example:8443".into())
        );
        assert_eq!(
            address_step("https://Quasar.Example/", None),
            AddressStep::Review("https://quasar.example".into())
        );
    }

    #[test]
    fn an_unusable_address_is_refused_with_its_reason() {
        assert_eq!(
            address_step("", None),
            AddressStep::Refused(ServerUrlError::Invalid)
        );
        assert_eq!(
            address_step("ftp://quasar.example", None),
            AddressStep::Refused(ServerUrlError::UnsupportedScheme)
        );
        assert_eq!(
            address_step("https://quasar.example/path", None),
            AddressStep::Refused(ServerUrlError::NotABaseAddress)
        );
    }

    #[test]
    fn a_saved_server_is_asked_about_again_by_its_listed_scheme() {
        assert_eq!(
            reopen_step("http://192.0.2.10:8080"),
            ReopenStep::LanWarning
        );
        assert_eq!(reopen_step("https://quasar.example"), ReopenStep::Review);
    }

    #[test]
    fn only_an_untrusted_certificate_is_offered() {
        assert_eq!(
            review_step(true),
            ReviewStep::Connect(TrustPolicy::system_roots_only())
        );
        assert_eq!(review_step(false), ReviewStep::Offer);
    }

    #[test]
    fn a_trusted_offer_pins_its_leaf_and_never_allows_http() {
        assert_eq!(
            pinned_trust(&offer(9)),
            TrustPolicy {
                pin: ServerPin::Leaf { sha256: [9; 32] },
                allow_insecure_http: false,
            }
        );
        assert_eq!(
            lan_trust(),
            TrustPolicy {
                pin: ServerPin::None,
                allow_insecure_http: true,
            }
        );
    }

    #[test]
    fn only_what_the_person_accepted_is_stored() {
        assert_eq!(
            StoredTrust::from_policy(&pinned_trust(&offer(9))),
            StoredTrust {
                leaf_sha256: Some([9; 32]),
                lan_http_acknowledged: false,
            }
        );
        assert_eq!(
            StoredTrust::accepted(&lan_trust()),
            Some(StoredTrust {
                leaf_sha256: None,
                lan_http_acknowledged: true,
            })
        );
        assert_eq!(
            StoredTrust::accepted(&TrustPolicy::system_roots_only()),
            None
        );
        // A CA pin is not a leaf: nothing of it is kept, as before.
        let ca = TrustPolicy {
            pin: ServerPin::Ca { der: vec![3; 8] },
            allow_insecure_http: false,
        };
        assert_eq!(StoredTrust::accepted(&ca), None);
    }
}
