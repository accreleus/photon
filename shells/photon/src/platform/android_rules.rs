//! The Android backend's own rules, with nothing of Android's in them: what a display is called,
//! what the vault may take and what the build may say it decodes. Compiled for Android
//! (`platform::android` uses them) and for any target's tests, so they are tested on a Mac or on
//! Linux too.

use quasar_client_core::storage::{SecretVault, ServerSecret, VaultError, VaultItem};
use zeroize::Zeroizing;

use crate::device::{Decoders, Form};

/// The smallest width, in density-independent pixels, Android itself calls a tablet (the `sw600dp`
/// resource qualifier).
const TABLET_SMALLEST_WIDTH_DP: f32 = 600.0;

/// What the screens call a device whose display is `width` by `height` density-independent pixels,
/// whichever way it is held: a tablet from `sw600dp` up, else a phone. An unknown size (zero) is a
/// phone.
pub fn form_for(width: f32, height: f32) -> Form {
    if width.min(height) >= TABLET_SMALLEST_WIDTH_DP {
        Form::Pad
    } else {
        Form::Phone
    }
}

/// What this build may say it decodes: nothing, since no media engine is linked on Android yet,
/// except in a seeded run of a `fake_engine` build. There the report only reaches the canned
/// control plane, and the claim (VideoToolbox's, as on iOS) is what makes core offer a Launch for
/// the fake engine to play. A fake-engine build without a seed may be signed in to a real server,
/// which must not plan a stream from it.
pub fn decoders(fake_engine: bool, seeded: bool) -> Decoders {
    if fake_engine && seeded {
        Decoders::VideoToolbox
    } else {
        Decoders::Nothing
    }
}

/// A vault over `memory`, which forgets everything when the app stops, that does not pretend
/// otherwise: it refuses the device key, a session token and a password. Core then keeps no
/// sign-in and the screens say so (`screens::not_remembered_message`), a password the person asked
/// to have remembered included. What the person decided about a server's certificate or plain HTTP
/// is no secret, and a server cannot be added without storing it, so that is taken.
pub struct NoSecrets<V> {
    memory: V,
}

impl<V> NoSecrets<V> {
    pub fn over(memory: V) -> Self {
        NoSecrets { memory }
    }
}

fn takes(item: &VaultItem) -> Result<(), VaultError> {
    match item {
        VaultItem::Server(
            _,
            ServerSecret::CertificatePin | ServerSecret::LanHttpAcknowledgement,
        ) => Ok(()),
        VaultItem::DeviceKey
        | VaultItem::Server(_, ServerSecret::SessionToken | ServerSecret::SavedPassword) => {
            Err(VaultError(format!(
                "Android has no secure storage yet, so no {} is kept",
                item.kind_name()
            )))
        }
    }
}

impl<V: SecretVault> SecretVault for NoSecrets<V> {
    /// Nothing refused is ever there. The device key alone is an error rather than "none yet",
    /// so core knows at once that it cannot have one.
    fn get(&self, item: VaultItem) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
        if item == VaultItem::DeviceKey {
            takes(&item)?;
        }
        self.memory.get(item)
    }

    fn set(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
        takes(&item)?;
        self.memory.set(item, value)
    }

    fn add(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError> {
        takes(&item)?;
        self.memory.add(item, value)
    }

    fn delete(&self, item: VaultItem) -> Result<(), VaultError> {
        self.memory.delete(item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::fixture::MemoryVault;
    use uuid::Uuid;

    #[test]
    fn a_tablet_starts_at_600_dp_whichever_way_it_is_held() {
        assert_eq!(form_for(411.0, 914.0), Form::Phone);
        assert_eq!(form_for(914.0, 411.0), Form::Phone, "a phone on its side");
        assert_eq!(form_for(599.0, 960.0), Form::Phone);
        assert_eq!(form_for(600.0, 960.0), Form::Pad);
        assert_eq!(form_for(1280.0, 800.0), Form::Pad, "a tablet on its side");
        assert_eq!(form_for(0.0, 0.0), Form::Phone, "nothing known yet");
    }

    /// Only a seeded fake-engine run claims decoders: without a seed the report may reach a real
    /// server.
    #[test]
    fn decoders_are_claimed_only_by_a_seeded_fake_engine() {
        assert_eq!(decoders(true, true), Decoders::VideoToolbox);
        assert_eq!(decoders(true, false), Decoders::Nothing);
        assert_eq!(decoders(false, true), Decoders::Nothing);
        assert_eq!(decoders(false, false), Decoders::Nothing);
    }

    #[test]
    fn the_vault_takes_trust_and_refuses_secrets() {
        let vault = NoSecrets::over(MemoryVault::default());
        let server = Uuid::from_u128(7);
        for kind in [
            ServerSecret::CertificatePin,
            ServerSecret::LanHttpAcknowledgement,
        ] {
            let item = VaultItem::Server(server, kind);
            vault.set(item, b"decided").unwrap();
            assert_eq!(vault.get(item).unwrap().unwrap().as_slice(), b"decided");
        }
        for item in [
            VaultItem::DeviceKey,
            VaultItem::Server(server, ServerSecret::SessionToken),
            VaultItem::Server(server, ServerSecret::SavedPassword),
        ] {
            for refused in [vault.set(item, b"hunter22"), vault.add(item, b"hunter22")] {
                let error = refused.expect_err("a secret was taken").to_string();
                assert!(!error.contains("hunter22"), "{error}");
            }
            // Signing out and removing a server delete what may not be there.
            vault.delete(item).unwrap();
        }
        assert!(vault.get(VaultItem::DeviceKey).is_err());
        let token = VaultItem::Server(server, ServerSecret::SessionToken);
        assert_eq!(vault.get(token).unwrap(), None);
    }
}
