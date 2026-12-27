// SPDX-License-Identifier: GPL-3.0-only
#[cfg(windows)]
include!("../../packaging/windows.rs");

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(windows)]
    {
        describe("deskweave-media", None);
        // At once these need others that they do not look for in the folder of Windows only. So they come when `main` has
        // told Windows to look nowhere else.
        for library in ["advapi32", "d3d11", "wtsapi32"] {
            println!("cargo:rustc-link-arg-bin=deskweave-media=/DELAYLOAD:{library}.dll");
        }
        println!("cargo:rustc-link-arg-bin=deskweave-media=delayimp.lib");
    }
}
