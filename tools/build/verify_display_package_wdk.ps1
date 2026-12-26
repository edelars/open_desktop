param([Parameter(Mandatory = $true)][string]$PackageDirectory)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$package = [IO.Path]::GetFullPath($PackageDirectory)
$certPath = Join-Path $package "oddisplay.cer"
$cert = New-Object System.Security.Cryptography.X509Certificates.X509Certificate2($certPath)
$pin = $cert.Thumbprint.Replace(" ", "").ToUpperInvariant()
foreach ($name in @("oddisplay.sys", "odresize.exe", "install-display.ps1", "oddisplay.cat")) {
    $signature = Get-AuthenticodeSignature -LiteralPath (Join-Path $package $name)
    if ($signature.Status -ne [System.Management.Automation.SignatureStatus]::Valid -or
        $null -eq $signature.SignerCertificate -or
        $signature.SignerCertificate.Thumbprint.Replace(" ", "").ToUpperInvariant() -ne $pin) {
        throw "$name does not have a trusted valid signature from the pinned certificate"
    }
}
$signTool = Get-Command "signtool.exe" -ErrorAction Stop
foreach ($name in @("oddisplay.inf", "oddisplay.sys")) {
    & $signTool.Source verify /pa /v /c (Join-Path $package "oddisplay.cat") (Join-Path $package $name)
    if ($LASTEXITCODE -ne 0) { throw "CAT membership check failed for $name" }
}
Write-Output "WDK package signatures, pin, and INF/SYS catalog membership are valid"
