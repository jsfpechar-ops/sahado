# Checks a release bundle folder: the required files, the four EET CA certificates
# (parsed, CA, inside their validity), the UTF-8 byte-order mark on every PowerShell
# script and, with -RequireSignature, a Valid Authenticode signature from the expected
# publisher certificate. The release workflow runs it before zipping and again on the
# unzipped package. Exit code 1 on any problem.
param(
    [Parameter(Mandatory = $true)][string]$Dir,
    [string]$StandaloneExe,
    [switch]$RequireSignature,
    [string]$Thumbprint
)

$ErrorActionPreference = 'Stop'

if ($RequireSignature -and -not $Thumbprint) {
    throw '-RequireSignature needs -Thumbprint: a signature is only trusted from the expected publisher.'
}
$expectedThumbprint = ($Thumbprint -replace '[\s:]', '').ToUpperInvariant()

$problems = New-Object System.Collections.Generic.List[string]
function Add-Problem([string]$message) {
    $script:problems.Add($message)
    Write-Host "FAIL  $message"
}
function Add-Ok([string]$message) {
    Write-Host "ok    $message"
}

$root = (Resolve-Path -LiteralPath $Dir).Path
Write-Host "Checking $root"

$requiredFiles = @(
    'pos.exe', 'config.toml', 'watchdog.ps1', 'install.ps1', 'uninstall.ps1', 'audit.ps1',
    'nastavit-windows.ps1', 'NASTAVIT-WINDOWS.cmd', 'README.md', 'pokladna.ico'
)
$powershellScripts = @('watchdog.ps1', 'install.ps1', 'uninstall.ps1', 'audit.ps1', 'nastavit-windows.ps1')
$eetCertNames = @(
    'ca_eet-root_cert-playground.crt', 'ca_eet-root_prod.pem',
    'ca_eet-sub_cert-playground.crt', 'ca_eet-sub_prod.pem'
)

foreach ($name in $requiredFiles) {
    if (Test-Path -LiteralPath (Join-Path $root $name) -PathType Leaf) {
        Add-Ok "$name present"
    } else {
        Add-Problem "$name is missing"
    }
}

$eetDir = Join-Path $root 'docs\eet2'
$found = @()
if (Test-Path -LiteralPath $eetDir -PathType Container) {
    $found = @(Get-ChildItem -LiteralPath $eetDir -File | ForEach-Object { $_.Name })
}
if ($found.Count -ne $eetCertNames.Count) {
    Add-Problem "docs\eet2 holds $($found.Count) files, expected exactly the $($eetCertNames.Count) EET CA certificates"
}
foreach ($name in $eetCertNames) {
    $path = Join-Path $eetDir $name
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
        Add-Problem "docs\eet2\$name is missing"
        continue
    }
    try {
        $text = [IO.File]::ReadAllText($path)
        if ($text -match '-----BEGIN CERTIFICATE-----') {
            $der = [Convert]::FromBase64String(($text -replace '-----[A-Z ]+-----', '' -replace '\s', ''))
        } else {
            $der = [IO.File]::ReadAllBytes($path)
        }
        $cert = [System.Security.Cryptography.X509Certificates.X509Certificate2]::new([byte[]]$der)
    } catch {
        Add-Problem "docs\eet2\$name is not a readable certificate: $($_.Exception.Message)"
        continue
    }
    $isCa = $false
    foreach ($ext in $cert.Extensions) {
        if ($ext -is [System.Security.Cryptography.X509Certificates.X509BasicConstraintsExtension]) {
            $isCa = $ext.CertificateAuthority
        }
    }
    $now = Get-Date
    if (-not $isCa) {
        Add-Problem "docs\eet2\$name is not a CA certificate"
    } elseif ($cert.NotBefore -gt $now) {
        Add-Problem "docs\eet2\$name is not valid before $($cert.NotBefore.ToString('yyyy-MM-dd'))"
    } elseif ($cert.NotAfter -le $now) {
        Add-Problem "docs\eet2\$name expired on $($cert.NotAfter.ToString('yyyy-MM-dd'))"
    } else {
        Add-Ok "docs\eet2\$name CA, valid until $($cert.NotAfter.ToString('yyyy-MM-dd')) ($($cert.Subject))"
    }
}

$exe = Join-Path $root 'pos.exe'
if (Test-Path -LiteralPath $exe -PathType Leaf) {
    $head = [IO.File]::ReadAllBytes($exe) | Select-Object -First 2
    if (($head[0] -eq 0x4D) -and ($head[1] -eq 0x5A)) {
        Add-Ok 'pos.exe is a Windows PE file'
    } else {
        Add-Problem 'pos.exe is not a Windows PE file'
    }
}

$scripts = @(Get-ChildItem -LiteralPath $root -Filter '*.ps1' -File)
foreach ($name in $powershellScripts) {
    if (-not ($scripts.Name -contains $name)) { Add-Problem "$name is missing" }
}
foreach ($file in $scripts) {
    $bytes = [IO.File]::ReadAllBytes($file.FullName)
    if (($bytes.Length -ge 3) -and ($bytes[0] -eq 0xEF) -and ($bytes[1] -eq 0xBB) -and ($bytes[2] -eq 0xBF)) {
        Add-Ok "$($file.Name) starts with a UTF-8 byte-order mark"
    } else {
        Add-Problem "$($file.Name) has no UTF-8 byte-order mark (Windows PowerShell 5.1 would read it as ANSI)"
    }
}

function Test-Signature([string]$path, [string]$label) {
    $sig = Get-AuthenticodeSignature -LiteralPath $path
    $status = [string]$sig.Status
    $signer = ''
    if ($sig.SignerCertificate) { $signer = $sig.SignerCertificate.Thumbprint.ToUpperInvariant() }
    if (-not $RequireSignature) {
        Write-Host "info  $label Authenticode status: $status"
        return
    }
    if ($status -ne 'Valid') {
        Add-Problem "$label Authenticode status is '$status', expected 'Valid'"
    } elseif ($signer -ne $expectedThumbprint) {
        Add-Problem "$label is signed by certificate $signer, expected $expectedThumbprint"
    } else {
        Add-Ok "$label Authenticode Valid, signer $signer"
    }
}

Test-Signature $exe 'bundled pos.exe'
foreach ($file in $scripts) {
    Test-Signature $file.FullName $file.Name
}
if ($StandaloneExe) {
    if (-not (Test-Path -LiteralPath $StandaloneExe -PathType Leaf)) {
        Add-Problem "standalone $StandaloneExe is missing"
    } else {
        $a = (Get-FileHash -LiteralPath $StandaloneExe -Algorithm SHA256).Hash
        $b = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash
        if ($a -ne $b) { Add-Problem 'standalone pos.exe differs from the bundled pos.exe' } else { Add-Ok 'standalone pos.exe equals the bundled pos.exe' }
        Test-Signature $StandaloneExe 'standalone pos.exe'
    }
}

if ($problems.Count -gt 0) {
    Write-Host "$($problems.Count) problem(s) found in $root"
    exit 1
}
Write-Host "Package OK: $root"
exit 0
