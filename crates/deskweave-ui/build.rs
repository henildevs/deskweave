// SPDX-License-Identifier: GPL-3.0-only
#[cfg(windows)]
include!("../../packaging/windows.rs");

fn main() {
    // The names of the parts, with which the tests find them. They are not in a release.
    let names = std::env::var("PROFILE").is_ok_and(|p| p == "debug");
    let config = slint_build::CompilerConfiguration::new().with_debug_info(names);
    slint_build::compile_with_config("ui/app.slint", config).expect("the window compiles");
    // Functions with the same code are there only once: 79 KB less. Why only here: see the build script of `deskweave-media`. Nothing
    // may compare the addresses of functions then. Whoever adds a library looks: the warning of rustc that `deskweave/build.rs`
    // names, forced on with `RUSTFLAGS=--force-warn=...`, and in the sources of all that `cargo tree -e normal` lists, `as *const ()`,
    // `fn_addr_eq`, `fn_ptr` and maps with functions as keys. On 2 January 2027 only `tiny-skia`, which helps to build, and `tiny-xlib`
    // did, and `nm` shows neither of these parts in the program.
    let target =
        ["OS", "ARCH", "ENV"].map(|what| std::env::var(format!("CARGO_CFG_TARGET_{what}")));
    if target.each_ref().map(|is| is.as_deref()) == [Ok("linux"), Ok("x86_64"), Ok("gnu")] {
        println!("cargo:rustc-link-arg-bins=-Wl,--icf=all");
    }
    #[cfg(windows)]
    describe("deskweave-ui", Some("windows.ico"));
}
