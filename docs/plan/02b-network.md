# 02b: Every network, network changes, mDNS, and downloadable builds

> **Built.** The limits are those of that time: today's stand in `scripts/budget.sh`.

## Goal

Plan 02 announces on `255.255.255.255` once at start. Real machines have several networks, change
networks, and sit on Wi-Fi that drops broadcasts. After this task `deskweaved`:
- announces on the broadcast address of **every real IPv4 network** it is on, and to any
  addresses the user lists (for VPNs such as Tailscale, where broadcasts do not travel);
- notices network changes **from the operating system's events** (no polling) and announces
  again;
- publishes and browses KDE Connect's mDNS service `_kdeconnect._udp`, on its own single thread;
- shows its own addresses in `deskweave status`, best first, so a user can `connect` by hand;
- and CI uploads the Linux and Intel macOS binaries of every build, so testing needs no Rust.

## References

**KDE Connect** @ `4c418e67385710f45ef548160e7c6b1755271dd2`:
- `core/backends/lan/lanlinkprovider.cpp`: `broadcastUdpDiscoveryPacket` (default broadcast plus
  each interface's), `m_combineNetworkChangeTimer` (combining bursts of network changes).
- `core/backends/lan/avahidiscovery.cpp` and `mdnshdiscovery.cpp`: the service KDE Connect
  publishes (instance name = device ID, type `_kdeconnect._udp`, SRV port = TCP port, TXT
  `id`, `name`, `type`, `protocol`) and what it does with a found service (connect over TCP to the
  address and SRV port).
- Spec `protocol.md` (kdeconnect-meta @ `4be26c318610e4e0c00670da031b965af78fe02e`), "mDNS
  discovery".

**TwinDesk** @ `1004343`:
- Behaviour: `shared/lanaddrs.js` (which adapters count: private IPv4 first, then usable
  link-local; never virtual machines, containers, VPNs or Tailscale), `linux/discovery.js`
  (`defaultIface`: the default route with the lowest metric from `/proc/net/route`;
  `rankAddresses`).
- Tests to port: `shared/test/lanaddrs.js`, `shared/test/linux-iface-rank.js`.
- n/a in this task, with this reason: `shared/test/netlink-fallback.js` and
  `shared/test/netlink-regressions.js` ("TwinDesk's netlink is its Bluetooth fallback link, not
  Linux netlink; no Bluetooth link in Deskweave yet"), and `shared/test/request-timeout.js`
  ("Node HTTP server request timeouts; Deskweave has no HTTP server").

## Decisions for this task

| Topic | Decision |
|---|---|
| Listing addresses | `if-addrs` 0.16 (small, `libc` only) |
| Which adapters count | TwinDesk's rule (below), by hand, no regex crate |
| Announce targets | `255.255.255.255:1716`, plus each counted adapter's directed broadcast, plus `announceTo` from the config, without duplicates |
| Network changes | Linux: a `NETLINK_ROUTE` socket; macOS: a `PF_ROUTE` socket. Both read through `tokio::io::unix::AsyncFd`. No polling. |
| Bursts of changes | Wait until 1 s passes with no new event (2 s at first), then act once; at least 3 s from one time to the next |
| mDNS | Our own small responder and browser on the daemon's thread, records encoded with `simple-dns`. No `mdns-sd` (it starts its own thread). |
| mDNS on/off | Config `mdns`, default `true` |
| `unsafe` | In this task only in `netwatch.rs`, for the two OS sockets, each block with a `// SAFETY:` comment |

## Files

Create:

```
crates/deskweave/src/netif.rs        our adapters, ranking, broadcast targets
crates/deskweave/src/netwatch.rs     network-change events (Linux netlink, macOS route socket)
crates/deskweave/src/mdns.rs         mDNS responder and browser
crates/deskweave/tests/network.rs    integration tests for this task
```

Change: `crates/deskweave/Cargo.toml`, `crates/deskweave/src/lib.rs`,
`crates/deskweave/src/discovery.rs`, `crates/deskweave/src/daemon.rs`,
`crates/deskweave/src/identity.rs` (config fields only), `crates/deskweave/src/bin/deskweave.rs`
(`status` output only), `crates/deskweave/src/bin/deskweaved.rs` (usage text only),
`crates/deskweave/tests/deps.rs` (allow-list), `crates/deskweave-core/src/ipc.rs` (status
fields only), `scripts/interop-kdeconnect.sh`, `.github/workflows/ci.yml`, `docs/protocol.md`.

## Dependencies

Added to `crates/deskweave`:

| Crate | Version | Features |
|---|---|---|
| `if-addrs` | `=0.16.0` | default |
| `simple-dns` | `=0.13.1` | `default-features = false`, features `std` |
| `libc` | `=0.2.192` | default |

Add the three names to the allow-list in `tests/deps.rs`.

## Adapters (`netif.rs`)

`pub struct Adapter { name: String, ip: Ipv4Addr, prefix: u8, broadcast: Ipv4Addr }`

`pub fn adapters() -> Vec<Adapter>`: every IPv4 address from `if_addrs::get_if_addrs()` that
- is not loopback;
- is on an adapter whose name is **not virtual**: case-insensitively, the name contains
  `docker`, `vethernet`, `virbr`, `vmnet`, `virtualbox`, `vbox`, `tailscale`, `wsl` or
  `hyper-v`, or starts with `br-`, `veth`, `zt`, `utun`, `tun` or `tap` (TwinDesk
  `shared/lanaddrs.js` `VIRTUAL`);
- is private (`10/8`, `172.16/12`, `192.168/16`) or usable link-local (`169.254.1.0` to
  `169.254.254.255`).

Private addresses come before link-local ones. `broadcast` is the adapter's broadcast address if
`if-addrs` gives one, else worked out from `ip` and `prefix`. Prefix `/31` and `/32` adapters
have no broadcast: skip them for broadcasting but keep them in the address list.

`pub fn rank(adapters, default_iface: Option<&str>) -> Vec<Adapter>`: stable sort by rank:
0 = the default route's adapter, 1 = wired (`en*`, `eth*`), 2 = everything else. On macOS
`default_iface` is always `None` and wired-first applies (`en0` is usually Wi-Fi on Macs; that is
fine for now).

`pub fn default_iface() -> Option<String>`: Linux only: from `/proc/net/route`, the line whose
destination and mask are both `00000000` with the lowest metric (TwinDesk
`linux/discovery.js` `defaultIface`). macOS: `None`.

Pure helpers for tests: `is_virtual(name)`, `is_private(ip)`, `is_usable_link_local(ip)`,
`broadcast_of(ip, prefix)`.

## Announce targets (`discovery.rs`)

`fn announce_targets(adapters, extra) -> Vec<SocketAddrV4>`:
1. `255.255.255.255:1716`;
2. each adapter's broadcast at port 1716 (skipping `/31` and `/32`);
3. each entry of the config's `announceTo` list. An entry is `"ip"` (port 1716) or `"ip:port"`.
   Invalid entries: warn once at start, skip.

No duplicates, in that order. When `DESKWEAVE_DISCOVERY_TARGETS` is set (even empty), it
**replaces** this whole list, as in plan 02.

Announce at start, on `refresh`, and after a network change (below). Log
`info!("announced to {n} address(es)")` each time, and the full list at `debug`.

`config.json` gains two optional fields, read the same way as `deviceName`:
`"announceTo": ["100.100.1.10"]` (default empty) and `"mdns": true` (default true). Never rewrite
the user's file to add them.

## Network changes (`netwatch.rs`)

One task that waits for operating-system events and tells the rest when the network changed.

- **Linux:** `socket(AF_NETLINK, SOCK_RAW | SOCK_NONBLOCK | SOCK_CLOEXEC, NETLINK_ROUTE)`, bound
  with `sockaddr_nl { nl_family: AF_NETLINK, nl_groups: RTMGRP_LINK | RTMGRP_IPV4_IFADDR |
  RTMGRP_IPV4_ROUTE }`.
- **macOS:** `socket(PF_ROUTE, SOCK_RAW, AF_UNSPEC)`, set non-blocking and close-on-exec.
- Wrap the file descriptor in `tokio::io::unix::AsyncFd`. When readable, read and discard
  everything waiting (buffer 8192 bytes). Contents are not parsed: any message means "something
  may have changed".
- Debounce: after an event, wait until 1 s passes with no further event (each event restarts it; 2 s at
  first). Then call `netif::adapters()`. If the set of `(ip, broadcast)` pairs differs from the last
  one, log `info!("network changed: {n} adapter(s)")`, announce again on UDP, and re-run mDNS
  start-up (below). If it did not change, log at `debug` only.
- If the socket cannot be created, log a warning once and carry on without change detection.
- In idle, this adds no timer: the 2 s sleep exists only after an event.

## mDNS (`mdns.rs`)

Runs only when the config's `mdns` is true. Records are built and parsed with `simple-dns`.

**Socket:** one UDP socket made with `socket2`: `SO_REUSEADDR` and `SO_REUSEPORT` (to share
5353 with Avahi or macOS's `mDNSResponder`), bound to `0.0.0.0:<port>`, multicast TTL 255,
multicast loop on, joined to `224.0.0.251` on **each adapter** from `netif::adapters()` (and
again after a network change; joining an already-joined group is not an error to report).
`<port>` is 5353, or `DESKWEAVE_MDNS_PORT` for tests. If the socket cannot be made, warn once and
run without mDNS.

**Our service** (exactly what KDE Connect publishes):
- `PTR _kdeconnect._udp.local` → `<deviceId>._kdeconnect._udp.local`
- `SRV <deviceId>._kdeconnect._udp.local` → priority 0, weight 0, port = our TCP port, target
  `<deviceId>.local`
- `TXT <deviceId>._kdeconnect._udp.local`: `id=<deviceId>`, `name=<deviceName>`,
  `type=desktop`, `protocol=8`
- `A <deviceId>.local` → each adapter address
- TTL 120 s for all; the cache-flush bit set on SRV, TXT and A.

**Responding:** answer any query that asks for `PTR _kdeconnect._udp.local`, or for our SRV, TXT
or A names, with one response carrying all the records above, sent to `224.0.0.251:<port>`.
Ignore everything else. Never answer our own queries (skip packets whose source address is one
of ours and whose transaction matches one we just sent; simplest: we only send queries with the
QR bit clear and only answer packets that are queries from addresses that are not ours, or from
ours when test mode is on).

**Announcing:** at start and after each network change, send our response unasked twice, 1 s
apart. On shutdown, send it once with TTL 0 (goodbye) before removing the control socket.

**Browsing:** at start and after each network change, send one query for
`PTR _kdeconnect._udp.local`. For every response that carries a `_kdeconnect._udp` service other
than ours: take the instance name as the device ID, the TXT `protocol` (missing = 0), the SRV
port, and an IPv4 address from an A record in the same packet (if none, the packet's source
address). Then apply the same checks as a UDP announcement in plan 02 (valid ID, not us,
protocol ≥ 8, port range unless test mode, rate limit by device ID, no existing link) and open an
outgoing connection with the target ID known. Do not send queries on a timer.

## `status`

`status` result gains `"addresses": ["192.168.1.20", ...]` (ranked adapters' IPs),
`"mdns": true|false` and `"announce_targets": <number>`. The CLI's second status line becomes
`device <name> (<id>), tcp <port>, udp <port or off>, mdns <on|off>`, and a third line
`addresses: <ip>, <ip>` (or `addresses: none`).

## Tests

**Unit tests** (in the modules):
1. `is_virtual`: every name pattern above in both cases (`Docker0`, `br-ac22b87a249c`, `veth12`,
   `vEthernet (WSL)`, `virbr0`, `vmnet8`, `VirtualBox Host-Only`, `vboxnet0`, `tailscale0`,
   `zt0`, `utun3`, `tun0`, `tap0`), and `wlp0s20f3`, `en0`, `eth0` are not virtual.
2. Port every case of TwinDesk `shared/test/lanaddrs.js` (private first, link-local range edges,
   virtual adapters skipped, IPv6 ignored, no duplicates). TwinDesk caps the list at 3; we do not:
   mark that case n/a with "Deskweave lists all adapters".
3. Port every case of `shared/test/linux-iface-rank.js` that is about ordering (default route
   first, lowest metric wins, wired before others without a default route). Parse
   `/proc/net/route` text through a pure function `parse_default_iface(text)` so tests give their
   own text.
4. `broadcast_of`: `/24`, `/16`, `/30`, and `/31`, `/32` give none.
5. `announce_targets`: order, no duplicates, `ip` and `ip:port` entries, invalid entries skipped.
6. mDNS: our response encodes the five record kinds exactly (decode it again with `simple-dns`
   and compare); a query for `_kdeconnect._udp.local` is answered; a query for anything else is
   not; a response from another device yields `(id, protocol, port, ip)`; one without A records
   uses the source address; a response with `protocol=7` is ignored.
7. Debounce: a pure state struct fed fake instants: three events 0.5 s apart produce one action
   2 s after the last.

**`tests/network.rs`:**
1. `status --json` has `addresses` equal to `netif::adapters()` ranked (call the library from the
   test), plus `mdns` and `announce_targets`.
2. mDNS discovery: daemons A and B with `DESKWEAVE_MDNS_PORT=<free port>`, `DESKWEAVE_UDP_PORT=0`,
   `DESKWEAVE_DISCOVERY_TARGETS=` (empty), test mode on. Within 5 s they list each other as
   connected. Runs only when `DESKWEAVE_TEST_MULTICAST=1` (CI sets it); otherwise the test prints
   `skipped: set DESKWEAVE_TEST_MULTICAST=1` and passes.
3. Network change (Linux): with `DESKWEAVE_TEST_NETCHANGE=1` (CI sets it on Linux only), the test
   runs `sudo ip link add dw0 type dummy`, `sudo ip addr add 10.77.0.1/24 dev dw0`,
   `sudo ip link set dw0 up`, and within 5 s the daemon's log has `network changed` and its
   `debug` log lists `10.77.0.255:1716`. It removes `dw0` afterwards, also on failure. Start the
   daemon with `DESKWEAVE_LOG=deskweave=debug` and without `DESKWEAVE_DISCOVERY_TARGETS`.
4. Network change (macOS): with `DESKWEAVE_TEST_NETCHANGE=1` (CI sets it on macOS too), run
   `sudo ifconfig lo0 alias 10.77.0.1/32`, then remove it. Within 5 s the daemon's `debug` log
   shows that a network event was seen (log `debug!("network event")` on each readable). The
   adapter set itself does not change (loopback is excluded), so no `network changed` line is
   expected.
5. Goodbye: stop a daemon with mDNS on; a raw UDP socket joined to the test multicast port
   receives a response with TTL 0 for its service.

**Interop (`scripts/interop-kdeconnect.sh`)**, add a step 13 after step 12:
13. **mDNS only:** stop our daemon, wipe its folders (fresh identity), start it with
    `DESKWEAVE_UDP_PORT=0`, `DESKWEAVE_DISCOVERY_TARGETS=` (empty), mDNS on (default port). Do not
    run `deskweave connect`. Within 20 s `kdeconnect-cli -l` lists our new ID as reachable (KDE
    found us through Avahi and connected; `-a` lists only paired devices). In CI, install `avahi-daemon` and start it before
    `kdeconnectd` (`sudo systemctl start avahi-daemon` or `sudo avahi-daemon -D`). If Avahi
    cannot run on the runner, record it under Deviations and skip this step with a printed
    reason; do not fake success.

## CI changes

- `linux` job: set `DESKWEAVE_TEST_MULTICAST=1` and `DESKWEAVE_TEST_NETCHANGE=1` for
  `cargo test`.
- `macos-intel` job: set `DESKWEAVE_TEST_MULTICAST=1` and `DESKWEAVE_TEST_NETCHANGE=1`.
- `interop` job: add `avahi-daemon` and `avahi-utils` to the `apt-get install` line.
- `linux` and `macos-intel` jobs: after `budget.sh`, upload `target/release/deskweaved` and
  `target/release/deskweave` with `actions/upload-artifact` v7.0.2 (pinned by commit SHA), named
  `deskweave-linux-x86_64` and `deskweave-macos-x86_64`, `retention-days: 30`,
  `if-no-files-found: error`.

## CI speed

Measured on PR #4 (run 50859928023): `macos-intel` 249 s (release build 90 s, tests 51 s,
`budget.sh` 41 s, toolchain install 25 s), `interop` 126 s (`apt-get install` 52 s), `linux`
79 s (`budget.sh` 40 s). The slowest job sets the wall time. Make these changes, and nothing
that weakens a check or a budget:

1. **Overlap the budget run with the tests** in `linux` and `macos-intel`: build release
   first, start `scripts/budget.sh target/release` in the background writing to a log, run
   `cargo test`, then wait for the budget process, print its log, and fail the step if either
   failed. The budget measures only its own daemon's CPU time, so tests running beside it do
   not change the result. Use a different `DESKWEAVE_RUNTIME_DIR` (the script already makes
   its own temp folders) and keep the budget daemon on its default ports; no test may use
   TCP or UDP port 1716 or mDNS port 5353 without an override.
2. **Cache the Rust toolchain** in `linux`, `macos-intel`, `interop` and `lint`: cache
   `~/.rustup/toolchains` and `~/.rustup/update-hashes` with `actions/cache` (pinned by SHA,
   latest v4 or v5 release), keyed on the runner OS and the hash of `rust-toolchain.toml`,
   restored before `rustup show active-toolchain`.
3. **Cache the apt packages** of `interop` (this is the biggest win: on the review run of
   PR #4, `apt-get install` took **649 s** of `interop`'s 710 s because Ubuntu's mirror was
   slow; the same step took 52 s an hour earlier). Use `actions/cache` on a folder of `.deb`
   files, keyed on the runner image (`ubuntu-26.04`) and the exact package list: on a cache
   miss, `sudo apt-get update` and `apt-get install --download-only -o
   Dir::Cache::archives=<folder>`; then always install from that folder with
   `sudo dpkg -i <folder>/*.deb` (or `apt-get install` pointed at it, with no network fetch).
   Do not add a third-party apt action. Also, before installing: disable the man-page
   database rebuild (`sudo rm -f /var/lib/man-db/auto-update`), and pass
   `-o Dpkg::Options::=--force-unsafe-io` and `-o Acquire::Retries=3` to `apt-get`. With a warm
   cache the install step must take under 60 s; say in the PR how long it took.
4. **Skip CI for documentation-only pushes to `main`**: on the `push` trigger only, add
   `paths-ignore: ['docs/**', '**.md']`. Pull requests keep running every job.
5. Keep `lto = "fat"`: thin LTO measured no faster for our crates and 6.7% bigger.

Report the before and after duration of each job in the PR body (one table).

## Budgets

No change: 1 thread, ≤ 20 ms CPU in 30 s idle, Linux RSS ≤ 6 MiB, macOS ≤ 8 MiB, binaries
≤ 4 MiB. The budget run has mDNS on and real network listeners; it must stay inside these.

## `docs/protocol.md`

Add a section "Discovery" listing: the announce targets and when they are sent, the mDNS records
exactly as above, and the network-change behaviour.

## Done when

- [ ] Files and dependencies match the plan; `unsafe` appears only in `netwatch.rs`, each block
      with `// SAFETY:`.
- [ ] Every unit and `tests/network.rs` test exists and passes on Linux and Intel macOS (the
      multicast and network-change tests really run in CI, not skipped: show the log lines).
- [ ] Interop step 13 passes against real KDE Connect, or is skipped with a stated reason.
- [ ] CI uploads both artifacts; the PR body links them.
- [ ] Budgets pass, with mDNS on.
- [ ] CI speed changes are in, and the PR body has the before/after job durations.
- [ ] The PR body has the TwinDesk mapping for the five TwinDesk test files above.
