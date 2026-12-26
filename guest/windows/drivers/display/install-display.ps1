param(
    [string]$PackageDirectory = $PSScriptRoot
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

function Fail([string]$Message) {
    [Console]::Error.WriteLine("install-display: $Message")
    exit 1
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

$pnputil = Get-Command "pnputil.exe" -ErrorAction SilentlyContinue
if ($null -eq $pnputil) { Fail "pnputil.exe was not found" }
& $pnputil.Source /add-driver (Join-Path $package "oddisplay.inf") /install
if ($LASTEXITCODE -ne 0) { Fail "PnPUtil failed with exit code $LASTEXITCODE" }
Write-Output "install-display: PnPUtil accepted the pinned, trusted driver package"
