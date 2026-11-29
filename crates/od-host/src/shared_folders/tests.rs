//! Tests of the shared-folder service over real directories (macOS only, like
//! the module). Each test builds `<tmp>/<unique>/{root,outside}`: the service
//! is attached to `root` and `outside/secret.txt` is the object no operation may reach.

use super::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

const SECRET: &[u8] = b"outside-the-root";

struct Tree {
    base: PathBuf,
}

impl Tree {
    fn new() -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let base = std::env::temp_dir().join(format!(
            "od-shared-folders-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(base.join("root")).unwrap();
        std::fs::create_dir_all(base.join("outside")).unwrap();
        std::fs::write(base.join("outside/secret.txt"), SECRET).unwrap();
        Self { base }
    }

    fn root(&self) -> PathBuf {
        self.base.join("root")
    }

    fn secret(&self) -> PathBuf {
        self.base.join("outside/secret.txt")
    }

    fn root_fd(&self) -> OwnedFd {
        OwnedFd::from(File::open(self.root()).unwrap())
    }

    fn folder(&self, read_only: bool) -> SharedFolder {
        SharedFolder::new(self.root_fd(), read_only).unwrap()
    }

    fn assert_secret_intact(&self) {
        assert_eq!(std::fs::read(self.secret()).unwrap(), SECRET);
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

fn create(folder: &mut SharedFolder, path: &str, data: &[u8]) {
    let handle = folder.open(path, OpenMode::CreateNew).unwrap();
    folder.write(handle, 0, data).unwrap();
    folder.close(handle).unwrap();
}

fn read_all(folder: &mut SharedFolder, path: &str) -> Vec<u8> {
    let handle = folder.open(path, OpenMode::Read).unwrap();
    let data = folder.read(handle, 0, MAX_IO_BYTES).unwrap();
    folder.close(handle).unwrap();
    data
}

/// Every operation the service has, aimed at `path`; each must fail with
/// `expected` and never succeed. The folder is writable so that the failure
/// cannot come from the read-only policy.
fn assert_all_refused(folder: &mut SharedFolder, path: &str, expected: SharedFolderError) {
    assert_eq!(folder.stat(path).unwrap_err(), expected, "stat {path:?}");
    for mode in [
        OpenMode::Read,
        OpenMode::Write,
        OpenMode::Truncate,
        OpenMode::CreateNew,
    ] {
        assert_eq!(
            folder.open(path, mode).unwrap_err(),
            expected,
            "open {mode:?} {path:?}"
        );
    }
    assert_eq!(
        folder.readdir(path, 0, 8).unwrap_err(),
        expected,
        "readdir {path:?}"
    );
    assert_eq!(
        folder.unlink(path).unwrap_err(),
        expected,
        "unlink {path:?}"
    );
    assert_eq!(
        folder.rename(path, "target").unwrap_err(),
        expected,
        "rename from {path:?}"
    );
    assert_eq!(
        folder.rename("seed", path).unwrap_err(),
        expected,
        "rename to {path:?}"
    );
}

#[test]
fn dot_dot_and_dot_components_are_refused_by_every_operation() {
    let tree = Tree::new();
    let mut folder = tree.folder(false);
    create(&mut folder, "seed", b"seed");
    std::fs::create_dir(tree.root().join("dir")).unwrap();
    for path in [
        "..",
        "../outside/secret.txt",
        "dir/../../outside/secret.txt",
        "dir/..",
        "dir/../seed",
        ".",
        "./seed",
        "dir/./x",
        "dir/../../..",
    ] {
        assert_all_refused(&mut folder, path, SharedFolderError::InvalidPath);
    }
    tree.assert_secret_intact();
    assert!(tree.root().join("seed").exists());
}

#[test]
fn absolute_and_foreign_separator_paths_are_refused() {
    let tree = Tree::new();
    let mut folder = tree.folder(false);
    create(&mut folder, "seed", b"seed");
    let absolute_secret = tree.secret().to_str().unwrap().to_owned();
    for path in [
        "/",
        "/etc/passwd",
        "//etc/passwd",
        absolute_secret.as_str(),
        "a//b",
        "seed/",
        "..\\outside\\secret.txt",
        "dir\\file",
        "C:\\Windows\\win.ini",
        "C:/Windows",
        "a\u{0}b",
        "a\nb",
    ] {
        assert_all_refused(&mut folder, path, SharedFolderError::InvalidPath);
    }
    // Invalid UTF-8 is a path error too, not a lossy conversion.
    assert_eq!(
        folder.stat(b"seed\xff").unwrap_err(),
        SharedFolderError::InvalidPath
    );
    tree.assert_secret_intact();
}

#[test]
fn symlink_to_root_directory_is_not_followed_anywhere() {
    let tree = Tree::new();
    let mut folder = tree.folder(false);
    symlink("/", tree.root().join("to_slash"));
    // The link itself is visible and can be inspected.
    let stat = folder.stat("to_slash").unwrap();
    assert_eq!(stat.kind, EntryKind::Symlink);
    assert_eq!(stat.size, 1);
    for path in ["to_slash", "to_slash/etc/hosts", "to_slash/etc"] {
        assert_eq!(
            folder.open(path, OpenMode::Read).unwrap_err(),
            SharedFolderError::SymlinkRefused,
            "open {path}"
        );
    }
    assert_eq!(
        folder.stat("to_slash/etc/hosts").unwrap_err(),
        SharedFolderError::SymlinkRefused
    );
    assert_eq!(
        folder.readdir("to_slash", 0, 8).unwrap_err(),
        SharedFolderError::SymlinkRefused
    );
    assert_eq!(
        folder.readdir("to_slash/etc", 0, 8).unwrap_err(),
        SharedFolderError::SymlinkRefused
    );
    assert_eq!(
        folder
            .open("to_slash/tmp/x", OpenMode::CreateNew)
            .unwrap_err(),
        SharedFolderError::SymlinkRefused
    );
}

#[test]
fn stat_reads_mode_zero_file_without_opening_it() {
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("skipping permission regression: test process is root");
        return;
    }
    let tree = Tree::new();
    let folder = tree.folder(false);
    let path = tree.root().join("unreadable");
    std::fs::write(&path, b"metadata only").unwrap();
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0)).unwrap();

    let stat = folder.stat("unreadable").unwrap();
    assert_eq!(stat.kind, EntryKind::File);
    assert_eq!(stat.size, b"metadata only".len() as u64);
}

#[test]
fn stat_classifies_fifo_and_socket_without_opening_them() {
    let tree = Tree::new();
    let folder = tree.folder(false);
    let fifo = tree.root().join("pipe");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::set_permissions(&fifo, std::os::unix::fs::PermissionsExt::from_mode(0)).unwrap();
    assert_eq!(folder.stat("pipe").unwrap().kind, EntryKind::Other);

    let socket_path = tree.root().join("local.sock");
    let listener = match std::os::unix::net::UnixListener::bind(&socket_path) {
        Ok(listener) => listener,
        Err(error) if error.raw_os_error() == Some(libc::EPERM) => {
            eprintln!("skipping socket metadata check: AF_UNIX bind returned {error}");
            return;
        }
        Err(error) => panic!("bind Unix socket: {error}"),
    };
    assert_eq!(folder.stat("local.sock").unwrap().kind, EntryKind::Other);
    drop(listener);
}

#[test]
fn intermediate_component_errors_are_classified_without_opening_the_leaf() {
    let tree = Tree::new();
    let folder = tree.folder(false);
    std::fs::write(tree.root().join("plain"), b"not a directory").unwrap();

    assert_eq!(
        folder.stat("plain/child").unwrap_err(),
        SharedFolderError::NotADirectory
    );
    assert_eq!(
        folder.stat("missing/child").unwrap_err(),
        SharedFolderError::NotFound
    );
    assert_eq!(
        folder.stat("../outside/secret.txt").unwrap_err(),
        SharedFolderError::InvalidPath
    );
    tree.assert_secret_intact();
}

#[test]
fn darwin_stat_binding_matches_sdk_layout() {
    assert_eq!(std::mem::size_of::<libc::stat>(), 144);
    assert_eq!(std::mem::align_of::<libc::stat>(), 8);
    assert_eq!(std::mem::offset_of!(libc::stat, st_mode), 4);
    assert_eq!(std::mem::offset_of!(libc::stat, st_ino), 8);
    assert_eq!(std::mem::offset_of!(libc::stat, st_mtime), 48);
    assert_eq!(std::mem::offset_of!(libc::stat, st_mtime_nsec), 56);
    assert_eq!(std::mem::offset_of!(libc::stat, st_size), 96);
    assert_eq!(std::mem::offset_of!(libc::stat, st_flags), 116);
    assert_eq!(std::mem::offset_of!(libc::stat, st_gen), 120);
}

#[test]
fn symlinks_to_outside_objects_are_refused_for_read_write_and_create() {
    let tree = Tree::new();
    let mut folder = tree.folder(false);
    symlink(tree.secret(), tree.root().join("file_link"));
    symlink(tree.base.join("outside"), tree.root().join("dir_link"));
    symlink("../outside/secret.txt", tree.root().join("relative_link"));
    symlink(
        tree.base.join("outside/new.txt"),
        tree.root().join("dangling"),
    );
    for path in ["file_link", "relative_link"] {
        for mode in [OpenMode::Read, OpenMode::Write, OpenMode::Truncate] {
            assert_eq!(
                folder.open(path, mode).unwrap_err(),
                SharedFolderError::SymlinkRefused,
                "{path} {mode:?}"
            );
        }
    }
    for path in ["dir_link/secret.txt", "dir_link"] {
        assert_eq!(
            folder.open(path, OpenMode::Read).unwrap_err(),
            SharedFolderError::SymlinkRefused
        );
    }
    assert_eq!(
        folder.readdir("dir_link", 0, 8).unwrap_err(),
        SharedFolderError::SymlinkRefused
    );
    // A dangling link must not make CreateNew create its target: O_EXCL
    // sees the link itself as an existing name (EEXIST, not ELOOP).
    assert_eq!(
        folder.open("dangling", OpenMode::CreateNew).unwrap_err(),
        SharedFolderError::AlreadyExists
    );
    assert!(!tree.base.join("outside/new.txt").exists());
    tree.assert_secret_intact();
}

#[test]
fn symlink_inside_the_root_pointing_inside_is_refused_too() {
    let tree = Tree::new();
    let mut folder = tree.folder(false);
    create(&mut folder, "real.txt", b"real");
    symlink("real.txt", tree.root().join("alias"));
    assert_eq!(
        folder.open("alias", OpenMode::Read).unwrap_err(),
        SharedFolderError::SymlinkRefused
    );
    assert_eq!(read_all(&mut folder, "real.txt"), b"real");
}

#[test]
fn unlink_and_rename_act_on_the_link_not_on_its_target() {
    let tree = Tree::new();
    let folder = tree.folder(false);
    symlink(tree.secret(), tree.root().join("victim"));
    symlink(tree.secret(), tree.root().join("mover"));
    folder.rename("mover", "moved").unwrap();
    assert_eq!(folder.stat("moved").unwrap().kind, EntryKind::Symlink);
    folder.unlink("victim").unwrap();
    folder.unlink("moved").unwrap();
    assert_eq!(
        folder.stat("victim").unwrap_err(),
        SharedFolderError::NotFound
    );
    tree.assert_secret_intact();
}

#[test]
fn directory_swapped_for_a_symlink_by_the_host_user_is_refused() {
    // A host process replaces a directory with a symlink to an outside
    // directory between guest calls: the next walk refuses the link instead
    // of following it. (A swap in the middle of one walk cannot redirect it
    // either, because each step opens relative to the previous descriptor;
    // that race is not reproduced here.)
    let tree = Tree::new();
    let mut folder = tree.folder(false);
    std::fs::create_dir(tree.root().join("sub")).unwrap();
    create(&mut folder, "sub/inner.txt", b"inner");
    std::fs::rename(tree.root().join("sub"), tree.base.join("moved_away")).unwrap();
    symlink(tree.base.join("outside"), tree.root().join("sub"));
    assert_eq!(
        folder.open("sub/secret.txt", OpenMode::Read).unwrap_err(),
        SharedFolderError::SymlinkRefused
    );
    tree.assert_secret_intact();
}

#[test]
fn unicode_variants_are_ordinary_names_and_never_dot_or_slash() {
    let tree = Tree::new();
    let mut folder = tree.folder(false);
    let nfc = "caf\u{e9}.txt";
    let nfd = "cafe\u{301}.txt";
    create(&mut folder, nfc, b"nfc");
    // Whether the volume folds the two spellings (APFS does) is the volume's
    // behaviour; the service must agree with a direct host lookup and never
    // invent a different answer.
    let host_sees_nfd = tree.root().join(nfd).exists();
    assert_eq!(folder.stat(nfd).is_ok(), host_sees_nfd);
    if host_sees_nfd {
        assert_eq!(read_all(&mut folder, nfd), b"nfc");
        assert_eq!(
            folder.open(nfd, OpenMode::CreateNew).unwrap_err(),
            SharedFolderError::AlreadyExists
        );
    }
    // Compatibility look-alikes of "." and "/" are plain characters.
    for name in [
        "\u{ff0e}\u{ff0e}",
        "a\u{ff0f}b",
        "\u{2024}",
        "e\u{301}\u{ff0e}",
    ] {
        assert_eq!(
            folder.stat(name).unwrap_err(),
            SharedFolderError::NotFound,
            "{name:?}"
        );
        create(&mut folder, name, b"literal");
        assert_eq!(read_all(&mut folder, name), b"literal");
    }
    // Decomposed forms cannot be used to climb either.
    for path in [
        "e\u{301}/..",
        "cafe\u{301}/../..",
        "e\u{301}/../../outside/secret.txt",
    ] {
        assert!(folder.stat(path).is_err(), "{path:?}");
    }
    tree.assert_secret_intact();
}

#[test]
fn long_names_and_paths_are_refused() {
    let tree = Tree::new();
    let mut folder = tree.folder(false);
    let ok = "n".repeat(MAX_NAME_BYTES);
    let too_long = "n".repeat(MAX_NAME_BYTES + 1);
    create(&mut folder, &ok, b"x");
    assert_eq!(
        folder.stat(&too_long).unwrap_err(),
        SharedFolderError::NameTooLong
    );
    assert_eq!(
        folder.open(&too_long, OpenMode::CreateNew).unwrap_err(),
        SharedFolderError::NameTooLong
    );
    assert_eq!(
        folder.stat(format!("dir/{too_long}")).unwrap_err(),
        SharedFolderError::NameTooLong
    );
    // 256 two-byte characters are 512 bytes: the limit is in bytes.
    assert_eq!(
        folder.stat("\u{e9}".repeat(128)).unwrap_err(),
        SharedFolderError::NameTooLong
    );
    let long_path = vec!["abcdefghij"; 120].join("/");
    assert!(long_path.len() > MAX_PATH_BYTES);
    assert_eq!(
        folder.stat(&long_path).unwrap_err(),
        SharedFolderError::PathTooLong
    );
    let deep = vec!["d"; MAX_PATH_DEPTH + 1].join("/");
    assert_eq!(
        folder.stat(&deep).unwrap_err(),
        SharedFolderError::InvalidPath
    );
    assert_eq!(
        folder.stat("a".repeat(MAX_PATH_BYTES + 1)).unwrap_err(),
        SharedFolderError::PathTooLong
    );
}

#[test]
fn read_only_folder_refuses_every_mutation_and_keeps_files() {
    let tree = Tree::new();
    std::fs::write(tree.root().join("keep.txt"), b"keep").unwrap();
    let mut folder = tree.folder(true);
    assert!(folder.info().read_only);
    for mode in [OpenMode::Write, OpenMode::Truncate, OpenMode::CreateNew] {
        assert_eq!(
            folder.open("keep.txt", mode).unwrap_err(),
            SharedFolderError::ReadOnly,
            "{mode:?}"
        );
    }
    assert_eq!(
        folder.open("new.txt", OpenMode::CreateNew).unwrap_err(),
        SharedFolderError::ReadOnly
    );
    assert_eq!(
        folder.unlink("keep.txt").unwrap_err(),
        SharedFolderError::ReadOnly
    );
    assert_eq!(
        folder.rename("keep.txt", "other.txt").unwrap_err(),
        SharedFolderError::ReadOnly
    );
    // Reading is allowed, and a read handle cannot be written through.
    let handle = folder.open("keep.txt", OpenMode::Read).unwrap();
    assert_eq!(folder.read(handle, 0, 16).unwrap(), b"keep");
    assert_eq!(
        folder.write(handle, 0, b"zzzz").unwrap_err(),
        SharedFolderError::ReadOnly
    );
    assert_eq!(
        std::fs::read(tree.root().join("keep.txt")).unwrap(),
        b"keep"
    );
    assert!(!tree.root().join("new.txt").exists());
    assert!(!tree.root().join("other.txt").exists());
}

#[test]
fn read_handle_in_a_writable_folder_cannot_write() {
    let tree = Tree::new();
    let mut folder = tree.folder(false);
    create(&mut folder, "f", b"data");
    let handle = folder.open("f", OpenMode::Read).unwrap();
    assert_eq!(
        folder.write(handle, 0, b"x").unwrap_err(),
        SharedFolderError::ReadOnly
    );
    assert_eq!(read_all(&mut folder, "f"), b"data");
}

#[test]
fn sequential_writers_last_write_wins() {
    let tree = Tree::new();
    let mut folder = tree.folder(false);
    create(&mut folder, "shared.bin", &[0u8; 16]);
    let first = folder.open("shared.bin", OpenMode::Write).unwrap();
    let second = folder.open("shared.bin", OpenMode::Write).unwrap();
    folder.write(first, 0, &[1u8; 16]).unwrap();
    folder.write(second, 4, &[2u8; 8]).unwrap();
    folder.write(first, 6, &[3u8; 2]).unwrap();
    let data = folder.read(second, 0, 16).unwrap();
    let mut expected = vec![1u8; 16];
    expected[4..12].fill(2);
    expected[6..8].fill(3);
    assert_eq!(data, expected);
    // No lock is taken: a third open succeeds while two writers are open.
    assert!(folder.open("shared.bin", OpenMode::Write).is_ok());
}

#[test]
fn concurrent_writers_are_uncoordinated_but_never_fail_or_resize() {
    let tree = Tree::new();
    {
        let mut folder = tree.folder(false);
        create(&mut folder, "hot.bin", &vec![0u8; 8192]);
    }
    let threads: Vec<_> = (1u8..=4)
        .map(|pattern| {
            let fd = tree.root_fd();
            std::thread::spawn(move || {
                let mut folder = SharedFolder::new(fd, false).unwrap();
                let handle = folder.open("hot.bin", OpenMode::Write).unwrap();
                for _ in 0..200 {
                    folder.write(handle, 0, &[pattern; 8192][..4096]).unwrap();
                    folder.write(handle, 4096, &[pattern; 4096]).unwrap();
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    let data = std::fs::read(tree.root().join("hot.bin")).unwrap();
    assert_eq!(data.len(), 8192);
    // Each byte comes from exactly one of the writers; whole-range atomicity
    // across overlapping writes is not promised (contract section 8).
    assert!(data.iter().all(|byte| (1..=4).contains(byte)));
}

#[test]
fn concurrent_create_new_has_exactly_one_winner() {
    let tree = Tree::new();
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let fd = tree.root_fd();
            std::thread::spawn(move || {
                let mut folder = SharedFolder::new(fd, false).unwrap();
                folder.open("race.txt", OpenMode::CreateNew).map(|_| ())
            })
        })
        .collect();
    let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert!(
        results
            .iter()
            .filter_map(|r| r.as_ref().err())
            .all(|e| *e == SharedFolderError::AlreadyExists)
    );
}

#[test]
fn file_lifecycle_stat_read_write_truncate_rename_unlink() {
    let tree = Tree::new();
    let mut folder = tree.folder(false);
    let handle = folder.open("a.txt", OpenMode::CreateNew).unwrap();
    folder.write(handle, 0, b"hello world").unwrap();
    assert_eq!(folder.read(handle, 6, 100).unwrap(), b"world");
    assert_eq!(folder.read(handle, 100, 10).unwrap(), b"");
    folder.write(handle, 20, b"!").unwrap();
    assert_eq!(folder.stat("a.txt").unwrap().size, 21);
    assert_eq!(folder.stat("a.txt").unwrap().kind, EntryKind::File);
    folder.close(handle).unwrap();
    assert_eq!(
        folder.close(handle).unwrap_err(),
        SharedFolderError::BadHandle
    );
    assert_eq!(
        folder.read(handle, 0, 1).unwrap_err(),
        SharedFolderError::BadHandle
    );

    let handle = folder.open("a.txt", OpenMode::Truncate).unwrap();
    assert_eq!(folder.stat("a.txt").unwrap().size, 0);
    folder.write(handle, 0, b"v2").unwrap();
    folder.close(handle).unwrap();

    std::fs::create_dir(tree.root().join("sub")).unwrap();
    folder.rename("a.txt", "sub/b.txt").unwrap();
    assert_eq!(
        folder.stat("a.txt").unwrap_err(),
        SharedFolderError::NotFound
    );
    assert_eq!(read_all(&mut folder, "sub/b.txt"), b"v2");
    // Rename never replaces.
    create(&mut folder, "c.txt", b"c");
    assert_eq!(
        folder.rename("c.txt", "sub/b.txt").unwrap_err(),
        SharedFolderError::AlreadyExists
    );
    assert_eq!(read_all(&mut folder, "sub/b.txt"), b"v2");
    assert_eq!(
        folder.rename("missing", "x").unwrap_err(),
        SharedFolderError::NotFound
    );

    folder.unlink("sub/b.txt").unwrap();
    assert_eq!(
        folder.unlink("sub/b.txt").unwrap_err(),
        SharedFolderError::NotFound
    );
    // A directory is not removed by unlink, and the root has no name to remove.
    assert_eq!(
        folder.unlink("sub").unwrap_err(),
        SharedFolderError::IsADirectory
    );
    assert!(tree.root().join("sub").is_dir());
    assert_eq!(
        folder.unlink("").unwrap_err(),
        SharedFolderError::InvalidPath
    );
    assert_eq!(
        folder.rename("", "x").unwrap_err(),
        SharedFolderError::InvalidPath
    );
    assert_eq!(folder.stat("").unwrap().kind, EntryKind::Directory);
    assert_eq!(
        folder.open("", OpenMode::Read).unwrap_err(),
        SharedFolderError::IsADirectory
    );
    assert_eq!(
        folder.open("sub", OpenMode::Read).unwrap_err(),
        SharedFolderError::IsADirectory
    );
    assert_eq!(
        folder.open("sub", OpenMode::Write).unwrap_err(),
        SharedFolderError::IsADirectory
    );
    assert_eq!(
        folder.open("c.txt/x", OpenMode::Read).unwrap_err(),
        SharedFolderError::NotADirectory
    );
}

#[test]
fn rename_between_hard_links_of_one_file_is_refused() {
    // POSIX rename() of two links to one inode returns 0 and does nothing;
    // the service must refuse and leave both names in place.
    let tree = Tree::new();
    let mut folder = tree.folder(false);
    create(&mut folder, "h1", b"linked");
    std::fs::hard_link(tree.root().join("h1"), tree.root().join("h2")).unwrap();
    assert_eq!(
        folder.rename("h1", "h2").unwrap_err(),
        SharedFolderError::AlreadyExists
    );
    assert_eq!(read_all(&mut folder, "h1"), b"linked");
    assert_eq!(read_all(&mut folder, "h2"), b"linked");
}

#[test]
fn io_limits_are_enforced() {
    let tree = Tree::new();
    let mut folder = tree.folder(false);
    let handle = folder.open("f", OpenMode::CreateNew).unwrap();
    assert_eq!(
        folder.read(handle, 0, MAX_IO_BYTES + 1).unwrap_err(),
        SharedFolderError::TooLarge
    );
    assert_eq!(
        folder
            .write(handle, 0, &vec![0u8; MAX_IO_BYTES + 1])
            .unwrap_err(),
        SharedFolderError::TooLarge
    );
    assert_eq!(
        folder.write(handle, i64::MAX as u64, b"xx").unwrap_err(),
        SharedFolderError::TooLarge
    );
    folder.write(handle, 0, &vec![7u8; MAX_IO_BYTES]).unwrap();
    assert_eq!(
        folder.read(handle, 0, MAX_IO_BYTES).unwrap().len(),
        MAX_IO_BYTES
    );
}

#[test]
fn open_file_limit_and_close_all() {
    let tree = Tree::new();
    let mut folder = tree.folder(false);
    create(&mut folder, "f", b"x");
    let handles: Vec<_> = (0..MAX_OPEN_FILES)
        .map(|_| folder.open("f", OpenMode::Read).unwrap())
        .collect();
    assert_eq!(
        folder.open("f", OpenMode::Read).unwrap_err(),
        SharedFolderError::TooManyOpenFiles
    );
    folder.close(handles[0]).unwrap();
    let again = folder.open("f", OpenMode::Read).unwrap();
    assert!(!handles[1..].contains(&again));
    folder.close_all();
    assert_eq!(folder.open_file_count(), 0);
    assert_eq!(
        folder.read(handles[1], 0, 1).unwrap_err(),
        SharedFolderError::BadHandle
    );
}

#[test]
fn open_limit_refusals_do_not_create_or_truncate_and_recover_after_close() {
    let tree = Tree::new();
    let mut folder = tree.folder(false);
    let open_file_bytes = b"handle-payload";
    let sentinel_bytes = b"do-not-truncate-me";
    std::fs::write(tree.root().join("open-file"), open_file_bytes).unwrap();
    std::fs::write(tree.root().join("sentinel"), sentinel_bytes).unwrap();

    let handles: Vec<_> = (0..MAX_OPEN_FILES)
        .map(|_| folder.open("open-file", OpenMode::Read).unwrap())
        .collect();
    assert_eq!(folder.open_file_count(), MAX_OPEN_FILES);

    let new_path = tree.root().join("must-not-be-created");
    assert_eq!(
        folder
            .open("must-not-be-created", OpenMode::CreateNew)
            .unwrap_err(),
        SharedFolderError::TooManyOpenFiles
    );
    assert!(!new_path.exists());

    assert_eq!(
        folder.open("sentinel", OpenMode::Truncate).unwrap_err(),
        SharedFolderError::TooManyOpenFiles
    );
    assert_eq!(
        std::fs::read(tree.root().join("sentinel")).unwrap(),
        sentinel_bytes
    );
    assert_eq!(
        std::fs::metadata(tree.root().join("sentinel"))
            .unwrap()
            .len(),
        sentinel_bytes.len() as u64
    );

    assert_eq!(folder.open_file_count(), MAX_OPEN_FILES);
    for handle in &handles {
        assert_eq!(
            folder.read(*handle, 0, open_file_bytes.len()).unwrap(),
            open_file_bytes
        );
    }
    assert_eq!(folder.open_file_count(), MAX_OPEN_FILES);

    folder.close(handles[0]).unwrap();
    assert_eq!(folder.open_file_count(), MAX_OPEN_FILES - 1);
    let created = folder
        .open("must-not-be-created", OpenMode::CreateNew)
        .unwrap();
    assert!(new_path.exists());
    assert_eq!(std::fs::read(&new_path).unwrap(), b"");
    assert_eq!(folder.open_file_count(), MAX_OPEN_FILES);

    folder.close(handles[1]).unwrap();
    assert_eq!(folder.open_file_count(), MAX_OPEN_FILES - 1);
    let truncated = folder.open("sentinel", OpenMode::Truncate).unwrap();
    assert_eq!(std::fs::read(tree.root().join("sentinel")).unwrap(), b"");
    assert_eq!(folder.open_file_count(), MAX_OPEN_FILES);

    folder.close_all();
    assert_eq!(folder.open_file_count(), 0);
    assert_eq!(
        folder
            .read(handles[2], 0, open_file_bytes.len())
            .unwrap_err(),
        SharedFolderError::BadHandle
    );
    assert_eq!(
        folder.read(created, 0, 1).unwrap_err(),
        SharedFolderError::BadHandle
    );
    assert_eq!(
        folder.read(truncated, 0, 1).unwrap_err(),
        SharedFolderError::BadHandle
    );
}

#[test]
fn readdir_is_sorted_paged_and_skips_unrepresentable_names() {
    let tree = Tree::new();
    let mut folder = tree.folder(false);
    for name in ["c", "a", "b", "e", "d"] {
        create(&mut folder, name, b"");
    }
    std::fs::create_dir(tree.root().join("dir")).unwrap();
    symlink("a", tree.root().join("link"));
    // A name the guest cannot be given: a colon. (APFS itself refuses names
    // that are not valid UTF-8, so that case cannot be built here; the filter
    // is the same function and covers volumes that allow such names.)
    std::fs::write(tree.root().join("has:colon"), b"").unwrap();

    let mut names = Vec::new();
    let mut kinds = Vec::new();
    let mut cookie = 0u32;
    let mut pages = 0;
    loop {
        let page = folder.readdir("", cookie, 3).unwrap();
        assert!(page.entries.len() <= 3);
        assert_eq!(page.skipped, 1);
        for entry in &page.entries {
            names.push(entry.name.clone());
            kinds.push(entry.kind);
        }
        pages += 1;
        match page.next {
            Some(next) => cookie = next,
            None => break,
        }
    }
    assert_eq!(names, ["a", "b", "c", "d", "dir", "e", "link"]);
    assert_eq!(kinds[4], EntryKind::Directory);
    assert_eq!(kinds[6], EntryKind::Symlink);
    assert_eq!(kinds[0], EntryKind::File);
    assert_eq!(pages, 3);
    // Listing twice from the same root works (no shared directory offset).
    assert_eq!(folder.readdir("", 0, 64).unwrap().entries.len(), 7);
    assert_eq!(folder.readdir("", 7, 3).unwrap().entries.len(), 0);
    assert_eq!(
        folder.readdir("", 0, 0).unwrap_err(),
        SharedFolderError::TooLarge
    );
    assert_eq!(
        folder.readdir("", 0, MAX_READDIR_PAGE + 1).unwrap_err(),
        SharedFolderError::TooLarge
    );
    assert_eq!(
        folder.readdir("a", 0, 4).unwrap_err(),
        SharedFolderError::NotADirectory
    );
}

#[test]
fn readdir_page_selection_matches_sorting_for_edge_cases_and_mutations() {
    let tree = Tree::new();
    let folder = tree.folder(false);

    for page_size in [1, MAX_READDIR_PAGE] {
        for start in [0, 1] {
            assert_eq!(
                folder.readdir("", start, page_size).unwrap(),
                folder
                    .readdir_full_sort_for_test("", start, page_size)
                    .unwrap(),
                "empty directory: cursor={start}, page={page_size}"
            );
        }
    }

    for name in ["c", "a", "b", "e", "d"] {
        std::fs::write(tree.root().join(name), b"").unwrap();
    }
    std::fs::create_dir(tree.root().join("directory")).unwrap();
    symlink("a", tree.root().join("link"));
    std::fs::write(tree.root().join("has:colon"), b"").unwrap();

    for page_size in [1, 2, 3, 6, MAX_READDIR_PAGE] {
        let mut cursor = 0;
        loop {
            let expected = folder
                .readdir_full_sort_for_test("", cursor, page_size)
                .unwrap();
            let selected = folder.readdir("", cursor, page_size).unwrap();
            assert_eq!(selected, expected, "cursor={cursor}, page={page_size}");
            match expected.next {
                Some(next) => cursor = next,
                None => break,
            }
        }
    }
    assert_eq!(
        folder.readdir("", u32::MAX, MAX_READDIR_PAGE).unwrap(),
        folder
            .readdir_full_sort_for_test("", u32::MAX, MAX_READDIR_PAGE)
            .unwrap()
    );

    // The cursor is an index into a fresh listing, not a stable directory cookie.
    assert_eq!(folder.readdir("", 0, 2).unwrap().next, Some(2));
    std::fs::write(tree.root().join("0-new"), b"").unwrap();
    let mutated = folder.readdir("", 2, 2).unwrap();
    assert_eq!(
        folder.readdir_full_sort_for_test("", 2, 2).unwrap(),
        mutated
    );
    assert!(mutated.entries.iter().any(|entry| entry.name == "b"));
}

#[test]
fn readdir_enumeration_error_returns_no_partial_page_and_closes_stream() {
    let tree = Tree::new();
    for index in 0..12 {
        std::fs::write(tree.root().join(format!("entry-{index:02}")), b"").unwrap();
    }
    let folder = tree.folder(false);
    let dir = folder.open_directory(&[]).unwrap();
    let mut override_type = |d_type| d_type;
    let mut successful_real_entries = 0;
    let mut injected_error = false;
    let mut close_calls = 0;

    let listing = list_directory_with(
        dir,
        &mut override_type,
        |stream| {
            if successful_real_entries == 4 {
                injected_error = true;
                // SAFETY: this runs on the same thread immediately before the
                // synthetic NULL return, which is how readdir reports errors.
                unsafe { *__error() = libc::EIO };
                return std::ptr::null_mut();
            }
            // SAFETY: the shared enumerator passes its live DIR stream.
            let entry = unsafe { readdir(stream) };
            if !entry.is_null() {
                // SAFETY: the entry is live until the next readdir call.
                let name = unsafe { copy_dirent_name(entry) };
                if name != b"." && name != b".." {
                    successful_real_entries += 1;
                }
            }
            entry
        },
        metadata_at,
        |stream| {
            close_calls += 1;
            // SAFETY: this callback is invoked once by the shared enumerator
            // for the live stream after the injected read failure.
            unsafe { closedir(stream) }
        },
    );

    assert_eq!(listing.unwrap_err(), SharedFolderError::Io(libc::EIO));
    assert_eq!(successful_real_entries, 4);
    assert!(injected_error);
    // Ownership moved from OwnedFd to DIR after fdopendir. The shared loop
    // calls closedir exactly once before propagating an enumeration error.
    // Do not assert the raw descriptor number: the OS may already have reused it.
    assert_eq!(close_calls, 1);

    // A new call opens a fresh directory description and receives the complete
    // listing; the failed enumeration returned no partial page.
    let fresh = folder.readdir("", 0, MAX_READDIR_PAGE).unwrap();
    assert_eq!(fresh.entries.len(), 12);
    assert_eq!(
        fresh,
        folder
            .readdir_full_sort_for_test("", 0, MAX_READDIR_PAGE)
            .unwrap()
    );
}

#[test]
fn readdir_removed_unknown_entry_is_other_and_matches_both_page_algorithms() {
    fn list_after_removal(
        page_selector: fn(Vec<DirEntry>, usize, usize, u32) -> DirPage,
    ) -> DirPage {
        let tree = Tree::new();
        std::fs::write(tree.root().join("kept-file"), b"").unwrap();
        symlink(tree.secret(), tree.root().join("race-link"));
        let folder = tree.folder(false);
        let dir = folder.open_directory(&[]).unwrap();
        let mut override_type = |_| DT_UNKNOWN;
        let mut removed_exact_name = false;

        let (entries, skipped) = list_directory_with(
            dir,
            &mut override_type,
            |stream| {
                // SAFETY: the shared enumerator passes its live DIR stream.
                unsafe { readdir(stream) }
            },
            |dir, name| {
                if name.to_bytes() == b"race-link" {
                    assert!(
                        !removed_exact_name,
                        "the exact acquired name is visited once"
                    );
                    // unlinkat removes this symlink itself (flag 0); it never
                    // opens or follows its target. This happens after the name
                    // was copied from readdir and before the real fstatat call.
                    assert_eq!(unsafe { unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) }, 0);
                    removed_exact_name = true;
                }
                metadata_at(dir, name)
            },
            |stream| {
                // SAFETY: this callback closes the live DIR stream once.
                unsafe { closedir(stream) }
            },
        )
        .unwrap();

        assert!(removed_exact_name, "the named race entry was enumerated");
        let page = page_selector(entries, 0, MAX_READDIR_PAGE, skipped);
        assert!(
            page.entries
                .iter()
                .any(|entry| { entry.name == "race-link" && entry.kind == EntryKind::Other })
        );
        assert!(
            page.entries
                .iter()
                .any(|entry| { entry.name == "kept-file" && entry.kind == EntryKind::File })
        );
        tree.assert_secret_intact();
        page
    }

    let full_sort = list_after_removal(full_sort_readdir_page);
    let page_selection = list_after_removal(select_readdir_page);
    assert_eq!(page_selection, full_sort);
}

#[test]
fn selection_wrapper_matches_public_validation_and_directory_errors() {
    let tree = Tree::new();
    std::fs::write(tree.root().join("file"), b"x").unwrap();
    std::fs::create_dir(tree.root().join("directory")).unwrap();
    symlink("directory", tree.root().join("directory-link"));
    let folder = tree.folder(false);

    for page_size in [0, MAX_READDIR_PAGE + 1] {
        assert_eq!(
            folder.readdir("..", 0, page_size),
            folder.readdir_full_sort_for_test("..", 0, page_size)
        );
    }
    for path in ["..", "missing", "file", "directory-link"] {
        assert_eq!(
            folder.readdir(path, 0, 1),
            folder.readdir_full_sort_for_test(path, 0, 1),
            "path={path:?}"
        );
    }
}

#[test]
fn selection_wrapper_matches_forced_unknown_and_metadata_error_fallback() {
    let tree = Tree::new();
    let file = tree.root().join("a-file");
    std::fs::write(&file, b"mode zero").unwrap();
    std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0)).unwrap();
    std::fs::create_dir(tree.root().join("b-directory")).unwrap();
    symlink(tree.secret(), tree.root().join("c-symlink"));
    let folder = tree.folder(false);
    assert_eq!(
        folder.readdir_with_type("", 0, MAX_READDIR_PAGE, |_| DT_UNKNOWN),
        folder.readdir_with_type_full_sort_for_test("", 0, MAX_READDIR_PAGE, |_| DT_UNKNOWN)
    );

    // A deterministic ENOENT from the shared classifier preserves the name as
    // `Other`; compare page selection against the full-sort contract using
    // that classified fixture. We do not inject a concurrent disappearance
    // into the live readdir stream because its iteration order is unspecified.
    let entries = vec![
        DirEntry {
            name: "z-file".to_owned(),
            kind: EntryKind::File,
        },
        DirEntry {
            name: "a-vanished".to_owned(),
            kind: dir_entry_kind(DT_UNKNOWN, || {
                Err(io::Error::from_raw_os_error(libc::ENOENT))
            }),
        },
        DirEntry {
            name: "m-directory".to_owned(),
            kind: EntryKind::Directory,
        },
    ];
    assert_eq!(entries[1].kind, EntryKind::Other);
    let mut sorted = entries.clone();
    sorted.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
    for page_size in [1, 2, 8] {
        for start in 0..=entries.len() {
            let begin = start.min(sorted.len());
            let end = begin.saturating_add(page_size).min(sorted.len());
            let baseline = DirPage {
                entries: sorted[begin..end].to_vec(),
                next: (end < sorted.len()).then_some(end as u32),
                skipped: 0,
            };
            assert_eq!(
                select_readdir_page(entries.clone(), start, page_size, 0),
                baseline,
                "start={start}, page_size={page_size}"
            );
        }
    }
}

#[test]
fn selection_wrapper_matches_directory_entry_limit() {
    let tree = Tree::new();
    for index in 0..=MAX_DIR_ENTRIES {
        File::create(tree.root().join(format!("entry-{index:05}"))).unwrap();
    }
    let folder = tree.folder(false);
    assert_eq!(
        folder.readdir("", 0, MAX_READDIR_PAGE),
        folder.readdir_full_sort_for_test("", 0, MAX_READDIR_PAGE)
    );
    assert_eq!(
        folder.readdir("", 0, MAX_READDIR_PAGE).unwrap_err(),
        SharedFolderError::TooManyEntries
    );

    std::fs::remove_file(tree.root().join(format!("entry-{:05}", MAX_DIR_ENTRIES))).unwrap();
    let last_page = (MAX_DIR_ENTRIES - 1) as u32;
    for (cursor, page_size) in [
        (0, 1),
        (1, 16),
        ((MAX_DIR_ENTRIES / 2) as u32, MAX_READDIR_PAGE),
        (last_page, MAX_READDIR_PAGE),
        (MAX_DIR_ENTRIES as u32, MAX_READDIR_PAGE),
        (u32::MAX, MAX_READDIR_PAGE),
    ] {
        assert_eq!(
            folder.readdir("", cursor, page_size).unwrap(),
            folder
                .readdir_full_sort_for_test("", cursor, page_size)
                .unwrap(),
            "cursor={cursor}, page={page_size}"
        );
    }
}

struct ReaddirBenchFixture {
    _tree: Tree,
    folder: SharedFolder,
    valid_entries: usize,
    enumerated_entries: usize,
    skipped: u32,
}

fn make_readdir_bench_fixture(scenario: &str) -> ReaddirBenchFixture {
    let tree = Tree::new();
    let valid_entries = match scenario {
        "small_mixed" => {
            let names: Vec<String> = (0..64)
                .map(|index| match index % 4 {
                    0 => format!("a-{index:03}"),
                    1 => format!("m-{index:03}-λ"),
                    2 => format!("z-{index:03}"),
                    _ => format!("p-{index:03}"),
                })
                .collect();
            for (index, name) in names.iter().enumerate() {
                if index % 8 != 0 && index % 8 != 1 {
                    File::create(tree.root().join(name)).unwrap();
                }
            }
            for (index, name) in names.iter().enumerate() {
                if index % 8 == 0 {
                    std::fs::create_dir(tree.root().join(name)).unwrap();
                }
            }
            for (index, name) in names.iter().enumerate() {
                if index % 8 == 1 {
                    symlink(&names[2], tree.root().join(name));
                }
            }
            File::create(tree.root().join("bad:name")).unwrap();
            64
        }
        "large_4096" => {
            for index in 0..4_096 {
                File::create(tree.root().join(format!("entry-{index:05}"))).unwrap();
            }
            4_096
        }
        "cap_65536" => {
            for index in 0..MAX_DIR_ENTRIES {
                File::create(tree.root().join(format!("entry-{index:05}"))).unwrap();
            }
            MAX_DIR_ENTRIES
        }
        other => panic!("unknown S11-26 benchmark scenario: {other}"),
    };
    let skipped = u32::from(scenario == "small_mixed");
    let enumerated_entries = valid_entries + skipped as usize;
    ReaddirBenchFixture {
        folder: tree.folder(false),
        _tree: tree,
        valid_entries,
        enumerated_entries,
        skipped,
    }
}

fn fingerprint_page(hash: &mut u64, cursor: u32, page: &DirPage) {
    fn push(hash: &mut u64, bytes: &[u8]) {
        for byte in bytes {
            *hash ^= u64::from(*byte);
            *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    push(hash, &cursor.to_be_bytes());
    push(hash, &page.next.unwrap_or(u32::MAX).to_be_bytes());
    push(hash, &page.skipped.to_be_bytes());
    for entry in &page.entries {
        push(hash, &(entry.name.len() as u64).to_be_bytes());
        push(hash, entry.name.as_bytes());
        push(
            hash,
            &[match entry.kind {
                EntryKind::File => 1,
                EntryKind::Directory => 2,
                EntryKind::Symlink => 3,
                EntryKind::Other => 4,
            }],
        );
    }
}

#[test]
#[ignore = "opt-in S11-26 A/B timing run; requires a dedicated low-load host at nice -5"]
fn s11_26_readdir_ab_sample() {
    // SAFETY: getuid has no preconditions; getpriority inspects this process.
    let (uid, process_nice) = unsafe { (libc::getuid(), libc::getpriority(libc::PRIO_PROCESS, 0)) };
    assert_ne!(uid, 0, "timed benchmark must run as the ordinary user");
    assert_eq!(
        process_nice, -5,
        "timed benchmark process must run at nice -5"
    );
    let variant = std::env::var("OD_S11_26_VARIANT").expect("set benchmark variant");
    assert!(matches!(variant.as_str(), "full_sort" | "page_select"));

    let scenarios = std::env::var("OD_S11_26_SCENARIOS")
        .unwrap_or_else(|_| "small_mixed,large_4096,cap_65536".to_owned());
    let mut fixtures = Vec::new();
    for scenario in scenarios.split(',') {
        assert!(matches!(
            scenario,
            "small_mixed" | "large_4096" | "cap_65536"
        ));
        fixtures.push((scenario, make_readdir_bench_fixture(scenario)));
    }

    let ready = std::env::var_os("OD_S11_26_READY_FILE")
        .map(PathBuf::from)
        .expect("set ready marker path");
    let go = std::env::var_os("OD_S11_26_GO_FILE")
        .map(PathBuf::from)
        .expect("set start marker path");
    File::create(&ready).unwrap();
    let wait_deadline = Instant::now() + std::time::Duration::from_secs(120);
    while !go.exists() {
        assert!(
            Instant::now() < wait_deadline,
            "benchmark runner did not release ready process"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    for (scenario, fixture) in fixtures {
        let page_sizes: &[usize] = if scenario == "cap_65536" {
            &[MAX_READDIR_PAGE]
        } else {
            &[1, 16, MAX_READDIR_PAGE]
        };
        for page_size in page_sizes {
            for mode in ["one_page", "full"] {
                let cursors: Vec<u32> = if mode == "one_page" {
                    vec![0]
                } else {
                    (0..fixture.valid_entries.div_ceil(*page_size))
                        .map(|page| (page * page_size) as u32)
                        .collect()
                };
                let mut returned = Vec::with_capacity(cursors.len());
                let started = Instant::now();
                for cursor in &cursors {
                    let page = if variant == "page_select" {
                        fixture.folder.readdir("", *cursor, *page_size).unwrap()
                    } else {
                        fixture
                            .folder
                            .readdir_full_sort_for_test("", *cursor, *page_size)
                            .unwrap()
                    };
                    assert_eq!(
                        page.entries.len(),
                        (*page_size).min(fixture.valid_entries.saturating_sub(*cursor as usize))
                    );
                    assert_eq!(page.skipped, fixture.skipped);
                    let expected_end =
                        (*cursor as usize + page.entries.len()).min(fixture.valid_entries);
                    assert_eq!(
                        page.next,
                        (expected_end < fixture.valid_entries).then_some(expected_end as u32)
                    );
                    returned.push((*cursor, page));
                }
                let elapsed_ns = started.elapsed().as_nanos();
                let mut fingerprint = 0xcbf2_9ce4_8422_2325;
                for (cursor, page) in &returned {
                    fingerprint_page(&mut fingerprint, *cursor, page);
                }
                println!(
                    "S11_26_ROW\t{scenario}\t{variant}\t{page_size}\t{mode}\t{elapsed_ns}\t{}\t{}\t{fingerprint:016x}\t{uid}\t{process_nice}",
                    cursors.len(),
                    cursors.len() * fixture.enumerated_entries
                );
            }
        }
    }
}

#[test]
fn readdir_forced_dt_unknown_resolves_types_and_preserves_paging() {
    let tree = Tree::new();
    let folder = tree.folder(false);
    let file = tree.root().join("a-file");
    std::fs::write(&file, b"hidden mode").unwrap();
    std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0)).unwrap();
    std::fs::create_dir(tree.root().join("b-dir")).unwrap();
    symlink(tree.secret(), tree.root().join("c-link"));
    let status = std::process::Command::new("mkfifo")
        .arg(tree.root().join("d-pipe"))
        .status()
        .unwrap();
    assert!(status.success());

    // Force every host dirent through the same DT_UNKNOWN branch, including
    // the symlink to an outside file. Successful classification also proves
    // fstatat runs while the directory stream's descriptor is still live.
    let first = folder.readdir_with_type("", 0, 2, |_| DT_UNKNOWN).unwrap();
    assert_eq!(
        first.entries,
        [
            DirEntry {
                name: "a-file".to_owned(),
                kind: EntryKind::File,
            },
            DirEntry {
                name: "b-dir".to_owned(),
                kind: EntryKind::Directory,
            },
        ]
    );
    assert_eq!(first.next, Some(2));
    assert_eq!(first.skipped, 0);

    let second = folder
        .readdir_with_type("", first.next.unwrap(), 2, |_| DT_UNKNOWN)
        .unwrap();
    assert_eq!(
        second.entries,
        [
            DirEntry {
                name: "c-link".to_owned(),
                kind: EntryKind::Symlink,
            },
            DirEntry {
                name: "d-pipe".to_owned(),
                kind: EntryKind::Other,
            },
        ]
    );
    assert_eq!(second.next, None);
    tree.assert_secret_intact();
}

#[test]
fn known_dirent_types_skip_metadata_and_unknown_errors_fall_back_to_other() {
    for (d_type, expected) in [
        (DT_REG, EntryKind::File),
        (DT_DIR, EntryKind::Directory),
        (DT_LNK, EntryKind::Symlink),
    ] {
        let mut called = false;
        assert_eq!(
            dir_entry_kind(d_type, || {
                called = true;
                Err(io::Error::from_raw_os_error(libc::EACCES))
            }),
            expected
        );
        assert!(!called, "known d_type {d_type} queried metadata");
    }

    // ENOENT is the deterministic form of the entry disappearing between
    // readdir and fstatat; metadata failures keep the entry but report Other.
    assert_eq!(
        dir_entry_kind(DT_UNKNOWN, || {
            Err(io::Error::from_raw_os_error(libc::ENOENT))
        }),
        EntryKind::Other
    );
}

#[test]
fn case_behaviour_matches_the_probed_volume() {
    let tree = Tree::new();
    let mut folder = tree.folder(false);
    let info = folder.info();
    create(&mut folder, "File.TXT", b"x");
    // Case is preserved in listings whatever the volume does with lookups.
    if info.case_preserving {
        let names: Vec<_> = folder
            .readdir("", 0, 8)
            .unwrap()
            .entries
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, ["File.TXT"]);
    }
    if info.case_sensitive {
        assert_eq!(
            folder.stat("file.txt").unwrap_err(),
            SharedFolderError::NotFound
        );
        create(&mut folder, "file.txt", b"y");
    } else {
        assert!(folder.stat("file.txt").is_ok());
        assert_eq!(
            folder.open("file.txt", OpenMode::CreateNew).unwrap_err(),
            SharedFolderError::AlreadyExists
        );
        // Case-only rename is allowed and keeps one file.
        folder.rename("File.TXT", "FILE.txt").unwrap();
        let names: Vec<_> = folder
            .readdir("", 0, 8)
            .unwrap()
            .entries
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, ["FILE.txt"]);
    }
}

#[test]
fn fifo_in_the_folder_does_not_block_and_is_not_openable() {
    let tree = Tree::new();
    let mut folder = tree.folder(false);
    let fifo = tree.root().join("pipe");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::set_permissions(&fifo, std::os::unix::fs::PermissionsExt::from_mode(0)).unwrap();
    assert_eq!(folder.stat("pipe").unwrap().kind, EntryKind::Other);
    for mode in [OpenMode::Read, OpenMode::Write, OpenMode::Truncate] {
        assert_eq!(
            folder.open("pipe", mode).unwrap_err(),
            SharedFolderError::UnsupportedKind,
            "{mode:?}"
        );
    }
    assert_eq!(
        folder.open("pipe", OpenMode::CreateNew).unwrap_err(),
        SharedFolderError::AlreadyExists
    );
}

fn stat_with_type(file_type: libc::mode_t) -> libc::stat {
    // SAFETY: `libc::stat` is composed of integer fields and byte arrays on
    // this target. Zero is a valid test value; only `st_mode` is inspected.
    let mut stat = unsafe { std::mem::zeroed::<libc::stat>() };
    stat.st_mode = file_type;
    stat
}

#[test]
fn special_entry_preflight_does_not_call_the_leaf_opener() {
    for (file_type, expected) in [
        (libc::S_IFLNK, SharedFolderError::SymlinkRefused),
        (libc::S_IFDIR, SharedFolderError::IsADirectory),
        (libc::S_IFIFO, SharedFolderError::UnsupportedKind),
        (libc::S_IFCHR, SharedFolderError::UnsupportedKind),
        (libc::S_IFBLK, SharedFolderError::UnsupportedKind),
        (libc::S_IFSOCK, SharedFolderError::UnsupportedKind),
    ] {
        let mut open_called = false;
        let result = open_existing_regular_file(
            OpenMode::Truncate,
            || Ok(stat_with_type(file_type)),
            || {
                open_called = true;
                Err(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    "special entry reached leaf opener",
                ))
            },
        );
        assert_eq!(result.unwrap_err(), expected, "mode {file_type:o}");
        assert!(!open_called, "mode {file_type:o} reached leaf opener");
    }
}

#[test]
fn raced_special_replacement_is_rejected_by_opened_fd_before_truncate() {
    let tree = Tree::new();
    let target = tree.root().join("replace-me");
    let original = tree.root().join("original");
    std::fs::write(&target, b"must remain intact").unwrap();
    let root_fd = tree.root_fd();
    let name = cstring("replace-me").unwrap();

    let result = open_existing_regular_file(
        OpenMode::Truncate,
        || metadata_at(root_fd.as_fd(), &name),
        || {
            // Replace the regular file after fstatat but before openat.
            std::fs::rename(&target, &original)?;
            let status = std::process::Command::new("mkfifo").arg(&target).status()?;
            if !status.success() {
                return Err(std::io::Error::other("mkfifo failed"));
            }
            openat_fd(
                root_fd.as_fd(),
                &name,
                O_RDWR | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC,
                CREATE_MODE,
            )
        },
    );

    assert_eq!(result.unwrap_err(), SharedFolderError::UnsupportedKind);
    assert_eq!(std::fs::read(original).unwrap(), b"must remain intact");
    let replacement = metadata_at(root_fd.as_fd(), &name).unwrap();
    assert_eq!(
        replacement.st_mode as u32 & libc::S_IFMT as u32,
        libc::S_IFIFO as u32
    );
}

#[test]
fn root_must_be_a_directory_and_descriptor_is_close_on_exec() {
    let tree = Tree::new();
    std::fs::write(tree.root().join("plain"), b"x").unwrap();
    let file_fd = OwnedFd::from(File::open(tree.root().join("plain")).unwrap());
    assert_eq!(
        SharedFolder::new(file_fd, false).err(),
        Some(SharedFolderError::NotADirectory)
    );
    let root = tree.root_fd();
    let raw = root.as_raw_fd();
    let _folder = SharedFolder::new(root, false).unwrap();
    // SAFETY: `raw` is still owned by `_folder`; F_GETFD reads no memory.
    let flags = unsafe { fcntl(raw, 1) };
    assert!(flags >= 0 && flags & FD_CLOEXEC != 0);
}

#[test]
fn nested_paths_resolve_below_the_root() {
    let tree = Tree::new();
    let mut folder = tree.folder(false);
    std::fs::create_dir_all(tree.root().join("a/b/c")).unwrap();
    create(&mut folder, "a/b/c/deep.txt", b"deep");
    assert_eq!(read_all(&mut folder, "a/b/c/deep.txt"), b"deep");
    assert_eq!(folder.stat("a/b").unwrap().kind, EntryKind::Directory);
    assert_eq!(
        folder.readdir("a/b/c", 0, 8).unwrap().entries,
        vec![DirEntry {
            name: "deep.txt".to_owned(),
            kind: EntryKind::File
        }]
    );
    assert_eq!(
        folder.stat("a/nope/c").unwrap_err(),
        SharedFolderError::NotFound
    );
}
