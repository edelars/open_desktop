//! Opt-in, bounded publication history for correlating host samples with guest blocks.
use super::{CodeMode, MemoryOrder};
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const LIMIT: usize = 200_000;
const DETAIL_LIMIT: usize = 64;

#[derive(Debug)]
struct Detail {
    seq: u64,
    generation: u64,
    base: usize,
    rip: u64,
    words: Vec<u32>,
    regions: Vec<(u64, usize, usize)>,
    link_words: Vec<usize>,
    guest_bytes: Option<Vec<u8>>,
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Reset,
    Block {
        base: usize,
        end: usize,
        rip: u64,
        guest_end: u64,
        page: u64,
        mode: CodeMode,
        order: MemoryOrder,
    },
}
#[derive(Clone, Copy, Debug)]
struct Event {
    seq: u64,
    generation: u64,
    wall_ns: u128,
    mono_ns: u128,
    kind: Kind,
}

pub(super) struct PcMap {
    path: std::path::PathBuf,
    anchor_wall_ns: u128,
    anchor_mono: Instant,
    generation: u64,
    next_seq: u64,
    dropped: u64,
    events: VecDeque<Event>,
    detail_target: Option<u64>,
    details: VecDeque<Detail>,
    detail_dropped: u64,
}
fn wall_ns() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
}
impl PcMap {
    pub(super) fn checkpoint(&self) -> (u128, u64, u64, u128) {
        (
            self.anchor_mono.elapsed().as_nanos(),
            self.next_seq,
            self.generation,
            self.anchor_wall_ns,
        )
    }
    pub(super) fn new(path: std::path::PathBuf) -> Self {
        Self {
            path,
            anchor_wall_ns: wall_ns(),
            anchor_mono: Instant::now(),
            generation: 0,
            next_seq: 0,
            dropped: 0,
            events: VecDeque::new(),
            detail_target: std::env::var("OD_TURBO_PC_DETAIL_RIP").ok().and_then(|v| {
                let hex = v.strip_prefix("0x").unwrap_or(&v);
                if hex.is_empty() || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    return None;
                }
                u64::from_str_radix(hex, 16).ok()
            }),
            details: VecDeque::new(),
            detail_dropped: 0,
        }
    }
    fn push(&mut self, kind: Kind) {
        let event = Event {
            seq: self.next_seq,
            generation: self.generation,
            wall_ns: wall_ns(),
            mono_ns: self.anchor_mono.elapsed().as_nanos(),
            kind,
        };
        self.next_seq += 1;
        if self.events.len() == LIMIT {
            self.events.pop_front();
            self.dropped += 1;
        }
        self.events.push_back(event);
    }
    #[cfg(test)]
    pub(super) fn block_ranges_for_test(&self) -> Vec<(usize, usize, u64, u64, CodeMode)> {
        self.events
            .iter()
            .filter_map(|e| match e.kind {
                Kind::Block {
                    base,
                    end,
                    rip,
                    guest_end,
                    mode,
                    ..
                } => Some((base, end, rip, guest_end, mode)),
                Kind::Reset => None,
            })
            .collect()
    }
    pub(super) fn reset(&mut self) {
        self.generation += 1;
        self.push(Kind::Reset);
    }
    pub(super) fn block(
        &mut self,
        base: usize,
        words: usize,
        rip: u64,
        guest_end: u64,
        page: u64,
        mode: CodeMode,
        order: MemoryOrder,
    ) {
        self.push(Kind::Block {
            base,
            end: base + words * 4,
            rip,
            guest_end,
            page,
            mode,
            order,
        });
    }
    #[cfg(test)]
    pub(super) fn enable_detail_for_test(&mut self, rip: u64) {
        self.detail_target = Some(rip);
    }
    #[cfg(test)]
    pub(super) fn details_for_test(
        &self,
    ) -> Vec<(
        u64,
        u64,
        usize,
        u64,
        Vec<u32>,
        Vec<(u64, usize, usize)>,
        Vec<usize>,
    )> {
        self.details
            .iter()
            .map(|d| {
                (
                    d.seq,
                    d.generation,
                    d.base,
                    d.rip,
                    d.words.clone(),
                    d.regions.clone(),
                    d.link_words.clone(),
                )
            })
            .collect()
    }
    pub(super) fn wants_detail(&self, rip: u64) -> bool {
        self.detail_target == Some(rip)
    }
    pub(super) fn detail(
        &mut self,
        base: usize,
        rip: u64,
        words: &[u32],
        regions: Vec<(u64, usize, usize)>,
        link_words: Vec<usize>,
        guest_bytes: Option<Vec<u8>>,
    ) {
        debug_assert!(self.wants_detail(rip));
        if self.details.len() == DETAIL_LIMIT {
            self.details.pop_front();
            self.detail_dropped += 1;
        }
        self.details.push_back(Detail {
            seq: self.next_seq - 1,
            generation: self.generation,
            base,
            rip,
            words: words.to_vec(),
            regions,
            link_words,
            guest_bytes,
        });
    }
    pub(super) fn serialize_details(&self, engine: usize) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "pc-detail-v1 pid={} engine={} target={:#x} dropped={} anchor_wall_ns={} runner_sha256={} source_sha256={}",
            std::process::id(),
            engine,
            self.detail_target.unwrap_or(0),
            self.detail_dropped,
            self.anchor_wall_ns,
            std::env::var("OD_TURBO_PC_MAP_RUNNER_SHA256").unwrap_or_else(|_| "unknown".into()),
            std::env::var("OD_TURBO_PC_MAP_SOURCE_SHA256").unwrap_or_else(|_| "unknown".into())
        );
        for d in &self.details {
            let _ = writeln!(
                out,
                "capture {} {} {:#x} {:#x} {}",
                d.seq,
                d.generation,
                d.base,
                d.rip,
                d.words.len()
            );
            for &(rip, start, end) in &d.regions {
                let _ = writeln!(out, "region {:#x} {} {}", rip, start, end);
            }
            for &index in &d.link_words {
                let _ = writeln!(out, "mutable-link {}", index);
            }
            match &d.guest_bytes {
                Some(bytes) => {
                    out.push_str("guest-bytes ");
                    for byte in bytes {
                        let _ = write!(out, "{byte:02x}");
                    }
                    out.push('\n');
                }
                None => out.push_str("guest-bytes invalid\n"),
            }
            for (index, word) in d.words.iter().enumerate() {
                let _ = writeln!(out, "word {} {:#010x}", index, word);
            }
            let _ = writeln!(out, "end-capture");
        }
        let _ = writeln!(out, "end-detail");
        out
    }
    pub(super) fn detail_target(&self) -> Option<u64> {
        self.detail_target
    }
    pub(super) fn has_valid_detail(&self) -> bool {
        self.details
            .iter()
            .any(|detail| detail.guest_bytes.is_some())
    }
    pub(super) fn serialize(
        &self,
        engine: usize,
        arena_base: usize,
        arena_size: usize,
        stubs_end: usize,
    ) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "pc-map-v1 pid={} engine={} arena_base={:#x} arena_size={} stubs_end={:#x} anchor_wall_ns={} dropped={} os={} arch={} runner_sha256={} source_sha256={}",
            std::process::id(),
            engine,
            arena_base,
            arena_size,
            stubs_end,
            self.anchor_wall_ns,
            self.dropped,
            std::env::consts::OS,
            std::env::consts::ARCH,
            std::env::var("OD_TURBO_PC_MAP_RUNNER_SHA256").unwrap_or_else(|_| "unknown".into()),
            std::env::var("OD_TURBO_PC_MAP_SOURCE_SHA256").unwrap_or_else(|_| "unknown".into())
        );
        for e in &self.events {
            match e.kind {
                Kind::Reset => {
                    let _ = writeln!(
                        out,
                        "reset {} {} {} {}",
                        e.seq, e.generation, e.wall_ns, e.mono_ns
                    );
                }
                Kind::Block {
                    base,
                    end,
                    rip,
                    guest_end,
                    page,
                    mode,
                    order,
                } => {
                    let _ = writeln!(
                        out,
                        "block {} {} {} {} {:#x} {:#x} {:#x} {:#x} {:#x} {:?} {:?}",
                        e.seq,
                        e.generation,
                        e.wall_ns,
                        e.mono_ns,
                        base,
                        end,
                        rip,
                        guest_end,
                        page,
                        mode,
                        order
                    );
                }
            }
        }
        let _ = writeln!(
            out,
            "end wall_ns={} mono_ns={}",
            wall_ns(),
            self.anchor_mono.elapsed().as_nanos()
        );
        out
    }
    pub(super) fn write(
        &self,
        engine: usize,
        arena_base: usize,
        arena_size: usize,
        stubs_end: usize,
    ) -> std::io::Result<std::path::PathBuf> {
        let path = std::path::PathBuf::from(format!(
            "{}.{}.{}.map",
            self.path.display(),
            std::process::id(),
            engine
        ));
        std::fs::write(
            &path,
            self.serialize(engine, arena_base, arena_size, stubs_end),
        )?;
        if self.detail_target.is_some() {
            std::fs::write(
                format!("{}.detail", path.display()),
                self.serialize_details(engine),
            )?;
        }
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detail_ring_evicts_oldest_capture_without_guessing() {
        let mut map = PcMap::new("unused".into());
        map.enable_detail_for_test(0x4000);
        for i in 0..=DETAIL_LIMIT {
            let base = 0x1000 + i * 4;
            map.block(
                base,
                1,
                0x4000,
                0x4001,
                7,
                CodeMode::User,
                MemoryOrder::Relaxed,
            );
            map.detail(
                base,
                0x4000,
                &[0],
                vec![(0x4000, 0, 1)],
                vec![],
                Some(vec![0x90]),
            );
        }
        assert_eq!(map.details.len(), DETAIL_LIMIT);
        assert_eq!(map.detail_dropped, 1);
        assert_eq!(map.details.front().unwrap().seq, 1);
    }
    #[test]
    fn detail_tracks_allocation_generation_zero_regions_and_mutable_links() {
        let mut map = PcMap::new("unused".into());
        map.enable_detail_for_test(0x4000);
        map.block(
            0x1000,
            2,
            0x4000,
            0x4002,
            7,
            CodeMode::User,
            MemoryOrder::Tso,
        );
        map.detail(
            0x1000,
            0x4000,
            &[1, 2],
            vec![(0x4000, 0, 0), (0x4001, 0, 1)],
            vec![1],
            Some(vec![0x90, 0x90]),
        );
        map.reset();
        map.block(
            0x1000,
            1,
            0x4000,
            0x4001,
            7,
            CodeMode::User,
            MemoryOrder::Tso,
        );
        map.detail(0x1000, 0x4000, &[3], vec![(0x4000, 0, 1)], vec![], None);
        let text = map.serialize_details(0);
        assert!(text.contains("capture 0 0 0x1000 0x4000 2"));
        assert!(text.contains("region 0x4000 0 0"));
        assert!(text.contains("mutable-link 1"));
        assert!(text.contains("capture 2 1 0x1000 0x4000 1"));
    }
    #[test]
    fn ranges_reset_and_truncation_are_serialized() {
        let mut map = PcMap::new("unused".into());
        map.block(
            0x1000,
            3,
            0x4000,
            0x4004,
            7,
            CodeMode::User,
            MemoryOrder::Tso,
        );
        map.reset();
        map.block(
            0x1000,
            1,
            0x5000,
            0x5002,
            8,
            CodeMode::Supervisor,
            MemoryOrder::Relaxed,
        );
        let s = map.serialize(2, 0x800, 0x1000, 0x1000);
        assert!(s.contains("0x1000 0x100c 0x4000 0x4004 0x7 User Tso"));
        assert!(s.contains("0x1000 0x1004 0x5000 0x5002 0x8 Supervisor Relaxed"));
        assert!(s.contains("reset 1 1 "));
        for _ in 0..LIMIT {
            map.reset();
        }
        assert_eq!(map.events.len(), LIMIT);
        assert_eq!(map.dropped, 3);
        assert!(
            map.serialize(2, 0x800, 0x1000, 0x1000)
                .contains("dropped=3")
        );
    }
}
