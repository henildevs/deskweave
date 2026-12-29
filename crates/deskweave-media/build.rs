// SPDX-License-Identifier: GPL-3.0-only
#[cfg(windows)]
include!("../../packaging/windows.rs");

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Functions with the same code are there only once: 41 KB less. Microsoft's linker does that anyway. On this system Rust
    // brings a linker along that knows the word. Whoever builds with another one, such as GNU ld, takes this line out.
    let target =
        ["OS", "ARCH", "ENV"].map(|what| std::env::var(format!("CARGO_CFG_TARGET_{what}")));
    if target.each_ref().map(|is| is.as_deref()) == [Ok("linux"), Ok("x86_64"), Ok("gnu")] {
        println!("cargo:rustc-link-arg-bins=-Wl,--icf=all");
    }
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
