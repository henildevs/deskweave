# 02c: Interop with the real KDE Connect Android app, in an emulator

## Goal

Plan 02 proves Deskweave talks to KDE Connect's **desktop** daemon. Our phone side is the
**Android app**, and no physical phone is available for testing. This task adds a CI job that runs
the real KDE Connect app from F-Droid in an Android emulator **without Google services** (the
closest stand-in for LineageOS) and checks: connect, pair both ways, ping both ways, restart, and
unpair.

No daemon code is expected to change. If the app reveals a protocol bug, do not fix it in this
task: write it under Questions for the architect with the app's log (`adb logcat`) and the
daemon's log.

## References

- KDE Connect Android 1.37.6 (F-Droid, versionCode 13706), source on
  [invent.kde.org/network/kdeconnect-android](https://invent.kde.org/network/kdeconnect-android).
- `docs/plan/02-connect-pair.md` and `scripts/interop-kdeconnect.sh` (same steps, desktop side).
- [ReactiveCircus/android-emulator-runner](https://github.com/ReactiveCircus/android-emulator-runner)
  v2.38.0, its README for enabling KVM on Ubuntu runners.
- TwinDesk: none for this task (TwinDesk tests its own Android app, not KDE Connect's).

## Files

Create `scripts/interop-android.sh`. Change `.github/workflows/ci.yml` (new job only). Nothing
else.

## The app, pinned

Download `https://f-droid.org/repo/org.kde.kdeconnect_tp_13706.apk` and check its SHA-256 is
exactly `a92205901130f86ca66aaad1d01efe410f2b866282125a560ae2ea224c05df54`. Stop with an error if
it differs. Package name: `org.kde.kdeconnect_tp`.

## CI job `android`

- Runner `ubuntu-24.04`, time limit 40 minutes.
- Steps: checkout, the same Rust toolchain cache step the other jobs use (added in plan 02b),
  `rustup show active-toolchain`, rust-cache, `cargo build --release --locked`,
  enable KVM (the udev-rule step from the emulator-runner README), then
  `reactivecircus/android-emulator-runner` pinned to `c9c93e6ba9c4194322e114c40970d5983d9a07cc`
  (v2.38.0) with `api-level: 34`, `target: default` (plain AOSP, **no Google APIs**),
  `arch: x86_64`, `disable-animations: true`, `emulator-options: -no-window -gpu swiftshader_indirect
  -noaudio -no-boot-anim -camera-back none`, and `script: scripts/interop-android.sh target/release`.
- On failure, upload as an artifact (`actions/upload-artifact` v7.0.2, pinned by SHA, 7 days):
  the daemon log, `adb logcat -d` output, and the last UI dumps.

The architect adds `android` to the required checks after merging.

## `scripts/interop-android.sh`

Bash, `set -euo pipefail`, prints every step. On any failure: print the last 200 lines of the
daemon log and of `adb logcat -d | grep -i kdeconnect`, save UI dumps, exit 1.

**Networking.** Inside the emulator the host is `10.0.2.2`, and the host cannot reach the
emulator directly. So the daemon connects **to** the app through an adb port forward:
`adb forward tcp:17160 tcp:1716`, then `deskweave connect 127.0.0.1:17160`. The app listens on
TCP 1716 inside the emulator.

**UI helper.** Write a shell function `tap_text <regex>`: run
`adb shell uiautomator dump /sdcard/ui.xml`, `adb pull` it, find with `python3` the first node
whose `text` or `content-desc` matches the regex (case-insensitive), compute the centre of its
`bounds`, and `adb shell input tap x y`. Retry up to 10 times, 1 s apart, then fail naming the
regex. Also `wait_text <regex>` (same search, no tap) and `has_text <regex>` (one try, exit code).
Keep every dump under a numbered file name for the failure artifact.

**Steps:**
1. Start `deskweaved` with fresh folders, `{"mdns": false}` in its `config.json`,
   `DESKWEAVE_TCP_PORT=1716`, `DESKWEAVE_UDP_PORT=0`, `DESKWEAVE_DISCOVERY_TARGETS=` (empty),
   `DESKWEAVE_LOG=deskweave=debug`. Read `DW_ID` from the ready line. (Discovery stays off so
   the only link is the one this script makes; plan 02b covers discovery.)
2. Install the pinned APK (`adb install -r`). Grant
   `android.permission.POST_NOTIFICATIONS` with `adb shell pm grant`. Start the app with
   `adb shell monkey -p org.kde.kdeconnect_tp -c android.intent.category.LAUNCHER 1`. Dismiss
   first-run screens by tapping buttons matching `^(Continue|OK|Allow|Next|Skip|Got it)$` until
   none is left (at most 10 taps); write down in the PR which screens appeared.
3. `adb forward tcp:17160 tcp:1716`, `deskweave connect 127.0.0.1:17160`. Within 20 s
   `deskweave devices --json` lists a device of type `phone` that is connected: its ID is
   `PHONE_ID`. In the app, the device list shows our device name (`wait_text`).
4. **We ask, the phone accepts:** `deskweave pair "$PHONE_ID"`. Our state becomes `requested`.
   On the phone, accept: open the notification shade (`adb shell cmd statusbar
   expand-notifications`) and `tap_text '^accept$'`; if no such notification shows within 10 s,
   open our device in the app (`tap_text` on our device name) and `tap_text '^accept$'` there.
   Within 10 s both sides are paired: ours shows `paired`, and the app shows the paired device
   (for example a `Send ping` action appears on its page).
5. **Ping phone → us:** on our device's page in the app, `tap_text '^send ping$'`. Within 5 s our
   `pings_received` is at least 1.
6. **Ping us → phone:** `deskweave ping "$PHONE_ID"` exits 0, and within 5 s
   `adb shell dumpsys notification --noredact` contains `Ping` (case-insensitive).
7. **Restart:** `deskweave stop`, start `deskweaved` again with the same folders, wait 1 s,
   `deskweave connect 127.0.0.1:17160`. Within 20 s ours shows the phone `paired` and connected,
   with no new pairing request on either side.
8. **Unpair from our side:** `deskweave unpair "$PHONE_ID"`. Within 10 s the app no longer offers
   `Send ping` for our device and offers pairing again (a `Request pairing` or `Pair` action).
9. **The phone asks, we accept:** in the app, `tap_text '^(request pairing|pair)$'` on our
   device's page. Within 10 s ours shows `requested_by_peer` with an 8-character code;
   `deskweave accept "$PHONE_ID"`; within 10 s both are paired again.
10. Stop the daemon. Exit 0.

Button and notification texts in this app version may differ from the regexes above. If one does,
use the text the app really shows, keep the step's meaning, and list the change under Deviations.
Do not skip a step.

## Done when

- [ ] The `android` job runs all 10 steps against KDE Connect 1.37.6 on an AOSP (no Google APIs)
      emulator and passes, three runs in a row (re-run the job twice; link the three runs in the PR).
- [ ] The APK is checked against the pinned SHA-256.
- [ ] No daemon code changed. Any protocol problem found is written up under Questions with logs.
- [ ] All other jobs stay green.
