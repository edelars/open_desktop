//! Product session C ABI. Callers must satisfy the memory and ownership contract in the header.
use crate::product_session_registry::{Error, Outcome, PRODUCT_SESSIONS};
use crate::product_session_worker::CreateError;
use od_machine::FirmwareBoardError;
use std::mem::{align_of, size_of};

const INVALID_ARGUMENT: u32 = 1;
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Config {
    struct_size: u32,
    flags: u32,
    profile: u32,
    vcpu_count: u32,
    ram_bytes: u64,
    rtc_base_unix_seconds: u64,
    reserved0: u64,
}
#[repr(C)]
pub(crate) struct ResultV1 {
    struct_size: u32,
    outcome: u32,
    instructions_retired: u64,
    virtual_ns: u64,
}

fn range(address: usize, length: usize, alignment: usize) -> Option<(usize, usize)> {
    if address == 0 || address % alignment != 0 {
        return None;
    }
    Some((address, address.checked_add(length)?))
}
fn disjoint(ranges: &[(usize, usize)]) -> bool {
    ranges.iter().enumerate().all(|(i, a)| {
        ranges[i + 1..]
            .iter()
            .all(|b| a.0 == a.1 || b.0 == b.1 || a.1 <= b.0 || b.1 <= a.0)
    })
}
fn status(error: Error) -> u32 {
    match error {
        Error::InvalidArgument => 1,
        Error::InvalidHandle => 3,
        Error::Busy => 4,
        Error::Exhausted => 5,
        Error::Media(9) => 4,
        Error::Media(_) => 3,
        Error::Create(CreateError::Board(
            FirmwareBoardError::ImageSize { .. }
            | FirmwareBoardError::ImageHeader { .. }
            | FirmwareBoardError::ImageTruncated { .. }
            | FirmwareBoardError::ImageCrc { .. },
        )) => 6,
        Error::Create(_) | Error::Machine => 7,
        Error::InvalidState => 8,
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn od_product_session_abi_version() -> u32 {
    0x0001_0000
}
#[unsafe(no_mangle)]
pub extern "C" fn od_product_session_abi_capabilities_v1() -> u64 {
    3
}

/// The caller guarantees all specified ranges are live for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_product_session_create_v1(
    config: *const Config,
    firmware: *const u8,
    firmware_len: u64,
    media: *mut u64,
    out: *mut u64,
) -> u32 {
    let Ok(len) = usize::try_from(firmware_len) else {
        return INVALID_ARGUMENT;
    };
    if len > isize::MAX as usize {
        return INVALID_ARGUMENT;
    }
    let Some(ranges) = (|| {
        Some([
            range(config as usize, size_of::<Config>(), align_of::<Config>())?,
            range(firmware as usize, len, 1)?,
            range(media as usize, 8, 8)?,
            range(out as usize, 8, 8)?,
        ])
    })() else {
        return INVALID_ARGUMENT;
    };
    if !disjoint(&ranges) {
        return INVALID_ARGUMENT;
    }
    // SAFETY: the caller guarantees validity and exclusive output access; ranges were checked.
    unsafe {
        out.write(0);
        let config = config.read();
        let token = media.read();
        if config.struct_size != 40
            || config.flags != 0
            || config.profile != 1
            || config.vcpu_count != 1
            || config.reserved0 != 0
            || !(128 * 1024 * 1024..=0xF_F400_0000).contains(&config.ram_bytes)
            || config.ram_bytes % (2 * 1024 * 1024) != 0
            || config.rtc_base_unix_seconds > 253402300799
            || firmware_len != 4194304
        {
            return INVALID_ARGUMENT;
        }
        let image = std::slice::from_raw_parts(firmware, len).to_vec();
        match PRODUCT_SESSIONS.create_published(
            image,
            config.ram_bytes,
            config.rtc_base_unix_seconds,
            (token != 0).then_some(token),
            |id| {
                media.write(0);
                out.write(id);
            },
        ) {
            Ok(_) => 0,
            Err(error) => status(error),
        }
    }
}
/// The caller guarantees a live, exclusive result buffer of the specified size.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_product_session_run_quantum_v1(
    id: u64,
    budget: u64,
    out: *mut ResultV1,
) -> u32 {
    if range(out as usize, size_of::<ResultV1>(), align_of::<ResultV1>()).is_none()
        || !(1..=65536).contains(&budget)
    {
        return INVALID_ARGUMENT;
    }
    // SAFETY: caller guarantees the buffer is readable and writable for the call.
    unsafe {
        if (*out).struct_size != 24 {
            return INVALID_ARGUMENT;
        }
        match PRODUCT_SESSIONS.run(id, budget, |q| {
            out.write(ResultV1 {
                struct_size: 24,
                outcome: match q.outcome {
                    Outcome::Budget => 1,
                    Outcome::Stopped => 2,
                    Outcome::Halted => 3,
                    Outcome::Shutdown => 4,
                    Outcome::Reset => 5,
                    Outcome::GuestFailed => 6,
                },
                instructions_retired: q.retired,
                virtual_ns: q.virtual_ns,
            })
        }) {
            Ok(()) => 0,
            Err(error) => status(error),
        }
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn od_product_session_request_stop_v1(id: u64) -> u32 {
    PRODUCT_SESSIONS.stop(id).map_or_else(status, |_| 0)
}
#[unsafe(no_mangle)]
pub extern "C" fn od_product_session_destroy_v1(id: u64) -> u32 {
    PRODUCT_SESSIONS.destroy(id).map_or_else(status, |_| 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::product_session_worker::tests::{RunGate, image, image_with_code};
    use std::sync::atomic::Ordering;

    fn result_bytes(result: &ResultV1) -> [u8; 24] {
        let mut bytes = [0; 24];
        bytes[..4].copy_from_slice(&result.struct_size.to_ne_bytes());
        bytes[4..8].copy_from_slice(&result.outcome.to_ne_bytes());
        bytes[8..16].copy_from_slice(&result.instructions_retired.to_ne_bytes());
        bytes[16..].copy_from_slice(&result.virtual_ns.to_ne_bytes());
        bytes
    }
    #[test]
    fn public_session_lifecycle_and_refusals() {
        assert_eq!(size_of::<Config>(), 40);
        assert_eq!(size_of::<ResultV1>(), 24);
        assert_eq!(std::mem::offset_of!(Config, ram_bytes), 16);
        assert_eq!(std::mem::offset_of!(Config, reserved0), 32);
        assert_eq!(std::mem::offset_of!(ResultV1, virtual_ns), 16);
        let config = Config {
            struct_size: 40,
            flags: 0,
            profile: 1,
            vcpu_count: 1,
            ram_bytes: 128 * 1024 * 1024,
            rtc_base_unix_seconds: 0,
            reserved0: 0,
        };
        let firmware = image();
        let mut media = 0;
        let mut id = 99;
        unsafe {
            assert_eq!(
                od_product_session_create_v1(
                    &config,
                    firmware.as_ptr(),
                    firmware.len() as u64,
                    &mut media,
                    &mut id
                ),
                0
            );
            assert_ne!(id, 0);
            let mut another = 99;
            assert_eq!(
                od_product_session_create_v1(
                    &config,
                    firmware.as_ptr(),
                    firmware.len() as u64,
                    &mut media,
                    &mut another
                ),
                4
            );
            assert_eq!(another, 0);
            let mut q = ResultV1 {
                struct_size: 24,
                outcome: 77,
                instructions_retired: 88,
                virtual_ns: 99,
            };
            let before = result_bytes(&q);
            for budget in [0, 65537] {
                assert_eq!(od_product_session_run_quantum_v1(id, budget, &mut q), 1);
                assert_eq!(result_bytes(&q), before);
            }
            for invalid in [0, u64::MAX] {
                assert_eq!(od_product_session_run_quantum_v1(invalid, 1, &mut q), 3);
                assert_eq!(result_bytes(&q), before);
            }
            q.struct_size = 23;
            let wrong_size = result_bytes(&q);
            assert_eq!(od_product_session_run_quantum_v1(id, 1, &mut q), 1);
            assert_eq!(result_bytes(&q), wrong_size);
            q.struct_size = 24;
            assert_eq!(od_product_session_run_quantum_v1(id, 1, &mut q), 0);
            assert_eq!((q.outcome, q.instructions_retired), (1, 1));
            assert_eq!(od_product_session_run_quantum_v1(id, 1, &mut q), 0);
            assert_eq!(q.outcome, 3);
            let time = q.virtual_ns;
            assert_eq!(od_product_session_request_stop_v1(id), 0);
            assert_eq!(od_product_session_run_quantum_v1(id, 1, &mut q), 0);
            assert_eq!(
                (q.outcome, q.instructions_retired, q.virtual_ns),
                (3, 0, time)
            );
            assert_eq!(od_product_session_destroy_v1(id), 0);
            assert_eq!(od_product_session_destroy_v1(id), 3);
            let before = result_bytes(&q);
            assert_eq!(od_product_session_run_quantum_v1(id, 1, &mut q), 3);
            assert_eq!(result_bytes(&q), before);
            assert_eq!(
                od_product_session_create_v1(
                    &config,
                    firmware.as_ptr(),
                    firmware.len() as u64,
                    &mut media,
                    &mut id
                ),
                0
            );
            assert_eq!(od_product_session_request_stop_v1(id), 0);
            assert_eq!(od_product_session_run_quantum_v1(id, 1, &mut q), 0);
            assert_eq!((q.outcome, q.instructions_retired, q.virtual_ns), (2, 0, 0));
            assert_eq!(od_product_session_destroy_v1(id), 0);

            // CLI; MOV AL,1; MOV DX,0x1234; OUT DX,AL; HLT.
            // The unmapped port fails in the real board executor, not a test seam.
            let failing = image_with_code(&[0xfa, 0xb0, 1, 0x66, 0xba, 0x34, 0x12, 0xee, 0xf4]);
            assert_eq!(
                od_product_session_create_v1(
                    &config,
                    failing.as_ptr(),
                    failing.len() as u64,
                    &mut media,
                    &mut id
                ),
                0
            );
            let failed_id = id;
            for _ in 0..3 {
                assert_eq!(od_product_session_run_quantum_v1(id, 1, &mut q), 0);
                assert_eq!((q.outcome, q.instructions_retired), (1, 1));
            }
            q = ResultV1 {
                struct_size: 24,
                outcome: 0xaabbccdd,
                instructions_retired: 0x1122334455667788,
                virtual_ns: 0x8877665544332211,
            };
            let before = result_bytes(&q);
            assert_eq!(od_product_session_run_quantum_v1(id, 16, &mut q), 7);
            assert_eq!(result_bytes(&q), before);
            assert_eq!(od_product_session_run_quantum_v1(id, 16, &mut q), 8);
            assert_eq!(result_bytes(&q), before);
            assert_eq!(od_product_session_request_stop_v1(id), 0);
            assert_eq!(od_product_session_run_quantum_v1(id, 16, &mut q), 8);
            assert_eq!(result_bytes(&q), before);
            assert_eq!(od_product_session_destroy_v1(id), 0);
            assert_eq!(od_product_session_run_quantum_v1(failed_id, 16, &mut q), 3);
            assert_eq!(result_bytes(&q), before);
            assert_eq!(od_product_session_request_stop_v1(failed_id), 3);
            assert_eq!(od_product_session_destroy_v1(failed_id), 3);
            assert_eq!(
                od_product_session_create_v1(
                    &config,
                    firmware.as_ptr(),
                    firmware.len() as u64,
                    &mut media,
                    &mut id
                ),
                0
            );
            assert_ne!(id, failed_id);
            assert_eq!(od_product_session_run_quantum_v1(id, 1, &mut q), 0);
            assert_eq!((q.outcome, q.instructions_retired), (1, 1));
            assert_eq!(od_product_session_destroy_v1(id), 0);

            let mut gate = RunGate::install();
            assert_eq!(
                od_product_session_create_v1(
                    &config,
                    firmware.as_ptr(),
                    firmware.len() as u64,
                    &mut media,
                    &mut id
                ),
                0
            );
            let handle = std::thread::spawn(move || {
                let mut result = ResultV1 {
                    struct_size: 24,
                    outcome: 0,
                    instructions_retired: 0,
                    virtual_ns: 0,
                };
                let status = od_product_session_run_quantum_v1(id, 1, &mut result);
                (status, result)
            });
            gate.wait();
            assert_eq!(od_product_session_request_stop_v1(id), 0);
            let before = result_bytes(&q);
            assert_eq!(od_product_session_run_quantum_v1(id, 1, &mut q), 4);
            assert_eq!(result_bytes(&q), before);
            assert_eq!(od_product_session_destroy_v1(id), 4);
            gate.release();
            let (status, result) = handle.join().unwrap();
            assert_eq!(status, 0);
            assert_eq!(
                (
                    result.outcome,
                    result.instructions_retired,
                    result.virtual_ns
                ),
                (2, 0, 0)
            );
            assert_eq!(od_product_session_run_quantum_v1(id, 1, &mut q), 0);
            assert_eq!((q.outcome, q.instructions_retired, q.virtual_ns), (2, 0, 0));
            assert_eq!(gate.count.load(Ordering::SeqCst), 1);
            assert_eq!(od_product_session_destroy_v1(id), 0);
            // Pause the real executor on its third stop poll, after CLI and NOP.
            let mut gate = RunGate::install_poll();
            let firmware = image_with_code(&[0xfa, 0x90, 0xf4]);
            assert_eq!(
                od_product_session_create_v1(
                    &config,
                    firmware.as_ptr(),
                    firmware.len() as u64,
                    &mut media,
                    &mut id
                ),
                0
            );
            let handle = std::thread::spawn(move || {
                let mut result = ResultV1 {
                    struct_size: 24,
                    outcome: 0,
                    instructions_retired: 0,
                    virtual_ns: 0,
                };
                let status = od_product_session_run_quantum_v1(id, 16, &mut result);
                (status, result)
            });
            gate.wait();
            assert_eq!(od_product_session_request_stop_v1(id), 0);
            let before = result_bytes(&q);
            assert_eq!(od_product_session_run_quantum_v1(id, 16, &mut q), 4);
            assert_eq!(result_bytes(&q), before);
            assert_eq!(od_product_session_destroy_v1(id), 4);
            gate.release();
            let (status, result) = handle.join().unwrap();
            assert_eq!(status, 0);
            assert_eq!(
                (
                    result.outcome,
                    result.instructions_retired,
                    result.virtual_ns
                ),
                (2, 2, 2)
            );
            assert_eq!(od_product_session_run_quantum_v1(id, 16, &mut q), 0);
            assert_eq!((q.outcome, q.instructions_retired, q.virtual_ns), (2, 0, 2));
            assert_eq!(gate.count.load(Ordering::SeqCst), 1);
            assert_eq!(od_product_session_destroy_v1(id), 0);
            let old_id = id;
            assert_eq!(
                od_product_session_create_v1(
                    &config,
                    firmware.as_ptr(),
                    firmware.len() as u64,
                    &mut media,
                    &mut id
                ),
                0
            );
            assert_ne!(id, old_id);
            assert_eq!(od_product_session_destroy_v1(id), 0);
            let mut bad = config;
            bad.reserved0 = 1;
            id = 99;
            media = 77;
            assert_eq!(
                od_product_session_create_v1(
                    &bad,
                    firmware.as_ptr(),
                    firmware.len() as u64,
                    &mut media,
                    &mut id
                ),
                1
            );
            assert_eq!((media, id), (77, 0));
            id = 99;
            assert_eq!(
                od_product_session_create_v1(
                    &config,
                    firmware.as_ptr(),
                    firmware.len() as u64,
                    &raw mut id,
                    &raw mut id
                ),
                1
            );
            assert_eq!(id, 99);
            media = 0;
            let invalid = vec![0; firmware.len()];
            assert_eq!(
                od_product_session_create_v1(
                    &config,
                    invalid.as_ptr(),
                    invalid.len() as u64,
                    &mut media,
                    &mut id
                ),
                6
            );
            assert_eq!((media, id), (0, 0));
        }
    }
    #[test]
    fn pointer_ranges_and_config_refusals_preserve_slots() {
        let config = Config {
            struct_size: 40,
            flags: 0,
            profile: 1,
            vcpu_count: 1,
            ram_bytes: 128 * 1024 * 1024,
            rtc_base_unix_seconds: 0,
            reserved0: 0,
        };
        let firmware = image();
        let mut media = 42u64;
        let mut output = 77u64;
        unsafe {
            let c = &config as *const Config;
            let f = firmware.as_ptr();
            let m = &raw mut media;
            let o = &raw mut output;
            for (c, f, len, m, o) in [
                (std::ptr::null(), f, 4194304, m, o),
                (c, std::ptr::null(), 4194304, m, o),
                (c, f, 4194304, std::ptr::null_mut(), o),
                (c, f, 4194304, m, std::ptr::null_mut()),
                ((c as usize + 1) as *const Config, f, 4194304, m, o),
                (c, f, 4194304, (m as usize + 1) as *mut u64, o),
                (c, f, 4194304, m, (o as usize + 1) as *mut u64),
                (c, (usize::MAX - 4) as *const u8, 4194304, m, o),
                (c, f, u64::MAX, m, o),
                (c, c.cast(), 4194304, m, o),
                (c, f, 4194304, c.cast_mut().cast(), o),
                (c, f, 4194304, m, c.cast_mut().cast()),
                (c, f, 4194304, f.cast_mut().cast(), o),
                (c, f, 4194304, m, f.cast_mut().cast()),
                (c, f, 4194304, m, m),
            ] {
                assert_eq!(od_product_session_create_v1(c, f, len, m, o), 1);
                assert_eq!((media, output), (42, 77));
            }
            output = 77;
            assert_eq!(
                od_product_session_create_v1(c, c.cast(), 0, m, &mut output),
                1
            );
            assert_eq!((media, output), (42, 0));
            let configs = [
                Config {
                    struct_size: 41,
                    ..config
                },
                Config { flags: 1, ..config },
                Config {
                    profile: 2,
                    ..config
                },
                Config {
                    vcpu_count: 2,
                    ..config
                },
                Config {
                    ram_bytes: 128 * 1024 * 1024 - 1,
                    ..config
                },
                Config {
                    ram_bytes: 0xF_F400_0000 + 2 * 1024 * 1024,
                    ..config
                },
                Config {
                    ram_bytes: 128 * 1024 * 1024 + 1,
                    ..config
                },
                Config {
                    rtc_base_unix_seconds: 253402300800,
                    ..config
                },
                Config {
                    reserved0: 1,
                    ..config
                },
            ];
            for bad in configs {
                output = 77;
                assert_eq!(
                    od_product_session_create_v1(&bad, f, 4194304, m, &mut output),
                    1
                );
                assert_eq!((media, output), (42, 0));
            }
        }
    }
}
