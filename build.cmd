@echo off
setlocal
rem Let Windows PowerShell load its own modules when launched from PowerShell 7.
set "PSModulePath="
pushd "%~dp0" || exit /b 1
powershell.exe -NoProfile -ExecutionPolicy Bypass -File ".\scripts\build-release.ps1" %*
set "result=%errorlevel%"
popd
if "%~1"=="" pause
exit /b %result%
