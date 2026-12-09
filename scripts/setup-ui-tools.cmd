@echo off
rem One-time: installs the tools that build the Rust UI (see setup-ui-tools.ps1).
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0setup-ui-tools.ps1"
if errorlevel 1 (
  type "%~dp0..\logs\tools.log"
  pause
)
