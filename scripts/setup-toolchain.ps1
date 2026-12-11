<#
.SYNOPSIS
  Sets up a portable Rust GNU toolchain + MinGW-w64 entirely off the C: drive.

.DESCRIPTION
  - Optionally uninstalls an existing rustup/cargo install from C:\Users\<you>\.rustup / .cargo
  - Installs rustup + stable-x86_64-pc-windows-gnu into <DevRoot>\rustup and <DevRoot>\cargo
  - Downloads WinLibs GCC (MSVCRT runtime, to match Rust's windows-gnu target) into <DevRoot>\mingw64
  - Sets RUSTUP_HOME / CARGO_HOME and PATH for your user account
  - Writes <DevRoot>\cargo\config.toml so the linker and all temp files stay on <DevRoot>'s drive

  <DevRoot> is the tools folder: -DevRoot if given, else the R3_DEV_ROOT user
  variable (this script saves it), else a "dev" folder on the drive this repo
  is on (repo on E: -> E:\dev). Not on C:, to keep the system drive clean.

  Run from a normal (non-admin) PowerShell:
    powershell -ExecutionPolicy Bypass -File .\scripts\setup-toolchain.ps1 -RemoveOldC
#>
param(
    [string]$DevRoot = "",
    [switch]$RemoveOldC
)

if (-not $DevRoot) { $DevRoot = [Environment]::GetEnvironmentVariable("R3_DEV_ROOT", "User") }
if (-not $DevRoot) { $DevRoot = Join-Path (Split-Path -Qualifier $PSScriptRoot) "dev" }

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"   # makes Invoke-WebRequest much faster

$WinLibsUrl = "https://github.com/brechtsanders/winlibs_mingw/releases/download/16.2.0posix-23.1.3-14.0.0-msvcrt-r3/winlibs-x86_64-posix-seh-gcc-16.2.0-mingw-w64msvcrt-14.0.0-r3.zip"
$RustupUrl  = "https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-gnu/rustup-init.exe"

$RustupHome = Join-Path $DevRoot "rustup"
$CargoHome  = Join-Path $DevRoot "cargo"
$TmpDir     = Join-Path $DevRoot "tmp"
$MingwDir   = Join-Path $DevRoot "mingw64"

if ($DevRoot -match '^[Cc]:') { throw "The tools folder must not be on C:. Pick another drive, e.g. -DevRoot D:\dev" }

# ---------- 1. Remove the old C: install (must happen before env vars change) ----------
$oldRustup = Join-Path $env:USERPROFILE ".rustup"
$oldCargo  = Join-Path $env:USERPROFILE ".cargo"
if ($RemoveOldC -and (Test-Path (Join-Path $oldCargo "bin\rustup.exe"))) {
    Write-Host "Uninstalling rustup from $oldRustup / $oldCargo ..." -ForegroundColor Cyan
    $env:RUSTUP_HOME = $oldRustup
    $env:CARGO_HOME  = $oldCargo
    & (Join-Path $oldCargo "bin\rustup.exe") self uninstall -y
} elseif (Test-Path $oldRustup) {
    Write-Host "Note: old install still on C: ($oldRustup). Re-run with -RemoveOldC to remove it." -ForegroundColor Yellow
}

# ---------- 2. Folders + process env (so nothing below touches C:) ----------
foreach ($d in $DevRoot, $RustupHome, $CargoHome, $TmpDir) { New-Item -ItemType Directory -Force -Path $d | Out-Null }
$env:RUSTUP_HOME = $RustupHome
$env:CARGO_HOME  = $CargoHome
$env:TEMP = $TmpDir
$env:TMP  = $TmpDir

# ---------- 3. Portable MinGW-w64 (WinLibs) ----------
if (-not (Test-Path (Join-Path $MingwDir "bin\gcc.exe"))) {
    $zip = Join-Path $TmpDir "winlibs.zip"
    Write-Host "Downloading WinLibs GCC (~250 MB) ..." -ForegroundColor Cyan
    Invoke-WebRequest -Uri $WinLibsUrl -OutFile $zip
    Write-Host "Extracting to $DevRoot ..." -ForegroundColor Cyan
    tar -xf $zip -C $DevRoot          # archive contains a top-level mingw64\ folder
    Remove-Item $zip
} else {
    Write-Host "MinGW already present at $MingwDir" -ForegroundColor Green
}
$env:Path = "$CargoHome\bin;$MingwDir\bin;$env:Path"

# ---------- 4. rustup + GNU stable toolchain ----------
if (-not (Test-Path (Join-Path $CargoHome "bin\rustup.exe"))) {
    $init = Join-Path $TmpDir "rustup-init.exe"
    Write-Host "Downloading rustup-init ..." -ForegroundColor Cyan
    Invoke-WebRequest -Uri $RustupUrl -OutFile $init
    & $init -y --no-modify-path --profile minimal `
        --default-host x86_64-pc-windows-gnu --default-toolchain stable-x86_64-pc-windows-gnu
    Remove-Item $init
}
& "$CargoHome\bin\rustup.exe" component add clippy rustfmt rust-src

# ---------- 5. Machine-local cargo config (not committed to the repo) ----------
$linker = ($MingwDir -replace '\\', '/') + "/bin/gcc.exe"
$tmpFwd = $TmpDir -replace '\\', '/'
$targetFwd = (Join-Path $DevRoot "target") -replace '\\', '/'
@"
# Written by R3-Drive-V2 scripts/setup-toolchain.ps1
[target.x86_64-pc-windows-gnu]
linker = "$linker"

# MinGW's windres (used by Tauri for the .exe icon) breaks on paths with
# spaces, so build output lives here instead of <project>\target.
[build]
target-dir = "$targetFwd"

# Force rustc, the linker, build scripts and tests to use $TmpDir instead of C:\...\AppData\Local\Temp
[env]
TEMP = { value = "$tmpFwd", force = true }
TMP  = { value = "$tmpFwd", force = true }

# The Rust UI is compiled to WebAssembly; crates using getrandom 0.3 need to
# be told how to get random numbers there.
[target.wasm32-unknown-unknown]
rustflags = ['--cfg', 'getrandom_backend="wasm_js"']
"@ -replace "`r`n", "`n" | ForEach-Object {
    # Windows PowerShell 5's "-Encoding UTF8" adds a BOM; write plain UTF-8 instead.
    [IO.File]::WriteAllText((Join-Path $CargoHome "config.toml"), $_, (New-Object Text.UTF8Encoding $false))
}

# ---------- 6. Persist user environment ----------
[Environment]::SetEnvironmentVariable("RUSTUP_HOME", $RustupHome, "User")
[Environment]::SetEnvironmentVariable("CARGO_HOME",  $CargoHome,  "User")
[Environment]::SetEnvironmentVariable("R3_DEV_ROOT", $DevRoot,    "User")
$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
$parts = @()
if ($userPath) {
    $parts = $userPath.Split(";") | Where-Object {
        $_ -and ($_ -ne "$CargoHome\bin") -and ($_ -ne "$MingwDir\bin") -and ($_ -notlike "*\.cargo\bin")
    }
}
[Environment]::SetEnvironmentVariable("Path", (@("$CargoHome\bin", "$MingwDir\bin") + $parts) -join ";", "User")

# ---------- 7. Report ----------
Write-Host ""
& "$CargoHome\bin\rustc.exe" -vV
& "$MingwDir\bin\gcc.exe" --version | Select-Object -First 1
& "$CargoHome\bin\rustup.exe" show active-toolchain
Write-Host ""
# ---------- 8. Tools for the Rust UI (WebAssembly target, trunk, wasm-bindgen-cli) ----------
Write-Host "Installing the tools that build the Rust UI (this compiles trunk, ~15 minutes)..." -ForegroundColor Cyan
& (Join-Path $PSScriptRoot "setup-ui-tools.ps1")
if ($LASTEXITCODE -ne 0) {
    Write-Host "UI tools failed to install. See logs\tools.log" -ForegroundColor Red
} else {
    Write-Host "UI tools installed." -ForegroundColor Green
}

Write-Host "Done. Close and reopen VS Code / terminals so they pick up the new PATH." -ForegroundColor Green
