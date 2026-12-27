param(
    [string]$PackageDirectory = $PSScriptRoot,
    [switch]$CheckAdapterOnly
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

function Fail([string]$Message) {
    [Console]::Error.WriteLine("install-display: $Message")
    exit 1
}

function Assert-DisplayAdapterPresent {
    $targetHardwareId = "PCI\VEN_4F44&DEV_0001&CC_038000"
    $targetInstanceIdPrefix = "PCI\VEN_4F44&DEV_0001&"
    try {
        $devices = @(Get-PnpDevice -PresentOnly -ErrorAction Stop)
        foreach ($device in $devices) {
            if ([string]::IsNullOrWhiteSpace([string]$device.InstanceId)) {
                throw "a present PnP device has no instance ID"
            }
            if (-not ([string]$device.InstanceId).StartsWith(
                    $targetInstanceIdPrefix,
                    [System.StringComparison]::OrdinalIgnoreCase)) {
                continue
            }

            $hardwareProperties = @(Get-PnpDeviceProperty `
                -InstanceId $device.InstanceId `
                -KeyName "DEVPKEY_Device_HardwareIds" `
                -ErrorAction Stop)
            foreach ($property in $hardwareProperties) {
                if ($property.KeyName -eq "DEVPKEY_Device_HardwareIds") {
                    foreach ($hardwareId in @($property.Data)) {
                        if ([string]::Equals(
                                [string]$hardwareId,
                                $targetHardwareId,
                                [System.StringComparison]::OrdinalIgnoreCase)) {
                            return $device
                        }
                    }
                }
            }
        }
    } catch {
        throw "could not verify currently present PnP devices: $($_.Exception.Message)"
    }

    throw "required display adapter hardware ID is not currently present: $targetHardwareId"
}

function Get-DisplayInstallOutcome {
    param(
        [int]$PnPUtilExitCode,
        [bool]$DevicePresent,
        [string]$DeviceStatus,
        [string]$ServiceName,
        [string]$DriverVersion,
        [string]$ExpectedDriverVersion,
        [int]$ProblemCode = -1
    )

    $packageAccepted = ($PnPUtilExitCode -eq 0 -or $PnPUtilExitCode -eq 3010)
    $restartRequired = ($PnPUtilExitCode -eq 3010)
    $driverActive = $packageAccepted -and $DevicePresent -and
        $DeviceStatus -eq "OK" -and $ServiceName -eq "oddisplay" -and
        -not [string]::IsNullOrWhiteSpace($ExpectedDriverVersion) -and
        $DriverVersion -eq $ExpectedDriverVersion -and
        $ProblemCode -eq 0
    return [pscustomobject]@{
        PackageAccepted = $packageAccepted
        RestartRequired = $restartRequired
        DriverActive = $driverActive
    }
}

if ($CheckAdapterOnly) {
    try {
        $null = Assert-DisplayAdapterPresent
        Write-Output "install-display: required display adapter hardware ID is present"
    }
    catch {
        throw "target display adapter presence check failed: $($_.Exception.Message)"
    }
    return
}

$package = [IO.Path]::GetFullPath($PackageDirectory)
$required = @("oddisplay.inf", "oddisplay.sys", "odresize.exe", "oddisplay.cer", "oddisplay.cat")
foreach ($name in $required) {
    $path = Join-Path $package $name
    if (-not (Test-Path -LiteralPath $path -PathType Leaf) -or
        ((Get-Item -LiteralPath $path).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        Fail "required package file missing or reparse point: $name"
    }
}
$infText = [IO.File]::ReadAllText((Join-Path $package "oddisplay.inf"))
$driverVersionMatch = [regex]::Match($infText, "(?im)^\s*DriverVer\s*=\s*[^,]+,\s*([0-9]+(?:\.[0-9]+){1,3})\s*$")
if (-not $driverVersionMatch.Success) { Fail "could not read DriverVer from oddisplay.inf" }
$expectedDriverVersion = $driverVersionMatch.Groups[1].Value

$expectedCert = New-Object System.Security.Cryptography.X509Certificates.X509Certificate2((Join-Path $package "oddisplay.cer"))
$pin = $expectedCert.Thumbprint.Replace(" ", "").ToUpperInvariant()
if ([string]::IsNullOrWhiteSpace($pin)) { Fail "certificate pin is empty" }
$selfSignature = Get-AuthenticodeSignature -LiteralPath $PSCommandPath
if ($selfSignature.Status -ne [System.Management.Automation.SignatureStatus]::Valid -or
    $null -eq $selfSignature.SignerCertificate -or
    $selfSignature.SignerCertificate.Thumbprint.Replace(" ", "").ToUpperInvariant() -ne $pin) {
    Fail "installer signature is not trusted and valid from the pinned certificate"
}

foreach ($name in @("oddisplay.sys", "odresize.exe", "oddisplay.cat")) {
    $signature = Get-AuthenticodeSignature -LiteralPath (Join-Path $package $name)
    if ($signature.Status -ne [System.Management.Automation.SignatureStatus]::Valid) {
        Fail "$name signature is not trusted and valid: $($signature.Status)"
    }
    if ($null -eq $signature.SignerCertificate -or
        $signature.SignerCertificate.Thumbprint.Replace(" ", "").ToUpperInvariant() -ne $pin) {
        Fail "$name signer does not match oddisplay.cer"
    }
}

$signTool = Get-Command "signtool.exe" -ErrorAction SilentlyContinue
if ($null -eq $signTool) { Fail "signtool.exe is required to check INF membership in the signed CAT" }
foreach ($name in @("oddisplay.inf", "oddisplay.sys")) {
    & $signTool.Source verify /pa /v /c (Join-Path $package "oddisplay.cat") (Join-Path $package $name)
    if ($LASTEXITCODE -ne 0) { Fail "CAT membership check failed for $name" }
}

try {
    $presentAdapter = Assert-DisplayAdapterPresent
} catch {
    Fail "target display adapter presence check failed: $($_.Exception.Message)"
}

$pnputil = Get-Command "pnputil.exe" -ErrorAction SilentlyContinue
if ($null -eq $pnputil) { Fail "pnputil.exe was not found" }
& $pnputil.Source /add-driver (Join-Path $package "oddisplay.inf") /install
$pnputilExitCode = $LASTEXITCODE
$outcome = Get-DisplayInstallOutcome `
    -PnPUtilExitCode $pnputilExitCode `
    -DevicePresent $false `
    -DeviceStatus "Unknown" `
    -ServiceName "" `
    -DriverVersion "" `
    -ExpectedDriverVersion $expectedDriverVersion `
    -ProblemCode -1
if (-not $outcome.PackageAccepted) { Fail "PnPUtil failed with exit code $pnputilExitCode" }
Write-Output "install-display: PnPUtil accepted the pinned, trusted driver package"
if ($outcome.RestartRequired) {
    Write-Output "install-display: Windows reported that a restart is required (exit code 3010)"
}

$devicePresent = $false
$deviceStatus = "Unknown"
$serviceName = "Unknown"
$driverVersion = "Unknown"
$problemCode = -1
try {
    $installedDevice = Get-PnpDevice -InstanceId $presentAdapter.InstanceId -PresentOnly -ErrorAction Stop
    if ($null -ne $installedDevice) {
        $devicePresent = $true
        $deviceStatus = [string]$installedDevice.Status
        $deviceProperties = @(Get-PnpDeviceProperty `
            -InstanceId $presentAdapter.InstanceId `
            -KeyName @("DEVPKEY_Device_Service", "DEVPKEY_Device_ProblemCode", "DEVPKEY_Device_DriverVersion") `
            -ErrorAction Stop)
        foreach ($property in $deviceProperties) {
            if ($property.KeyName -eq "DEVPKEY_Device_Service") {
                $serviceName = [string]$property.Data
            }
            elseif ($property.KeyName -eq "DEVPKEY_Device_DriverVersion") {
                $driverVersion = [string]$property.Data
            }
            elseif ($property.KeyName -eq "DEVPKEY_Device_ProblemCode") {
                if ($null -ne $property.Data) {
                    $problemCode = [int]$property.Data
                }
            }
        }
    }
} catch {
    $deviceStatus = "Unknown (query failed: $($_.Exception.Message))"
}
$outcome = Get-DisplayInstallOutcome `
    -PnPUtilExitCode $pnputilExitCode `
    -DevicePresent $devicePresent `
    -DeviceStatus $deviceStatus `
    -ServiceName $serviceName `
    -DriverVersion $driverVersion `
    -ExpectedDriverVersion $expectedDriverVersion `
    -ProblemCode $problemCode
if ($outcome.DriverActive) {
    Write-Output "install-display: oddisplay $driverVersion is active for $($presentAdapter.InstanceId) (status $deviceStatus, problem code $problemCode)"
    if ($outcome.RestartRequired) {
        Write-Output "install-display: Windows still requested a restart; confirm the device again after reboot"
    }
    exit 0
}

Write-Output "install-display: package accepted, but oddisplay is not confirmed active"
Write-Output "install-display: expected-version=$expectedDriverVersion device present=$devicePresent status=$deviceStatus service=$serviceName driver-version=$driverVersion problem-code=$problemCode"
Write-Output "install-display: inspect $env:windir\inf\setupapi.dev.log for the device installation result"
if ($outcome.RestartRequired) {
    Write-Output "install-display: restart Windows, then check the device in Device Manager; do not rerun installation just to verify the pending restart"
}
exit 1
