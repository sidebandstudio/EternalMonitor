//! The same encrypted store as the other hosts. Only its keyring blob goes
//! to the desktop Secret Service. Never fall back to a file beside the store.

use std::collections::HashMap;
use std::io;

use base64::prelude::{Engine, BASE64_STANDARD};
use eternal_credstore::keyring::{Durability, Keyring};
use eternal_wire::v3::Zeroizing;
use gio::Cancellable;

pub(super) struct DesktopKeyring;

fn attributes() -> HashMap<&'static str, &'static str> {
    HashMap::from([
        ("application", crate::build_identity::SECRET_APP),
        ("purpose", "transport-v3"),
    ])
}

impl DesktopKeyring {
    pub(super) fn delete(&self) -> io::Result<()> {
        libsecret::password_clear_sync(None, attributes(), Cancellable::NONE)
            .map_err(io::Error::other)
    }
}

impl Keyring for DesktopKeyring {
    fn load(&self) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
        let value = libsecret::password_lookup_binary_sync(None, attributes(), Cancellable::NONE)
            .map_err(io::Error::other)?;
        value
            .map(|value| {
                let encoded = Zeroizing::new(value.get());
                BASE64_STANDARD
                    .decode(&*encoded)
                    .map(Zeroizing::new)
                    .map_err(|_| {
                        io::Error::new(io::ErrorKind::InvalidData, "Invalid pairing keyring")
                    })
            })
            .transpose()
    }

    fn store(&mut self, blob: &[u8]) -> io::Result<()> {
        // Store text for compatibility with Secret Service implementations
        // that don't support arbitrary binary values.
        let encoded = Zeroizing::new(BASE64_STANDARD.encode(blob));
        libsecret::password_store_sync(
            None,
            attributes(),
            Some(libsecret::COLLECTION_DEFAULT),
            &format!("{} pairings", crate::build_identity::NAME),
            &encoded,
            Cancellable::NONE,
        )
        .map_err(io::Error::other)
    }

    fn flush(&mut self) -> io::Result<Durability> {
        // Like Keychain, Secret Service offers no durability barrier.
        let id = std::fs::read("/proc/sys/kernel/random/boot_id")?;
        Ok(Durability::LaterBoot(id))
    }
}
