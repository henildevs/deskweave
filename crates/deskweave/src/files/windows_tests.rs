// SPDX-License-Identifier: GPL-3.0-only

//! What only Windows does with folders that are sent or received. The rest is tested in `disk.rs`.

use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::AsRawHandle;
use std::ptr::{null, null_mut};
use std::sync::Arc;

use deskweave_core::pipe::{check, wide};
use windows_sys::Win32::Storage::CloudFilters as cloud;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

use super::tests::{Try, link, list, make_old, put, read_all, sweep_until_gone};
use super::*;

/// Others may read and write meanwhile, but not delete or rename it.
const NOT_DELETE: u32 = 1 | 2;
/// Of the systems below Windows, for a socket: no link, and nothing that can be read.
const SOCKET: u32 = 0x8000_0023;

/// Makes a file or an empty folder that is there into something else, as the link with this tag does it.
fn set_tag(at: &Path, tag: u32, content: &[u8]) -> io::Result<()> {
    const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
    let mut options = File::options();
    let options = options.access_mode(FILE_WRITE_ATTRIBUTES);
    let flags = FILE_FLAG_BACKUP_SEMANTICS | windows::NO_LINK;
    let it = options.custom_flags(flags).open(at)?;
    let (tag, len) = (tag.to_le_bytes(), (content.len() as u32).to_le_bytes());
    let all = [&tag[..], &len, content].concat();
    let (mut n, size) = (0, all.len() as u32);
    // SAFETY: The file is open, and `all` has its length.
    check(unsafe {
        DeviceIoControl(
            it.as_raw_handle(),
            FSCTL_SET_REPARSE_POINT,
            all.as_ptr().cast(),
            size,
            null_mut(),
            0,
            &raw mut n,
            null_mut(),
        )
    })
}

/// Turns an empty folder into a junction, in its place. Everybody who may write into it can, also without being
/// an administrator.
fn make_junction(at: &Path, to: &Path) -> io::Result<()> {
    let to: Vec<u16> = to.as_os_str().encode_wide().collect();
    let real: Vec<u16> = r"\??\".encode_utf16().chain(to.iter().copied()).collect();
    let bytes = |text: &[u16]| text.len() as u16 * 2;
    // Where the two texts begin, and their lengths. Each ends with a zero.
    let numbers = [0, bytes(&real), bytes(&real) + 2, bytes(&to)];
    let all = [&numbers[..], &real, &[0], &to, &[0]].concat();
    let all: Vec<u8> = all.iter().flat_map(|n| n.to_le_bytes()).collect();
    set_tag(at, 0xA000_0003, &all)
}

fn mark_of(path: &Path) -> io::Result<Vec<u8>> {
    fs::read(format!("{}:Zone.Identifier", path.display()))
}

/// With the prefix that takes everything literally.
fn literal(path: &Path) -> PathBuf {
    path.canonicalize().expect("it is there")
}

#[test]
fn all_that_a_listing_can_have() {
    let t = Try::new();
    let out = literal(&t.at("out"));
    let long = |n: usize| format!("{n}{}", "\u{fc}".repeat(250));
    let mut expected: Vec<_> = (0..500).map(|n| (long(n), Kind::File(0))).collect();
    for (name, _) in &expected {
        fs::write(out.join(name), b"").expect("write");
    }
    fs::write(out.join("ends with a dot."), b"123").expect("write");
    fs::write(out.join("NUL"), b"1234").expect("write");
    fs::create_dir(out.join("folder ")).expect("mkdir");
    link(t.at("in"), out.join("link to a folder"));
    link(t.at("nowhere"), out.join("link to a file"));
    fs::create_dir(out.join("junction")).expect("mkdir");
    make_junction(&out.join("junction"), &t.at("in")).expect("a junction");
    fs::write(out.join("socket"), b"").expect("write");
    set_tag(&out.join("socket"), SOCKET, b"").expect("a tag");
    // Half of a pair: no letter has this number.
    let half = std::ffi::OsString::from_wide(&[0xD800]);
    fs::write(out.join(half), b"1").expect("write");
    for (name, kind) in [
        ("ends with a dot.", Kind::File(3)),
        ("NUL", Kind::File(4)),
        ("folder ", Kind::Folder),
        ("link to a folder", Kind::Other),
        ("link to a file", Kind::Other),
        ("junction", Kind::Other),
        ("socket", Kind::File(0)),
        ("\u{fffd}", Kind::File(1)),
    ] {
        expected.push((name.to_owned(), kind));
    }
    let mut dir = Dir::open(&t.at("out")).expect("open");
    let mut all = Vec::new();
    while let Some(name) = dir.next().expect("next") {
        let kind = dir.kind(&name).expect("kind");
        all.push((name.into_string().expect("utf-8"), kind));
    }
    assert!(dir.next().expect("still the end").is_none());
    // An error is not the end: the folder would arrive short.
    let no_folder = File::open(out.join("NUL")).expect("open");
    let e = Dir::of(&no_folder).expect("open").next();
    assert_eq!(e.expect_err("no folder").raw_os_error(), Some(87));
    all.sort_by(|a, b| a.0.cmp(&b.0));
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(all, expected);

    // Not sent: three links, the socket, and the name that is no text.
    let mut walk = t.walk();
    let (stream, content, _) = read_all(&mut walk).expect("read");
    assert_eq!(
        (walk.entries, walk.skipped, content),
        (503, 5, 7),
        "and it is said"
    );
    t.receive("x", stream).expect("receive");
    let got = list(&t.at("in/x"));
    assert!(got.contains(&"_NUL".to_owned()) && got.contains(&"ends with a dot".to_owned()));
}

/// The first try only held the folders and went by paths. Then the file landed outside.
#[test]
fn a_folder_that_becomes_a_junction_while_it_arrives() {
    let t = Try::new();
    fs::create_dir(t.at("outside")).expect("mkdir");
    fs::write(t.at("outside/theirs"), b"1").expect("write");
    for next in [
        &b"F\x01\0a\x01\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0x"[..],
        b"D\x01\0a",
    ] {
        let mut tree = t.tree("x");
        tree.write(&mut b"D\x02\0up".to_vec()).expect("write");
        tree.write(&mut b"D\x02\0in".to_vec()).expect("write");
        let (hidden, deep) = (tree.path.clone(), tree.path.join("up/in"));
        for held in [&t.at("in"), &hidden, &hidden.join("up"), &deep] {
            fs::rename(held, t.at("away")).expect_err("somebody has it open");
            fs::remove_dir(held).expect_err("somebody has it open");
        }
        make_junction(&hidden.join("up"), &t.at("outside")).expect_err("it is not empty");
        make_junction(&deep, &t.at("outside")).expect("Windows allows that");
        assert_eq!(list(&deep.join("")), ["theirs"], "it leads out");
        let e = tree.write(&mut next.to_vec()).expect_err("a link");
        assert!(has_gone(&e), "{e}");
        drop(tree);
        assert!(t.received().is_empty(), "{:?}", t.received());
        assert_eq!(list(&t.at("outside")), ["theirs"], "nothing came or went");
    }
}

#[test]
fn a_folder_that_becomes_a_junction_while_it_is_sent() {
    let t = Try::new();
    for name in ["a", "b", "c"] {
        t.write(&format!("out/sub/{name}"), b"1");
        t.write(&format!("secret/{name}"), b"secret");
    }
    let (mut walk, mut buffer) = (t.walk(), Vec::new());
    for _ in 0..2 {
        assert!(!walk.next(Some(&mut buffer)).expect("`sub`, then `a`"));
    }
    walk.file = None;
    for held in ["out/sub", "out"] {
        fs::rename(t.at(held), t.at("away")).expect_err("somebody has it open");
    }
    for name in ["a", "b", "c"] {
        fs::remove_file(t.at("out/sub").join(name)).expect("remove");
    }
    make_junction(&t.at("out/sub"), &t.at("secret")).expect("Windows allows that");
    assert_eq!(
        fs::read(t.at("out/sub/b")).expect("it leads out"),
        b"secret"
    );
    let (stream, content, _) = read_all(&mut walk).expect("read");
    assert_eq!((stream, content, walk.skipped), (b"UE".to_vec(), 0, 2));
    drop(walk);
    fs::rename(t.at("out"), t.at("away")).expect("free again");
}

#[test]
fn names_in_a_folder_from_another_system() {
    let t = Try::new();
    let stream = put(&[
        "CON",
        "con",
        "NUL.txt",
        "a:b",
        "a_b",
        r"..\..\up",
        "x.",
        "x",
        "X ",
        "Photo",
        "photo/",
        "in it",
        "../",
        "desktop.ini",
        ".env.local",
        ".local/",
        "share",
        "../",
        "a.LOCAL",
        "run.lnk",
        "~1",
        "com\u{b9}",
        " .. ",
        "\u{200b}..",
    ]);
    let got = t.receive("got", stream).expect("receive");
    let mut expected = [
        "_CON",
        "_con 2",
        "_NUL.txt",
        "a_b",
        "a_b 2",
        ".._.._up",
        "x",
        "x 2",
        "X 3",
        "Photo",
        "photo 2/",
        "photo 2/in it",
        "_desktop.ini",
        ".env.local",
        ".local/",
        ".local/share",
        "a.LOCAL",
        "run.lnk.download",
        "~1",
        "_com\u{b9}",
        "file",
        "file 2",
    ];
    expected.sort_unstable();
    assert_eq!(list(&got), expected);
    assert_eq!(t.received().len(), expected.len() + 1);
    // Every program can open them, and Windows knows where they come from.
    for name in expected.iter().filter(|name| !name.ends_with('/')) {
        assert_eq!(fs::read(got.join(name)).expect(name), b"");
        assert_eq!(mark_of(&got.join(name)).expect(name), windows::MARK);
    }
}

#[test]
fn a_deep_folder_is_longer_than_260_letters() {
    let t = Try::new();
    let part = "\u{fc}".repeat(100);
    let deep: PathBuf = ["out", "sub", &part, &part, &part, &part].iter().collect();
    let deep = t.at("").join(deep);
    fs::create_dir_all(&deep).expect("mkdir");
    fs::write(deep.join("last"), b"content").expect("write");
    let (stream, ..) = read_all(&mut t.walk()).expect("read");
    let got = t.receive("got", stream).expect("receive");
    assert_eq!(list(&got), list(&t.at("out")));
    let last = got.join(
        ["sub", &part, &part, &part, &part, "last"]
            .iter()
            .collect::<PathBuf>(),
    );
    assert!(last.as_os_str().len() > 800);
    assert_eq!(fs::read(&last).expect("read"), b"content");
    assert_eq!(mark_of(&last).expect("the mark"), windows::MARK);
}

#[test]
fn a_received_folder_never_replaces_anything() {
    let t = Try::new();
    t.write("in/File", b"1");
    t.write("in/full/x", b"1");
    fs::create_dir(t.at("in/empty")).expect("mkdir");
    fs::create_dir(t.at("in/junction")).expect("mkdir");
    make_junction(&t.at("in/junction"), &t.at("out")).expect("a junction");
    link(t.at("nowhere"), t.at("in/link"));
    for (name, second) in [
        ("file", "file 2"),
        ("FULL", "FULL 2"),
        ("empty", "empty 2"),
        ("junction", "junction 2"),
        ("link", "link 2"),
        ("free.d", "free.d"),
        ("Free.D", "Free.D 2"),
    ] {
        let got = t.receive(name, put(&["new"])).expect("receive");
        assert_eq!(got, t.at("in").join(second));
        assert_eq!(list(&got), ["new"]);
    }
    assert_eq!(fs::read(t.at("in/File")).expect("read"), b"1");
    assert_eq!(list(&t.at("in/full")), ["x"]);
    assert!(list(&t.at("in/empty")).is_empty() && list(&t.at("out")).is_empty());
}

/// As a virus scanner or a backup does.
#[test]
fn a_file_in_the_folder_that_somebody_holds() {
    let t = Try::new();
    let start = || {
        let mut tree = t.tree("x");
        tree.write(&mut put(&["sub/", "a", "../"])).expect("write");
        let mut options = File::options();
        let options = options.read(true).share_mode(NOT_DELETE);
        let held = options.open(tree.path.join("sub/a")).expect("open");
        (tree, held)
    };
    let wanted = Arc::new(());
    let still = Arc::downgrade(&wanted);

    let until = |is_true: &dyn Fn() -> bool| {
        let start = Instant::now();
        while !is_true() {
            assert!(start.elapsed() < windows::HELD, "it does not come");
            std::thread::sleep(Duration::from_millis(5));
        }
    };

    // The marker goes right before the first try.
    let (tree, held) = start();
    let marker = tree.path.join(".deskweave-partial");
    std::thread::scope(|scope| {
        let finish = scope.spawn(|| tree.finish(&still));
        until(&|| !marker.exists());
        assert!(!t.at("in/x").exists());
        drop(held);
        let got = finish.join().expect("no panic").expect("it waits for that");
        assert_eq!(list(&got), ["sub/", "sub/a"], "and no marker");
    });
    fs::remove_dir_all(t.at("in/x")).expect("remove");

    // Nobody wants it any more: it does not appear later, and is deleted when that one lets go.
    let (tree, held) = start();
    std::thread::scope(|scope| {
        let marker = tree.path.join(".deskweave-partial");
        let wanted = Arc::new(());
        let still = Arc::downgrade(&wanted);
        let finish = scope.spawn(move || tree.finish(&still));
        until(&|| !marker.exists());
        drop(wanted);
        until(&|| marker.exists()); // it has given up
        drop(held);
        let e = finish.join().expect("no panic").expect_err("cancelled");
        assert_eq!(e.to_string(), "cancelled");
    });
    assert!(t.received().is_empty());

    // Not for ever. What stays keeps its marker, and goes when it is old.
    let (tree, held) = start();
    let (hidden, start) = (tree.path.clone(), Instant::now());
    let e = tree.finish(&still).expect_err("still held");
    assert_eq!(e.kind(), ErrorKind::PermissionDenied);
    assert!(start.elapsed() < windows::HELD * 3, "{:?}", start.elapsed());
    assert_eq!(list(&hidden), [".deskweave-partial", "sub/", "sub/a"]);
    make_old(&hidden);
    drop(held);
    sweep_until_gone(&hidden);
    assert!(t.received().is_empty());
}

/// Some disks delete a file only when everybody has closed it, and its folder is not empty until then.
#[test]
fn a_disk_that_deletes_later() {
    dir::ONLY_LATER.set(true);
    let t = Try::new();
    let start = |name: &str| {
        let mut tree = t.tree(name);
        tree.write(&mut put(&["a"])).expect("write");
        let read = File::open(tree.path.join("a")).expect("open");
        let (hidden, folder) = (tree.path.clone(), tree.dirs.remove(0));
        (hidden, folder, read)
    };
    let (hidden, folder, read) = start("x");
    std::thread::scope(|scope| {
        scope.spawn(|| {
            // The marker goes right before the folder.
            while hidden.join(".deskweave-partial").exists() {
                std::thread::sleep(Duration::from_millis(5));
            }
            let e = Dir::of(&folder).and_then(|dir| dir.file(c"a"));
            assert!(has_gone(&e.expect_err("it is being deleted")));
            drop(read);
        });
        delete_hidden(&folder, &hidden).expect("it waits for that");
    });
    drop(folder);
    assert!(!hidden.exists());

    // Not for ever. The marker comes back, so `sweep` takes the rest when it is old.
    let (hidden, folder, read) = start("x");
    let e = delete_hidden(&folder, &hidden).expect_err("still open");
    assert_eq!(e.kind(), ErrorKind::DirectoryNotEmpty);
    drop((read, folder));
    assert_eq!(list(&hidden), [".deskweave-partial"]);
    make_old(&hidden);
    sweep_until_gone(&hidden);
}

/// It is only read, so this does not delay the end.
#[test]
fn a_file_that_is_read_meanwhile_does_not_stop_the_deleting() {
    let t = Try::new();
    let mut tree = t.tree("x");
    tree.write(&mut b"D\x01\0aF\x01\0b".to_vec())
        .expect("write");
    tree.write(&mut [0; 16].to_vec())
        .expect("the size and time of `b`");
    let read = File::open(tree.path.join("a/b")).expect("open");
    link(t.at("out"), tree.path.join("a/link"));
    t.write("out/theirs", b"1");
    let start = Instant::now();
    drop(tree);
    assert!(t.received().is_empty(), "{:?}", t.received());
    assert!(start.elapsed() < windows::HELD);
    assert_eq!(list(&t.at("out")), ["theirs"], "no link is followed");
    drop(read);
}

#[test]
fn a_file_that_nobody_may_read_ends_it_and_is_named() {
    let t = Try::new();
    t.write("out/sub/file", b"1");
    let mut alone = File::options();
    let locked = alone.read(true).share_mode(0).open(t.at("out/sub/file"));
    let mut walk = t.walk();
    let e = read_all(&mut walk).expect_err("locked");
    assert_eq!(e.raw_os_error(), Some(32), "{e}");
    assert_eq!(walk.at, Path::new("out/sub/file"));
    drop(locked);
    read_all(&mut t.walk()).expect("free again");
}

/// The disk of another computer has the name of this one here. It knows less than one of its own.
#[test]
fn a_folder_on_a_shared_disk() {
    if std::env::var_os("DESKWEAVE_TEST_ADMIN").is_none() {
        return println!("no administrator, nothing tested");
    }
    let t = Try::new();
    t.write("out/sub/file", b"content");
    let there = literal(&t.at("in")).display().to_string();
    let there = PathBuf::from(
        there
            .replace(r"\\?\", r"\\localhost\")
            .replacen(':', "$", 1),
    );
    let tree = || {
        let (pool, guard) = (t.pool.handle().clone(), t.guard.clone());
        Tree::create(there.clone(), "x".to_owned(), (0, 0), pool, guard).expect("create")
    };
    for name in ["x", "x 2"] {
        let (mut tree, (mut stream, ..)) = (tree(), read_all(&mut t.walk()).expect("read"));
        tree.write(&mut stream).expect("write");
        let wanted = Arc::new(());
        let got = tree.finish(&Arc::downgrade(&wanted)).expect("finish");
        assert_eq!(got, there.join(name));
        assert_eq!(list(&got), ["sub/", "sub/file"]);
        assert_eq!(
            mark_of(&got.join("sub/file")).expect("a mark"),
            windows::MARK
        );
    }
    let mut half = tree();
    half.write(&mut b"D\x01\0aD\x01\0b".to_vec())
        .expect("write");
    drop(half);
    assert_eq!(fs::read_dir(&there).expect("read").count(), 2);
    assert!(sweep(&there).is_ok());
}

/// Files of a cloud drive that are not on this computer. This test is the program of such a drive.
#[test]
fn files_that_are_only_in_the_cloud_are_sent() {
    unsafe extern "system" fn fetch(
        info: *const cloud::CF_CALLBACK_INFO,
        asked: *const cloud::CF_CALLBACK_PARAMETERS,
    ) {
        // SAFETY: Windows gives both for this call, and the kind that was registered for it. The answer lives
        // until it was taken.
        unsafe {
            let asked = (*asked).Anonymous.FetchData;
            // Whole blocks, up to the end of the file.
            let from = asked.RequiredFileOffset & !4095;
            let to = (asked.RequiredFileOffset + asked.RequiredLength + 4095) & !4095;
            let content = vec![b'c'; (to.min((*info).FileSize) - from) as usize];
            let what = cloud::CF_OPERATION_INFO {
                StructSize: size_of::<cloud::CF_OPERATION_INFO>() as u32,
                Type: cloud::CF_OPERATION_TYPE_TRANSFER_DATA,
                ConnectionKey: (*info).ConnectionKey,
                TransferKey: (*info).TransferKey,
                ..Default::default()
            };
            let mut answer = cloud::CF_OPERATION_PARAMETERS {
                ParamSize: size_of::<cloud::CF_OPERATION_PARAMETERS>() as u32,
                ..Default::default()
            };
            let data = &raw mut answer.Anonymous.TransferData;
            (*data).Buffer = content.as_ptr().cast();
            (*data).Offset = from;
            (*data).Length = content.len() as i64;
            cloud::CfExecute(&raw const what, &raw mut answer);
        }
    }
    let ok = |code: i32| assert!(code >= 0, "{code:#x}");
    let t = Try::new();
    let (root, name, id) = (wide(t.at("out")), wide("a drive"), 7_u64);
    let mut drive = cloud::CF_SYNC_REGISTRATION {
        StructSize: size_of::<cloud::CF_SYNC_REGISTRATION>() as u32,
        ProviderName: name.as_ptr(),
        ProviderVersion: name.as_ptr(),
        SyncRootIdentity: (&raw const id).cast(),
        SyncRootIdentityLength: 8,
        ..Default::default()
    };
    drive.ProviderId.data1 = 7;
    let mut rules = cloud::CF_SYNC_POLICIES {
        StructSize: size_of::<cloud::CF_SYNC_POLICIES>() as u32,
        ..Default::default()
    };
    rules.Hydration.Primary = cloud::CF_HYDRATION_POLICY_PROGRESSIVE;
    rules.Population.Primary = cloud::CF_POPULATION_POLICY_ALWAYS_FULL;
    let fetches = [
        cloud::CF_CALLBACK_REGISTRATION {
            Type: cloud::CF_CALLBACK_TYPE_FETCH_DATA,
            Callback: Some(fetch),
        },
        cloud::CF_CALLBACK_REGISTRATION {
            Type: cloud::CF_CALLBACK_TYPE_NONE,
            Callback: None,
        },
    ];
    let mut connection = 0;
    // SAFETY: All texts end with a zero, and all of it lives until the end of this test.
    unsafe {
        ok(cloud::CfRegisterSyncRoot(
            root.as_ptr(),
            &raw const drive,
            &raw const rules,
            0,
        ));
        let (fetches, to) = (fetches.as_ptr(), &raw mut connection);
        ok(cloud::CfConnectSyncRoot(
            root.as_ptr(),
            fetches,
            null(),
            0,
            to,
        ));
    }
    let make = |folder: &str, name: &str, is_folder: bool| {
        let (folder, name) = (wide(t.at(folder)), wide(name));
        let mut new = cloud::CF_PLACEHOLDER_CREATE_INFO {
            RelativeFileName: name.as_ptr(),
            FileIdentity: (&raw const id).cast(),
            FileIdentityLength: 8,
            Flags: cloud::CF_PLACEHOLDER_CREATE_FLAG_MARK_IN_SYNC,
            ..Default::default()
        };
        if is_folder {
            new.Flags |= cloud::CF_PLACEHOLDER_CREATE_FLAG_DISABLE_ON_DEMAND_POPULATION;
            new.FsMetadata.BasicInfo.FileAttributes = FILE_ATTRIBUTE_DIRECTORY;
        } else {
            new.FsMetadata.FileSize = 300_000;
        }
        // SAFETY: As above, and there is one.
        ok(unsafe { cloud::CfCreatePlaceholders(folder.as_ptr(), &raw mut new, 1, 0, null_mut()) });
    };
    make("out", "sub", true);
    // One after the other, and each one new: what is wrong here fails only then, and not every time.
    for n in 10..60 {
        let name = n.to_string();
        make("out/sub", &name, false);
        let (stream, content, _) = read_all(&mut t.walk()).expect("read");
        assert_eq!(content, 300_000);
        let photo = &stream[stream.len() - "UE".len() - 300_000..][..300_000];
        let wrong = photo.iter().position(|b| *b != b'c');
        assert_eq!(
            wrong,
            None,
            "{} of them",
            photo.iter().filter(|b| **b != b'c').count()
        );
        fs::remove_file(t.at("out/sub").join(name)).expect("remove");
    }
    make("out/sub", "photo", false);
    make("out", "other", false);
    t.write("out/here", b"1");

    let mut count = t.walk();
    while !count.count().expect("count") {}
    assert_eq!(
        (count.entries, count.bytes),
        (4, 600_001),
        "nothing is fetched for that"
    );
    let mut walk = t.walk();
    let (stream, content, _) = read_all(&mut walk).expect("read");
    assert_eq!((content, walk.skipped), (600_001, 0));
    let got = t.receive("got", stream).expect("receive");
    assert_eq!(list(&got), list(&t.at("out")));
    let photo = fs::read(got.join("sub/photo")).expect("read");
    assert!(photo.len() == 300_000 && photo.iter().all(|b| *b == b'c'));

    // The program of the drive does not run: the folder does not arrive without this file, and it is named.
    make("out", "gone", false);
    // SAFETY: It is connected.
    ok(unsafe { cloud::CfDisconnectSyncRoot(connection) });
    let mut walk = t.walk();
    read_all(&mut walk).expect_err("nobody has the content");
    assert_eq!(walk.at, Path::new("out/gone"));
    // SAFETY: As above.
    ok(unsafe { cloud::CfUnregisterSyncRoot(root.as_ptr()) });
}
