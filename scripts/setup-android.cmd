@echo off
rem One-time: installs the tools that build the Android app (see setup-android.ps1).
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0setup-android.ps1"
if errorlevel 1 (
  type "%~dp0..\logs\android-setup.log"
  pause
)
