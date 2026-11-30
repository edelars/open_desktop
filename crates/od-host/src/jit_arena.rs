//! The executable region of the turbo JIT (ADR-0022): the process's single MAP_JIT mapping under
//! the same lease as every other publication of this crate, handed to the JIT as an
//! [`od_jit::exec_arena::ExecutableArena`].

use crate::{ExecutableMemoryError, MappedRegion};
use std::sync::Arc;

const MAX_PART_BYTES: usize = 128 << 20;

/// One MAP_JIT region the turbo JIT allocates in. While it lives, no other MAP_JIT publication of
/// the process can be made ([`crate::map_jit_region_live`] is `true`).
pub struct JitArena {
    region: MappedRegion,
}

impl JitArena {
    /// Map `len` bytes. Fails with [`ExecutableMemoryError::MappingAlreadyLive`] while another
    /// MAP_JIT region of the process is live, and with
    /// [`ExecutableMemoryError::UnsupportedPlatform`] outside macOS on AArch64.
    pub fn new(len: usize) -> Result<Self, ExecutableMemoryError> {
        let page = system_page_size();
        let len = len.max(4);
        let len = len
            .checked_add(page - 1)
            .map(|rounded| rounded & !(page - 1))
            .ok_or(ExecutableMemoryError::AllocationFailed)?;
        Ok(Self {
            region: MappedRegion::allocate(len)?,
        })
    }

    /// Divide this single process-owned MAP_JIT mapping into `parts` independently owned slices.
    /// Each slice starts and ends on a system-page boundary, does not overlap another slice, and
    /// stays within the range of direct AArch64 branches used by the turbo engine.
    ///
    /// The returned parts share the lifetime of the one mapping; splitting does not create another
    /// MAP_JIT mapping or release the process lease early.
    pub fn split(self, parts: usize) -> Vec<JitArenaPart> {
        assert!(parts > 0, "JitArena::split requires at least one part");
        let page = system_page_size();
        let len = self.region.len;
        assert_eq!(
            len % page,
            0,
            "JitArena mapping length must be page aligned"
        );
        let page_count = len / page;
        assert!(
            page_count >= parts,
            "JitArena::split needs at least one system page per part"
        );

        let owner = Arc::new(SharedMapping(self.region));
        let pages_per_part = page_count / parts;
        let extra_pages = page_count % parts;
        let mut offset = 0;
        (0..parts)
            .map(|index| {
                let pages = pages_per_part + usize::from(index < extra_pages);
                let len = pages * page;
                assert!(
                    len <= MAX_PART_BYTES,
                    "JitArena::split part exceeds the 128 MiB direct-branch range"
                );
                let part = JitArenaPart {
                    owner: Arc::clone(&owner),
                    offset,
                    len,
                };
                offset += len;
                part
            })
            .collect()
    }
}

// SAFETY: the value owns its mapping and lease outright (no shared state besides the process
// lease flag, which is atomic); moving it to another thread moves the whole region. Writes go
// through `&mut self` and the JIT write protection toggle is per thread.
unsafe impl Send for JitArena {}

/// Shared lifetime owner for the single mapping. The pointer and length are immutable after mmap;
/// each part is the sole mutable owner of a disjoint range, and Arc keeps munmap and the process
/// lease until the last part drops.
struct SharedMapping(MappedRegion);

// SAFETY: sharing the owner only exposes immutable mapping metadata. Executable bytes are written
// through exclusive `JitArenaPart` values whose ranges are disjoint (enforced by `split`).
unsafe impl Send for SharedMapping {}
// SAFETY: see the `Send` invariant above; `MappedRegion` is touched only by its final Drop.
unsafe impl Sync for SharedMapping {}

/// One non-overlapping slice of the process's MAP_JIT mapping.
pub struct JitArenaPart {
    owner: Arc<SharedMapping>,
    offset: usize,
    len: usize,
}

// SAFETY: the part owns an exclusive range of executable bytes and the shared owner keeps the
// mapping alive. Moving it moves only this range capability.
unsafe impl Send for JitArenaPart {}

impl od_jit::exec_arena::ExecutableArena for JitArenaPart {
    fn base(&self) -> usize {
        mapping_base(&self.owner.0) + self.offset
    }

    fn len(&self) -> usize {
        self.len
    }

    fn write(&mut self, at: usize, words: &[u32]) {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            let bytes = words.len() * 4;
            let base = self.base();
            assert!(
                at >= base
                    && at
                        .checked_add(bytes)
                        .is_some_and(|end| end <= base + self.len),
                "JitArenaPart::write outside the part"
            );
            // SAFETY: host words are little-endian AArch64 instruction words; the byte view
            // covers exactly `words`.
            let source = unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), bytes) };
            // SAFETY: the checked range is inside this part, and no other part overlaps it.
            unsafe {
                crate::write_mapping_bytes(std::ptr::NonNull::new_unchecked(at as *mut u8), source)
            };
        }
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        {
            let _ = (at, words);
            unreachable!("no MAP_JIT region on this host")
        }
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn mapping_base(region: &MappedRegion) -> usize {
    region.ptr.as_ptr() as usize
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn mapping_base(_region: &MappedRegion) -> usize {
    unreachable!("no MAP_JIT region on this host")
}

fn system_page_size() -> usize {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        unsafe extern "C" {
            fn getpagesize() -> i32;
        }
        // SAFETY: getpagesize has no preconditions and returns the host's positive page size.
        let page = unsafe { getpagesize() };
        assert!(page > 0 && (page as usize).is_power_of_two());
        page as usize
    }
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    {
        // No mapping can be created on this target; this value keeps arithmetic helpers
        // deterministic for unsupported-platform callers.
        4096
    }
}

impl od_jit::exec_arena::ExecutableArena for JitArena {
    fn base(&self) -> usize {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            self.region.ptr().as_ptr() as usize
        }
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        {
            unreachable!("no MAP_JIT region on this host")
        }
    }

    fn len(&self) -> usize {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            self.region.len
        }
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        {
            unreachable!("no MAP_JIT region on this host")
        }
    }

    fn write(&mut self, at: usize, words: &[u32]) {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            let bytes = words.len() * 4;
            let base = self.base();
            assert!(
                at >= base
                    && at
                        .checked_add(bytes)
                        .is_some_and(|end| end <= base + self.len()),
                "JitArena::write outside the region"
            );
            // SAFETY: host words are little-endian AArch64 instruction words; the byte view
            // covers exactly `words`.
            let source = unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), bytes) };
            // SAFETY: the range was checked to lie inside the live mapping owned by `self`, and the
            // source (a borrowed slice) cannot alias it.
            unsafe {
                crate::write_mapping_bytes(std::ptr::NonNull::new_unchecked(at as *mut u8), source)
            };
        }
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        {
            let _ = (at, words);
            unreachable!("no MAP_JIT region on this host")
        }
    }
}

#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
mod tests {
    use super::JitArena;
    use od_jit::exec_arena::ExecutableArena;

    #[test]
    fn written_words_run_and_the_lease_is_held_while_the_arena_lives() {
        let _guard = crate::tests::jit_test_lock();
        let mut arena = JitArena::new(1 << 16).expect("map");
        assert!(crate::map_jit_region_live());
        assert_eq!(
            crate::JitArena::new(4096).err(),
            Some(crate::ExecutableMemoryError::MappingAlreadyLive)
        );
        // mov x0, #42 ; ret
        let at = arena.base() + 64;
        arena.write(at, &[0xd280_0540, 0xd65f_03c0]);
        // SAFETY: two valid AArch64 instructions just written and made executable.
        let f: extern "C" fn() -> u64 = unsafe { std::mem::transmute(at) };
        assert_eq!(f(), 42);
        // Patch in place: mov x0, #7.
        arena.write(at, &[0xd280_00e0]);
        assert_eq!(f(), 7);
        drop(arena);
        assert!(!crate::map_jit_region_live());
    }

    #[test]
    #[should_panic(expected = "outside the region")]
    fn a_write_outside_the_region_panics() {
        let _guard = crate::tests::jit_test_lock();
        let mut arena = JitArena::new(4096).expect("map");
        let end = arena.base() + arena.len();
        arena.write(end - 4, &[0, 0]);
    }

    #[test]
    fn split_parts_are_page_aligned_contiguous_and_non_overlapping() {
        let _guard = crate::tests::jit_test_lock();
        let page = super::system_page_size();
        let parts = JitArena::new(page * 3).expect("map").split(2);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].base() % page, 0);
        assert_eq!(parts[1].base() % page, 0);
        assert_eq!(parts[0].len() % page, 0);
        assert_eq!(parts[1].len() % page, 0);
        assert!(parts[0].base() + parts[0].len() <= parts[1].base());
        assert_eq!(parts[0].base() + parts[0].len(), parts[1].base());
        assert!(parts.iter().all(|part| part.len() <= super::MAX_PART_BYTES));
    }

    #[test]
    fn two_threads_write_and_execute_only_their_part() {
        use std::sync::Barrier;

        let _guard = crate::tests::jit_test_lock();
        let parts = JitArena::new(super::system_page_size() * 2)
            .expect("map")
            .split(2);
        let start = Barrier::new(2);
        std::thread::scope(|scope| {
            for (index, mut part) in parts.into_iter().enumerate() {
                let start = &start;
                scope.spawn(move || {
                    let at = part.base() + 64;
                    // SAFETY: each thread writes a valid two-instruction function in its own
                    // disjoint MAP_JIT slice and keeps the part alive while calling it.
                    let function: extern "C" fn() -> u64 = unsafe { std::mem::transmute(at) };
                    start.wait();
                    for iteration in 0..32 {
                        let value = (index * 100 + iteration) as u16;
                        part.write(at, &[0xd280_0000 | (u32::from(value) << 5), 0xd65f_03c0]);
                        assert_eq!(function(), u64::from(value));
                    }
                });
            }
        });
    }

    #[test]
    #[should_panic(expected = "128 MiB")]
    fn split_rejects_a_part_above_the_direct_branch_range() {
        let _guard = crate::tests::jit_test_lock();
        let page = super::system_page_size();
        let oversized = (super::MAX_PART_BYTES / page + 1) * page;
        let _parts = JitArena::new(oversized).expect("map").split(1);
    }
}
