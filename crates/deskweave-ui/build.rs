// SPDX-License-Identifier: GPL-3.0-only
#[cfg(windows)]
include!("../../packaging/windows.rs");

fn main() {
    // The names of the parts, with which the tests find them. They are not in a release.
    let names = std::env::var("PROFILE").is_ok_and(|p| p == "debug");
    let config = slint_build::CompilerConfiguration::new().with_debug_info(names);
    slint_build::compile_with_config("ui/app.slint", config).expect("the window compiles");
    #[cfg(windows)]
    describe("deskweave-ui", Some("windows.ico"));
}
