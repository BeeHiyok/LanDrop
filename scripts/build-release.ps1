# Run from the checkout with build.cmd [-Offline] [-SkipTests].
# Uses the existing platform builders. No device installation or persistent PATH changes.
[CmdletBinding()]
param([switch]$Offline, [switch]$SkipTests)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$toolchain = 'stable-x86_64-pc-windows-gnu'
$apkName = 'LanDrop-Android-arm64-v8a-release.apk'

function Invoke-BuildStep {
    param([string]$Name, [string]$Program, [string[]]$Arguments)
    $log = Join-Path $logs "$Name.log"
    Write-Host "[$Name] $log"
    # Windows PowerShell 5.1 treats redirected stderr (including Cargo progress)
    # as errors. Use the native exit code, preserving diagnostics in the log.
    $ErrorActionPreference = 'Continue'
    & $Program @Arguments 2>&1 | ForEach-Object { $_.ToString() } |
        Tee-Object -FilePath $log -ErrorAction Stop
    if ($LASTEXITCODE -ne 0) { throw "$Name failed (exit $LASTEXITCODE). See $log" }
}

function Copy-VerifiedFile {
    param([string]$Source, [string]$Name)
    $destination = Join-Path $outDir $Name
    Copy-Item -LiteralPath $Source -Destination $destination
    $hash = (Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash
    if ($hash -ne (Get-FileHash -LiteralPath $Source -Algorithm SHA256).Hash) {
        throw "Copy verification failed for $Name"
    }
    "$hash  $Name"
}

$saved = @{}
foreach ($key in 'PATH','JAVA_HOME','ANDROID_HOME','GRADLE_USER_HOME','CARGO_TARGET_DIR') {
    $saved[$key] = [Environment]::GetEnvironmentVariable($key, 'Process')
}
Push-Location -LiteralPath $root
try {
    # Use this checkout's target folder even when a shared target was configured.
    $env:CARGO_TARGET_DIR = $null
    $env:PATH += ";$env:USERPROFILE\.cargo\bin;$env:USERPROFILE\toolchains\winlibs\mingw64\bin;E:\Program Files\nodejs"
    if (!$env:ANDROID_HOME) { $env:ANDROID_HOME = $env:ANDROID_SDK_ROOT }
    if (!$env:ANDROID_HOME) { $env:ANDROID_HOME = 'C:\tools\android-sdk' }
    if (!$env:JAVA_HOME) {
        $env:JAVA_HOME = 'F:\jdk-21.0.11','C:\tools\jdk-21.0.11' |
            Where-Object { Test-Path "$_\bin\java.exe" } | Select-Object -First 1
    }
    if ($env:JAVA_HOME) { $env:PATH = "$env:JAVA_HOME\bin;$env:PATH" }
    if (Test-Path 'C:\tools\gradle-9.8.0\bin\gradle.bat') {
        $env:PATH = "C:\tools\gradle-9.8.0\bin;$env:PATH"
    }
    if (!$env:GRADLE_USER_HOME -and !(Test-Path "$env:USERPROFILE\.gradle\caches\9.8.0") -and
        (Test-Path 'E:\gradle-home\caches\9.8.0')) { $env:GRADLE_USER_HOME = 'E:\gradle-home' }
    Get-Command cargo.exe, gcc.exe, java.exe, gradle.bat -ErrorAction Stop | Out-Null
    if (!$SkipTests) { Get-Command node.exe -ErrorAction Stop | Out-Null }

    $version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([\w.+-]+)"').Matches[0].Groups[1].Value
    if (!$version) { throw 'Missing workspace version in Cargo.toml' }
    $outDir = Join-Path $root "dist\$version-$(Get-Date -Format yyyyMMdd-HHmmss)"
    $logs = (New-Item -ItemType Directory -Path "$outDir\verification").FullName
    Write-Host "LanDrop $version -> $outDir"

    $ps = @('-NoProfile','-ExecutionPolicy','Bypass','-File')
    $options = @()
    if ($Offline) { $options += '-Offline' }
    Invoke-BuildStep 'windows' 'powershell.exe' ($ps + @('scripts\build-windows.ps1','-BuildOnly') + $options)
    Invoke-BuildStep 'android' 'powershell.exe' ($ps + @('scripts\build-android.ps1','-Variant','Release','-Abi','arm64-v8a') + $options)

    $checksums = @(
        Copy-VerifiedFile 'target\release\landrop-windows.exe' 'LanDrop.exe'
        Copy-VerifiedFile "target\$apkName" $apkName
    )
    $checksums | Set-Content -LiteralPath "$outDir\SHA256.txt" -Encoding ASCII
    if (!$SkipTests) {
        $testArgs = @("+$toolchain",'test','--workspace','--locked')
        if ($Offline) { $testArgs += '--offline' }
        Invoke-BuildStep 'tests' 'cargo.exe' ($testArgs + @('--','--test-threads=1'))
        $files = @('apps\web\static\app.js') + @(Get-ChildItem scripts\*.cjs -File | ForEach-Object { "scripts\$($_.Name)" })
        foreach ($path in $files) {
            & node.exe --check $path
            if ($LASTEXITCODE) { throw "Syntax check failed for $path" }
            "OK $path" | Add-Content -LiteralPath "$logs\javascript.log"
        }
        Write-Host "JavaScript syntax OK ($($files.Count) files)"
    }
    Write-Host "Build complete: $outDir" -ForegroundColor Green
    $checksums
} finally {
    Pop-Location
    foreach ($key in $saved.Keys) {
        [Environment]::SetEnvironmentVariable($key, $saved[$key], 'Process')
    }
}
