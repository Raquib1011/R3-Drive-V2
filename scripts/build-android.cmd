@echo off
rem Builds the Android app into dist\ (see build-android.ps1). Log: logs\android.log
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0build-android.ps1"
if errorlevel 1 (
  type "%~dp0..\logs\android.log"
  pause
)
