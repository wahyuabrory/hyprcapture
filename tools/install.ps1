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
        $srcLauncher = Join-Path $BuildDir "hyprcapture-launcher.exe"
        if (-not (Test-Path $srcApp)) { throw "Missing $srcApp. Build with: cargo build --release --features uiaccess" }
        if (-not (Test-Path $srcCli)) { throw "Missing $srcCli. Build with: cargo build --release --features uiaccess" }
        if (-not (Test-Path $srcLauncher)) { throw "Missing $srcLauncher. Build with: cargo build --release --features uiaccess" }

        Get-Process -Name hyprcapture -ErrorAction SilentlyContinue | Stop-Process -Force
        Start-Sleep -Milliseconds 300

        $cert = Ensure-SigningCert
        New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null

        $dstApp = Join-Path $InstallDir "hyprcapture.exe"
        $dstCli = Join-Path $InstallDir "hcap.exe"
        $dstLauncher = Join-Path $InstallDir "hyprcapture-launcher.exe"
        Copy-Item -LiteralPath $srcApp -Destination $dstApp -Force
        Copy-Item -LiteralPath $srcCli -Destination $dstCli -Force
        Copy-Item -LiteralPath $srcLauncher -Destination $dstLauncher -Force

        foreach ($f in @($dstApp, $dstCli, $dstLauncher)) {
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
$installedLauncher = Join-Path $InstallDir "hyprcapture-launcher.exe"

# Update Start Menu shortcut
$lnkPath = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\HyprCapture.lnk"
$shell = New-Object -ComObject WScript.Shell
$lnk = $shell.CreateShortcut($lnkPath)
$lnk.TargetPath = $installedApp
$lnk.WorkingDirectory = $InstallDir
$lnk.IconLocation = "$installedApp,0"
$lnk.Save()

# Update Startup: migrate legacy HKCU\Run entry or existing logon task to a fast Task Scheduler logon task
$runKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
$hasRunKey = $null -ne (Get-ItemProperty -Path $runKey -Name "HyprCapture" -ErrorAction SilentlyContinue)
$hasTask = $null -ne (Get-ScheduledTask -TaskPath '\HyprCapture\' -TaskName 'HyprCapture Open at Login' -ErrorAction SilentlyContinue)
if ($hasRunKey -or $hasTask) {
    $user = & "$env:SystemRoot\System32\whoami.exe"
    $sid = (& "$env:SystemRoot\System32\whoami.exe" /user /fo csv | ConvertFrom-Csv).SID
    $taskXml = @"
<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Author>HyprCapture</Author>
    <Description>Starts HyprCapture immediately when you sign in to Windows.</Description>
  </RegistrationInfo>
  <Principals>
    <Principal id="Author">
      <UserId>$sid</UserId>
      <LogonType>InteractiveToken</LogonType>
    </Principal>
  </Principals>
  <Settings>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <Priority>4</Priority>
  </Settings>
  <Triggers>
    <LogonTrigger>
      <UserId>$user</UserId>
    </LogonTrigger>
  </Triggers>
  <Actions Context="Author">
    <Exec>
      <Command>$installedLauncher</Command>
      <WorkingDirectory>$InstallDir</WorkingDirectory>
    </Exec>
  </Actions>
</Task>
"@
    Register-ScheduledTask -TaskPath '\HyprCapture\' -TaskName 'HyprCapture Open at Login' -Xml $taskXml -Force | Out-Null
    Remove-ItemProperty -Path $runKey -Name "HyprCapture" -ErrorAction SilentlyContinue
}

# Launch detached from the caller's job object (via Scheduled Task if enabled, else explorer.exe).
if (Get-ScheduledTask -TaskPath '\HyprCapture\' -TaskName 'HyprCapture Open at Login' -ErrorAction SilentlyContinue) {
    Start-ScheduledTask -TaskPath '\HyprCapture\' -TaskName 'HyprCapture Open at Login'
    Start-Sleep -Seconds 1
} else {
    $tmpLnk = Join-Path $env:TEMP ("hyprcapture-launch-" + [guid]::NewGuid().ToString("N") + ".lnk")
    $launch = $shell.CreateShortcut($tmpLnk)
    $launch.TargetPath = $installedApp
    $launch.Arguments = "--background"
    $launch.WorkingDirectory = $InstallDir
    $launch.Save()
    Start-Process -FilePath "explorer.exe" -ArgumentList "`"$tmpLnk`""
    Start-Sleep -Seconds 1
    Remove-Item -LiteralPath $tmpLnk -ErrorAction SilentlyContinue
}

# Refresh File Explorer integration if enabled.
if (Test-Path "HKCU:\Software\Classes\HyprCapture.File\shell\open\command") {
    & $installedCli explorer on | Out-Null
}

Write-Output "Installed and launched: $installedApp"
