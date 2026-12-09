@echo off
rem Removes the firewall rules added by Allow-LAN-Access.cmd.
net session >nul 2>&1
if errorlevel 1 (
  powershell -NoProfile -Command "Start-Process -FilePath '%~f0' -Verb RunAs"
  exit /b
)
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0firewall.ps1" -Remove
echo.
pause
