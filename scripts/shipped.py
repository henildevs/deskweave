#!/usr/bin/env python3
"""Looks into finished programs for what does not belong into them: shipped.py <program>...
The programs that were built, and those out of each package and installer.

Red is each name that a program can ask the environment for, and each argument, that is not in the lists here. A
switch only for tests exists only in a program with debug assertions, and such a one has a sign of its own (test_env.rs).
Also red: what the made-up things of the tests are called, and a folder of the computer that built it.
A name is seen if it has a "_" and 8 letters, an argument if it has two dashes and 8.
Not seen in a program: a name of one word (MOCK); up to 10 letters that also stand in a known name; and what the compiler
puts into the code itself because it is only compared: a short argument (--mock, on ARM also a longer one) and a word
without dashes. So --self-test looks into the sources, too: arguments are read in four files, and with a dash there are
only the listed ones. For names of one word and words without dashes only a reader can look.
Test: shipped.py --self-test, and --for-tests <program>... wants to find the sign in each one."""
import os
import re
import sys
from pathlib import Path

# What a program asks for, and who asks. Only the first line is ours to explain (docs/architecture.md).
ASKED = """
people: DESKWEAVE_LOG
the desktop: DBUS_SESSION_BUS_ADDRESS WAYLAND_DISPLAY WAYLAND_SOCKET XDG_ACTIVATION_TOKEN XDG_CACHE_HOME XDG_CONFIG_HOME
  XDG_CURRENT_DESKTOP XDG_DATA_DIRS XDG_DATA_HOME XDG_RUNTIME_DIR XDG_SESSION_TYPE XCURSOR_PATH XCURSOR_SIZE XCURSOR_THEME
  DESKTOP_STARTUP_ID I3SOCK SWAYSOCK
the desktops that start only what their own settings say: HYPRLAND_CONFIG HYPRLAND_INSTANCE_SIGNATURE NIRI_SOCKET
macOS, which gives it to every program: __CF_USER_TEXT_ENCODING
the language: LC_ALL LC_CTYPE LC_MESSAGES
Rust: RUST_BACKTRACE RUST_LIB_BACKTRACE RUST_MIN_STACK
tokio: TOKIO_WORKER_THREADS TOKIO_UNSTABLE_SHARDED_BLOCKING_QUEUE
reis: REIS_DEBUG
wayland-backend: WAYLAND_DEBUG
webbrowser: DESKTOP_SESSION FLATPAK_ID KDE_FULL_SESSION KDE_SESSION_VERSION WSL_DISTRO_NAME
Slint: SLINT_BACKEND SLINT_DEBUG_PERFORMANCE SLINT_DEFAULT_FONT SLINT_DESTROY_WINDOW_ON_HIDE SLINT_FONT_PATH SLINT_FULLSCREEN
  SLINT_LINE_BY_LINE SLINT_NO_MUDA SLINT_SCALE_FACTOR SLINT_SLOW_ANIMATIONS SLINT_SOFTWARE_RENDERER_PARLEY_DISABLED
winit: WINIT_HIDPI_FACTOR WINIT_X11_SCALE_FACTOR
"""
# Words that only look like it.
NAMES = """
the clipboard: DESKWEAVE_CLIP_DATA DESKWEAVE_CLIP_HINT DESKWEAVE_CLIP_TARGETS
the folders of a desktop: XDG_DOWNLOAD_DIR
D-Bus: AGREE_UNIX_FD NEGOTIATE_UNIX_FD
X11: ARBOARD_CLIPBOARD CLIPBOARD_MANAGER GTK_THEME_VARIANT RESOURCE_NAME SAVE_TARGETS UTF8_STRING WM_CHANGE_STATE
  WM_CLIENT_MACHINE WM_DELETE_WINDOW WM_PROTOCOLS WM_STATE XIM_SERVERS _MOTIF_WM_HINTS _MUTTER_VERSION
  _NET_ACTIVE_WINDOW _NET_CLIENT_LIST _NET_FRAME_EXTENTS _NET_STARTUP_ID _NET_STARTUP_INFO _NET_STARTUP_INFO_BEGIN
  _NET_SUPPORTED _NET_SUPPORTING_WM_CHECK _NET_WM_ICON _NET_WM_MOVERESIZE _NET_WM_NAME _NET_WM_PID _NET_WM_PING
  _NET_WM_STATE _NET_WM_STATE_ABOVE _NET_WM_STATE_BELOW _NET_WM_STATE_FULLSCREEN _NET_WM_STATE_HIDDEN
  _NET_WM_STATE_MAXIMIZED_HORZ _NET_WM_STATE_MAXIMIZED_VERT _NET_WM_WINDOW_TYPE _NET_WM_WINDOW_TYPE_COMBO
  _NET_WM_WINDOW_TYPE_DESKTOP _NET_WM_WINDOW_TYPE_DIALOG _NET_WM_WINDOW_TYPE_DND _NET_WM_WINDOW_TYPE_DOCK
  _NET_WM_WINDOW_TYPE_DROPDOWN_MENU _NET_WM_WINDOW_TYPE_MENU _NET_WM_WINDOW_TYPE_NORMAL
  _NET_WM_WINDOW_TYPE_NOTIFICATION _NET_WM_WINDOW_TYPE_POPUP_MENU _NET_WM_WINDOW_TYPE_SPLASH
  _NET_WM_WINDOW_TYPE_TOOLBAR _NET_WM_WINDOW_TYPE_TOOLTIP _NET_WM_WINDOW_TYPE_UTILITY _XEMBED _XSETTINGS_SETTINGS
TLS and QUIC: ACK_FREQUENCY AES_128_GCM AES_256_GCM CHACHA20_POLY_1305 CLIENT_EARLY_TRAFFIC_SECRET
  CLIENT_HANDSHAKE_TRAFFIC_SECRET CLIENT_RANDOM CLIENT_TRAFFIC_SECRET_0 DHKEM_P256_HKDF_SHA256 DHKEM_P384_HKDF_SHA384
  DHKEM_P521_HKDF_SHA512 DHKEM_X25519_HKDF_SHA256 DHKEM_X448_HKDF_SHA512 ECDSA_NISTP256_SHA256 ECDSA_NISTP384_SHA384
  ECDSA_NISTP521_SHA512 ECDSA_P256_SHA256_ASN1 ECDSA_P256_SHA256_FIXED ECDSA_P256_SHA384_ASN1 ECDSA_P384_SHA256_ASN1
  ECDSA_P384_SHA384_ASN1 ECDSA_P384_SHA384_FIXED ECDSA_SHA1_LEGACY EXPORTER_SECRET EXPORT_ONLY HANDSHAKE_DONE
  HKDF_SHA256 HKDF_SHA384 HKDF_SHA512 MAX_STREAM_DATA ML_DSA_44 ML_DSA_65 ML_DSA_87 NEW_CONNECTION_ID NEW_TOKEN
  RETIRE_CONNECTION_ID RSA_PKCS1_SHA1 RSA_PKCS1_SHA256 RSA_PKCS1_SHA384 RSA_PKCS1_SHA512 RSA_PSS_SHA256 RSA_PSS_SHA384
  RSA_PSS_SHA512 SERVER_HANDSHAKE_TRAFFIC_SECRET SERVER_TRAFFIC_SECRET_0 STOP_SENDING STREAM_DATA_BLOCKED TCP_NODELAY
  TCP_USER_TIMEOUT
tables and limits in libraries: BATCH_SIZE FFFF_FFFF_FFFF_FFFF ICC_PROFILE MAX_HUFF_SYMBOLS_2 MIN_BITS
  PUNYCODE_ENCODE_MAX_INPUT_LENGTH SMALL_LIMIT
keys, in keyboard-types: ALT_GRAPH CAPS_LOCK FN_LOCK NUM_LOCK SCROLL_LOCK SYMBOL_LOCK
Windows: RPC_E_CHANGED_MODE VS_VERSION_INFO
macOS and objc2: __DATA_CONST DARWIN_EXTSN DROP_FLAG_OFFSET IVAR_OFFSET REGISTER_CLASS
ring, in its code for ARM: ECP_NISTZ256
tokio and zbus: BLOCKING_MAX_THREADS KEY_SENTVAL MAX_PERMITS
"""
SUITES = "TLS(?:13)?_[A-Z0-9_]+?_(?:SHA(?:256|384)?|SCSV|NULL_NULL)"
ARGUMENTS = """
ours: --help --json --no-wait --version
ours, for scutil: --get
ours, for systemctl: --user
ours, looked for in the settings of a desktop: --autostart
sctk-adwaita, for dbus-send: --dest --print-reply --reply-timeout
"""
TESTS = ("MADE_UP", "deskweave-test")
SIGN = "DESKWEAVE_BUILT_FOR_TESTS"


def listed(text):
    return sorted((word for line in text.split("\n") for word in line.split(":")[-1].split()), key=len, reverse=True)


def strange(text, looks, known):
    """The texts of a program lie side by side without a gap, so what is known is taken out first. What the compiler
    keeps inside of the code is cut into pieces of 8, with a letter or two of the code behind them."""
    after = "|".join(word[1:] for word in known if word[0] == "_")
    whole = re.compile(rf"(?<!_)(?:{'|'.join([*known, SUITES])})(?!_(?!{after})|-[a-z])")
    for run in set(re.findall(looks, text)):
        for rest in whole.sub(" ", run).split():
            cut = (rest, rest[:-1], rest[:-2], rest[1:], rest[1:-1])
            piece = any(word.startswith(part) or len(rest) <= 10 and part in word for part in cut for word in known)
            if re.search(looks, rest) and not piece:
                yield rest


def wrong(data, folders):
    """What is in these bytes and must not be."""
    found = set()
    words, arguments = listed(ASKED + NAMES), listed(ARGUMENTS)
    wide = b"\n".join(re.findall(rb"(?:[ -~]\0){4,}", data)).replace(b"\0", b"")  # Windows also has two bytes for a letter
    for text in (data.decode("latin-1"), wide.decode()):
        found.update(word for word in strange(text, "[A-Z0-9_]{8,}", words) if re.search("[A-Z0-9]{2}_[A-Z][A-Z0-9]", word))
        found.update(strange(text, "--[a-z][a-z-]{2,}", arguments))
        found.update(name for name in (*TESTS, *folders) if name in text)
    return sorted(found)


def builders_folders():
    folders = {str(Path.home()), str(Path(__file__).resolve().parent.parent), os.environ.get("CARGO_HOME", "")}
    return {way for folder in folders if len(folder) > 5 for way in (folder, folder.replace("\\", "/"))}


def without_tests(source):
    """Our sources are formatted: what begins at the start of a line ends there, with "}" or ";"."""
    return re.sub(r"(?m)^#\[(?:test\]|cfg\((?:test\)|all\(test\b))[\s\S]*?^(?:\}|\S.*;)$", "", source)


def read_arguments():
    """The files that read arguments, and all with a dash that they know."""
    crates = Path(__file__).resolve().parent.parent / "crates"
    found, words = set(), set()
    for path in crates.glob("*/src/**/*.rs"):
        text = without_tests(path.read_text("utf-8"))
        if re.search("env::args|GetCommandLine", text):
            found.add(path.relative_to(crates).as_posix())
            words.update(re.findall(r'"(--?\w[^"\s]*)"', text))
    return found, words


def self_test():
    # The last one is the part of deskweave-media that asks the desktop, a process of its own.
    files = {f"deskweave/src/bin/{name}.rs" for name in ("deskweave", "deskweaved", "deskweave-icon")}
    files.add("deskweave-media/src/capture/portal/ask.rs")
    assert read_arguments() == (files, {"-h", "-V", "--help", "--json", "--no-wait", "--version"}), read_arguments()
    test = '#[cfg(test)]\nmod a_test;\nA\n#[cfg(test)]\n#[path = "x.rs"]\nmod tests {\n    fn b() {\n    }\n}\nB\n#[test]\nfn c() {\n    d;\n}\nC'
    assert without_tests(test).split() == ["A", "B", "C"]
    folders = ["/home/somebody"]
    good = b"\0__CF_USER_TEXT_ENCODING\0DESKWEAVE_LOGXDG_DATA_HOME\0DESKWEAVE_CLIP_HINT /home/else--no-waitTLS13_AES_128_CCM_8_SHA256LC_ALLx"
    good += b"\0RUST_BACH\0\0NUMBER_7 A_WORD--------"  # half of a name inside of the code, and what is none
    good += b"\0"
    assert wrong(good, folders) == []
    for bad in ("DESKWEAVE_TCP_PORT", "DESKWEAVE_LOG_FILE", "SLOW_NETWORK", "OLD_WAYLAND_DISPLAY", "RUST_BACKUPS", "SLOW_ANIMATIONS",
                "--test-mode", "--no-wait-here", "MADE_UP", SIGN, "/home/somebody", "deskweave-test"):
        for text in (bad.encode(), bad.encode("utf-16-le"), b"x" + bad.encode("utf-16-le")):
            found = wrong(good + text, folders)
            assert found == [bad], (bad, found)


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        sys.exit(self_test())
    if not sys.argv[1:]:
        sys.exit(__doc__)
    if sys.argv[1] == "--for-tests":
        blind = [name for name in sys.argv[2:] if SIGN not in " ".join(wrong(Path(name).read_bytes(), []))]
        sys.exit(f"error: the sign is not seen in {blind}" if blind else 0)
    bad = {name: wrong(Path(name).read_bytes(), builders_folders()) for name in sys.argv[1:]}
    for name, found in bad.items():
        if found:
            print(f"error: {name} has what no released program may have: {', '.join(found)}", file=sys.stderr)
    sys.exit(any(bad.values()))
