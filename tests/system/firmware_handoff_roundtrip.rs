use od_firmware::handoff::{HANDOFF_MINOR_MAX, Handoff};
use od_machine::{FirmwareBoardConfig, NvramConfig, NvramDevice, firmware_handoff_block};
use od_uefi_security::protected::{Flags, HEADER_BYTES, Image};

const HANDOFF_MINOR_NVRAM: u16 = 7;
const HANDOFF_MINOR_PROTECTED_NVRAM: u16 = 14;
const HANDOFF_MINOR_SECURE_BOOT: u16 = 15;
const HANDOFF_MINOR_SMP: u16 = 17;
const NVRAM_DEVICE_INDEX: usize = 4;
const DEVICE_ENTRY_BYTES: usize = 0x30;
const NVRAM_CAPABILITY_SECURE_BOOT: u64 = 1 << 0;

fn protected_snapshot(secure_boot_disabled: bool) -> Vec<u8> {
    let mut store = [0; HEADER_BYTES];
    Image::write_header(
        &mut store,
        Flags {
            secure_boot_disabled,
            vendor_keys_modified: false,
        },
    )
    .unwrap();
    NvramDevice::with_protected_store(&store)
        .unwrap()
        .nvram_snapshot()
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

#[test]
fn board_handoff_roundtrips_through_firmware_parser_for_cpu_and_nvram_profiles() {
    let protected_enabled = protected_snapshot(false);
    let protected_disabled = protected_snapshot(true);

    for vcpu_count in [1, 2] {
        for profile in 0..4 {
            let (name, nvram, expected_protected, expected_secure_boot) = match profile {
                0 => ("no NVRAM", None, false, false),
                1 => ("ordinary NVRAM", Some(NvramConfig::Empty), false, false),
                2 => (
                    "protected NVRAM with Secure Boot enabled",
                    Some(NvramConfig::Snapshot(protected_enabled.clone())),
                    true,
                    true,
                ),
                3 => (
                    "protected NVRAM with Secure Boot disabled",
                    Some(NvramConfig::Snapshot(protected_disabled.clone())),
                    true,
                    false,
                ),
                _ => unreachable!(),
            };
            let config = FirmwareBoardConfig {
                vcpu_count,
                nvram,
                ..FirmwareBoardConfig::default()
            };
            let bytes = firmware_handoff_block(&config).unwrap();
            let handoff = Handoff::parse_for_boot(&bytes, HANDOFF_MINOR_MAX)
                .unwrap_or_else(|error| panic!("{name}, vcpu_count={vcpu_count}: {error:?}"));

            let expected_minor = if vcpu_count > 1 {
                HANDOFF_MINOR_SMP
            } else {
                match profile {
                    0 => 0,
                    1 => HANDOFF_MINOR_NVRAM,
                    2 => HANDOFF_MINOR_SECURE_BOOT,
                    3 => HANDOFF_MINOR_PROTECTED_NVRAM,
                    _ => unreachable!(),
                }
            };
            assert_eq!(handoff.version_minor(), expected_minor, "{name}");
            assert_eq!(u32_at(&bytes, 0x1C), vcpu_count as u32, "{name}");
            assert_eq!(handoff.protected_nvram(), expected_protected, "{name}");
            assert_eq!(
                handoff.enforces_secure_boot(),
                expected_secure_boot,
                "{name}"
            );
            // The no-ROM serializer intentionally selects baseline v1.15 for protected
            // Secure Boot, so this path does not advertise optional PKCS#7 transport.
            assert!(!handoff.supports_pkcs7_verify(), "{name}");

            let device_offset = u32_at(&bytes, 0x3C) as usize;
            let nvram_at = device_offset + NVRAM_DEVICE_INDEX * DEVICE_ENTRY_BYTES;
            let expected_flags = if vcpu_count == 2 && profile == 2 {
                NVRAM_CAPABILITY_SECURE_BOOT
            } else {
                0
            };
            assert_eq!(u64_at(&bytes, nvram_at + 0x28), expected_flags, "{name}");
            assert_eq!(u16_at(&bytes, 0x0A), expected_minor, "{name}");
        }
    }
}
