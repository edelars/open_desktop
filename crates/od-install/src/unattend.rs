//! `Autounattend.xml` for the unattended Windows 11 installation: a port of
//! `tools/build/make_windows_unattend.py` (S8-22), which remains the reference.
//! That script documents the sources and the accepted decisions for every
//! setting; this module repeats only what it needs. For the parameters the
//! Python generator has, the bytes are identical (`tests/unattend_golden.rs`).
//!
//! The file is built by a streaming writer straight into one buffer whose size
//! is computed before the first byte is written, so that the buffer never
//! moves and the password is copied nowhere else; the result wipes itself on
//! drop, and [`AnswerFileSource`] lends its bytes to the media writer without
//! a copy.

use crate::plan::INSTALL_TARGET_DISK_ID;
use crate::secret::{Password, wipe};
use od_storage::io::{BackendError, StorageBackend, StorageCapabilities};
use sha2::{Digest, Sha256};
use std::fmt;

const UNATTEND_NS: &str = "urn:schemas-microsoft-com:unattend";
const WCM_NS: &str = "http://schemas.microsoft.com/WMIConfig/2002/State";
const PUBLIC_KEY_TOKEN: &str = "31bf3856ad364e35";
const LOCALE: &str = "en-US";
const INPUT_LOCALE: &str = "0409:00000409";
/// The Windows partition is always the third: EFI, MSR, Windows (`od8prep.cmd`).
const WINDOWS_PARTITION_ID: u32 = 3;
/// The volume label of the payload disk (`payload.rs`); the guest scripts use it too.
pub(crate) const PAYLOAD_LABEL: &str = "OD8PAYLOAD";
/// The directory of the payload disk.
pub(crate) const PAYLOAD_DIR: &str = "OD8";
pub(crate) const FIRSTLOGON_SCRIPT: &str = "firstlogon.ps1";
const PAYLOAD_WAIT_SECONDS: u32 = 120;
/// Accounts Windows already has; a local user of one of these names (in any
/// letter case) is refused.
const RESERVED_USERS: [&str; 4] = [
    "Administrator",
    "Guest",
    "DefaultAccount",
    "WDAGUtilityAccount",
];
/// `LogonCount` of the permanent logon: a reserve of logons if the command
/// that removes `AutoLogonCount` does not run.
const PERMANENT_LOGON_COUNT: &str = "999";
/// Longest `image_path` is not limited by the answer file; buffer sizing
/// accounts for its escaping (at most 5 bytes per byte).
const XML_FIXED_BYTES: usize = 8192;

/// How often the account logs on by itself.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub enum Autologon {
    /// `LogonCount=999` (the schema requires the element when `AutoLogon` is
    /// used), and the first command removes `AutoLogonCount` and sets
    /// `AutoAdminLogon=1` (it does not check the result and never stops the
    /// command: the payload script runs in any case): with no count every
    /// start logs on. The product default while the
    /// guest has no input. That Windows 11 then logs on without limit has not
    /// been observed yet (check in S8-24 with a second boot: a desktop frame
    /// without the logon screen, `AutoAdminLogon=1` and no `AutoLogonCount` in
    /// the offline SOFTWARE hive). `DefaultPassword` and `DefaultUserName` are
    /// not written: the credentials stay as Setup stored them.
    #[default]
    Permanent,
    /// `LogonCount=1`, and the first command resets `AutoLogonCount` to 0 (the
    /// workaround of the Microsoft reference for exactly one logon). This is
    /// what the S8-24 verification pipeline has always used.
    Once,
}

/// Whether `firstlogon.ps1` registers the `OD8Boot` scheduled task, which runs
/// the payload disk's script as SYSTEM on every start and powers the guest
/// off (the verification pipeline's `launch-boot`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub enum BootTask {
    /// The script registers `OD8Boot` (what S8-24 has always done).
    Register,
    /// The script is started with `-NoBootTask`: no task, so a payload volume
    /// can never make the installed system run a script or shut down
    /// (ADR-0034, ISSUE-807). The product default.
    #[default]
    None,
}

/// Whether Setup may start BitLocker device encryption.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub enum DeviceEncryption {
    /// `PreventDeviceEncryption=true` (decision S8-05).
    #[default]
    Prevent,
    /// Emit nothing.
    Allow,
}

/// An edition selection key (`UserData/ProductKey`). Not shown by `Debug`.
pub struct ProductKey(String);

impl ProductKey {
    /// Five groups of five uppercase ASCII letters or digits.
    pub fn new(text: &str) -> Result<Self, UnattendError> {
        let groups: Vec<&str> = text.split('-').collect();
        let valid = groups.len() == 5
            && groups.iter().all(|group| {
                group.len() == 5
                    && group
                        .bytes()
                        .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
            });
        if valid {
            Ok(Self(text.to_owned()))
        } else {
            Err(UnattendError::ProductKey)
        }
    }
}

impl Drop for ProductKey {
    fn drop(&mut self) {
        let mut bytes = std::mem::take(&mut self.0).into_bytes();
        wipe(&mut bytes);
    }
}

impl fmt::Debug for ProductKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ProductKey(..)")
    }
}

/// Everything the answer file depends on. The defaults of [`AnswerFileParams::new`]
/// are those of the Python generator, except `disk_id` (the target's place in
/// the installation topology, not 0), `autologon` and `boot_task` (the product's
/// choices). `Autologon::Once` with `BootTask::Register` is what the Python
/// generator writes.
pub struct AnswerFileParams {
    pub password: Password,
    /// 1 to 20 characters: letters, digits, `_` and `-`. Local administrator.
    pub user: String,
    /// Setup's `DiskID` of the target disk (by controller order), 0 to 31.
    /// [`AnswerFileParams::new`] gives [`INSTALL_TARGET_DISK_ID`].
    pub disk_id: u32,
    /// Size of the target disk as `diskpart` rounds it, 1 to 1023 GiB.
    pub disk_size_gib: u32,
    /// `/IMAGE/INDEX` of the edition in the install image, 1 to 99.
    pub image_index: u32,
    /// `InstallFrom/Path`; only for diagnostics (unconfirmed for SWM sets).
    pub image_path: Option<String>,
    pub device_encryption: DeviceEncryption,
    pub product_key: Option<ProductKey>,
    /// `OSImage/Compact=false` (uncompressed installation) when `true`.
    pub compact_os_disabled: bool,
    pub autologon: Autologon,
    pub boot_task: BootTask,
}

impl AnswerFileParams {
    pub fn new(password: Password) -> Self {
        Self {
            password,
            user: "od8".to_owned(),
            disk_id: INSTALL_TARGET_DISK_ID,
            disk_size_gib: 64,
            image_index: 6,
            image_path: None,
            device_encryption: DeviceEncryption::Prevent,
            product_key: None,
            compact_os_disabled: false,
            autologon: Autologon::Permanent,
            boot_task: BootTask::None,
        }
    }

    fn validate(&self) -> Result<(), UnattendError> {
        if self.disk_id > 31 {
            return Err(UnattendError::DiskId);
        }
        if !(1..=1023).contains(&self.disk_size_gib) {
            return Err(UnattendError::DiskSize);
        }
        if !(1..=99).contains(&self.image_index) {
            return Err(UnattendError::ImageIndex);
        }
        validate_user(&self.user)?;
        if let Some(path) = &self.image_path
            && (path.is_empty() || path.contains(['"', '\n']))
        {
            return Err(UnattendError::ImagePath);
        }
        Ok(())
    }
}

/// The rules of the local administrator's name (shared by the unattended and
/// the manual answer file).
fn validate_user(user: &str) -> Result<(), UnattendError> {
    if user.is_empty()
        || user.len() > 20
        || !user
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return Err(UnattendError::User);
    }
    if RESERVED_USERS
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(user))
    {
        return Err(UnattendError::UserReserved);
    }
    Ok(())
}

/// Why the answer file could not be generated. No variant carries the password.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnattendError {
    ProductKey,
    DiskId,
    DiskSize,
    ImageIndex,
    User,
    /// A name Windows already uses (`Administrator`, `Guest`, ...).
    UserReserved,
    ImagePath,
}

impl fmt::Display for UnattendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ProductKey => {
                "product key must be five groups of five uppercase ASCII letters or digits"
            }
            Self::DiskId => "disk id must be in 0..31",
            Self::DiskSize => {
                "disk size must be in 1..1023 GiB (diskpart prints larger disks in TB)"
            }
            Self::ImageIndex => "image index must be in 1..99",
            Self::User => "user must be 1..20 ASCII letters, digits, _ or -",
            Self::UserReserved => {
                "user must not be Administrator, Guest, DefaultAccount or WDAGUtilityAccount"
            }
            Self::ImagePath => "image path must be a non-empty path without quotes or line breaks",
        })
    }
}

impl std::error::Error for UnattendError {}

/// The generated `Autounattend.xml`. It holds the password, so it has no
/// `Debug` and wipes its buffer on drop.
pub struct AnswerFile(Vec<u8>);

impl AnswerFile {
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn sha256_hex(&self) -> String {
        crate::hex(Sha256::digest(&self.0))
    }
}

impl AnswerFile {
    /// The bytes as a read-only storage object, for placing the file on the
    /// installation medium without a copy: wrap it in a
    /// `CheckedStorage` and give `source_offset: 0, length: as_bytes().len()`,
    /// or push [`as_bytes`](Self::as_bytes) into a
    /// `CompositeSource` with `push_slice`.
    pub fn as_source(&self) -> AnswerFileSource<'_> {
        AnswerFileSource(self)
    }
}

/// A borrowed [`AnswerFile`] as an `od-storage` backend (read-only).
pub struct AnswerFileSource<'a>(&'a AnswerFile);

impl StorageBackend for AnswerFileSource<'_> {
    fn capabilities(&self) -> StorageCapabilities {
        StorageCapabilities::read_only(self.0.0.len() as u64)
    }

    fn size(&self) -> Result<u64, BackendError> {
        Ok(self.0.0.len() as u64)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, BackendError> {
        let Some(rest) = usize::try_from(offset)
            .ok()
            .and_then(|start| self.0.0.get(start..))
        else {
            return Ok(0);
        };
        let count = rest.len().min(buf.len());
        buf[..count].copy_from_slice(&rest[..count]);
        Ok(count)
    }

    fn write_at(&mut self, _offset: u64, _buf: &[u8]) -> Result<usize, BackendError> {
        Err(BackendError::Unsupported)
    }
}

impl Drop for AnswerFile {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// Generates the answer file. Deterministic: the same parameters give the same bytes.
pub fn build_answer_file(params: &AnswerFileParams) -> Result<AnswerFile, UnattendError> {
    params.validate()?;
    let mut xml = Xml::with_capacity(xml_capacity(params));
    let capacity = xml.out.capacity();
    xml.out
        .extend_from_slice(b"<?xml version='1.0' encoding='utf-8'?>\n");
    xml.open("unattend", &[("xmlns", UNATTEND_NS), ("xmlns:wcm", WCM_NS)]);
    windows_pe_pass(&mut xml, params);
    specialize_pass(&mut xml, params);
    oobe_pass(&mut xml, params);
    xml.close("unattend");
    // A moved buffer would leave the password in freed memory: a real check,
    // not a debug one.
    assert_eq!(
        xml.out.capacity(),
        capacity,
        "the buffer must not move while the password is in it"
    );
    Ok(AnswerFile(xml.out))
}

/// An upper bound of the answer file's size, so that the buffer is never
/// reallocated while the password is in it (a reallocation would free the old
/// buffer, password included, without wiping it). The password is written twice
/// and an escaped character takes at most 5 bytes (`&amp;`; any other
/// character is at most 4 as UTF-8 or `&lt;`).
pub(crate) fn xml_capacity(params: &AnswerFileParams) -> usize {
    let password = params.password.char_count() * 5 * 2;
    let image_path = params.image_path.as_ref().map_or(0, |path| path.len() * 5);
    XML_FIXED_BYTES + password + image_path
}

fn component(xml: &mut Xml, name: &str) {
    xml.open(
        "component",
        &[
            ("name", name),
            ("processorArchitecture", "amd64"),
            ("publicKeyToken", PUBLIC_KEY_TOKEN),
            ("language", "neutral"),
            ("versionScope", "nonSxS"),
        ],
    );
}

fn international(xml: &mut Xml, winpe: bool) {
    if winpe {
        xml.open("SetupUILanguage", &[]);
        xml.leaf("UILanguage", LOCALE);
        xml.close("SetupUILanguage");
    }
    xml.leaf("InputLocale", INPUT_LOCALE);
    xml.leaf("SystemLocale", LOCALE);
    xml.leaf("UILanguage", LOCALE);
    xml.leaf("UserLocale", LOCALE);
}

/// Finds `sources\od8prep.cmd` on the installation medium and hands it the profile.
fn size_check_command(disk_id: u32, disk_size_gib: u32) -> String {
    let letters = ('C'..='Z').map(String::from).collect::<Vec<_>>().join(" ");
    format!(
        "cmd /d /v:on /c \"set n=0&set h=\\sources\\od8prep.cmd&\
         for %i in ({letters}) do @if exist %i:!h! (set /a n+=1&set p=%i:)&\
         if !n!==1 (call !p!!h! {disk_id} {disk_size_gib}) else \
         (for /l %z in (0,0,1) do @wpeutil shutdown)\""
    )
}

/// The first command of the permanent logon: removes `AutoLogonCount` (no
/// count means no limit) and sets `AutoAdminLogon=1`. It never ends the command
/// early: whatever the registry says, the payload script still runs and writes
/// its markers (a failed removal must not leave an installation that waits
/// for markers forever). No `reg.exe`: its `delete` fails on a missing value
/// and would stop the script.
const KEEP_AUTOLOGON: &str = "$k='HKLM:\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon';\
     Remove-ItemProperty -LiteralPath $k -Name AutoLogonCount -ErrorAction SilentlyContinue;\
     Set-ItemProperty -LiteralPath $k -Name AutoAdminLogon -Value '1' -Type String;";

/// Waits for the payload volume and runs `script` from it; in `Once` mode the
/// command first resets `AutoLogonCount` to 0, in `Permanent` mode it first
/// removes it ([`KEEP_AUTOLOGON`]).
fn payload_launch_command(autologon: Autologon, boot_task: BootTask) -> String {
    let mut finder = String::new();
    match autologon {
        Autologon::Once => finder.push_str(
            "& reg.exe add 'HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon' \
             /v AutoLogonCount /t REG_DWORD /d 0 /f;\
             if($LASTEXITCODE -ne 0){exit $LASTEXITCODE};",
        ),
        Autologon::Permanent => finder.push_str(KEEP_AUTOLOGON),
    }
    finder.push_str("$v=$null;for($i=0;$i -lt ");
    finder.push_str(&(PAYLOAD_WAIT_SECONDS / 2).to_string());
    finder.push_str(" -and -not $v;$i++){$v=Get-Volume -FileSystemLabel '");
    finder.push_str(PAYLOAD_LABEL);
    finder.push_str(
        "' -ErrorAction SilentlyContinue|Where-Object DriveLetter|Select-Object -First 1;\
         if(-not $v){Start-Sleep -Seconds 2}};\
         if(-not $v){exit 2};\
         & powershell.exe -NoProfile -ExecutionPolicy Bypass -File ('{0}:\\",
    );
    finder.push_str(PAYLOAD_DIR);
    finder.push('\\');
    finder.push_str(FIRSTLOGON_SCRIPT);
    finder.push_str("' -f $v.DriveLetter)");
    if boot_task == BootTask::None {
        finder.push_str(" -NoBootTask");
    }
    finder.push_str(";exit $LASTEXITCODE");
    format!("powershell.exe -NoProfile -ExecutionPolicy Bypass -Command \"{finder}\"")
}

fn windows_pe_pass(xml: &mut Xml, params: &AnswerFileParams) {
    xml.open("settings", &[("pass", "windowsPE")]);

    component(xml, "Microsoft-Windows-International-Core-WinPE");
    international(xml, true);
    xml.close("component");

    component(xml, "Microsoft-Windows-Setup");
    xml.open("RunSynchronous", &[]);
    xml.open("RunSynchronousCommand", &[("wcm:action", "add")]);
    xml.leaf("Order", "1");
    xml.leaf(
        "Path",
        &size_check_command(params.disk_id, params.disk_size_gib),
    );
    xml.leaf("Description", "Guard and partition the installation disk");
    xml.close("RunSynchronousCommand");
    xml.close("RunSynchronous");

    xml.open("ImageInstall", &[]);
    xml.open("OSImage", &[]);
    if params.compact_os_disabled {
        xml.leaf("Compact", "false");
    }
    xml.open("InstallFrom", &[]);
    if let Some(path) = &params.image_path {
        xml.leaf("Path", path);
    }
    xml.open("MetaData", &[("wcm:action", "add")]);
    xml.leaf("Key", "/IMAGE/INDEX");
    xml.leaf("Value", &params.image_index.to_string());
    xml.close("MetaData");
    xml.close("InstallFrom");
    xml.open("InstallTo", &[]);
    xml.leaf("DiskID", &params.disk_id.to_string());
    xml.leaf("PartitionID", &WINDOWS_PARTITION_ID.to_string());
    xml.close("InstallTo");
    xml.leaf("InstallToAvailablePartition", "false");
    xml.leaf("WillShowUI", "OnError");
    xml.close("OSImage");
    xml.close("ImageInstall");

    xml.open("UserData", &[]);
    xml.leaf("AcceptEula", "true");
    if let Some(key) = &params.product_key {
        xml.open("ProductKey", &[]);
        xml.leaf("Key", &key.0);
        xml.leaf("WillShowUI", "Never");
        xml.close("ProductKey");
    }
    xml.close("UserData");
    xml.close("component");

    xml.close("settings");
}

fn specialize_pass(xml: &mut Xml, params: &AnswerFileParams) {
    if params.device_encryption == DeviceEncryption::Prevent {
        prevent_device_encryption(xml);
    }
}

/// The `specialize` pass with `PreventDeviceEncryption=true` (decision S8-05).
fn prevent_device_encryption(xml: &mut Xml) {
    xml.open("settings", &[("pass", "specialize")]);
    component(xml, "Microsoft-Windows-SecureStartup-FilterDriver");
    xml.leaf("PreventDeviceEncryption", "true");
    xml.close("component");
    xml.close("settings");
}

/// The `windowsPE` pass of the manual answer file: one setting that is the
/// documented default (`OptIn` false: no installation statistics are sent), valid in
/// `windowsPE` only, and asks the user nothing.
fn windows_pe_anchor(xml: &mut Xml) {
    xml.open("settings", &[("pass", "windowsPE")]);
    component(xml, "Microsoft-Windows-Setup");
    xml.open("Diagnostics", &[]);
    xml.leaf("OptIn", "false");
    xml.close("Diagnostics");
    xml.close("component");
    xml.close("settings");
}

/// `UserAccounts/LocalAccounts`: the one local administrator. The account
/// block of the unattended file and of the manual variant V2.
fn user_accounts(xml: &mut Xml, user: &str, password: &str) {
    xml.open("UserAccounts", &[]);
    xml.open("LocalAccounts", &[]);
    xml.open("LocalAccount", &[("wcm:action", "add")]);
    xml.open("Password", &[]);
    xml.leaf("Value", password);
    xml.leaf("PlainText", "true");
    xml.close("Password");
    xml.leaf("Name", user);
    xml.leaf("Group", "Administrators");
    xml.leaf("DisplayName", user);
    xml.close("LocalAccount");
    xml.close("LocalAccounts");
    xml.close("UserAccounts");
}

fn oobe_pass(xml: &mut Xml, params: &AnswerFileParams) {
    let password = params.password.expose();
    xml.open("settings", &[("pass", "oobeSystem")]);

    component(xml, "Microsoft-Windows-International-Core");
    international(xml, false);
    xml.close("component");

    component(xml, "Microsoft-Windows-Shell-Setup");
    xml.open("AutoLogon", &[]);
    xml.open("Password", &[]);
    xml.leaf("Value", password);
    xml.leaf("PlainText", "true");
    xml.close("Password");
    xml.leaf("Enabled", "true");
    xml.leaf(
        "LogonCount",
        match params.autologon {
            Autologon::Once => "1",
            Autologon::Permanent => PERMANENT_LOGON_COUNT,
        },
    );
    xml.leaf("Username", &params.user);
    xml.close("AutoLogon");

    user_accounts(xml, &params.user, password);

    xml.open("OOBE", &[]);
    xml.leaf("HideEULAPage", "true");
    xml.leaf("HideOnlineAccountScreens", "true");
    xml.leaf("HideWirelessSetupInOOBE", "true");
    xml.leaf("ProtectYourPC", "3");
    xml.close("OOBE");

    xml.open("FirstLogonCommands", &[]);
    xml.open("SynchronousCommand", &[("wcm:action", "add")]);
    xml.leaf("Order", "1");
    xml.leaf(
        "CommandLine",
        &payload_launch_command(params.autologon, params.boot_task),
    );
    xml.leaf(
        "Description",
        match params.autologon {
            Autologon::Once => "Limit AutoLogon and run firstlogon.ps1",
            Autologon::Permanent => "Keep AutoLogon and run firstlogon.ps1",
        },
    );
    xml.close("SynchronousCommand");
    xml.close("FirstLogonCommands");
    xml.close("component");

    xml.close("settings");
}

/// What the `oobeSystem` pass of the manual answer file contains (the
/// variants V0, V1 and V2 of ADR-0034). The user passes Setup and OOBE
/// themselves; the file only keeps device encryption off and, depending on the
/// variant, skips what OOBE would ask without a network.
pub enum OobeVariant {
    /// V0: no `oobeSystem` block.
    V0,
    /// V1: `HideOnlineAccountScreens` and `HideWirelessSetupInOOBE`, no account.
    V1,
    /// V2: a local administrator from the wizard (same rules for the name and
    /// the password as the unattended file) plus `HideEULAPage`,
    /// `HideOnlineAccountScreens` and `HideWirelessSetupInOOBE`: only the
    /// account step of OOBE is skipped.
    V2 { user: String, password: Password },
}

impl OobeVariant {
    /// The variant `od-install` uses when the wizard gives no account (V0 and V1
    /// look the same on the wire; which of them is better is decided by the
    /// probe X1 on real Windows, ADR-0034).
    pub const NO_ACCOUNT: Self = Self::V1;

    fn validate(&self) -> Result<(), UnattendError> {
        match self {
            Self::V2 { user, .. } => validate_user(user),
            Self::V0 | Self::V1 => Ok(()),
        }
    }
}

/// Options of [`build_manual_answer_file`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ManualAnswerOptions {
    /// Add the `windowsPE` **anchor**: a minimal pass with the one neutral
    /// setting `Microsoft-Windows-Setup` / `Diagnostics` / `OptIn` = `false`
    /// (the documented default, so it takes no step from the user and changes
    /// nothing). Why: Windows Setup looks for an answer file on a medium by
    /// name, and (per Microsoft's search order, **not verified on Windows**) it
    /// takes from the root of the medium and from `\Sources` only a file that
    /// has settings for the pass that is running (`windowsPE` and
    /// `offlineServicing`); a file with only `specialize` and `oobeSystem` may be
    /// ignored on a fixed NVMe medium, and then Setup would copy nothing to
    /// `Windows\Panther\unattend.xml` and the later passes would never see
    /// it. The anchor is a **working hypothesis** (probe X1 of the input plan
    /// checks it by looking for `Windows\Panther\unattend.xml` on the target
    /// offline). `true` by default.
    pub windows_pe_anchor: bool,
}

impl Default for ManualAnswerOptions {
    fn default() -> Self {
        Self {
            windows_pe_anchor: true,
        }
    }
}

/// The answer file of a manual installation: the `windowsPE` anchor (see
/// [`ManualAnswerOptions::windows_pe_anchor`], on by default), the `specialize`
/// pass with `PreventDeviceEncryption`, plus the `oobeSystem` pass of the
/// variant. No `ImageInstall`, `DiskConfiguration`, `AutoLogon`,
/// `FirstLogonCommands`, language or `UserData`: the user chooses language,
/// edition, disk and the privacy answers in Setup and OOBE. The file lies where
/// the automatic one does ([`crate::guest_scripts::ANSWER_FILE_MEDIA_PATHS`]:
/// the root and `sources/`). Deterministic like [`build_answer_file`], with the
/// same fixed buffer and the same wiping. **Not verified on Windows.**
pub fn build_manual_answer_file(
    variant: &OobeVariant,
    options: &ManualAnswerOptions,
) -> Result<AnswerFile, UnattendError> {
    variant.validate()?;
    let capacity = match variant {
        // The password is written once and an escaped character takes at most 5 bytes.
        OobeVariant::V2 { password, .. } => XML_FIXED_BYTES + password.char_count() * 5,
        OobeVariant::V0 | OobeVariant::V1 => XML_FIXED_BYTES,
    };
    let mut xml = Xml::with_capacity(capacity);
    let reserved = xml.out.capacity();
    xml.out
        .extend_from_slice(b"<?xml version='1.0' encoding='utf-8'?>\n");
    xml.open("unattend", &[("xmlns", UNATTEND_NS), ("xmlns:wcm", WCM_NS)]);
    if options.windows_pe_anchor {
        windows_pe_anchor(&mut xml);
    }
    prevent_device_encryption(&mut xml);
    match variant {
        OobeVariant::V0 => {}
        OobeVariant::V1 | OobeVariant::V2 { .. } => {
            xml.open("settings", &[("pass", "oobeSystem")]);
            component(&mut xml, "Microsoft-Windows-Shell-Setup");
            if let OobeVariant::V2 { user, password } = variant {
                user_accounts(&mut xml, user, password.expose());
            }
            xml.open("OOBE", &[]);
            if matches!(variant, OobeVariant::V2 { .. }) {
                xml.leaf("HideEULAPage", "true");
            }
            xml.leaf("HideOnlineAccountScreens", "true");
            xml.leaf("HideWirelessSetupInOOBE", "true");
            xml.close("OOBE");
            xml.close("component");
            xml.close("settings");
        }
    }
    xml.close("unattend");
    assert_eq!(
        xml.out.capacity(),
        reserved,
        "the buffer must not move while the password is in it"
    );
    Ok(AnswerFile(xml.out))
}

/// Streaming writer with the layout of `ElementTree.indent(space="  ")`:
/// an element with children opens and closes on its own lines, an element
/// with text stays on one line.
struct Xml {
    out: Vec<u8>,
    depth: usize,
}

impl Xml {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            out: Vec::with_capacity(capacity),
            depth: 0,
        }
    }

    fn indent(&mut self) {
        for _ in 0..self.depth {
            self.out.extend_from_slice(b"  ");
        }
    }

    fn open(&mut self, name: &str, attributes: &[(&str, &str)]) {
        self.indent();
        self.out.push(b'<');
        self.out.extend_from_slice(name.as_bytes());
        for (key, value) in attributes {
            self.out.push(b' ');
            self.out.extend_from_slice(key.as_bytes());
            self.out.extend_from_slice(b"=\"");
            escape(&mut self.out, value, true);
            self.out.push(b'"');
        }
        self.out.extend_from_slice(b">\n");
        self.depth += 1;
    }

    fn close(&mut self, name: &str) {
        self.depth -= 1;
        self.indent();
        self.out.extend_from_slice(b"</");
        self.out.extend_from_slice(name.as_bytes());
        self.out.extend_from_slice(b">\n");
    }

    fn leaf(&mut self, name: &str, text: &str) {
        self.indent();
        self.out.push(b'<');
        self.out.extend_from_slice(name.as_bytes());
        self.out.push(b'>');
        escape(&mut self.out, text, false);
        self.out.extend_from_slice(b"</");
        self.out.extend_from_slice(name.as_bytes());
        self.out.extend_from_slice(b">\n");
    }
}

/// The escapes of `ElementTree`: `& < >` in text, additionally `"` and the
/// whitespace controls in attribute values.
fn escape(out: &mut Vec<u8>, text: &str, attribute: bool) {
    let mut buffer = [0; 4];
    for ch in text.chars() {
        let replacement: &[u8] = match ch {
            '&' => b"&amp;",
            '<' => b"&lt;",
            '>' => b"&gt;",
            '"' if attribute => b"&quot;",
            '\r' if attribute => b"&#13;",
            '\n' if attribute => b"&#10;",
            '\t' if attribute => b"&#09;",
            _ => ch.encode_utf8(&mut buffer).as_bytes(),
        };
        out.extend_from_slice(replacement);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_buffer_bound_holds_for_the_worst_escaping() {
        // Every character of the password is `&` (5 bytes escaped, twice), the
        // path too, and the product key and a long user are present.
        let mut params = AnswerFileParams::new(
            Password::new("&".repeat(crate::secret::MAX_PASSWORD_CHARS)).unwrap(),
        );
        params.image_path = Some("&".repeat(2000));
        params.user = "a".repeat(20);
        params.product_key = Some(ProductKey::new("AAAAA-BBBBB-CCCCC-DDDDD-EEEEE").unwrap());
        params.autologon = Autologon::Once;
        params.boot_task = BootTask::Register;
        let answer = build_answer_file(&params).unwrap();
        assert!(answer.as_bytes().len() <= xml_capacity(&params));
        // The password is there twice, escaped (and so is the path: 2000 / 127 more times).
        let text = std::str::from_utf8(answer.as_bytes()).unwrap();
        assert_eq!(text.matches(&"&amp;".repeat(127)).count(), 2 + 2000 / 127);
        // The fixed part of the file is well below its allowance.
        let plain = AnswerFileParams::new(Password::new("x".to_owned()).unwrap());
        let plain_len = build_answer_file(&plain).unwrap().as_bytes().len();
        assert!(plain_len + 2048 < XML_FIXED_BYTES, "{plain_len}");
    }

    #[test]
    fn the_answer_file_is_a_storage_source_without_a_copy() {
        let params = AnswerFileParams::new(Password::new("secret".to_owned()).unwrap());
        let answer = build_answer_file(&params).unwrap();
        let source = answer.as_source();
        assert_eq!(source.size(), Ok(answer.as_bytes().len() as u64));
        assert!(!source.capabilities().writable);
        let mut all = vec![0; answer.as_bytes().len()];
        assert_eq!(source.read_at(0, &mut all), Ok(all.len()));
        assert_eq!(all, answer.as_bytes());
        let mut tail = [0; 8];
        assert_eq!(source.read_at(all.len() as u64 - 3, &mut tail), Ok(3));
        assert_eq!(source.read_at(all.len() as u64, &mut tail), Ok(0));
        assert_eq!(source.read_at(u64::MAX, &mut tail), Ok(0));
    }
}
