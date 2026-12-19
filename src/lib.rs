//! Boot a big system through a slow virtual CD: a small ISO holds only the boot
//! loader, the kernel and the initrd, and the system gets the rest over HTTP.
//!
//! Nothing here knows a particular system. What differs is in a profile.

pub mod bootiso;
pub mod gate;
pub mod profile;
pub mod serve;
pub mod source;
