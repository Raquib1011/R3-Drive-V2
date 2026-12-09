@echo off
rem Builds the desktop app (debug), logs to logs\desktop.log, then starts it.
setlocal
cd /d "%~dp0.."
if not exist logs mkdir logs
set "LOG=logs\desktop.log"
echo === r3 desktop build started %DATE% %TIME% > "%LOG%"
rem Build the Rust UI (crates\r3-ui) to WebAssembly first; the app embeds it.
set "TRUNK_SKIP_VERSION_CHECK=true"
pushd crates\r3-ui
trunk build --release >> "..\..\%LOG%" 2>&1
set "RC=%ERRORLEVEL%"
popd
if not "%RC%"=="0" (
  echo === UI BUILD FAILED >> "%LOG%"
  type "%LOG%"
  pause
  exit /b %RC%
)
cargo build -p r3-desktop --color never >> "%LOG%" 2>&1
set "RC=%ERRORLEVEL%"
echo === EXIT %RC% >> "%LOG%"
if not "%RC%"=="0" (
  type "%LOG%"
  echo.
  echo Build failed. See logs\desktop.log
  pause
  exit /b %RC%
)
for /f "usebackq delims=" %%T in (`powershell -NoProfile -Command "(cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory"`) do set "TARGET=%%T"
echo === starting "%TARGET%\debug\R3-Drive.exe" >> "%LOG%"
start "" "%TARGET%\debug\R3-Drive.exe"
exit /b 0
