param(
    [string]$OsTarget = "10_GE_X64",
    [string]$OutputDir
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

function Get-SingleQuotedLiteral([string]$Value) {
    return "'" + $Value.Replace("'", "''") + "'"
}

function Get-DriverVerDateFromText([string]$InfText) {
    $driverVerMatch = [regex]::Match($InfText, "(?im)^\s*DriverVer\s*=\s*([^,\r\n]+),")
    if (-not $driverVerMatch.Success) {
        throw "Could not read the date from DriverVer in driver/oddisplay.inf"
    }

    $driverDate = [DateTime]::MinValue
    $dateText = $driverVerMatch.Groups[1].Value.Trim()
    $parsed = [DateTime]::TryParseExact(
        $dateText,
        "MM/dd/yyyy",
        [Globalization.CultureInfo]::InvariantCulture,
        [Globalization.DateTimeStyles]::None,
        [ref]$driverDate)
    if (-not $parsed) {
        throw "DriverVer date must use a valid MM/dd/yyyy date; found '$dateText'"
    }
    return $driverDate.Date
}

function Assert-DriverDateNotInFuture([DateTime]$DriverDate, [DateTime]$CurrentUtcDate) {
    if ($CurrentUtcDate.Date -lt $DriverDate.Date) {
        $infDate = $DriverDate.ToString("MM/dd/yyyy", [Globalization.CultureInfo]::InvariantCulture)
        $utcDate = $CurrentUtcDate.ToUniversalTime().ToString("yyyy-MM-dd", [Globalization.CultureInfo]::InvariantCulture)
        throw "Refusing to build: driver/oddisplay.inf DriverVer date $infDate is later than Windows UTC date $utcDate. Verify the real date and time in the test VM, including after restart, then run this script again."
    }
}

function Show-ReadOnlyDriverDiagnostics {
    $secureBoot = "Unknown"
    try {
        if (Confirm-SecureBootUEFI -ErrorAction Stop) {
            $secureBoot = "Enabled"
        }
        else {
            $secureBoot = "Disabled"
        }
    }
    catch {
        $secureBoot = "Unknown ($($_.Exception.Message))"
    }
    Write-Output "Secure Boot (read-only): $secureBoot"

    $testSigning = "Unknown"
    $bcdedit = Get-Command "bcdedit.exe" -ErrorAction SilentlyContinue
    if ($null -ne $bcdedit) {
        try {
            $bcdOutput = @(& $bcdedit.Source /enum "{current}" 2>&1)
            $bcdExitCode = $LASTEXITCODE
            if ($bcdExitCode -eq 0) {
                $bcdText = $bcdOutput -join "`n"
                if ($bcdText -match "(?im)^\s*testsigning\s+Yes\s*$") {
                    $testSigning = "Enabled"
                }
                elseif ($bcdText -match "(?im)^\s*testsigning\s+No\s*$") {
                    $testSigning = "Disabled"
                }
            }
            else {
                $testSigning = "Unknown (bcdedit query exited with code $bcdExitCode)"
            }
        }
        catch {
            $testSigning = "Unknown ($($_.Exception.Message))"
        }
    }
    else {
        $testSigning = "Unknown (bcdedit.exe was not found)"
    }
    Write-Output "Test Signing BCD (read-only): $testSigning"
}

$projectRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot "../.."))
$driverSource = Join-Path $projectRoot "driver"
$driverInfPath = Join-Path $driverSource "oddisplay.inf"
if (-not (Test-Path -LiteralPath $driverInfPath -PathType Leaf)) {
    throw "Required driver INF is missing: $driverInfPath"
}
$driverVerDate = Get-DriverVerDateFromText ([IO.File]::ReadAllText($driverInfPath))
Assert-DriverDateNotInFuture $driverVerDate ([DateTime]::UtcNow)

# This is deliberately the first machine-specific operation: do not build a
# package unless the exact adapter hardware ID from the INF is present now.
$presenceCheck = Join-Path $projectRoot "guest/windows/drivers/display/install-display.ps1"
if (-not (Test-Path -LiteralPath $presenceCheck -PathType Leaf)) {
    throw "Required display installer is missing: $presenceCheck"
}
& $presenceCheck -CheckAdapterOnly
Write-Output "Required display adapter hardware ID is present."
Show-ReadOnlyDriverDiagnostics

$inf2CatPath = Join-Path $projectRoot "kits/x86/Inf2Cat.exe"
$signToolPath = Join-Path $projectRoot "kits/x64/signtool.exe"
$builder = Join-Path $PSScriptRoot "build_display_package_wdk.ps1"
foreach ($requiredPath in @($driverSource, $inf2CatPath, $signToolPath, $builder)) {
    $expectedType = if ($requiredPath -eq $driverSource) { "Container" } else { "Leaf" }
    if (-not (Test-Path -LiteralPath $requiredPath -PathType $expectedType)) {
        throw "Required local input is missing: $requiredPath"
    }
}

if ([string]::IsNullOrWhiteSpace($OutputDir)) {
    if ([string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        throw "LOCALAPPDATA is not set; provide -OutputDir explicitly"
    }
    $runId = (Get-Date -Format "yyyyMMdd-HHmmss") + "-" + [Guid]::NewGuid().ToString("N")
    $OutputDir = Join-Path $env:LOCALAPPDATA ("OpenDesktop/DisplayTest/$runId")
}
$OutputDir = [IO.Path]::GetFullPath($OutputDir)

& $builder `
    -SourceRoot $driverSource `
    -OutputDir $OutputDir `
    -Inf2Cat $inf2CatPath `
    -SignTool $signToolPath `
    -OsTarget $OsTarget `
    -UseLocalTestCertificate

$packageDirectory = [IO.Path]::GetFullPath($OutputDir)
$signToolDirectory = Split-Path -Parent $signToolPath
$installLocation = Get-SingleQuotedLiteral $packageDirectory
$signToolLocation = Get-SingleQuotedLiteral $signToolDirectory
Write-Output "Package location: $packageDirectory"
Write-Output "Install command hint (run in an elevated Windows PowerShell session):"
Write-Output ("`$env:Path = " + $signToolLocation + " + ';' + `$env:Path; Set-Location -LiteralPath " + $installLocation + "; .\install-display.ps1")
Write-Output "The package includes only the public oddisplay.cer for review; this script does not modify certificate trust or BCD settings."
Write-Output "The PATH adjustment is process-local; the installer command performs a PnP driver installation."
Write-Output "SetupAPI device installation log: $env:windir\inf\setupapi.dev.log"
