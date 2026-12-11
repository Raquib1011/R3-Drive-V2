<#
.SYNOPSIS
  Builds the Android app (APK) and copies it to dist\.

.DESCRIPTION
  1. Builds the Rust UI (crates\r3-ui) with Trunk.
  2. Builds the APK with `cargo tauri android build` for 64-bit ARM phones
     (almost every phone from the last ten years).
  3. Copies it to dist\R3-Drive.apk: the file to put on phones.

  The release build is signed with the key from scripts\make-android-key.cmd
  (kept in <DevRoot>\android\keys, outside the repo). -Debug makes a larger,
  unoptimized dist\R3-Drive-debug.apk instead, signed with Android's
  debug key.

  <DevRoot> is the tools folder: -DevRoot if given, else the R3_DEV_ROOT user
  variable (saved by the setup scripts), else a "dev" folder on the drive
  this repo is on.

  Needs the tools from scripts\setup-android.cmd. Log: logs\android.log
  Run: scripts\build-android.cmd   (or: scripts\build-android.cmd -Debug)
#>
param(
    [string]$DevRoot = "",
    [switch]$Debug
)

if (-not $DevRoot) { $DevRoot = [Environment]::GetEnvironmentVariable("R3_DEV_ROOT", "User") }
if (-not $DevRoot) { $DevRoot = Join-Path (Split-Path -Qualifier $PSScriptRoot) "dev" }

# Continue: cargo/gradle write progress to stderr, which Windows PowerShell 5
# would otherwise treat as a fatal error when redirected.
$ErrorActionPreference = "Continue"
$root = Split-Path $PSScriptRoot -Parent
New-Item -ItemType Directory -Force -Path (Join-Path $root "logs") | Out-Null
$log = Join-Path $root "logs\android.log"
"=== android build started $(Get-Date)" | Out-File -Encoding utf8 $log

function Write-Log([string]$msg) {
    $msg | Out-File -Append -Encoding utf8 $log
    Write-Host $msg
}

function Invoke-Step([string]$what, [scriptblock]$cmd) {
    Write-Log "--- $what"
    & $cmd *>&1 | ForEach-Object { "$_" } | Out-File -Append -Encoding utf8 $log
    if ($LASTEXITCODE -ne 0) {
        Write-Log "=== FAILED: $what (exit code $LASTEXITCODE). See logs\android.log"
        exit 1
    }
}

# The variables setup-android.ps1 saved for the user, in case this shell
# started before they were set. Everything stays on $DevRoot.
$defaults = [ordered]@{
    JAVA_HOME         = Join-Path $DevRoot "jdk\jdk-21.0.13.1+2"
    ANDROID_HOME      = Join-Path $DevRoot "android\sdk"
    NDK_HOME          = Join-Path $DevRoot "android\sdk\ndk\30.0.16248370"
    GRADLE_USER_HOME  = Join-Path $DevRoot "gradle"
    ANDROID_USER_HOME = Join-Path $DevRoot "android\user"
}
foreach ($name in $defaults.Keys) {
    $value = [Environment]::GetEnvironmentVariable($name, "User")
    if (-not $value) { $value = $defaults[$name] }
    Set-Item "env:$name" $value
}
$env:TEMP = Join-Path $DevRoot "tmp"
$env:TMP  = $env:TEMP
$env:Path = "$env:JAVA_HOME\bin;$env:ANDROID_HOME\platform-tools;$env:Path"
$env:TRUNK_SKIP_VERSION_CHECK = "true"

# Release signing key (read by gen\android\app\build.gradle.kts).
$env:R3_ANDROID_KEYSTORE = Join-Path $DevRoot "android\keys\keystore.properties"
if (-not $Debug -and -not (Test-Path $env:R3_ANDROID_KEYSTORE)) {
    Write-Log "=== FAILED: no signing key yet. Run scripts\make-android-key.cmd once, then build again."
    exit 1
}

Set-Location (Join-Path $root "crates\r3-ui")
Invoke-Step "UI (trunk build --release)" { trunk build --release }

Set-Location (Join-Path $root "crates\r3-desktop")
if ($Debug) {
    Invoke-Step "APK, debug (cargo tauri android build)" { cargo tauri android build --debug --apk --target aarch64 --ci }
    $kind = "debug"; $name = "R3-Drive-debug.apk"
} else {
    Invoke-Step "APK, release (cargo tauri android build)" { cargo tauri android build --apk --target aarch64 --ci }
    $kind = "release"; $name = "R3-Drive.apk"
}

$apk = Get-ChildItem (Join-Path $root "crates\r3-desktop\gen\android\app\build\outputs\apk") -Recurse -Filter *.apk |
    Where-Object { $_.Directory.Name -eq $kind -and $_.Name -notlike "*unsigned*" } |
    Sort-Object LastWriteTime -Descending | Select-Object -First 1
if (-not $apk) { Write-Log "=== FAILED: no APK found"; exit 1 }
$distDir = Join-Path $root "dist"
New-Item -ItemType Directory -Force -Path $distDir | Out-Null
$out = Join-Path $distDir $name
Copy-Item $apk.FullName $out -Force
Write-Log ("=== DONE: {0} ({1:N1} MB)" -f $out, ((Get-Item $out).Length / 1MB))
