//! Plugin capabilities.
//!
//! A sandboxed plugin starts with no access to the system. Every capability it wants is declared in its manifest
//! and must be granted by the user before the plugin runs. Capabilities the host cannot enforce in this API
//! version are refused outright rather than accepted and silently ignored.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

/// Something a plugin may be allowed to do beyond computing and rendering declarative UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// Read the current media session (title, artist, playback state).
    MediaRead,
    /// Play, pause and skip in the current media session.
    MediaControl,
    /// Read or write files outside the plugin's own state.
    Filesystem,
    /// Open network connections.
    Network,
    /// Read the clipboard history.
    Clipboard,
    /// Raise notifications in the Dynamic Island.
    Notifications,
}

/// Whether the host can actually enforce a capability in API version 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    /// The host provides and gates this capability.
    Available,
    /// Reserved for a later API version. A plugin that requests it is refused.
    Reserved,
}

impl Capability {
    pub const ALL: [Capability; 6] = [
        Capability::MediaRead,
        Capability::MediaControl,
        Capability::Filesystem,
        Capability::Network,
        Capability::Clipboard,
        Capability::Notifications,
    ];

    /// The manifest key, for example `media_read`.
    pub fn key(self) -> &'static str {
        match self {
            Capability::MediaRead => "media_read",
            Capability::MediaControl => "media_control",
            Capability::Filesystem => "filesystem",
            Capability::Network => "network",
            Capability::Clipboard => "clipboard",
            Capability::Notifications => "notifications",
        }
    }

    pub fn from_key(key: &str) -> Option<Capability> {
        Capability::ALL.into_iter().find(|capability| capability.key() == key)
    }

    /// A sentence for the permission prompt.
    pub fn describe(self) -> &'static str {
        match self {
            Capability::MediaRead => "See what is playing",
            Capability::MediaControl => "Play, pause and skip media",
            Capability::Filesystem => "Read and write your files",
            Capability::Network => "Connect to the internet",
            Capability::Clipboard => "Read your clipboard history",
            Capability::Notifications => "Show notifications",
        }
    }

    pub fn availability(self) -> Availability {
        match self {
            // The host gates notification nodes in rendered widgets.
            Capability::Notifications => Availability::Available,
            // No host interface exposes these yet. Media lives in the shell's built-in provider for now.
            Capability::MediaRead
            | Capability::MediaControl
            | Capability::Filesystem
            | Capability::Network
            | Capability::Clipboard => Availability::Reserved,
        }
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.key())
    }
}

/// A set of capabilities, ordered so it serializes deterministically.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CapabilitySet(BTreeSet<Capability>);

impl CapabilitySet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, capability: Capability) {
        self.0.insert(capability);
    }

    pub fn contains(&self, capability: Capability) -> bool {
        self.0.contains(&capability)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = Capability> + '_ {
        self.0.iter().copied()
    }

    pub fn is_subset(&self, other: &CapabilitySet) -> bool {
        self.0.is_subset(&other.0)
    }

    /// Capabilities in this set that the host cannot enforce.
    pub fn reserved(&self) -> Vec<Capability> {
        self.iter().filter(|capability| capability.availability() == Availability::Reserved).collect()
    }
}

impl FromIterator<Capability> for CapabilitySet {
    fn from_iter<T: IntoIterator<Item = Capability>>(iter: T) -> Self {
        Self(iter.into_iter().collect())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the plugin does not have the {0} permission")]
pub struct Denied(pub Capability);

/// What a plugin asked for and what the user allowed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grants {
    requested: CapabilitySet,
    granted: CapabilitySet,
}

impl Grants {
    /// Grants are always clipped to what the manifest requested: an old grant never widens a plugin's access.
    pub fn new(requested: CapabilitySet, granted: &CapabilitySet) -> Self {
        let granted = granted.iter().filter(|capability| requested.contains(*capability)).collect();
        Self { requested, granted }
    }

    pub fn requested(&self) -> &CapabilitySet {
        &self.requested
    }

    pub fn granted(&self) -> &CapabilitySet {
        &self.granted
    }

    /// True when the user has granted everything the plugin requested, so it may run.
    pub fn is_complete(&self) -> bool {
        self.requested.is_subset(&self.granted)
    }

    pub fn check(&self, capability: Capability) -> Result<(), Denied> {
        if self.granted.contains(capability) { Ok(()) } else { Err(Denied(capability)) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip() {
        for capability in Capability::ALL {
            assert_eq!(Capability::from_key(capability.key()), Some(capability));
        }
        assert_eq!(Capability::from_key("kernel"), None);
    }

    #[test]
    fn grants_are_clipped_to_the_request() {
        let requested: CapabilitySet = [Capability::Notifications].into_iter().collect();
        let granted: CapabilitySet = [Capability::Notifications, Capability::Network].into_iter().collect();
        let grants = Grants::new(requested, &granted);
        assert!(grants.check(Capability::Notifications).is_ok());
        assert_eq!(grants.check(Capability::Network), Err(Denied(Capability::Network)));
        assert!(grants.is_complete());
    }

    #[test]
    fn missing_grant_is_incomplete() {
        let requested: CapabilitySet = [Capability::Notifications].into_iter().collect();
        let grants = Grants::new(requested, &CapabilitySet::new());
        assert!(!grants.is_complete());
    }

    #[test]
    fn reserved_capabilities_are_reported() {
        let set: CapabilitySet = [Capability::Network, Capability::Notifications].into_iter().collect();
        assert_eq!(set.reserved(), vec![Capability::Network]);
    }

    #[test]
    fn serializes_as_sorted_keys() {
        let set: CapabilitySet = [Capability::Notifications, Capability::MediaRead].into_iter().collect();
        assert_eq!(serde_json::to_string(&set).unwrap(), r#"["media_read","notifications"]"#);
    }
}
