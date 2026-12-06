//! The "Starts at boot" row, for a computer that already has MetaService's box on it: whether that computer's helper is registered with the system's own boot
//! service, so it comes back by itself after a restart. Without the registration the machine is offline after a power cycle until somebody runs
//! `~/metaservice-box/start.sh`, which is exactly what was seen on 2026-10-26: a green parent with grey machines.
//!
//! The row warns, it never stops anything: a computer without the registration works, and only comes back offline after a restart. A computer that is not ours
//! is never asked, so there is no row and no offer there.
//!
//! It is a cross and not a tick when the registration is missing, because a green tick would claim the opposite of the sentence; it is in the optional rows, so
//! it never stops a computer from being added, and the panel draws it as the same amber warning as a missing "Can run workloads".

use super::missing::install_offers::InstallOffers;
use super::missing::manual_fixes::ManualFixes;
use super::missing::missing_part::MissingPart;
use super::remote_facts::RemoteFacts;
use crate::installs::Requirement;

pub struct Autostart;

impl Autostart {
    pub const ROW_ID: &'static str = "autostart";
    pub const LABEL: &'static str = "Starts at boot";
    pub const REGISTERED_DETAIL: &'static str = "Registered: this computer's helper starts again by itself after a restart.";
    pub const MISSING_DETAIL: &'static str = "This computer's helper is not registered to start at boot, so it shows offline after a restart.";

    /// None when the check did not answer, which it only does for a computer that has no box of ours: nothing to say, so no row.
    pub fn requirement(facts: &RemoteFacts) -> Option<Requirement> {
        let registered = facts.autostart?;
        if registered {
            return Some(Requirement::new(Self::ROW_ID, Self::LABEL, true, Self::REGISTERED_DETAIL, None, None));
        }
        Some(Requirement::new(
            Self::ROW_ID,
            Self::LABEL,
            false,
            Self::MISSING_DETAIL,
            Some(ManualFixes::autostart(facts)),
            InstallOffers::offer(MissingPart::Autostart, facts),
        ))
    }
}

#[cfg(test)]
#[path = "autostart_tests.rs"]
mod tests;
