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
copy /y "%TARGET%\release\R3-Drive.exe" "dist\R3-Drive\" >> "%LOG%" 2>&1 || goto copyfailed
copy /y "%TARGET%\release\r3.exe" "dist\R3-Drive\" >> "%LOG%" 2>&1 || goto copyfailed
rem The GNU build loads WebView2 through this DLL, so it must sit beside the exe.
copy /y "%TARGET%\release\WebView2Loader.dll" "dist\R3-Drive\" >> "%LOG%" 2>&1 || goto copyfailed
rem The sharing PC runs this once so other devices on the LAN can connect.
copy /y "scripts\Allow-LAN-Access.cmd" "dist\R3-Drive\" >> "%LOG%" 2>&1 || goto copyfailed
copy /y "scripts\Remove-LAN-Access.cmd" "dist\R3-Drive\" >> "%LOG%" 2>&1 || goto copyfailed
copy /y "scripts\firewall.ps1" "dist\R3-Drive\" >> "%LOG%" 2>&1 || goto copyfailed
copy /y "scripts\README-friends.txt" "dist\R3-Drive\README.txt" >> "%LOG%" 2>&1 || goto copyfailed
rem The licences must travel with every copy of the app.
copy /y "LICENSE-MIT" "dist\R3-Drive\" >> "%LOG%" 2>&1 || goto copyfailed
copy /y "LICENSE-APACHE" "dist\R3-Drive\" >> "%LOG%" 2>&1 || goto copyfailed
echo === COPIED >> "%LOG%"
rem Ready-to-send zip with only the app files: never r3-data (your private key)
rem or r3-downloads, even if you have run the app from dist\R3-Drive.
rem A virus scanner may hold the new exe for a moment, so try for a while, and
rem count the files: an incomplete zip must never look finished.
if exist dist\R3-Drive.zip del dist\R3-Drive.zip
powershell -NoProfile -Command "Add-Type -AssemblyName System.IO.Compression.FileSystem; $f = 'R3-Drive.exe','WebView2Loader.dll','r3.exe','README.txt','Allow-LAN-Access.cmd','Remove-LAN-Access.cmd','firewall.ps1','LICENSE-MIT','LICENSE-APACHE' | ForEach-Object { Join-Path 'dist\R3-Drive' $_ }; $zip = Join-Path (Get-Location) 'dist\R3-Drive.zip'; for ($i = 1; $i -le 15; $i++) { try { Compress-Archive -Path $f -DestinationPath $zip -Force -ErrorAction Stop; $z = [IO.Compression.ZipFile]::OpenRead($zip); $n = $z.Entries.Count; $z.Dispose(); if ($n -eq $f.Count) { exit 0 }; Write-Output ('only ' + $n + ' files in the zip') } catch { Write-Output ('try ' + $i + ': ' + $_) }; Start-Sleep 2 }; if (Test-Path $zip) { Remove-Item $zip }; exit 1" >> "%LOG%" 2>&1
if errorlevel 1 (
  echo === ZIP FAILED >> "%LOG%"
  type "%LOG%"
  echo Making dist\R3-Drive.zip failed. See logs\package.log
  pause
  exit /b 1
)
echo === ZIPPED dist\R3-Drive.zip >> "%LOG%"
explorer "dist"
exit /b 0

:copyfailed
echo === COPY FAILED >> "%LOG%"
type "%LOG%"
echo Copying into dist\R3-Drive failed. Close R3-Drive and try again.
pause
exit /b 1
