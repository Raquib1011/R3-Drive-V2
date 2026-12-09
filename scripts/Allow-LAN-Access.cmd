@echo off
rem Lets devices on your local network reach R3-Drive (ports 7878 and 7879 only).
rem Internet access and everything else stay exactly as they are.
rem Windows will ask for administrator permission.
net session >nul 2>&1
if errorlevel 1 (
  powershell -NoProfile -Command "Start-Process -FilePath '%~f0' -Verb RunAs"
  exit /b
)
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0firewall.ps1"
echo.
pause
