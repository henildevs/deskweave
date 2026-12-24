// SPDX-License-Identifier: GPL-3.0-only
// Part of the build scripts, on Windows only.

/// Puts into a program what Windows wants to know of it: icon, name, version, and the manifest.
fn describe(program: &str, icon: Option<&str>) {
    let set = |name| std::env::var(name).unwrap_or_default();
    if set("PROFILE") == "release" && !set("CARGO_CFG_TARGET_FEATURE").contains("crt-static") {
        println!(
            "cargo::error=.cargo/config.toml is not used, because RUSTFLAGS is set or the build was started outside the repository: put -Ctarget-feature=+crt-static into RUSTFLAGS"
        );
    }
    let packaging = concat!(env!("CARGO_MANIFEST_DIR"), "/../../packaging").replace('\\', "/");
    println!("cargo:rerun-if-changed={packaging}");
    let icon = icon.map_or(String::new(), |icon| format!("1 ICON \"{packaging}/{icon}\""));
    // The name stands only there, for all systems.
    let name = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../deskweave-core/src/name.rs"
    ))
    .lines()
    .find_map(|line| line.trim().strip_prefix('"')?.strip_suffix('"'))
    .expect("the name");
    let version = env!("CARGO_PKG_VERSION");
    let [major, minor, patch] = [
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH"),
    ];
    // 040904b0: the texts are English, in Unicode. The task manager shows `FileDescription`.
    let text = format!(
        r#"{icon}
1 24 "{packaging}/windows.manifest"
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "FileDescription", "{name}"
            VALUE "FileVersion", "{version}"
            VALUE "OriginalFilename", "{program}.exe"
            VALUE "ProductName", "{name}"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 0x04b0
    END
END
"#
    );
    let out = std::env::var("OUT_DIR").expect("cargo sets it");
    let file = format!("{out}/{program}.rc");
    std::fs::write(&file, text).expect("written");
    embed_resource::compile_for(file, [program], embed_resource::NONE)
        .manifest_required()
        .expect("Windows knows the program");
    // Libraries come only from the folder of Windows, never from the one of the program.
    // The larger half of the C runtime is a part of Windows 10 and 11, so it stays outside.
    for option in [
        "/DEPENDENTLOADFLAG:0x800",
        "/NODEFAULTLIB:libucrt.lib",
        "/DEFAULTLIB:ucrt.lib",
    ] {
        println!("cargo:rustc-link-arg-bin={program}={option}");
    }
}
