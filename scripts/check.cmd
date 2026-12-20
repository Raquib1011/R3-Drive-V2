@echo off
rem Runs all tests, logging to logs\check.log
setlocal
cd /d "%~dp0.."
if not exist logs mkdir logs
set "LOG=logs\check.log"
echo === r3 check started %DATE% %TIME% > "%LOG%"
cargo test -p r3-core -p r3-cli --no-fail-fast --color never >> "%LOG%" 2>&1
set "RC=%ERRORLEVEL%"
rem The app crate's own tests (stream links, labels, seeking through the
rem streaming proxy); --lib --tests skips building the exe.
cargo test -p r3-desktop --lib --tests --color never >> "%LOG%" 2>&1
if %ERRORLEVEL% neq 0 set "RC=%ERRORLEVEL%"
rem The interface's own rules (folder colours, file types), run on this PC.
cargo test -p r3-ui --color never >> "%LOG%" 2>&1
if %ERRORLEVEL% neq 0 set "RC=%ERRORLEVEL%"
echo === EXIT %RC% >> "%LOG%"
type "%LOG%"
exit /b %RC%
