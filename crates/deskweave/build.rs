// SPDX-License-Identifier: GPL-3.0-only
#[cfg(windows)]
include!("../../packaging/windows.rs");

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(windows)]
    {
        describe("deskweaved", Some("windows.ico"));
        describe("deskweave", None);
        // What only the icon, the clipboard and being driven need costs memory. It comes with the first use, see `has_all`.
        let has = |feature| std::env::var_os(format!("CARGO_FEATURE_{feature}")).is_some();
        let wanted: &[&str] = match (has("ICON"), has("CLIPBOARD") || has("KVM")) {
            (true, _) => &["user32", "imm32", "shell32"],
            (false, true) => &["user32"],
            (false, false) => &[],
        };
        // The scale of a screen.
        let scale = has("KVM").then_some("api-ms-win-shcore-scaling-l1-1-1");
        // These come when `main` has said where Windows looks for libraries.
        let late = ["advapi32", "powrprof"];
        let screen = has("SCREEN").then_some(["userenv", "wtsapi32"]);
        let wanted = late.iter().chain(wanted).copied().chain(scale);
        for library in wanted.chain(screen.into_iter().flatten()) {
            println!("cargo:rustc-link-arg-bin=deskweaved=/DELAYLOAD:{library}.dll");
        }
        println!("cargo:rustc-link-arg-bin=deskweaved=delayimp.lib");
    }
}
