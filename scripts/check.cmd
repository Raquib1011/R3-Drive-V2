@echo off
rem Runs all tests, logging to logs\check.log
setlocal
cd /d "%~dp0.."
if not exist logs mkdir logs
set "LOG=logs\check.log"
echo === r3 check started %DATE% %TIME% > "%LOG%"
cargo test -p r3-core -p r3-cli --no-fail-fast --color never >> "%LOG%" 2>&1
set "RC=%ERRORLEVEL%"
echo === EXIT %RC% >> "%LOG%"
type "%LOG%"
exit /b %RC%
