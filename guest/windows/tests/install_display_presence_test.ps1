$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$installerPath = Join-Path $PSScriptRoot "..\drivers\display\install-display.ps1"
$tokens = $null
$parseErrors = $null
$installerAst = [System.Management.Automation.Language.Parser]::ParseFile(
    $installerPath,
    [ref]$tokens,
    [ref]$parseErrors)
if ($parseErrors.Count -ne 0) {
    throw "installer parse failed: $($parseErrors[0].Message)"
}
$prepareScriptPath = Join-Path $PSScriptRoot "..\..\..\tools\build\prepare_display_test.ps1"
$prepareTokens = $null
$prepareParseErrors = $null
$prepareAst = [System.Management.Automation.Language.Parser]::ParseFile(
    $prepareScriptPath,
    [ref]$prepareTokens,
    [ref]$prepareParseErrors)
if ($prepareParseErrors.Count -ne 0) {
    throw "prepare script parse failed: $($prepareParseErrors[0].Message)"
}

$assertFunction = $installerAst.Find({
    param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
        $node.Name -eq "Assert-DisplayAdapterPresent"
}, $true)
if ($null -eq $assertFunction) {
    throw "installer does not define Assert-DisplayAdapterPresent"
}
$outcomeFunction = $installerAst.Find({
    param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
        $node.Name -eq "Get-DisplayInstallOutcome"
}, $true)
if ($null -eq $outcomeFunction) {
    throw "installer does not define Get-DisplayInstallOutcome"
}
$driverDateFunction = $prepareAst.Find({
    param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
        $node.Name -eq "Get-DriverVerDateFromText"
}, $true)
$dateGuardFunction = $prepareAst.Find({
    param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
        $node.Name -eq "Assert-DriverDateNotInFuture"
}, $true)
if ($null -eq $driverDateFunction -or $null -eq $dateGuardFunction) {
    throw "prepare script does not define its DriverVer date parsing and guard functions"
}
$expectedHardwareId = "PCI\VEN_4F44&DEV_0001&CC_038000"
if ($assertFunction.Extent.Text.IndexOf(
        $expectedHardwareId,
        [System.StringComparison]::OrdinalIgnoreCase) -lt 0) {
    throw "installer presence check does not contain the expected INF hardware ID"
}
$infPath = Join-Path $PSScriptRoot "..\drivers\display\oddisplay.inf"
$infText = [System.IO.File]::ReadAllText($infPath)
if ($infText.IndexOf($expectedHardwareId, [System.StringComparison]::OrdinalIgnoreCase) -lt 0) {
    throw "oddisplay.inf does not contain the expected hardware ID"
}

$script:MockPresentDevices = @()
$script:MockHardwareIds = @{}
$script:MockDeviceQueryError = $false
$script:MockPropertyQueryError = $false

function Get-PnpDevice {
    [CmdletBinding()]
    param([switch]$PresentOnly)

    if (-not $PresentOnly) { throw "presence-only enumeration was not requested" }
    if ($script:MockDeviceQueryError) { throw "mock device enumeration failure" }
    foreach ($instanceId in $script:MockPresentDevices) {
        [pscustomobject]@{ InstanceId = $instanceId }
    }
}

function Get-PnpDeviceProperty {
    [CmdletBinding()]
    param(
        [string]$InstanceId,
        [string[]]$KeyName
    )

    if ($script:MockPropertyQueryError) { throw "mock property query failure" }
    if ($KeyName -notcontains "DEVPKEY_Device_HardwareIds") {
        throw "hardware IDs were not requested"
    }
    if ($script:MockHardwareIds.ContainsKey($InstanceId)) {
        [pscustomobject]@{
            KeyName = "DEVPKEY_Device_HardwareIds"
            Data = $script:MockHardwareIds[$InstanceId]
        }
    }
}

. ([scriptblock]::Create($assertFunction.Extent.Text))
. ([scriptblock]::Create($outcomeFunction.Extent.Text))
. ([scriptblock]::Create($driverDateFunction.Extent.Text))
. ([scriptblock]::Create($dateGuardFunction.Extent.Text))

$futureDriverDate = Get-DriverVerDateFromText "DriverVer=12/26/2026,10.22.0.2"
$vmUtcDate = [DateTime]::ParseExact(
    "2024-01-01",
    "yyyy-MM-dd",
    [Globalization.CultureInfo]::InvariantCulture,
    [Globalization.DateTimeStyles]::None)
try {
    Assert-DriverDateNotInFuture $futureDriverDate $vmUtcDate
    throw "a future DriverVer date was not rejected for the injected VM UTC date"
}
catch {
    if ($_.Exception.Message -notlike "*Verify the real date and time in the test VM*") {
        throw
    }
}

$sameUtcDate = [DateTime]::ParseExact(
    "2026-12-26",
    "yyyy-MM-dd",
    [Globalization.CultureInfo]::InvariantCulture,
    [Globalization.DateTimeStyles]::None)
Assert-DriverDateNotInFuture $futureDriverDate $sameUtcDate

try {
    Get-DriverVerDateFromText "DriverVer=13/40/2026,10.22.0.2"
    throw "an invalid DriverVer date was not rejected"
}
catch {
    if ($_.Exception.Message -notlike "*valid MM/dd/yyyy date*") {
        throw
    }
}

function Assert-PresentCheckPasses([string]$Name) {
    try {
        Assert-DisplayAdapterPresent
    } catch {
        throw "${Name}: expected presence check to pass, got: $($_.Exception.Message)"
    }
}

function Assert-PresentCheckFails([string]$Name, [string]$MessagePart) {
    try {
        Assert-DisplayAdapterPresent
    } catch {
        if ($_.Exception.Message -notlike "*$MessagePart*") {
            throw "${Name}: unexpected failure: $($_.Exception.Message)"
        }
        return
    }
    throw "${Name}: expected presence check to fail"
}

$script:MockPresentDevices = @("ROOT\SAMPLE\0", "PCI\VEN_4F44&DEV_0001&REV_01\0")
$script:MockHardwareIds = @{ "PCI\VEN_4F44&DEV_0001&REV_01\0" = @("pci\ven_4f44&dev_0001&cc_038000") }
Assert-PresentCheckPasses "case-insensitive exact hardware ID"

$script:MockHardwareIds = @{ "PCI\VEN_4F44&DEV_0001&REV_01\0" = @("PCI\VEN_4F44&DEV_0001&CC_03800") }
Assert-PresentCheckFails "partial hardware ID" "not currently present"

$script:MockPresentDevices = @()
$script:MockHardwareIds = @{}
Assert-PresentCheckFails "adapter is absent" "not currently present"

$script:MockPresentDevices = @("PCI\VEN_4F44&DEV_0001&REV_01\0")
$script:MockDeviceQueryError = $true
Assert-PresentCheckFails "device enumeration error" "could not verify"
$script:MockDeviceQueryError = $false

$script:MockPropertyQueryError = $true
Assert-PresentCheckFails "hardware ID query error" "could not verify"
$script:MockPropertyQueryError = $false

$acceptedWithoutBinding = Get-DisplayInstallOutcome `
    -PnPUtilExitCode 0 `
    -DevicePresent $true `
    -DeviceStatus "OK" `
    -ServiceName "BasicDisplay" `
    -DriverVersion "10.22.0.1" `
    -ExpectedDriverVersion "10.22.0.2" `
    -ProblemCode 0
if (-not $acceptedWithoutBinding.PackageAccepted -or $acceptedWithoutBinding.DriverActive) {
    throw "PnPUtil acceptance without oddisplay binding was reported incorrectly"
}

$activeDriver = Get-DisplayInstallOutcome `
    -PnPUtilExitCode 0 `
    -DevicePresent $true `
    -DeviceStatus "OK" `
    -ServiceName "oddisplay" `
    -DriverVersion "10.22.0.2" `
    -ExpectedDriverVersion "10.22.0.2" `
    -ProblemCode 0
if (-not $activeDriver.PackageAccepted -or -not $activeDriver.DriverActive) {
    throw "active oddisplay binding was reported incorrectly"
}

$staleDriver = Get-DisplayInstallOutcome `
    -PnPUtilExitCode 0 `
    -DevicePresent $true `
    -DeviceStatus "OK" `
    -ServiceName "oddisplay" `
    -DriverVersion "10.22.0.1" `
    -ExpectedDriverVersion "10.22.0.2" `
    -ProblemCode 0
if (-not $staleDriver.PackageAccepted -or $staleDriver.DriverActive) {
    throw "an older oddisplay version was reported as the newly installed driver"
}

$restartRequired = Get-DisplayInstallOutcome `
    -PnPUtilExitCode 3010 `
    -DevicePresent $false `
    -DeviceStatus "Unknown" `
    -ServiceName "" `
    -DriverVersion "" `
    -ExpectedDriverVersion "10.22.0.2" `
    -ProblemCode -1
if (-not $restartRequired.PackageAccepted -or -not $restartRequired.RestartRequired -or $restartRequired.DriverActive) {
    throw "PnPUtil restart-required result was reported incorrectly"
}

$commands = $installerAst.FindAll({
    param($node)
    $node -is [System.Management.Automation.Language.CommandAst]
}, $true)
$presenceCall = $commands |
    Where-Object { $_.GetCommandName() -eq "Assert-DisplayAdapterPresent" } |
    Select-Object -First 1
$installCall = $commands |
    Where-Object {
        $_.InvocationOperator -eq [System.Management.Automation.Language.TokenKind]::Ampersand -and
            $_.Extent.Text -match '\$pnputil\.Source\s+/add-driver'
    } |
    Select-Object -First 1
if ($null -eq $presenceCall -or $null -eq $installCall) {
    throw "installer AST did not contain both the presence check and PnPUtil install call"
}
if ($presenceCall.Extent.StartOffset -ge $installCall.Extent.StartOffset) {
    throw "presence check must run before the first PnPUtil package mutation"
}

Write-Output "install-display presence checks passed"
