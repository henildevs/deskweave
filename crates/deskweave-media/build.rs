// SPDX-License-Identifier: GPL-3.0-only
#[cfg(windows)]
include!("../../packaging/windows.rs");

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(windows)]
    {
        describe("deskweave-media", Some("windows.ico"));
        // These come after `main` has told Windows where to look for libraries.
        for library in ["advapi32", "d3d11", "wtsapi32"] {
            println!("cargo:rustc-link-arg-bin=deskweave-media=/DELAYLOAD:{library}.dll");
        }
        println!("cargo:rustc-link-arg-bin=deskweave-media=delayimp.lib");
    }
}
