// SPDX-License-Identifier: GPL-3.0-only

/// Gives the memory that a feature freed back to the system.
pub fn release_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: `malloc_trim` only returns free memory; it has no other requirements.
    unsafe {
        libc::malloc_trim(0);
    }
}
