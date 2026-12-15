//! `RivetKit` release-channel pin verified by `norn-gate rivetkit-channel`.

/// The `RivetKit` crate version pinned by this host.
pub const RIVETKIT_VERSION: &str = "3.1.1";

/// One `RivetKit` release of the release channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RivetkitRelease {
    /// The `RivetKit` version.
    pub rivetkit: &'static str,
    /// The first Norn storage version written under it.
    pub from_storage: u32,
}

/// The allowed-upgrade list, oldest first.
pub const RIVETKIT_CHANNEL: &[RivetkitRelease] = &[RivetkitRelease {
    rivetkit: "3.1.1",
    from_storage: 4,
}];
