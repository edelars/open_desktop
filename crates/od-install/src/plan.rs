//! Launch plans: which disks the board gets, in which order, and the
//! `od-runner boot-firmware` argv for them. A pure function of paths and
//! options; nothing is started, opened or checked on disk here (see
//! `limits.rs` for that).
//!
//! The argv are exactly those of `tests/compat/windows_install.py`
//! (`launch_install` and `launch_boot`); `tests/launch_plan.rs` compares them
//! with argv captured from those functions.

use crate::bundle::BundleLayout;
use crate::limits::DiskRole;
use std::fmt;
use std::path::{Path, PathBuf};

/// The default Windows board size; Setup requires at least two CPUs (ISSUE-782).
pub const DEFAULT_VCPUS: u32 = 2;
pub const DEFAULT_RAM_MIB: u32 = 4096;
/// The most `--reset-restarts` this crate passes, and the default (a Windows
/// installation resets the guest several times).
pub const MAX_RESET_RESTARTS: u32 = 32;
pub const DEFAULT_RESET_RESTARTS: u32 = MAX_RESET_RESTARTS;
const FRAMEBUFFER_EVERY_SECONDS: &str = "10";
const FRAMEBUFFER_MAX_BYTES: u64 = 256 * 1024 * 1024;
const DEFAULT_FRAMEBUFFER_MAX_FILES: u32 = 16;

/// The disks of an installation in NVMe controller order, which is the order
/// of `diskpart` and of Setup's `DiskID`.
pub const INSTALL_DISK_ORDER: [DiskRole; 3] =
    [DiskRole::InstallMedia, DiskRole::Target, DiskRole::Payload];

/// The disks of a manual installation: [medium (read-only unless
/// `install_media_write`), target]. There is
/// no payload disk and no `od8prep.cmd`, so the three-disk rules of
/// [`INSTALL_DISK_ORDER`] do not apply; the target is still the second NVMe.
pub const MANUAL_INSTALL_DISK_ORDER: [DiskRole; 2] = [DiskRole::InstallMedia, DiskRole::Target];

/// Setup's `DiskID` of the target disk: its place in [`INSTALL_DISK_ORDER`]
/// (1 in the S8-22/S8-24 runs; 0 would be the installation medium).
pub const INSTALL_TARGET_DISK_ID: u32 = target_position();

const fn target_position() -> u32 {
    let mut index = 0;
    while index < INSTALL_DISK_ORDER.len() {
        if matches!(INSTALL_DISK_ORDER[index], DiskRole::Target) {
            return index as u32;
        }
        index += 1;
    }
    panic!("the installation topology has no target disk")
}

/// What the board is built for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Topology {
    /// Three NVMe: [installation medium (read-only unless `install_media_write`), target, payload] (S8-24).
    Install,
    /// Two NVMe: [installation medium (read-only unless `install_media_write`), target], the user runs Setup
    /// in the window (manual mode). xHCI and the input channel are always on.
    ManualInstall,
    /// Two NVMe: [payload, target], as the S8-24 `launch-boot` does.
    Installed,
    /// One to four NVMe: the target followed by up to three data disks. This is the installed
    /// system of the product (it deletes the payload disk after installation), but it is
    /// not verified (ISSUE-782): a start without the payload disk has not been
    /// shown to boot Windows. [`Topology::Installed`] stays for the
    /// verification pipeline.
    InstalledTargetOnly,
}

/// How far the topology is known to work.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TopologyStatus {
    /// The shape the S8-24 pipeline uses.
    Pipeline,
    /// Not verified; the string names the issue that records it.
    Unverified(&'static str),
}

impl Topology {
    pub fn status(self) -> TopologyStatus {
        match self {
            Self::Install | Self::Installed => TopologyStatus::Pipeline,
            // Never run on Windows: the xHCI model has not carried Windows
            // yet (ISSUE-808).
            Self::ManualInstall => TopologyStatus::Unverified("ISSUE-808"),
            Self::InstalledTargetOnly => TopologyStatus::Unverified("ISSUE-782"),
        }
    }
}

/// One NVMe controller of the board, in controller order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlannedDisk {
    pub role: DiskRole,
    pub path: PathBuf,
    pub read_only: bool,
}

/// The files of an installation launch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallPaths {
    pub media: PathBuf,
    pub target: PathBuf,
    pub payload: PathBuf,
    pub nvram_in: PathBuf,
}

/// The files of a manual installation launch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ManualInstallPaths {
    pub media: PathBuf,
    pub target: PathBuf,
    pub nvram_in: PathBuf,
    /// The TPM state saved by an earlier run of the same installation (a
    /// resumed `installing`); `None` on the first run.
    pub tpm_state_in: Option<PathBuf>,
}

/// The files of a launch of an installed system.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BootPaths {
    /// The payload disk to attach first; `None` starts with the target and optional data disks
    /// ([`Topology::InstalledTargetOnly`]).
    pub payload: Option<PathBuf>,
    pub target: PathBuf,
    pub data_disks: Vec<PathBuf>,
    pub nvram_in: PathBuf,
    pub tpm_state_in: PathBuf,
}

impl BundleLayout {
    /// The manual installation of a bundle: `install/media.raw`,
    /// `disks/system.raw`, `firmware/nvram.bin`, and `tpm/state.bin` when it
    /// exists already (a resumed installation).
    pub fn manual_install_paths(&self, tpm_state_exists: bool) -> ManualInstallPaths {
        ManualInstallPaths {
            media: self.install_media(),
            target: self.system_disk(),
            nvram_in: self.nvram(),
            tpm_state_in: tpm_state_exists.then(|| self.tpm_state()),
        }
    }

    /// The installation of a bundle: `install/media.raw`, `disks/system.raw`,
    /// `install/payload.raw`, `firmware/nvram.bin`.
    pub fn install_paths(&self) -> InstallPaths {
        InstallPaths {
            media: self.install_media(),
            target: self.system_disk(),
            payload: self.install_payload(),
            nvram_in: self.nvram(),
        }
    }

    /// The installed system of the product: the target alone
    /// ([`Topology::InstalledTargetOnly`], not verified, ISSUE-782).
    pub fn product_boot_paths(&self) -> BootPaths {
        self.boot_paths(None)
    }

    /// An installed bundle, with or without a payload disk.
    pub fn boot_paths(&self, payload: Option<PathBuf>) -> BootPaths {
        BootPaths {
            payload,
            target: self.system_disk(),
            data_disks: Vec::new(),
            nvram_in: self.nvram(),
            tpm_state_in: self.tpm_state(),
        }
    }
}

/// Where the runner writes what a launch produces.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RunFiles {
    pub com1: PathBuf,
    pub nvram_out: PathBuf,
    /// `None` on an installation that does not keep the TPM state.
    pub tpm_state_out: Option<PathBuf>,
    pub phase_log: PathBuf,
    pub stop_snapshot: PathBuf,
    pub framebuffer: PathBuf,
    /// Periodic frame dumps (`--framebuffer-dir`, with `--framebuffer-every`
    /// and the `--framebuffer-max-*` limits); `None` writes none (the bundle).
    pub framebuffer_dir: Option<PathBuf>,
}

impl RunFiles {
    /// The names the S8-24 pipeline uses inside one launch directory.
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            com1: dir.join("com1.txt"),
            nvram_out: dir.join("nvram-final.bin"),
            tpm_state_out: Some(dir.join("tpm-final.bin")),
            phase_log: dir.join("phase.jsonl"),
            stop_snapshot: dir.join("stop.json"),
            framebuffer: dir.join("framebuffer.bin"),
            framebuffer_dir: Some(dir.join("frames")),
        }
    }

    /// The product's files in a bundle: the runner's own names in `logs/`
    /// (`com1.txt`, `phase.jsonl`, `stop.json`, `framebuffer.bin`), no frame
    /// directory, and NVRAM and TPM state exported over the bundle's own
    /// files (`firmware/nvram.bin` is both `--nvram-in` and `--nvram-out`,
    /// `tpm/state.bin` the TPM state).
    pub fn in_bundle(layout: &BundleLayout) -> Self {
        Self {
            com1: layout.com1_log(),
            nvram_out: layout.nvram(),
            tpm_state_out: Some(layout.tpm_state()),
            phase_log: layout.phase_log(),
            stop_snapshot: layout.stop_snapshot(),
            framebuffer: layout.framebuffer(),
            framebuffer_dir: None,
        }
    }
}

/// Canonical local unicast address used by the Windows NAT route.
pub fn parse_nat_mac(value: &str) -> Option<[u8; 6]> {
    if value.len() != 12
        || !value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return None;
    }
    let mut mac = [0; 6];
    for (index, byte) in mac.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16).ok()?;
    }
    valid_nat_mac(mac).then_some(mac)
}
fn valid_nat_mac(mac: [u8; 6]) -> bool {
    mac[0] == 0x02 && mac != [0x02, 0x4f, 0x44, 0, 0, 2]
}

/// A private additional disk's single-component name.
pub fn valid_data_disk_name(name: &str) -> bool {
    let Some(slug) = name
        .strip_prefix("data-")
        .and_then(|s| s.strip_suffix(".raw"))
    else {
        return false;
    };
    (1..=64).contains(&slug.len())
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Knobs of a launch. [`LaunchOptions::new`] gives the defaults of the pipeline.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LaunchOptions {
    /// Instruction budget of one boot (`--budget`); `None` is no limit and
    /// gives `--budget unlimited` (the runner's own spelling: the report then
    /// says `"budget": "unlimited"`). `Some(0)` is refused.
    pub budget: Option<u64>,
    /// Number of Windows virtual CPUs (`--vcpus`); product launch plans allow 2 or 4.
    pub vcpus: u32,
    /// Optional local MAC for the NAT device.
    pub nat_mac: Option<[u8; 6]>,
    /// `--reset-restarts`: how many guest resets one run survives. **For the
    /// installation modes** (it ends the run of a guest that resets forever;
    /// at most [`MAX_RESET_RESTARTS`]; required there, [`PlanError::RestartLimitRequired`]).
    /// An installed system's guest restarts as often as it likes: for it use
    /// `None`, and **no flag is passed** (the contract is: no limit).
    /// `od-runner windows-install run` translates the missing flag itself: for
    /// an installed system it appends `--reset-restarts unlimited` (the word
    /// `boot-firmware` accepts for a run without a limit). The plan stays `None`
    /// and never writes that word.
    pub reset_restarts: Option<u32>,
    pub ram_mib: u32,
    /// The bounded native Compat32 diagnostic with statistics.
    pub turbo_compat32: bool,
    /// Opt-in NVMe target write cache during installation; installed product disks are cached independently.
    pub target_write_cache: bool,
    /// Wire the guest RAM into physical memory (`--lock-memory`): the host then neither swaps nor
    /// compresses it. On by default for the Windows machine; a host that cannot wire a range
    /// warns and runs unwired.
    pub lock_memory: bool,
    /// Let an installation write its bundle-private prepared medium (installation only).
    /// Defaults to read-only; the caller must establish that the path is private before enabling it.
    pub install_media_write: bool,
    /// `--framebuffer-max-files`.
    pub framebuffer_max_files: u32,
    /// `--xhci`: the USB controller with a keyboard and an absolute pointer.
    /// A manual installation and an installed system always have it (the plan
    /// sets it itself, with or without channel descriptors); the automatic
    /// installation must not ([`PlanError::UnattendedHasNoInput`]). Product
    /// launches use the parallel loop; the isolated display test uses the
    /// interleaved loop required by its lab profile.
    pub xhci: bool,
    /// `--input-fd N`: the inherited read end of the input channel
    /// (`protocols/control/EXECUTOR_CHANNELS_V1.md`); needs `xhci`. **Contract,
    /// not implemented in the runner yet** (slice I-3): leave `None` until it
    /// is. Never invented by this crate: it is only passed through when set.
    pub input_fd: Option<i32>,
    /// `--frame-shm-fd N`: the inherited frame shared memory (same contract and
    /// state as `input_fd`, slice I-4).
    pub frame_shm_fd: Option<i32>,
    /// `--second-frame-shm-fd N`: an independent inherited ODEF v1 frame
    /// shared memory descriptor for the lab PCI display profile.
    pub second_frame_shm_fd: Option<i32>,
    /// Isolated S10-22 PCI delivery profile: read-only package disk and pinned SHA-256.
    pub display_test_pci: Option<(PathBuf, String)>,
    /// Session USB storage control stream (never persisted).
    pub usb_storage_fd: Option<i32>,
}

impl LaunchOptions {
    pub fn new(budget: u64) -> Self {
        Self {
            budget: Some(budget),
            vcpus: DEFAULT_VCPUS,
            nat_mac: None,
            reset_restarts: Some(DEFAULT_RESET_RESTARTS),
            ram_mib: DEFAULT_RAM_MIB,
            turbo_compat32: false,
            target_write_cache: false,
            lock_memory: true,
            install_media_write: false,
            framebuffer_max_files: DEFAULT_FRAMEBUFFER_MAX_FILES,
            xhci: false,
            input_fd: None,
            frame_shm_fd: None,
            second_frame_shm_fd: None,
            display_test_pci: None,
            usb_storage_fd: None,
        }
    }
}

impl LaunchOptions {
    /// No instruction budget (see [`LaunchOptions::budget`]).
    pub fn unlimited() -> Self {
        Self {
            budget: None,
            ..Self::new(0)
        }
    }
}

/// The runner binary and the firmware image of the launch.
#[derive(Clone, Copy, Debug)]
pub struct Tools<'a> {
    pub runner: &'a Path,
    pub firmware: &'a Path,
}

#[derive(Debug, Eq, PartialEq)]
pub enum PlanError {
    ZeroBudget,
    ZeroRam,
    /// The Windows product launch accepts only the configured 2- or 4-vCPU profiles.
    InvalidVcpuCount(u32),
    InvalidNatMac,
    InvalidDataDisks,
    TooManyRestarts,
    /// The target write cache on a launch of an installed system.
    OptionNotForInstalled(&'static str),
    /// A disk path with a comma cannot be given to `--disk`.
    PathHasComma(PathBuf),
    NonUtf8Path(PathBuf),
    /// The runner is given absolute paths only (it may run elsewhere).
    RelativePath(PathBuf),
    /// An installed launch always exports the TPM state again, so it needs a path.
    MissingTpmStateOut,
    /// The automatic installation through VMHost gets no xHCI or channels
    /// (nobody types into it): an xHCI or channel option was set.
    UnattendedHasNoInput,
    /// An installation mode needs `reset_restarts`; it was `None`.
    RestartLimitRequired,
    /// `--input-fd` or `--frame-shm-fd` without `--xhci`.
    ChannelWithoutXhci,
    /// A channel descriptor below 3 (standard streams) or the same one twice.
    BadChannelFd(i32),
    /// The second frame channel requires the display PCI profile and both existing channels.
    SecondFrameRequiresDisplayChannels,
    /// The PCI delivery disk is supported only by an installed target-only launch.
    DisplayTestPciRequiresTargetOnly,
    /// The PCI delivery disk cannot name the writable system disk.
    DisplayTestDiskIsSystemDisk,
    /// The PCI delivery SHA-256 must contain exactly 64 hexadecimal characters.
    InvalidDisplayTestSha256,
    /// The selected option is incompatible with the PCI delivery profile.
    DisplayTestPciIncompatibleOption(&'static str),
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroBudget => f.write_str("budget must be positive"),
            Self::ZeroRam => f.write_str("memory must be positive"),
            Self::InvalidVcpuCount(count) => {
                write!(f, "vCPU count must be 2 or 4, got {count}")
            }
            Self::TooManyRestarts => {
                write!(f, "reset restarts must be at most {MAX_RESET_RESTARTS}")
            }
            Self::OptionNotForInstalled(option) => {
                write!(
                    f,
                    "{option} is not supported when starting an installed system"
                )
            }
            Self::PathHasComma(path) => {
                write!(f, "disk path {} contains a comma", path.display())
            }
            Self::InvalidNatMac => f.write_str("invalid NAT MAC"),
            Self::InvalidDataDisks => f.write_str("invalid additional disk list"),
            Self::NonUtf8Path(path) => write!(f, "path {} is not UTF-8", path.display()),
            Self::RelativePath(path) => write!(f, "path {} is not absolute", path.display()),
            Self::MissingTpmStateOut => {
                f.write_str("starting an installed system needs a TPM state output path")
            }
            Self::UnattendedHasNoInput => f.write_str(
                "the automatic installation takes no xHCI and no input or frame channel",
            ),
            Self::RestartLimitRequired => {
                f.write_str("an installation needs a restart limit (--reset-restarts)")
            }
            Self::ChannelWithoutXhci => f.write_str("input and frame descriptors need --xhci"),
            Self::BadChannelFd(fd) => write!(
                f,
                "channel descriptor {fd} is a standard stream or used twice"
            ),
            Self::SecondFrameRequiresDisplayChannels => f.write_str(
                "--second-frame-shm-fd requires --display-test-pci, --input-fd and --frame-shm-fd",
            ),
            Self::DisplayTestPciRequiresTargetOnly => {
                f.write_str("display-test PCI requires an installed target-only launch")
            }
            Self::DisplayTestDiskIsSystemDisk => {
                f.write_str("display-test disk must not be the writable system disk")
            }
            Self::InvalidDisplayTestSha256 => {
                f.write_str("display-test SHA-256 must be 64 hexadecimal characters")
            }
            Self::DisplayTestPciIncompatibleOption(option) => {
                write!(f, "{option} is not supported with display-test PCI")
            }
        }
    }
}

impl std::error::Error for PlanError {}

/// A launch: the board's disks and the command line that builds it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LaunchPlan {
    pub topology: Topology,
    pub disks: Vec<PlannedDisk>,
    /// `argv[0]` is the runner.
    pub argv: Vec<String>,
}

/// The automatic (`unattended`) installation: [media (read-only unless
/// `install_media_write`), target, payload], a fresh TPM. **No xHCI and no input channel** (nobody types into
/// it); `options.xhci` and all channel descriptors must be unset ([`PlanError::UnattendedHasNoInput`]) and a restart limit is required.
pub fn plan_install(
    tools: Tools<'_>,
    paths: &InstallPaths,
    files: &RunFiles,
    options: &LaunchOptions,
) -> Result<LaunchPlan, PlanError> {
    if options.display_test_pci.is_some() {
        return Err(PlanError::DisplayTestPciRequiresTargetOnly);
    }
    if options.xhci
        || options.input_fd.is_some()
        || options.frame_shm_fd.is_some()
        || options.second_frame_shm_fd.is_some()
        || options.usb_storage_fd.is_some()
    {
        return Err(PlanError::UnattendedHasNoInput);
    }
    if options.reset_restarts.is_none() {
        return Err(PlanError::RestartLimitRequired);
    }
    let disks: Vec<PlannedDisk> = INSTALL_DISK_ORDER
        .into_iter()
        .filter_map(|role| match role {
            DiskRole::InstallMedia => Some((role, &paths.media, !options.install_media_write)),
            DiskRole::Target => Some((role, &paths.target, false)),
            DiskRole::Payload => Some((role, &paths.payload, false)),
            // Not a disk; `INSTALL_DISK_ORDER` never lists it.
            DiskRole::Nvram | DiskRole::Data => None,
        })
        .map(|(role, path, read_only)| PlannedDisk {
            role,
            path: path.clone(),
            read_only,
        })
        .collect();
    let mut argv = common_argv(
        tools,
        Topology::Install,
        files,
        options,
        &disks,
        &paths.nvram_in,
        None,
    )?;
    push_turbo(&mut argv, options);
    if options.target_write_cache {
        argv.push("--disk-write-cache".to_owned());
        argv.push(text(&paths.target)?);
    }
    finish_with_tpm_out(&mut argv, files)?;
    Ok(LaunchPlan {
        topology: Topology::Install,
        disks,
        argv,
    })
}

/// The manual installation: [media (read-only unless `install_media_write`), target], xHCI on, no payload
/// disk. The TPM state is always exported again (a manual installation is
/// resumed and ends as the installed system, which needs the state); a resumed
/// run reads the saved one back ([`ManualInstallPaths::tpm_state_in`]).
/// `options.xhci` is ignored: the plan always has it.
pub fn plan_manual_install(
    tools: Tools<'_>,
    paths: &ManualInstallPaths,
    files: &RunFiles,
    options: &LaunchOptions,
) -> Result<LaunchPlan, PlanError> {
    if options.second_frame_shm_fd.is_some() {
        return Err(PlanError::SecondFrameRequiresDisplayChannels);
    }
    if options.display_test_pci.is_some() {
        return Err(PlanError::DisplayTestPciRequiresTargetOnly);
    }
    if options.reset_restarts.is_none() {
        return Err(PlanError::RestartLimitRequired);
    }
    let disks: Vec<PlannedDisk> = MANUAL_INSTALL_DISK_ORDER
        .into_iter()
        .filter_map(|role| match role {
            DiskRole::InstallMedia => Some((role, &paths.media, !options.install_media_write)),
            DiskRole::Target => Some((role, &paths.target, false)),
            DiskRole::Payload | DiskRole::Nvram | DiskRole::Data => None,
        })
        .map(|(role, path, read_only)| PlannedDisk {
            role,
            path: path.clone(),
            read_only,
        })
        .collect();
    let options = LaunchOptions {
        xhci: true,
        ..options.clone()
    };
    let mut argv = common_argv(
        tools,
        Topology::ManualInstall,
        files,
        &options,
        &disks,
        &paths.nvram_in,
        paths.tpm_state_in.as_deref(),
    )?;
    if paths.tpm_state_in.is_none() {
        finish_with_tpm_out(&mut argv, files)?;
    }
    push_turbo(&mut argv, &options);
    if options.target_write_cache {
        argv.push("--disk-write-cache".to_owned());
        argv.push(text(&paths.target)?);
    }
    Ok(LaunchPlan {
        topology: Topology::ManualInstall,
        disks,
        argv,
    })
}

/// An installed system: [payload, target] when there is a payload disk
/// (`Topology::Installed`), the target and optional data disks otherwise
/// (`Topology::InstalledTargetOnly`, unverified), with the saved TPM state. Product disks all use
/// write cache by default; changing that policy requires an explicit decision by the owner.
pub fn plan_installed(
    tools: Tools<'_>,
    paths: &BootPaths,
    files: &RunFiles,
    options: &LaunchOptions,
) -> Result<LaunchPlan, PlanError> {
    let second_frame_shm_fd = options.second_frame_shm_fd;
    if second_frame_shm_fd.is_some() {
        if options.display_test_pci.is_none()
            || options.input_fd.is_none()
            || options.frame_shm_fd.is_none()
        {
            return Err(PlanError::SecondFrameRequiresDisplayChannels);
        }
    }
    if options.target_write_cache {
        return Err(PlanError::OptionNotForInstalled("--disk-write-cache"));
    }
    if options.install_media_write {
        return Err(PlanError::OptionNotForInstalled(
            "writable installation media",
        ));
    }
    if let Some((payload, sha256)) = &options.display_test_pci {
        if paths.payload.is_some()
            || !paths.data_disks.is_empty()
            || paths.target.file_name().and_then(|name| name.to_str()) != Some("system.raw")
        {
            return Err(PlanError::DisplayTestPciRequiresTargetOnly);
        }
        if options.turbo_compat32 {
            return Err(PlanError::DisplayTestPciIncompatibleOption(
                "--turbo-compat32",
            ));
        }
        if options.usb_storage_fd.is_some() {
            return Err(PlanError::DisplayTestPciIncompatibleOption(
                "--usb-storage-fd",
            ));
        }
        validate_display_test_disk(payload, sha256, &paths.target)?;
    }
    // An installed system always has the USB controller (a person uses it), with or without the
    // channel descriptors: the plan, not the caller, decides (`options.xhci` is ignored).
    let options = &LaunchOptions {
        xhci: true,
        ..options.clone()
    };
    let mut disks = Vec::new();
    if let Some(payload) = &paths.payload {
        disks.push(PlannedDisk {
            role: DiskRole::Payload,
            path: payload.clone(),
            read_only: false,
        });
    }
    disks.push(PlannedDisk {
        role: DiskRole::Target,
        path: paths.target.clone(),
        read_only: false,
    });
    if paths.data_disks.len() > 3
        || (!paths.data_disks.is_empty()
            && (paths.payload.is_some()
                || paths.target.file_name().and_then(|n| n.to_str()) != Some("system.raw")))
    {
        return Err(PlanError::InvalidDataDisks);
    }
    for (i, path) in paths.data_disks.iter().enumerate() {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|name| valid_data_disk_name(name));
        if name.is_none()
            || path.parent() != paths.target.parent()
            || paths.data_disks[..i].iter().any(|p| p == path)
        {
            return Err(PlanError::InvalidDataDisks);
        }
        disks.push(PlannedDisk {
            role: DiskRole::Data,
            path: path.clone(),
            read_only: false,
        });
    }
    let topology = if paths.payload.is_some() {
        Topology::Installed
    } else {
        Topology::InstalledTargetOnly
    };
    let mut argv = common_argv(
        tools,
        topology,
        files,
        options,
        &disks,
        &paths.nvram_in,
        Some(&paths.tpm_state_in),
    )?;
    push_turbo(&mut argv, options);
    if let Some((payload, sha256)) = &options.display_test_pci {
        argv.extend([
            "--display-test-pci".to_owned(),
            "--display-test-disk".to_owned(),
            text(payload)?,
            "--display-test-sha256".to_owned(),
            sha256.clone(),
        ]);
        disks.push(PlannedDisk {
            role: DiskRole::Payload,
            path: payload.clone(),
            read_only: true,
        });
    }
    if paths.payload.is_none() {
        // Product policy: every installed NVMe uses write cache. Only an explicit owner decision
        // may change this default; the payload-based verification topology remains unchanged.
        for disk in disks.iter().filter(|disk| !disk.read_only) {
            argv.push("--disk-write-cache".to_owned());
            argv.push(text(&disk.path)?);
        }
    }
    Ok(LaunchPlan {
        topology,
        disks,
        argv,
    })
}

fn validate_display_test_disk(
    payload: &Path,
    sha256: &str,
    system_disk: &Path,
) -> Result<(), PlanError> {
    let payload_text = text(payload)?;
    if payload_text.contains(',') {
        return Err(PlanError::PathHasComma(payload.to_owned()));
    }
    if payload == system_disk {
        return Err(PlanError::DisplayTestDiskIsSystemDisk);
    }
    if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(PlanError::InvalidDisplayTestSha256);
    }
    Ok(())
}

/// A path as argv text: absolute and UTF-8.
fn text(path: &Path) -> Result<String, PlanError> {
    if !path.is_absolute() {
        return Err(PlanError::RelativePath(path.to_owned()));
    }
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| PlanError::NonUtf8Path(path.to_owned()))
}

/// Everything up to the options that differ between the launches.
fn common_argv(
    tools: Tools<'_>,
    topology: Topology,
    files: &RunFiles,
    options: &LaunchOptions,
    disks: &[PlannedDisk],
    nvram_in: &Path,
    tpm_state_in: Option<&Path>,
) -> Result<Vec<String>, PlanError> {
    let budget = match options.budget {
        Some(0) => return Err(PlanError::ZeroBudget),
        Some(budget) => budget.to_string(),
        None => "unlimited".to_owned(),
    };
    if options.ram_mib == 0 {
        return Err(PlanError::ZeroRam);
    }
    if !matches!(options.vcpus, 2 | 4) {
        return Err(PlanError::InvalidVcpuCount(options.vcpus));
    }
    if options
        .reset_restarts
        .is_some_and(|limit| limit > MAX_RESET_RESTARTS)
    {
        return Err(PlanError::TooManyRestarts);
    }
    if options.nat_mac.is_some_and(|mac| !valid_nat_mac(mac)) {
        return Err(PlanError::InvalidNatMac);
    }
    let mut argv = vec![
        text(tools.runner)?,
        "boot-firmware".to_owned(),
        "--image".to_owned(),
        text(tools.firmware)?,
        "--com1-out".to_owned(),
        text(&files.com1)?,
        "--budget".to_owned(),
        budget,
        "--cpu-loop".to_owned(),
        "unified".to_owned(),
        "--guest".to_owned(),
        "windows".to_owned(),
        "--vcpus".to_owned(),
        options.vcpus.to_string(),
        "--ram-mib".to_owned(),
        options.ram_mib.to_string(),
        "--nvme-pci".to_owned(),
    ];
    if let Some(mac) = options.nat_mac {
        argv.push("--nat-mac".into());
        argv.push(mac.iter().map(|b| format!("{b:02x}")).collect());
    }
    if options.lock_memory {
        argv.push("--lock-memory".to_owned());
    }
    for disk in disks {
        if disk.path.to_string_lossy().contains(',') {
            return Err(PlanError::PathHasComma(disk.path.clone()));
        }
        argv.push(
            if disk.role == DiskRole::Data {
                "--data-disk"
            } else {
                "--disk"
            }
            .to_owned(),
        );
        let path = text(&disk.path)?;
        argv.push(if disk.read_only {
            format!("{path},ro")
        } else {
            path
        });
    }
    argv.push("--tpm".to_owned());
    argv.push("--nvram-in".to_owned());
    argv.push(text(nvram_in)?);
    argv.push("--nvram-out".to_owned());
    argv.push(text(&files.nvram_out)?);
    if let Some(tpm) = tpm_state_in {
        argv.push("--tpm-state-in".to_owned());
        argv.push(text(tpm)?);
        // The installed launch always exports the TPM state again.
        argv.push("--tpm-state-out".to_owned());
        argv.push(text(
            files
                .tpm_state_out
                .as_deref()
                .ok_or(PlanError::MissingTpmStateOut)?,
        )?);
    }
    let mut flags = Vec::new();
    if let Some(limit) = options.reset_restarts {
        flags.push(("--reset-restarts", limit.to_string()));
    }
    flags.extend([
        ("--phase-log", text(&files.phase_log)?),
        ("--stop-snapshot", text(&files.stop_snapshot)?),
        ("--framebuffer-out", text(&files.framebuffer)?),
    ]);
    // The runner takes the frame dumps' three options together or not at all.
    if let Some(directory) = &files.framebuffer_dir {
        flags.extend([
            ("--framebuffer-every", FRAMEBUFFER_EVERY_SECONDS.to_owned()),
            ("--framebuffer-dir", text(directory)?),
            (
                "--framebuffer-max-files",
                options.framebuffer_max_files.to_string(),
            ),
            ("--framebuffer-max-bytes", FRAMEBUFFER_MAX_BYTES.to_string()),
        ]);
    }
    for (flag, value) in flags {
        argv.push(flag.to_owned());
        argv.push(value);
    }
    push_xhci(&mut argv, options)?;
    push_execution_mode(&mut argv, topology, options);
    push_idle_pacing(&mut argv, topology);
    Ok(argv)
}

/// How the virtual clock goes while every vCPU of a launch sleeps.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IdlePacing {
    /// As fast as the host can (`--idle-pacing instant`, the default of the runner).
    Instant,
    /// In real time (`--idle-pacing realtime`): a person uses the machine.
    Realtime,
}

/// **The one place that decides the idle pacing**, next to [`execution_mode`]: a machine a person
/// uses (the manual installation and an installed system) waits in real time, so a key held for
/// 150 ms lasts 150 ms for the guest and an idle guest does not burn a core; the automatic
/// installation runs as fast as it can. `realtime` needs the runner's `--stop-on-sigterm` (an idle
/// wait has no other way out): the runner (`windows-install run`) always passes it.
pub fn idle_pacing(topology: Topology) -> IdlePacing {
    match topology {
        Topology::Install => IdlePacing::Instant,
        Topology::ManualInstall | Topology::Installed | Topology::InstalledTargetOnly => {
            IdlePacing::Realtime
        }
    }
}

fn push_idle_pacing(argv: &mut Vec<String>, topology: Topology) {
    if idle_pacing(topology) == IdlePacing::Realtime {
        argv.push("--idle-pacing".to_owned());
        argv.push("realtime".to_owned());
    }
}

/// How a launch executes the guest's vCPUs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExecutionMode {
    /// The parallel Windows loop (`--parallel`), one host thread per vCPU.
    Parallel,
}

/// **The one place that decides the ordinary execution mode** (decision of the
/// architect, ADR-0034, "Режим исполнения"): product launches run in the parallel
/// loop, which supports xHCI. The isolated display lab is an explicit exception
/// and uses the interleaved loop. The automatic installation has no xHCI and no
/// channels, the manual one has xHCI, `--input-fd` and `--frame-shm-fd`, and an
/// installed system has them as well; none of them is a reason for the
/// interleaved loop. The runner adds no check of its own on top.
pub fn execution_mode(topology: Topology) -> ExecutionMode {
    match topology {
        Topology::Install
        | Topology::ManualInstall
        | Topology::Installed
        | Topology::InstalledTargetOnly => ExecutionMode::Parallel,
    }
}

fn push_execution_mode(argv: &mut Vec<String>, topology: Topology, options: &LaunchOptions) {
    if options.display_test_pci.is_some() {
        argv.push("--no-turbo".to_owned());
    } else {
        match execution_mode(topology) {
            ExecutionMode::Parallel => argv.push("--parallel".to_owned()),
        }
    }
}

/// `--xhci` and the channel descriptors, with their combination rules.
fn push_xhci(argv: &mut Vec<String>, options: &LaunchOptions) -> Result<(), PlanError> {
    let channels = [
        options.input_fd,
        options.frame_shm_fd,
        options.second_frame_shm_fd,
        options.usb_storage_fd,
    ];
    if !options.xhci {
        return if channels.iter().any(Option::is_some) {
            Err(PlanError::ChannelWithoutXhci)
        } else {
            Ok(())
        };
    }
    for (index, fd) in channels.iter().enumerate() {
        if let Some(fd) = *fd
            && (fd < 3 || channels[..index].contains(&Some(fd)))
        {
            return Err(PlanError::BadChannelFd(fd));
        }
    }
    argv.push("--xhci".to_owned());
    if let Some(fd) = options.input_fd {
        argv.push("--input-fd".to_owned());
        argv.push(fd.to_string());
    }
    if let Some(fd) = options.frame_shm_fd {
        argv.push("--frame-shm-fd".to_owned());
        argv.push(fd.to_string());
    }
    if let Some(fd) = options.second_frame_shm_fd {
        argv.push("--second-frame-shm-fd".to_owned());
        argv.push(fd.to_string());
    }
    if let Some(fd) = options.usb_storage_fd {
        argv.push("--usb-storage-fd".to_owned());
        argv.push(fd.to_string());
    }
    Ok(())
}

fn push_turbo(argv: &mut Vec<String>, options: &LaunchOptions) {
    if options.turbo_compat32 {
        argv.push("--turbo-compat32".to_owned());
        argv.push("--turbo-stats".to_owned());
    }
}

/// The installation keeps the TPM state only when asked to.
fn finish_with_tpm_out(argv: &mut Vec<String>, files: &RunFiles) -> Result<(), PlanError> {
    if let Some(path) = &files.tpm_state_out {
        argv.push("--tpm-state-out".to_owned());
        argv.push(text(path)?);
    }
    Ok(())
}
