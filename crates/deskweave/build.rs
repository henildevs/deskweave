// SPDX-License-Identifier: GPL-3.0-only
#[cfg(windows)]
include!("../../packaging/windows.rs");

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(windows)]
    {
        describe("deskweaved", Some("windows.ico"));
        describe("deskweave", None);
        // What only the icon needs costs memory. It comes with the first use, see `has_all`.
        if std::env::var_os("CARGO_FEATURE_ICON").is_some() {
            for library in ["imm32", "shell32", "user32"] {
                println!("cargo:rustc-link-arg-bin=deskweaved=/DELAYLOAD:{library}.dll");
            }
            println!("cargo:rustc-link-arg-bin=deskweaved=delayimp.lib");
        }
    }
}
