#Requires -Version 5.1
<#
Offline install-once deployment. This script has not been executed in Windows;
installation, signing, and production acceptance require separate validation.
A failed installation may leave partial state for an administrator to inspect.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidateNotNullOrEmpty()]
    [string] $AgentExe,
    [Parameter(Mandatory = $true)]
    [ValidateNotNullOrEmpty()]
    [string] $BridgeExe
)

if ($PSVersionTable.PSEdition -ne 'Desktop' -or $PSVersionTable.PSVersion.Major -ne 5 -or
    $PSVersionTable.PSVersion.Minor -ne 1) {
    throw 'This installer requires Windows PowerShell Desktop 5.1.'
}
if (-not [Environment]::Is64BitOperatingSystem -or -not [Environment]::Is64BitProcess) {
    throw 'This installer requires 64-bit Windows and 64-bit PowerShell.'
}

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run this script from an elevated administrator session.'
}

Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;
public static class OpenDesktopInstallerNative {
    [StructLayout(LayoutKind.Sequential)]
    struct SecurityAttributes { public int Length; public IntPtr Descriptor; public int Inherit; }
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool CreateDirectoryW(string path, ref SecurityAttributes attributes);
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    public static extern SafeFileHandle CreateFileW(string path, uint access, uint share, IntPtr security,
        uint disposition, uint flags, IntPtr template);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool GetFileInformationByHandle(SafeFileHandle handle, out FileInfo info);
    [StructLayout(LayoutKind.Sequential)]
    struct FileInfo { public uint Attributes; public System.Runtime.InteropServices.ComTypes.FILETIME Creation, Access, Write;
        public uint Volume, SizeHigh, SizeLow, Links, IndexHigh, IndexLow; }
    public static void LockDirectory(string path, System.Collections.Generic.List<SafeFileHandle> handles) {
        var h = CreateFileW(path, 0x00020080, 3, IntPtr.Zero, 3, 0x02200000, IntPtr.Zero);
        if (h.IsInvalid) throw new Win32Exception(Marshal.GetLastWin32Error(), "Cannot open directory: " + path);
        FileInfo info;
        if (!GetFileInformationByHandle(h, out info)) { var e = Marshal.GetLastWin32Error(); h.Dispose(); throw new Win32Exception(e); }
        if ((info.Attributes & 0x10) == 0 || (info.Attributes & 0x400) != 0) {
            h.Dispose(); throw new InvalidOperationException("Not an ordinary directory: " + path);
        }
        handles.Add(h);
    }
    public static void CreateDirectory(string path, byte[] descriptor) {
        IntPtr p = Marshal.AllocHGlobal(descriptor.Length);
        try {
            Marshal.Copy(descriptor, 0, p, descriptor.Length);
            var a = new SecurityAttributes { Length = Marshal.SizeOf(typeof(SecurityAttributes)), Descriptor = p };
            if (!CreateDirectoryW(path, ref a)) throw new Win32Exception(Marshal.GetLastWin32Error(), "Cannot create new directory: " + path);
        } finally { Marshal.FreeHGlobal(p); }
    }
}
'@

function Lock-And-CheckAncestors([string] $Path, [bool] $InboxPath) {
    if ($Path -notmatch '^[A-Za-z]:\\[^/]*$' -or $Path.EndsWith('\')) {
        throw "Expected a local absolute directory path: $Path"
    }
    $parts = $Path.Substring(3).Split('\')
    $prefix = $Path.Substring(0, 3)
    $all = @($prefix)
    foreach ($part in $parts) {
        if ($part -eq '' -or $part -eq '.' -or $part -eq '..' -or $part.Contains(':')) { throw "Invalid path: $Path" }
        $prefix = Join-Path $prefix $part
        $all += $prefix
    }
    foreach ($dir in $all) {
        [OpenDesktopInstallerNative]::LockDirectory($dir, $script:handles)
        $acl = Get-Acl -LiteralPath $dir
        $owner = (New-Object Security.Principal.NTAccount($acl.Owner)).Translate([Security.Principal.SecurityIdentifier]).Value
        $trusted = @('S-1-5-18', 'S-1-5-32-544')
        # TrustedInstaller may manage the OS-owned Program Files path only.
        if (-not $InboxPath) { $trusted += 'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464' }
        if ($owner -notin $trusted) { throw "Untrusted owner on $dir" }
        foreach ($ace in $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
            if (($ace.PropagationFlags -band [Security.AccessControl.PropagationFlags]::InheritOnly) -ne 0) { continue }
            if ($ace.AccessControlType -ne [Security.AccessControl.AccessControlType]::Allow) { throw "Unsupported ACE on $dir" }
            if ($ace.IdentityReference.Value -in $trusted) { continue }
            # Complement of FILE_GENERIC_READ | FILE_GENERIC_EXECUTE |
            # FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY, as in Win32Inbox.
            $disallowedAncestorRights = [uint32]4293787472 # 0xFFEDFF50
            $mask = [uint32]$ace.FileSystemRights
            if (($mask -band $disallowedAncestorRights) -ne 0) { throw "Unsafe access on $dir" }
        }
    }
}

function New-ProtectedDirectory([string] $Path, [bool] $UserRead) {
    $sddl = 'O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)'
    if ($UserRead) { $sddl += '(A;OICI;0x1200a9;;;BU)' }
    $descriptor = New-Object Security.AccessControl.RawSecurityDescriptor($sddl)
    $bytes = New-Object byte[] $descriptor.BinaryLength
    $descriptor.GetBinaryForm($bytes, 0)
    # CreateDirectory fails if anything already occupies the name; the protected
    # descriptor is applied atomically, before another process can open it.
    [OpenDesktopInstallerNative]::CreateDirectory($Path, $bytes)
    [OpenDesktopInstallerNative]::LockDirectory($Path, $script:handles)
}

function Invoke-Sc([string[]] $Arguments) {
    & "$env:SystemRoot\System32\sc.exe" @Arguments
    if ($LASTEXITCODE -ne 0) { throw "sc.exe failed ($LASTEXITCODE): $($Arguments[0])" }
}

$script:handles = New-Object 'System.Collections.Generic.List[Microsoft.Win32.SafeHandles.SafeFileHandle]'
try {
    $source = (Resolve-Path -LiteralPath $AgentExe).ProviderPath
    if (-not [IO.File]::Exists($source) -or [IO.Path]::GetExtension($source) -ine '.exe') { throw 'AgentExe must be an existing EXE file.' }
    $bridgeSource = (Resolve-Path -LiteralPath $BridgeExe).ProviderPath
    if (-not [IO.File]::Exists($bridgeSource) -or [IO.Path]::GetExtension($bridgeSource) -ine '.exe') { throw 'BridgeExe must be an existing EXE file.' }
    if ($source -ieq $bridgeSource) { throw 'AgentExe and BridgeExe must be different files.' }
    $data = [Environment]::GetFolderPath([Environment+SpecialFolder]::CommonApplicationData)
    $programs = [Environment]::GetFolderPath([Environment+SpecialFolder]::ProgramFiles)
    Lock-And-CheckAncestors $data $true
    Lock-And-CheckAncestors $programs $false
    $dataRoot = Join-Path $data 'OpenDesktop'
    $inbox = Join-Path $dataRoot 'AgentInbox'
    $binaryRoot = Join-Path $programs 'OpenDesktop'
    $binaryDir = Join-Path $binaryRoot 'Agent'
    $binary = Join-Path $binaryDir 'OpenDesktopGuestAgent.exe'
    $bridgeBinary = Join-Path $binaryDir 'OpenDesktopClipboardBridge.exe'
    $bridgeCommand = '"' + $bridgeBinary + '"'
    if ($bridgeCommand.Length -gt 260) { throw 'Clipboard bridge Run command must be at most 260 characters.' }
    $sourceKey = 'SYSTEM\CurrentControlSet\Services\EventLog\Application\OpenDesktopGuestAgent'
    $servicesKey = 'SYSTEM\CurrentControlSet\Services\OpenDesktopGuestAgent'
    $runKeyPath = 'Software\Microsoft\Windows\CurrentVersion\Run'
    $runValueName = 'OpenDesktopClipboardBridge'
    foreach ($name in @($dataRoot, $binaryRoot)) {
        if (Test-Path -LiteralPath $name) { throw "Install-once path already exists: $name" }
    }
    foreach ($key in @($sourceKey, $servicesKey)) {
        $existing = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey($key)
        if ($null -ne $existing) { $existing.Dispose(); throw "Install-once registry key already exists: $key" }
    }
    $machine64 = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64)
    try {
        $runKey = $machine64.OpenSubKey($runKeyPath, $true)
        if ($null -eq $runKey) { throw 'Could not open the 64-bit machine Run key.' }
        try {
            if ($runKey.GetValueNames() -icontains $runValueName) { throw "Install-once Run value already exists: $runValueName" }
        } finally { $runKey.Dispose() }
    } finally { $machine64.Dispose() }
    New-ProtectedDirectory $dataRoot $true
    New-ProtectedDirectory $inbox $true
    New-ProtectedDirectory $binaryRoot $true
    New-ProtectedDirectory $binaryDir $true
    # Create a fresh file inheriting the protected destination ACL; CopyFile can
    # carry the source security descriptor into the installed directory.
    $inputFile = [IO.File]::Open($source, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
    try {
        $outputFile = [IO.File]::Open($binary, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
        try { $inputFile.CopyTo($outputFile) } finally { $outputFile.Dispose() }
    } finally { $inputFile.Dispose() }
    $inputFile = [IO.File]::Open($bridgeSource, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
    try {
        $outputFile = [IO.File]::Open($bridgeBinary, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
        try { $inputFile.CopyTo($outputFile) } finally { $outputFile.Dispose() }
    } finally { $inputFile.Dispose() }
    # Create disabled: no automatic or manual start before configuration completes.
    $quotedBinary = '\"' + $binary + '\"'
    Invoke-Sc @('create', 'OpenDesktopGuestAgent', 'type=', 'own', 'start=', 'disabled', 'obj=', 'LocalSystem', 'binPath=', $quotedBinary)
    Invoke-Sc @('sidtype', 'OpenDesktopGuestAgent', 'unrestricted')
    Invoke-Sc @('privs', 'OpenDesktopGuestAgent', 'SeChangeNotifyPrivilege/SeSystemtimePrivilege/SeShutdownPrivilege')
    $eventKey = [Microsoft.Win32.Registry]::LocalMachine.CreateSubKey($sourceKey)
    if ($null -eq $eventKey) { throw 'Could not create the Application Event Log source.' }
    try {
        $eventKey.SetValue('EventMessageFile', $binary, [Microsoft.Win32.RegistryValueKind]::ExpandString)
        $eventKey.SetValue('TypesSupported', 5, [Microsoft.Win32.RegistryValueKind]::DWord)
    } finally { $eventKey.Dispose() }
    $machine64 = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64)
    try {
        $runKey = $machine64.OpenSubKey($runKeyPath, $true)
        if ($null -eq $runKey) { throw 'Could not open the 64-bit machine Run key.' }
        try {
            if ($runKey.GetValueNames() -icontains $runValueName) { throw "Install-once Run value already exists: $runValueName" }
            $runKey.SetValue($runValueName, $bridgeCommand, [Microsoft.Win32.RegistryValueKind]::String)
        } finally { $runKey.Dispose() }
    } finally { $machine64.Dispose() }
    Invoke-Sc @('config', 'OpenDesktopGuestAgent', 'start=', 'auto')
    Invoke-Sc @('start', 'OpenDesktopGuestAgent')
    Write-Host 'OpenDesktopGuestAgent installed and start requested.'
} finally {
    foreach ($handle in $script:handles) { $handle.Dispose() }
}
