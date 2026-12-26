[CmdletBinding()]
param(
    [ValidateSet("arm64-v8a","x86_64")] [string]$Abi = "arm64-v8a",
    [string]$Toolchain = "stable-x86_64-pc-windows-gnu",
    [string]$Sdk = $env:ANDROID_HOME,
    [ValidateSet("Release","Debug")] [string]$Variant = "Release",
    [switch]$Offline,
    [switch]$Lint
)

# Build the Rust library and the APK from this same checkout. No adb actions.
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if (!$Sdk) { $Sdk = $env:ANDROID_SDK_ROOT }
if (!$Sdk) { throw "Set ANDROID_HOME to the Android SDK directory." }
$Sdk = (Resolve-Path -LiteralPath $Sdk).Path
$ndk = Join-Path $Sdk "ndk\27.0.12077973\toolchains\llvm\prebuilt\windows-x86_64\bin"
$buildTools = Join-Path $Sdk "build-tools\37.0.0"
$arch = if ($Abi -eq "arm64-v8a") { "aarch64" } else { "x86_64" }
$triple = "$arch-linux-android"
$linker = Join-Path $ndk "$($triple)26-clang.cmd"
$linkerKey = "CARGO_TARGET_$($arch.ToUpperInvariant())_LINUX_ANDROID_LINKER"
$flagKey="CARGO_TARGET_$($arch.ToUpperInvariant())_LINUX_ANDROID_RUSTFLAGS"
$oldFlags=[Environment]::GetEnvironmentVariable($flagKey,"Process")
$oldLinker = [Environment]::GetEnvironmentVariable($linkerKey, "Process")
$oldSdk = $env:ANDROID_HOME
$oldRoot = $env:ANDROID_SDK_ROOT
$signer = Join-Path $buildTools "apksigner.bat"
$aapt = Join-Path $buildTools "aapt2.exe"
$readelf = Join-Path $ndk "llvm-readelf.exe"
foreach ($file in @($linker, $signer, $aapt, $readelf)) {
    if (!(Test-Path -LiteralPath $file -PathType Leaf)) { throw "Required Android tool not found: $file" }
}
Get-Command java.exe, gradle.bat, cargo.exe -ErrorAction Stop | Select-Object Name, Source
Push-Location -LiteralPath $root
try {
    $env:ANDROID_HOME = $env:ANDROID_SDK_ROOT = $Sdk
    [Environment]::SetEnvironmentVariable($linkerKey, $linker, "Process")
    [Environment]::SetEnvironmentVariable($flagKey,"$oldFlags -Clink-arg=-Wl,-z,max-page-size=16384".Trim(),"Process")
    $target = if ($env:CARGO_TARGET_DIR) { [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR, $root) } else { Join-Path $root "target" }
    $cargoArgs = @("+$Toolchain", "build", "-p", "landrop-ffi", "--lib","--release","--target",$triple,"--locked")
    if ($Offline) { $cargoArgs += "--offline" }
    Write-Host "> cargo $cargoArgs"
    & cargo @cargoArgs
    if ($LASTEXITCODE) { throw "Rust build failed: $LASTEXITCODE" }
    $so = Join-Path $target "$triple\release\liblandrop_ffi.so"
    $jni = Join-Path $target "android-jni"
    $dest = New-Item -ItemType Directory -Force -Path (Join-Path $jni $Abi)
    Copy-Item -LiteralPath $so -Destination $dest.FullName -Force
    $symbols = & $readelf --dyn-syms --wide $so
    if ($LASTEXITCODE) { throw "Failed to inspect liblandrop_ffi.so" }
    foreach ($method in "Start","Destroy","Snapshot","Respond","Offer","OfferCached","Write","Cancel","SetDownloadDir","Network") {
        $symbol = "Java_com_landrop_android_Native_native$method"
        if (!($symbols -match "$symbol$")) { throw "Missing JNI entry point: $symbol" }
        Write-Host "JNI OK: $symbol"
    }
    $gradleArgs = @("--no-daemon","--max-workers=4","--console=plain","-PlanDropAbi=$Abi","-PlanDropJni=$($jni.Replace('\','/'))")
    if ($Offline) { $gradleArgs += "--offline" }
    $gradleArgs += ":app:assemble$Variant"
    if ($Lint) { $gradleArgs += ":app:lint$Variant" }
    Set-Location -LiteralPath (Join-Path $root "apps\android")
    Write-Host "> gradlew.bat $gradleArgs"
    & .\gradlew.bat @gradleArgs
    if ($LASTEXITCODE) { throw "Gradle failed: $LASTEXITCODE" }
    $label=$Variant.ToLowerInvariant()
    $apk = (Resolve-Path -LiteralPath "app\build\outputs\apk\$label\app-$label.apk").Path
    & $signer verify --verbose --print-certs $apk
    if ($LASTEXITCODE) { throw "Signature verification failed: $LASTEXITCODE" }
    $metadata = & $aapt dump badging $apk
    if ($LASTEXITCODE -or !($metadata -match "^native-code: '$Abi'\s*$") -or !($metadata -match "^package: name='com.landrop.android'")) {
        throw "Unexpected package or ABI"
    }
    $metadata | Where-Object { $_ -match "^(package|native-code|sdkVersion|targetSdkVersion|launchable-activity):" }
    $output = Join-Path $target "LanDrop-Android-$Abi-$label.apk"
    Copy-Item -LiteralPath $apk -Destination $output -Force
    Get-FileHash -LiteralPath $output, $so -Algorithm SHA256 | Format-List
} finally {
    [Environment]::SetEnvironmentVariable($flagKey,$oldFlags,"Process")
    [Environment]::SetEnvironmentVariable($linkerKey, $oldLinker, "Process")
    $env:ANDROID_HOME = $oldSdk
    $env:ANDROID_SDK_ROOT = $oldRoot
    Pop-Location
}
