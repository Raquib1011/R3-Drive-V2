@echo off
rem Builds and tests the whole workspace, logging to target\r3-check.log
setlocal
cd /d "%~dp0.."
if not exist target mkdir target
set "LOG=target\r3-check.log"
echo === r3 check started %DATE% %TIME% > "%LOG%"
cargo test --workspace --no-fail-fast --color never >> "%LOG%" 2>&1
set "RC=%ERRORLEVEL%"
echo === EXIT %RC% >> "%LOG%"
type "%LOG%"
exit /b %RC%
