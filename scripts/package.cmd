@echo off
rem Release build of the app and CLI, copied into dist\R3-Drive\ (portable:
rem copy that folder anywhere; it keeps its data in r3-data\ beside the exe).
setlocal
cd /d "%~dp0.."
if not exist logs mkdir logs
set "LOG=logs\package.log"
echo === r3 package started %DATE% %TIME% > "%LOG%"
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
cargo build --release -p r3-desktop -p r3-cli --color never >> "%LOG%" 2>&1
set "RC=%ERRORLEVEL%"
echo === EXIT %RC% >> "%LOG%"
if not "%RC%"=="0" (
  type "%LOG%"
  echo Build failed. See logs\package.log
  pause
  exit /b %RC%
)
for /f "usebackq delims=" %%T in (`powershell -NoProfile -Command "(cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory"`) do set "TARGET=%%T"
if not exist dist\R3-Drive mkdir dist\R3-Drive
copy /y "%TARGET%\release\R3-Drive.exe" "dist\R3-Drive\" >> "%LOG%"
copy /y "%TARGET%\release\r3.exe" "dist\R3-Drive\" >> "%LOG%"
rem The GNU build loads WebView2 through this DLL, so it must sit beside the exe.
copy /y "%TARGET%\release\WebView2Loader.dll" "dist\R3-Drive\" >> "%LOG%"
rem The sharing PC runs this once so other devices on the LAN can connect.
copy /y "scripts\Allow-LAN-Access.cmd" "dist\R3-Drive\" >> "%LOG%"
copy /y "scripts\Remove-LAN-Access.cmd" "dist\R3-Drive\" >> "%LOG%"
copy /y "scripts\firewall.ps1" "dist\R3-Drive\" >> "%LOG%"
copy /y "scripts\README-friends.txt" "dist\R3-Drive\README.txt" >> "%LOG%"
rem The licences must travel with every copy of the app.
copy /y "LICENSE-MIT" "dist\R3-Drive\" >> "%LOG%"
copy /y "LICENSE-APACHE" "dist\R3-Drive\" >> "%LOG%"
echo === COPIED >> "%LOG%"
rem Ready-to-send zip with only the app files: never r3-data (your private key)
rem or r3-downloads, even if you have run the app from dist\R3-Drive.
powershell -NoProfile -Command "$f = 'R3-Drive.exe','WebView2Loader.dll','r3.exe','README.txt','Allow-LAN-Access.cmd','Remove-LAN-Access.cmd','firewall.ps1','LICENSE-MIT','LICENSE-APACHE' | ForEach-Object { Join-Path 'dist\R3-Drive' $_ }; Compress-Archive -Path $f -DestinationPath 'dist\R3-Drive.zip' -Force" >> "%LOG%" 2>&1
echo === ZIPPED dist\R3-Drive.zip >> "%LOG%"
explorer "dist"
exit /b 0
