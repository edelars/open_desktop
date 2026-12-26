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

$assertFunction = $installerAst.Find({
    param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
        $node.Name -eq "Assert-DisplayAdapterPresent"
}, $true)
if ($null -eq $assertFunction) {
    throw "installer does not define Assert-DisplayAdapterPresent"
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
