param(
    [string]$BuildDir = (Join-Path (Split-Path $PSScriptRoot -Parent) "target\release"),
    [string]$InstallDir = "C:\Program Files\HyprCapture",
    [switch]$ElevatedStep,
    [string]$LogFile = ""
)

$ErrorActionPreference = "Stop"

function Test-IsAdmin {
    $id = [Security.Principal.WindowsIdentity]::GetCurrent()
    (New-Object Security.Principal.WindowsPrincipal($id)).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

function Ensure-SigningCert {
    $subject = "CN=HyprCapture Local UIAccess"
    $cert = Get-ChildItem "Cert:\LocalMachine\My" |
        Where-Object { $_.Subject -eq $subject -and $_.HasPrivateKey -and $_.NotAfter -gt (Get-Date).AddDays(30) } |
        Sort-Object NotAfter -Descending |
        Select-Object -First 1

    if (-not $cert) {
        $cert = New-SelfSignedCertificate `
            -Subject $subject `
            -Type CodeSigningCert `
            -CertStoreLocation "Cert:\LocalMachine\My" `
            -HashAlgorithm SHA256 `
            -KeyAlgorithm RSA `
            -KeyLength 2048 `
            -NotAfter (Get-Date).AddYears(10)
    }

    $trusted = Get-ChildItem "Cert:\LocalMachine\Root" | Where-Object { $_.Thumbprint -eq $cert.Thumbprint } | Select-Object -First 1
    if (-not $trusted) {
        $store = New-Object System.Security.Cryptography.X509Certificates.X509Store("Root", "LocalMachine")
        $store.Open([System.Security.Cryptography.X509Certificates.OpenFlags]::ReadWrite)
        try {
            $pub = New-Object System.Security.Cryptography.X509Certificates.X509Certificate2(,$cert.RawData)
            $store.Add($pub)
        } finally {
            $store.Close()
        }
    }
    return $cert
}

if ($ElevatedStep) {
    try {
        if (-not (Test-IsAdmin)) {
            throw "ElevatedStep requires Administrator privileges."
        }
        $srcApp = Join-Path $BuildDir "hyprcapture.exe"
        $srcCli = Join-Path $BuildDir "hcap.exe"
        if (-not (Test-Path $srcApp)) { throw "Missing $srcApp. Build with: cargo build --release --features uiaccess" }
        if (-not (Test-Path $srcCli)) { throw "Missing $srcCli. Build with: cargo build --release --features uiaccess" }

        Get-Process -Name hyprcapture -ErrorAction SilentlyContinue | Stop-Process -Force
        Start-Sleep -Milliseconds 300

        $cert = Ensure-SigningCert
        New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null

        $dstApp = Join-Path $InstallDir "hyprcapture.exe"
        $dstCli = Join-Path $InstallDir "hcap.exe"
        Copy-Item -LiteralPath $srcApp -Destination $dstApp -Force
        Copy-Item -LiteralPath $srcCli -Destination $dstCli -Force

        foreach ($f in @($dstApp, $dstCli)) {
            $sig = Set-AuthenticodeSignature -FilePath $f -Certificate $cert -HashAlgorithm SHA256
            if ($sig.Status -ne "Valid") {
                throw "Code signing failed for ${f}: $($sig.Status) ($($sig.StatusMessage))"
            }
        }
        if ($LogFile) { "OK" | Set-Content -LiteralPath $LogFile -Encoding UTF8 }
    } catch {
        if ($LogFile) { $_.Exception.Message | Set-Content -LiteralPath $LogFile -Encoding UTF8 }
        throw
    }
    exit 0
}

# Non-elevated phase: run elevated copy+sign, then update user integration and launch as standard user (with UIAccess).
$log = Join-Path $env:TEMP ("hyprcapture-install-" + [guid]::NewGuid().ToString("N") + ".log")
$pwsh = (Get-Process -Id $PID).Path
$argList = @(
    "-NoProfile", "-ExecutionPolicy", "Bypass",
    "-File", "`"$PSCommandPath`"",
    "-ElevatedStep",
    "-BuildDir", "`"$BuildDir`"",
    "-InstallDir", "`"$InstallDir`"",
    "-LogFile", "`"$log`""
)

if (Test-IsAdmin) {
    & $PSCommandPath -ElevatedStep -BuildDir $BuildDir -InstallDir $InstallDir -LogFile $log
} else {
    $proc = Start-Process -FilePath $pwsh -ArgumentList $argList -Verb RunAs -PassThru -Wait
    if ($proc.ExitCode -ne 0) {
        $msg = if (Test-Path $log) { Get-Content -LiteralPath $log -Raw } else { "Exit code $($proc.ExitCode)" }
        Remove-Item -LiteralPath $log -ErrorAction SilentlyContinue
        throw "Elevated install step failed: $msg"
    }
}
Remove-Item -LiteralPath $log -ErrorAction SilentlyContinue

$installedApp = Join-Path $InstallDir "hyprcapture.exe"
$installedCli = Join-Path $InstallDir "hcap.exe"

# Update Start Menu shortcut
$lnkPath = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\HyprCapture.lnk"
$shell = New-Object -ComObject WScript.Shell
$lnk = $shell.CreateShortcut($lnkPath)
$lnk.TargetPath = $installedApp
$lnk.WorkingDirectory = $InstallDir
$lnk.IconLocation = "$installedApp,0"
$lnk.Save()

# Update Startup registry value if currently enabled
$runKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
if (Get-ItemProperty -Path $runKey -Name "HyprCapture" -ErrorAction SilentlyContinue) {
    Set-ItemProperty -Path $runKey -Name "HyprCapture" -Value "`"$installedApp`" --background"
}

# Launch through explorer.exe so Appinfo grants UIAccess with no UAC prompt and the app stays detached from the caller's job object.
$tmpLnk = Join-Path $env:TEMP ("hyprcapture-launch-" + [guid]::NewGuid().ToString("N") + ".lnk")
$launch = $shell.CreateShortcut($tmpLnk)
$launch.TargetPath = $installedApp
$launch.Arguments = "--background"
$launch.WorkingDirectory = $InstallDir
$launch.Save()
Start-Process -FilePath "explorer.exe" -ArgumentList "`"$tmpLnk`""
Start-Sleep -Seconds 1
Remove-Item -LiteralPath $tmpLnk -ErrorAction SilentlyContinue

# Refresh File Explorer integration if enabled.
if (Test-Path "HKCU:\Software\Classes\HyprCapture.File\shell\open\command") {
    & $installedCli explorer on | Out-Null
}

Write-Output "Installed and launched: $installedApp"
