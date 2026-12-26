param(
    [Parameter(Mandatory = $true)][string]$SourceRoot,
    [Parameter(Mandatory = $true)][string]$OutputDir,
    [string]$Inf2Cat = "Inf2Cat.exe",
    [string]$SignTool = "signtool.exe",
    [string]$OpenSSL = "openssl.exe",
    [string]$OsTarget = "10_X64"
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

function Resolve-Tool([string]$Name) {
    $command = Get-Command $Name -ErrorAction Stop
    return $command.Source
}

function Invoke-Checked([string]$Executable, [string[]]$Arguments) {
    & $Executable @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "Command failed with exit code $LASTEXITCODE`: $Executable"
    }
}

$source = [IO.Path]::GetFullPath($SourceRoot)
$output = [IO.Path]::GetFullPath($OutputDir)
if (-not (Test-Path -LiteralPath $source -PathType Container)) {
    throw "SourceRoot must be an existing directory: $source"
}
if (Test-Path -LiteralPath $output) {
    throw "Refusing to replace an existing output path: $output"
}
$inputNames = @("oddisplay.sys", "oddisplay.inf", "odresize.exe")
foreach ($name in $inputNames) {
    $file = Join-Path $source $name
    if (-not (Test-Path -LiteralPath $file -PathType Leaf) -or
        ((Get-Item -LiteralPath $file).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Required non-reparse input file is missing: $file"
    }
}
$inf2catPath = Resolve-Tool $Inf2Cat
$signToolPath = Resolve-Tool $SignTool
$opensslPath = Resolve-Tool $OpenSSL

$parent = Split-Path -Parent $output
New-Item -ItemType Directory -Path $parent -Force | Out-Null
$temporary = Join-Path $env:TEMP ("oddisplay-wdk-" + [Guid]::NewGuid().ToString("N"))
$currentSid = [Security.Principal.WindowsIdentity]::GetCurrent().User
$privateAcl = New-Object Security.AccessControl.DirectorySecurity
$privateAcl.SetAccessRuleProtection($true, $false)
foreach ($identity in @($currentSid,
        [Security.Principal.SecurityIdentifier]::new("S-1-5-18"),
        [Security.Principal.SecurityIdentifier]::new("S-1-5-32-544"))) {
    $rule = [Security.AccessControl.FileSystemAccessRule]::new(
        $identity, [Security.AccessControl.FileSystemRights]::FullControl,
        [Security.AccessControl.InheritanceFlags]"ContainerInherit,ObjectInherit",
        [Security.AccessControl.PropagationFlags]::None,
        [Security.AccessControl.AccessControlType]::Allow)
    $privateAcl.AddAccessRule($rule)
}
[IO.Directory]::CreateDirectory($temporary, $privateAcl) | Out-Null
try {
    $stage = Join-Path $temporary "package"
    New-Item -ItemType Directory -Path $stage | Out-Null
    foreach ($name in $inputNames) {
        Copy-Item -LiteralPath (Join-Path $source $name) -Destination (Join-Path $stage $name)
    }
    $installer = Join-Path $PSScriptRoot "../../guest/windows/drivers/display/install-display.ps1"
    Copy-Item -LiteralPath ([IO.Path]::GetFullPath($installer)) -Destination (Join-Path $stage "install-display.ps1")

    # OpenSSL owns certificate creation. The short-lived private key and PFX
    # remain in this temporary directory and are deleted by finally.
    $key = Join-Path $temporary "host-test-key.pem"
    $certPem = Join-Path $temporary "host-test-cert.pem"
    $pfx = Join-Path $temporary "host-test-signing.pfx"
    Invoke-Checked $opensslPath @("genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:3072", "-out", $key)
    Invoke-Checked $opensslPath @("req", "-new", "-x509", "-key", $key, "-sha256", "-days", "21", "-subj", "/CN=Open Desktop Temporary WDK Test Driver Signing", "-addext", "keyUsage=critical,digitalSignature", "-addext", "extendedKeyUsage=codeSigning", "-out", $certPem)
    Invoke-Checked $opensslPath @("pkcs12", "-export", "-out", $pfx, "-inkey", $key, "-in", $certPem, "-passout", "pass:")

    # Sign the SYS before catalog generation because Inf2Cat records the
    # post-signing SYS hash in the catalog. The EXE is outside the INF package.
    Invoke-Checked $signToolPath @("sign", "/fd", "SHA256", "/f", $pfx, (Join-Path $stage "oddisplay.sys"))
    Invoke-Checked $signToolPath @("sign", "/fd", "SHA256", "/f", $pfx, (Join-Path $stage "odresize.exe"))
    Invoke-Checked $signToolPath @("sign", "/fd", "SHA256", "/f", $pfx, (Join-Path $stage "install-display.ps1"))

    # Inf2Cat reads the staged INF and driver files and emits the actual
    # Windows PnP catalog. No archive or hand-written manifest is substituted.
    Invoke-Checked $inf2catPath @("/driver:$stage", "/os:$OsTarget", "/verbose")
    $catalog = Join-Path $stage "oddisplay.cat"
    if (-not (Test-Path -LiteralPath $catalog -PathType Leaf)) {
        throw "Inf2Cat did not produce oddisplay.cat"
    }
    Invoke-Checked $signToolPath @("sign", "/fd", "SHA256", "/f", $pfx, $catalog)
    Invoke-Checked $opensslPath @("x509", "-in", $certPem, "-outform", "DER", "-out", (Join-Path $stage "oddisplay.cer"))

    $hashes = @{}
    foreach ($name in @("oddisplay.sys", "oddisplay.inf", "odresize.exe", "oddisplay.cat", "oddisplay.cer", "install-display.ps1")) {
        $hashes[$name] = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $stage $name)).Hash.ToLowerInvariant()
    }
    $manifest = @{
        format = "open-desktop-test-driver-package-wdk-v1"
        signature_mode = "self-signed-test-authenticode"
        os_target = $OsTarget
        files = $hashes
    } | ConvertTo-Json -Depth 4
    [IO.File]::WriteAllText((Join-Path $stage "oddisplay.package.json"), $manifest + "`n", [Text.UTF8Encoding]::new($false))
    Move-Item -LiteralPath $stage -Destination $output
}
finally {
    if (Test-Path -LiteralPath $temporary) {
        Remove-Item -LiteralPath $temporary -Recurse -Force -ErrorAction Stop
    }
}
