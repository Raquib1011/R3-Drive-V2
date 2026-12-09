@echo off
rem Read-only network check for R3-Drive; writes logs\network.log
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0diagnose-network.ps1"
