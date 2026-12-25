@echo off
where gradle >nul 2>nul
if errorlevel 1 (
  echo Gradle is not installed. Use Gradle 9.8.0 or configure Android Studio.
  exit /b 1
)
call gradle.bat %*
exit /b %errorlevel%
