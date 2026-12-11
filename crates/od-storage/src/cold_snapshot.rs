//! Metadata contract for a stopped Windows machine snapshot. Host code owns I/O.
use serde::{Deserialize, Serialize};

pub const FILES: [&str; 6] = [
    "disks/system.raw",
    "firmware/nvram.bin",
    "tpm/state.bin",
    "install/media.raw",
    "install/payload.raw",
    "install/state.json",
];
pub const MAX_MANIFEST: usize = 16 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileRecord {
    pub size: u64,
    pub mtime_sec: i64,
    pub mtime_nsec: i64,
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: u32,
    pub id: String,
    pub identity: String,
    pub config_sha256: String,
    pub name: String,
    pub created: u64,
    pub install_exists: bool,
    pub files: Vec<Option<FileRecord>>,
}

pub fn uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, c)| {
            if [8, 13, 18, 23].contains(&i) {
                c == b'-'
            } else {
                c.is_ascii_digit() || (b'a'..=b'f').contains(&c)
            }
        })
}
pub fn hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
pub fn valid_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.trim() == s && !s.chars().any(char::is_control)
}
impl Manifest {
    pub fn valid(&self) -> bool {
        self.version == 1
            && uuid(&self.id)
            && uuid(&self.identity)
            && hex(&self.config_sha256, 64)
            && valid_name(&self.name)
            && self.files.len() == FILES.len()
            && self.files[0].is_some()
            && (self.install_exists || self.files[3..].iter().all(Option::is_none))
            && self.files.iter().enumerate().all(|(i, f)| {
                f.as_ref().is_none_or(|f| {
                    (0..1_000_000_000).contains(&f.mtime_nsec)
                        && if [0, 3, 4].contains(&i) {
                            f.sha256.is_none()
                        } else {
                            f.sha256.as_ref().is_some_and(|s| hex(s, 64))
                        }
                })
            })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    manifest: Manifest,
    checksum: String,
}

/// Encode the metadata and its checksum. The host provides the digest primitive.
pub fn encode(manifest: &Manifest, hash: impl Fn(&[u8]) -> String) -> Option<Vec<u8>> {
    if !manifest.valid() {
        return None;
    }
    let bytes = serde_json::to_vec(manifest).ok()?;
    serde_json::to_vec(&Envelope {
        manifest: manifest.clone(),
        checksum: hash(&bytes),
    })
    .ok()
}

/// Decode only a bounded, validated, checksummed manifest.
pub fn decode(bytes: &[u8], hash: impl Fn(&[u8]) -> String) -> Option<Manifest> {
    if bytes.len() > MAX_MANIFEST {
        return None;
    }
    let envelope: Envelope = serde_json::from_slice(bytes).ok()?;
    let encoded = serde_json::to_vec(&envelope.manifest).ok()?;
    (envelope.manifest.valid() && envelope.checksum == hash(&encoded)).then_some(envelope.manifest)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validation_and_checksum_reject_corruption() {
        let manifest = Manifest {
            version: 1,
            id: "00000000-0000-4000-8000-000000000000".into(),
            identity: "00000000-0000-4000-8000-000000000001".into(),
            config_sha256: "0".repeat(64),
            name: "Test".into(),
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
        let hash = |b: &[u8]| format!("{}", b.iter().map(|v| u64::from(*v)).sum::<u64>());
        let encoded = encode(&manifest, hash).unwrap();
        assert!(decode(&encoded, hash).is_some());
        let original = String::from_utf8(encoded).unwrap();
        let tampered = original.replace("Test", "Rest");
        assert!(serde_json::from_str::<serde_json::Value>(&tampered).is_ok());
        assert!(decode(tampered.as_bytes(), hash).is_none());
        assert!(!valid_name(" bad "));
    }
}
