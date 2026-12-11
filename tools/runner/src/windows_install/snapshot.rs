//! Cold snapshots. All filesystem effects are performed while holding the bundle lock.
use super::{EXIT_BUSY_OR_UNSUPPORTED, EXIT_FAILED, Failure, Options, emit, emit_failure, lock};
use od_install::BundleLayout;
use od_storage::cold_snapshot::{self as format, FILES, FileRecord, Manifest};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

const ROOT: &str = "snapshots";
const PENDING: &str = "restore-pending";
const LIMIT: usize = 256;
const MAX_ENTRIES: usize = 4096;

fn invalid(message: &str) -> Failure {
    Failure::new("snapshot_invalid", EXIT_FAILED, message)
}
fn io_fail(error: io::Error) -> Failure {
    Failure::io("snapshot", &error)
}
fn digest(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
fn file_hash(path: &Path, limit: u64) -> Result<String, Failure> {
    let pre = regular(path)?.ok_or_else(|| invalid("missing file"))?;
    if pre.len() > limit {
        return Err(invalid("file too large"));
    }
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(io_fail)?;
    let meta = file.metadata().map_err(io_fail)?;
    if !meta.is_file() || meta.len() > limit {
        return Err(invalid("invalid small file"));
    }
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(io_fail)?;
    if bytes.len() as u64 > limit {
        return Err(invalid("file too large"));
    }
    Ok(digest(&bytes))
}
fn dir(path: &Path, create: bool) -> Result<bool, Failure> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => Ok(true),
        Ok(_) => Err(invalid("snapshot path is not a directory")),
        Err(e) if e.kind() == io::ErrorKind::NotFound && create => {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(path)
                .map_err(io_fail)?;
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_fail(e)),
    }
}
fn regular(path: &Path) -> Result<Option<fs::Metadata>, Failure> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() && !m.file_type().is_symlink() => Ok(Some(m)),
        Ok(_) => Err(invalid("snapshot entry is not a regular file")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_fail(e)),
    }
}
fn entries(path: &Path, allowed: &[&str]) -> Result<(), Failure> {
    for entry in fs::read_dir(path).map_err(io_fail)? {
        let entry = entry.map_err(io_fail)?;
        if !allowed.iter().any(|name| entry.file_name() == *name) {
            return Err(invalid("directory contains unknown data"));
        }
    }
    Ok(())
}
fn clone_file(from: &Path, to: &Path) -> Result<(), Failure> {
    let a = CString::new(from.as_os_str().as_bytes()).map_err(|_| invalid("invalid path"))?;
    let b = CString::new(to.as_os_str().as_bytes()).map_err(|_| invalid("invalid path"))?;
    // SAFETY: both C strings are NUL-terminated and valid for the duration of the call.
    if unsafe { libc::clonefile(a.as_ptr(), b.as_ptr(), 0) } != 0 {
        let e = io::Error::last_os_error();
        return Err(
            if matches!(e.raw_os_error(), Some(libc::ENOTSUP | libc::EXDEV)) {
                Failure::new(
                    "snapshot_unsupported",
                    EXIT_BUSY_OR_UNSUPPORTED,
                    "filesystem does not support clonefile",
                )
            } else {
                io_fail(e)
            },
        );
    }
    fs::set_permissions(to, fs::Permissions::from_mode(0o600)).map_err(io_fail)
}
fn atomic(root: &Path, path: &Path, bytes: &[u8]) -> Result<(), Failure> {
    let tmp = root.join(format!(".tmp-{}", random_uuid()?));
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&tmp)
        .map_err(io_fail)?;
    let result = f
        .write_all(bytes)
        .and_then(|_| f.sync_all())
        .and_then(|_| fs::rename(&tmp, path));
    if let Err(error) = result {
        if let Err(cleanup_error) = fs::remove_file(&tmp) {
            return Err(Failure::new(
                "io_error",
                EXIT_FAILED,
                format!("snapshot write: {error}; temporary file cleanup: {cleanup_error}"),
            ));
        }
        return Err(io_fail(error));
    }
    Ok(())
}
fn load(path: &Path) -> Result<Manifest, Failure> {
    let meta = regular(path)?.ok_or_else(|| invalid("missing manifest"))?;
    if meta.len() > format::MAX_MANIFEST as u64 {
        return Err(invalid("manifest too large"));
    }
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(io_fail)?;
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take((format::MAX_MANIFEST + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(io_fail)?;
    format::decode(&bytes, digest).ok_or_else(|| invalid("invalid manifest"))
}
fn save(root: &Path, path: &Path, manifest: &Manifest) -> Result<(), Failure> {
    let bytes =
        format::encode(manifest, digest).ok_or_else(|| invalid("cannot encode manifest"))?;
    atomic(root, path, &bytes)
}
fn pending(root: &Path) -> Result<Option<String>, Failure> {
    let path = root.join(PENDING);
    let Some(meta) = regular(&path)? else {
        return Ok(None);
    };
    if meta.len() != 36 {
        return Err(invalid("invalid pending restore marker"));
    }
    let id = fs::read_to_string(path).map_err(io_fail)?;
    if !format::uuid(&id) {
        return Err(invalid("invalid pending restore marker"));
    }
    Ok(Some(id))
}
pub(super) fn ensure_no_pending(layout: &BundleLayout) -> Result<(), Failure> {
    let root = layout.root().join(ROOT);
    if dir(&root, false)? && pending(&root)?.is_some() {
        return Err(Failure::new(
            "restore_pending",
            EXIT_FAILED,
            "a snapshot restore must be completed first",
        ));
    }
    Ok(())
}
fn random_uuid() -> Result<String, Failure> {
    let mut b = [0u8; 16];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .map_err(io_fail)?;
    b[6] = (b[6] & 15) | 0x40;
    b[8] = (b[8] & 63) | 0x80;
    let h = b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    ))
}
fn check_dirs(bundle: &Path) -> Result<bool, Failure> {
    if !dir(&bundle.join("disks"), false)? {
        return Err(invalid("missing disk directory"));
    }
    for name in ["firmware", "tpm"] {
        dir(&bundle.join(name), false)?;
    }
    let install = dir(&bundle.join("install"), false)?;
    if install {
        entries(
            &bundle.join("install"),
            &["media.raw", "payload.raw", "state.json"],
        )?;
    }
    Ok(install)
}
fn record(path: &Path, i: usize) -> Result<Option<FileRecord>, Failure> {
    let Some(m) = regular(path)? else {
        return Ok(None);
    };
    Ok(Some(FileRecord {
        size: m.len(),
        mtime_sec: m.mtime(),
        mtime_nsec: m.mtime_nsec(),
        sha256: if [0, 3, 4].contains(&i) {
            None
        } else {
            Some(file_hash(path, 16 * 1024 * 1024)?)
        },
    }))
}
fn same_record(a: &FileRecord, b: &FileRecord) -> bool {
    a.size == b.size
        && a.mtime_sec == b.mtime_sec
        && a.mtime_nsec == b.mtime_nsec
        && a.sha256 == b.sha256
}
fn validate_files(path: &Path, m: &Manifest) -> Result<(), Failure> {
    entries(path, &["manifest.json", "0", "1", "2", "3", "4", "5"])?;
    for (i, expected) in m.files.iter().enumerate() {
        let actual = record(&path.join(i.to_string()), i)?;
        match (expected, actual.as_ref()) {
            (None, None) => {}
            (Some(a), Some(b)) if same_record(a, b) => {}
            _ => return Err(invalid("snapshot file changed or is missing")),
        }
    }
    Ok(())
}
fn list(root: &Path, identity: &str) -> Result<(Vec<Manifest>, Vec<String>), Failure> {
    let mut result = Vec::new();
    let mut warnings = Vec::new();
    let mut count = 0usize;
    for item in fs::read_dir(root).map_err(io_fail)? {
        let item = item.map_err(io_fail)?;
        count += 1;
        if count > MAX_ENTRIES {
            warnings.push("Snapshot list is incomplete: too many entries".into());
            break;
        }
        let name = item.file_name();
        let Some(name) = name.to_str() else {
            warnings.push("Unrecognized snapshot entry".into());
            continue;
        };
        if name == PENDING
            || [".tmp-", ".creating-", ".restoring-", ".deleting-"]
                .iter()
                .any(|p| name.strip_prefix(p).is_some_and(format::uuid))
        {
            continue;
        }
        if !format::uuid(name) {
            warnings.push("Unrecognized snapshot entry".into());
            continue;
        }
        let candidate = (|| {
            if !dir(&item.path(), false)? {
                return Err(invalid("missing snapshot directory"));
            }
            let m = load(&item.path().join("manifest.json"))?;
            if m.id != name
                || m.identity != identity
                || m.files
                    .iter()
                    .flatten()
                    .try_fold(0u64, |sum, f| sum.checked_add(f.size))
                    .is_none()
            {
                return Err(invalid("snapshot identity or size invalid"));
            }
            Ok(m)
        })();
        match candidate {
            Ok(m) if result.len() < LIMIT => result.push(m),
            Ok(_) => warnings.push("Snapshot list is incomplete: too many snapshots".into()),
            Err(_) => warnings.push(format!("Invalid snapshot {name}")),
        }
    }
    result.sort_by(|a, b| b.created.cmp(&a.created).then(a.id.cmp(&b.id)));
    Ok((result, warnings))
}
fn selected(root: &Path, id: &str, identity: &str) -> Result<Manifest, Failure> {
    if !format::uuid(id) {
        return Err(Failure::usage("invalid snapshot id"));
    }
    let path = root.join(id);
    if !dir(&path, false)? {
        return Err(invalid("snapshot does not exist"));
    }
    let m = load(&path.join("manifest.json"))?;
    if m.id != id || m.identity != identity {
        return Err(invalid("snapshot identity mismatch"));
    }
    validate_files(&path, &m)?;
    Ok(m)
}
// Only remove our private staging directories after validating every entry first.
fn cleanup(root: &Path, identity: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    let Ok(items) = fs::read_dir(root) else {
        return vec!["Could not inspect snapshot staging data".into()];
    };
    for (index, item) in items.enumerate() {
        if index >= MAX_ENTRIES {
            warnings.push("Snapshot staging cleanup incomplete: too many entries".into());
            break;
        }
        let Ok(item) = item else {
            warnings.push("Could not inspect snapshot staging data".into());
            continue;
        };
        let name = item.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.strip_prefix(".tmp-").is_some_and(format::uuid) {
            let path = item.path();
            let safe = (|| -> Result<bool, Failure> {
                let meta = regular(&path)?.ok_or_else(|| invalid("missing temporary file"))?;
                if meta.uid() != unsafe { libc::geteuid() }
                    || meta.len() > format::MAX_MANIFEST as u64
                {
                    return Ok(false);
                }
                let mut f = OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                    .open(&path)
                    .map_err(io_fail)?;
                let mut data = Vec::new();
                Read::by_ref(&mut f)
                    .take((format::MAX_MANIFEST + 1) as u64)
                    .read_to_end(&mut data)
                    .map_err(io_fail)?;
                Ok(
                    format::decode(&data, digest).is_some_and(|m| m.identity == identity)
                        || std::str::from_utf8(&data).is_ok_and(format::uuid),
                )
            })();
            if !matches!(safe, Ok(true)) || fs::remove_file(&path).is_err() {
                warnings.push(format!("Could not clean temporary snapshot data {name}"));
            }
            continue;
        }
        let Some((kind, id)) =
            [".creating-", ".restoring-", ".deleting-"]
                .iter()
                .find_map(|prefix| {
                    name.strip_prefix(prefix)
                        .filter(|id| format::uuid(id))
                        .map(|id| (*prefix, id))
                })
        else {
            continue;
        };
        let path = item.path();
        let result = (|| -> Result<(), Failure> {
            let meta = fs::symlink_metadata(&path).map_err(io_fail)?;
            // SAFETY: geteuid has no preconditions.
            if !meta.is_dir()
                || meta.file_type().is_symlink()
                || meta.uid() != unsafe { libc::geteuid() }
            {
                return Err(invalid("untrusted staging directory"));
            }
            let mut names = Vec::new();
            for entry in fs::read_dir(&path).map_err(io_fail)? {
                let entry = entry.map_err(io_fail)?;
                let name = entry.file_name();
                let name = name
                    .to_str()
                    .ok_or_else(|| invalid("unrecognized staging entry"))?
                    .to_owned();
                if !["owner", "manifest.json", "0", "1", "2", "3", "4", "5"]
                    .contains(&name.as_str())
                {
                    return Err(invalid("unrecognized staging entry"));
                }
                let meta = fs::symlink_metadata(entry.path()).map_err(io_fail)?;
                if !meta.is_file()
                    || meta.file_type().is_symlink()
                    || meta.uid() != unsafe { libc::geteuid() }
                {
                    return Err(invalid("untrusted staging entry"));
                }
                names.push(name);
            }
            if !names.is_empty() {
                let owner = if names.iter().any(|n| n == "owner") {
                    let p = path.join("owner");
                    let m = fs::symlink_metadata(&p).map_err(io_fail)?;
                    if m.len() > 80 {
                        false
                    } else {
                        fs::read_to_string(p).is_ok_and(|v| v == format!("{id} {identity}"))
                    }
                } else {
                    false
                };
                let manifest_owner = if names.iter().any(|n| n == "manifest.json") {
                    load(&path.join("manifest.json")).is_ok_and(|m| {
                        m.identity == identity && (kind != ".creating-" || m.id == id)
                    })
                } else {
                    false
                };
                if !owner && !manifest_owner {
                    return Err(invalid("unrecognized staging owner"));
                }
            }
            names.sort_by_key(|name| matches!(name.as_str(), "owner" | "manifest.json"));
            for name in names {
                fs::remove_file(path.join(name)).map_err(io_fail)?;
            }
            fs::remove_dir(path).map_err(io_fail)
        })();
        if result.is_err() {
            warnings.push(format!("Could not clean staging data {name}"));
        }
    }
    warnings
}
fn stage_owner(path: &Path, id: &str, identity: &str) -> Result<(), Failure> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path.join("owner"))
        .map_err(io_fail)?;
    file.write_all(format!("{id} {identity}").as_bytes())
        .and_then(|_| file.sync_all())
        .map_err(io_fail)
}
fn create(
    bundle: &Path,
    root: &Path,
    identity: &str,
    config: &str,
    name: String,
) -> Result<(), Failure> {
    let install_exists = check_dirs(bundle)?;
    let id = random_uuid()?;
    let stage = root.join(format!(".creating-{id}"));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&stage)
        .map_err(io_fail)?;
    stage_owner(&stage, &id, identity)?;
    let mut files = Vec::new();
    for (i, relative) in FILES.iter().enumerate() {
        let source = bundle.join(relative);
        if regular(&source)?.is_some() {
            clone_file(&source, &stage.join(i.to_string()))?;
        }
        files.push(record(&stage.join(i.to_string()), i)?);
    }
    let m = Manifest {
        version: 1,
        id: id.clone(),
        identity: identity.into(),
        config_sha256: config.into(),
        name,
        created: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| invalid("invalid clock"))?
            .as_secs(),
        install_exists,
        files,
    };
    if !m.valid() {
        return Err(invalid("incomplete machine state"));
    }
    save(root, &stage.join("manifest.json"), &m)?;
    fs::remove_file(stage.join("owner")).map_err(io_fail)?;
    fs::rename(&stage, root.join(id)).map_err(io_fail)?;
    Ok(())
}
fn restore(bundle: &Path, root: &Path, m: &Manifest) -> Result<(), Failure> {
    check_dirs(bundle)?;
    for relative in FILES {
        regular(&bundle.join(relative))?;
    }
    let marker = root.join(PENDING);
    match pending(root)? {
        Some(id) if id != m.id => {
            return Err(Failure::new(
                "restore_pending",
                EXIT_FAILED,
                "another restore must be completed first",
            ));
        }
        _ => {}
    }
    let stage_id = random_uuid()?;
    let stage = root.join(format!(".restoring-{stage_id}"));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&stage)
        .map_err(io_fail)?;
    stage_owner(&stage, &stage_id, &m.identity)?;
    for (i, expected) in m.files.iter().enumerate() {
        if let Some(expected) = expected {
            let staged = stage.join(i.to_string());
            clone_file(&root.join(&m.id).join(i.to_string()), &staged)?;
            let actual = record(&staged, i)?.ok_or_else(|| invalid("missing staged file"))?;
            if !same_record(expected, &actual) {
                return Err(invalid("invalid staged file"));
            }
        }
    }
    if pending(root)?.is_none() {
        atomic(root, &marker, m.id.as_bytes())?;
    }
    for (i, relative) in FILES.iter().enumerate() {
        let target = bundle.join(relative);
        if m.files[i].is_some() {
            let parent = target.parent().ok_or_else(|| invalid("invalid target"))?;
            dir(parent, true)?;
            fs::rename(stage.join(i.to_string()), &target).map_err(io_fail)?;
        } else if regular(&target)?.is_some() {
            fs::remove_file(&target).map_err(io_fail)?;
        }
    }
    let install = bundle.join("install");
    if m.install_exists {
        dir(&install, true)?;
    } else if dir(&install, false)? {
        entries(&install, &[])?;
        fs::remove_dir(&install).map_err(io_fail)?;
    }
    fs::remove_file(stage.join("owner")).map_err(io_fail)?;
    fs::remove_dir(&stage).map_err(io_fail)?;
    fs::remove_file(&marker).map_err(io_fail)?;
    Ok(())
}
fn decode_name(s: &str) -> Result<String, Failure> {
    if s.len() % 2 != 0 || s.len() > 256 || !format::hex(s, s.len()) {
        return Err(Failure::usage("invalid name encoding"));
    }
    let bytes = (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("validated hex"))
        .collect::<Vec<_>>();
    let name = String::from_utf8(bytes).map_err(|_| Failure::usage("name is not UTF-8"))?;
    if !format::valid_name(&name) {
        return Err(Failure::usage("invalid snapshot name"));
    }
    Ok(name)
}
fn execute(args: &[String]) -> Result<(), Failure> {
    let opts = Options::parse(
        args,
        &[
            "--bundle",
            "--identity",
            "--config-sha256",
            "--action",
            "--id",
            "--name-hex",
        ],
        &[],
    )?;
    let layout = opts.bundle()?;
    let bundle = layout.root();
    if fs::symlink_metadata(bundle)
        .map_err(io_fail)?
        .file_type()
        .is_symlink()
    {
        return Err(invalid("bundle must not be a symlink"));
    }
    let identity = opts
        .get("--identity")
        .filter(|s| format::uuid(s))
        .ok_or_else(|| Failure::usage("invalid identity"))?;
    let config = opts
        .get("--config-sha256")
        .filter(|s| format::hex(s, 64))
        .ok_or_else(|| Failure::usage("invalid config hash"))?;
    let action = opts
        .get("--action")
        .ok_or_else(|| Failure::usage("missing action"))?;
    if !matches!(action, "list" | "create" | "restore" | "rename" | "delete") {
        return Err(Failure::usage("invalid action"));
    }
    let needs_id = matches!(action, "restore" | "rename" | "delete");
    let needs_name = matches!(action, "create" | "rename");
    if opts.has_value("--id") != needs_id || opts.has_value("--name-hex") != needs_name {
        return Err(Failure::usage("incorrect action arguments"));
    }
    let name = opts.get("--name-hex").map(decode_name).transpose()?;
    let _lock = lock::acquire(&layout)?;
    if file_hash(&bundle.join("config.plist"), 1024 * 1024)? != config {
        return Err(Failure::new(
            "config_changed",
            EXIT_FAILED,
            "machine configuration changed",
        ));
    }
    let root = bundle.join(ROOT);
    dir(&root, true)?;
    let mut cleanup_warnings = cleanup(&root, identity);
    let pending_id = pending(&root)?;
    if pending_id.is_some() && action != "list" && action != "restore" {
        return Err(Failure::new(
            "restore_pending",
            EXIT_FAILED,
            "a snapshot restore must be completed first",
        ));
    }
    let operation = (|| -> Result<(), Failure> {
        match action {
            "create" => {
                if fs::read_dir(&root)
                    .map_err(io_fail)?
                    .take(MAX_ENTRIES)
                    .count()
                    >= MAX_ENTRIES
                {
                    return Err(invalid("too many snapshot entries"));
                }
                if list(&root, identity)?.0.len() >= LIMIT {
                    return Err(invalid("too many snapshots"));
                }
                create(bundle, &root, identity, config, name.unwrap())?;
            }
            "restore" => {
                let m = selected(&root, opts.get("--id").unwrap(), identity)?;
                restore(bundle, &root, &m)?;
            }
            "rename" => {
                let mut m = selected(&root, opts.get("--id").unwrap(), identity)?;
                m.name = name.unwrap();
                save(&root, &root.join(&m.id).join("manifest.json"), &m)?;
            }
            "delete" => {
                let m = selected(&root, opts.get("--id").unwrap(), identity)?;
                let path = root.join(format!(".deleting-{}", random_uuid()?));
                fs::rename(root.join(&m.id), &path).map_err(io_fail)?;
                for i in 0..FILES.len() {
                    if m.files[i].is_some() {
                        fs::remove_file(path.join(i.to_string())).map_err(io_fail)?;
                    }
                }
                fs::remove_file(path.join("manifest.json")).map_err(io_fail)?;
                fs::remove_dir(path).map_err(io_fail)?;
            }
            _ => {}
        }
        Ok(())
    })();
    cleanup_warnings.extend(cleanup(&root, identity));
    if let Err(mut error) = operation {
        if action != "list" {
            error
                .message
                .push_str("; operation may have partially completed");
        }
        if !cleanup_warnings.is_empty() {
            error.message.push_str("; staging cleanup incomplete");
        }
        return Err(error);
    }
    let (items, mut warnings) = list(&root, identity).map_err(|mut e| {
        if action != "list" {
            e.message = format!(
                "operation may have completed, but listing failed: {}",
                e.message
            );
        }
        e
    })?;
    warnings.extend(cleanup_warnings);
    let snapshots = items
        .iter()
        .map(|m| {
            let size = m.files.iter().flatten().map(|file| file.size).sum::<u64>();
            json!({"id": m.id, "name": m.name, "created": m.created, "size": size})
        })
        .collect::<Vec<_>>();
    emit(
        json!({"event":"result", "ok":true, "snapshots":snapshots, "pending_restore":pending(&root)?, "warnings":warnings}),
    );
    Ok(())
}
pub(super) fn run(args: &[String]) -> ExitCode {
    match execute(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => emit_failure(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn preflight_refuses_symlink_without_touching_the_disk() {
        let bundle =
            std::env::temp_dir().join(format!("od-snapshot-test-{}", random_uuid().unwrap()));
        fs::create_dir_all(bundle.join("disks")).unwrap();
        fs::create_dir_all(bundle.join("tpm")).unwrap();
        fs::create_dir_all(bundle.join(ROOT)).unwrap();
        fs::write(bundle.join("disks/system.raw"), b"original").unwrap();
        symlink("/dev/null", bundle.join("tpm/state.bin")).unwrap();
        let m = Manifest {
            version: 1,
            id: random_uuid().unwrap(),
            identity: random_uuid().unwrap(),
            config_sha256: "0".repeat(64),
            name: "test".into(),
            created: 1,
            install_exists: false,
            files: vec![
                Some(FileRecord {
                    size: 1,
                    mtime_sec: 0,
                    mtime_nsec: 0,
                    sha256: None,
                }),
                None,
                None,
                None,
                None,
                None,
            ],
        };
        assert!(restore(&bundle, &bundle.join(ROOT), &m).is_err());
        assert_eq!(
            fs::read(bundle.join("disks/system.raw")).unwrap(),
            b"original"
        );
        assert!(pending(&bundle.join(ROOT)).unwrap().is_none());
        fs::remove_dir_all(bundle).unwrap();
    }

    #[test]
    fn pending_marker_blocks_run_and_bad_entries_do_not_hide_it() {
        let bundle =
            std::env::temp_dir().join(format!("od-snapshot-test-{}", random_uuid().unwrap()));
        fs::create_dir_all(bundle.join(ROOT)).unwrap();
        let root = bundle.join(ROOT);
        let id = random_uuid().unwrap();
        fs::write(root.join(PENDING), id.as_bytes()).unwrap();
        fs::write(root.join(".DS_Store"), b"x").unwrap();
        assert_eq!(pending(&root).unwrap(), Some(id));
        assert_eq!(list(&root, &random_uuid().unwrap()).unwrap().1.len(), 1);
        assert_eq!(
            ensure_no_pending(&BundleLayout::new(&bundle))
                .unwrap_err()
                .code,
            "restore_pending"
        );
        fs::remove_dir_all(bundle).unwrap();
    }
    #[test]
    fn interrupted_restore_repeats_and_wrong_id_is_rejected() {
        let bundle =
            std::env::temp_dir().join(format!("od-snapshot-test-{}", random_uuid().unwrap()));
        let root = bundle.join(ROOT);
        fs::create_dir_all(bundle.join("disks")).unwrap();
        fs::create_dir_all(bundle.join("firmware")).unwrap();
        fs::create_dir_all(&root).unwrap();
        fs::write(bundle.join("disks/system.raw"), b"saved disk").unwrap();
        fs::write(bundle.join("firmware/nvram.bin"), b"saved nvram").unwrap();
        let identity = random_uuid().unwrap();
        create(&bundle, &root, &identity, &"0".repeat(64), "Test".into()).unwrap();
        let m = list(&root, &identity).unwrap().0.pop().unwrap();
        fs::write(bundle.join("disks/system.raw"), b"partially restored").unwrap();
        fs::write(bundle.join("firmware/nvram.bin"), b"old nvram").unwrap();
        fs::write(root.join(PENDING), m.id.as_bytes()).unwrap();
        let mut other = m.clone();
        other.id = random_uuid().unwrap();
        assert_eq!(
            restore(&bundle, &root, &other).unwrap_err().code,
            "restore_pending"
        );
        assert_eq!(
            fs::read(bundle.join("disks/system.raw")).unwrap(),
            b"partially restored"
        );
        restore(&bundle, &root, &m).unwrap();
        assert_eq!(
            fs::read(bundle.join("disks/system.raw")).unwrap(),
            b"saved disk"
        );
        assert_eq!(
            fs::read(bundle.join("firmware/nvram.bin")).unwrap(),
            b"saved nvram"
        );
        assert!(pending(&root).unwrap().is_none());
        fs::remove_dir_all(bundle).unwrap();
    }

    #[test]
    fn cleanup_recovers_only_owned_known_entries() {
        let root =
            std::env::temp_dir().join(format!("od-snapshot-test-{}", random_uuid().unwrap()));
        fs::create_dir(&root).unwrap();
        let identity = random_uuid().unwrap();
        let id = random_uuid().unwrap();
        let stage = root.join(format!(".restoring-{id}"));
        fs::create_dir(&stage).unwrap();
        stage_owner(&stage, &id, &identity).unwrap();
        fs::write(stage.join("0"), b"partial clone").unwrap();
        assert!(cleanup(&root, &identity).is_empty());
        assert!(!stage.exists());
        fs::create_dir(&stage).unwrap();
        stage_owner(&stage, &id, &identity).unwrap();
        fs::write(stage.join("unknown"), b"preserve").unwrap();
        assert_eq!(cleanup(&root, &identity).len(), 1);
        assert_eq!(fs::read(stage.join("unknown")).unwrap(), b"preserve");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn selected_rejects_missing_and_tampered_snapshot_files() {
        let bundle =
            std::env::temp_dir().join(format!("od-snapshot-test-{}", random_uuid().unwrap()));
        let root = bundle.join(ROOT);
        fs::create_dir_all(bundle.join("disks")).unwrap();
        fs::create_dir_all(bundle.join("firmware")).unwrap();
        fs::create_dir_all(&root).unwrap();
        fs::write(bundle.join("disks/system.raw"), b"disk").unwrap();
        fs::write(bundle.join("firmware/nvram.bin"), b"nvram").unwrap();
        let identity = random_uuid().unwrap();
        create(&bundle, &root, &identity, &"0".repeat(64), "Test".into()).unwrap();
        let m = list(&root, &identity).unwrap().0.pop().unwrap();
        fs::write(root.join(&m.id).join("1"), b"altered").unwrap();
        assert!(selected(&root, &m.id, &identity).is_err());
        fs::remove_file(root.join(&m.id).join("1")).unwrap();
        clone_file(
            &bundle.join("firmware/nvram.bin"),
            &root.join(&m.id).join("1"),
        )
        .unwrap();
        assert!(selected(&root, &m.id, &identity).is_ok());
        fs::remove_file(root.join(&m.id).join("0")).unwrap();
        assert!(selected(&root, &m.id, &identity).is_err());
        fs::remove_dir_all(bundle).unwrap();
    }
}
