[CmdletBinding()]
param(
    [switch]$Offline,
    [switch]$BuildOnly,
    [string]$Toolchain = 'stable-x86_64-pc-windows-gnu'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$locked = @('--locked')
if ($Offline) { $locked += '--offline' }
function Invoke-Cargo([string[]]$Arguments) {
    Write-Host ('> cargo +' + $Toolchain + ' ' + ($Arguments -join ' '))
    & cargo "+$Toolchain" @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "cargo $($Arguments[0]) failed, exit $LASTEXITCODE"
    }
}
Push-Location -LiteralPath $root
try {
    if (-not $BuildOnly) {
        Invoke-Cargo @('fmt', '--all', '--', '--check')
        Invoke-Cargo (@('check', '--workspace', '--all-targets') + $locked)
        Invoke-Cargo (@('test', '--workspace') + $locked)
        Invoke-Cargo (@('clippy', '--workspace', '--all-targets') + $locked + @('--', '-D', 'warnings'))
    }
    Invoke-Cargo (@('build', '--release', '-p', 'landrop-windows') + $locked)
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }
    $exe = Join-Path $target 'release\landrop-windows.exe'
    Get-Item -LiteralPath $exe | Select-Object FullName,Length,LastWriteTime
    Get-FileHash -Algorithm SHA256 -LiteralPath $exe | Format-List
} finally {
    Pop-Location
}
