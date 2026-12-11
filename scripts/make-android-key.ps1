<#
.SYNOPSIS
  Makes the signing key for the Android app. Run it once.

.DESCRIPTION
  Android only installs signed apps, and an update only installs over the
  old version when both are signed with the same key. This makes that key:

    <DevRoot>\android\keys\r3drive-release.jks     the key
    <DevRoot>\android\keys\keystore.properties     where it is + its password

  <DevRoot> is the tools folder: -DevRoot if given, else the R3_DEV_ROOT user
  variable (saved by the setup scripts), else a "dev" folder on the drive
  this repo is on.

  The password is random and lives only in that folder: never in the repo.
  Back the folder up (a USB stick is fine). If it is lost, friends have to
  uninstall the app once before they can install a newer version.

  It never overwrites an existing key. Needs the JDK from setup-android.cmd.
  Run: scripts\make-android-key.cmd
#>
param(
    [string]$DevRoot = ""
)

if (-not $DevRoot) { $DevRoot = [Environment]::GetEnvironmentVariable("R3_DEV_ROOT", "User") }
if (-not $DevRoot) { $DevRoot = Join-Path (Split-Path -Qualifier $PSScriptRoot) "dev" }

$ErrorActionPreference = "Stop"
$keysDir = Join-Path $DevRoot "android\keys"
$store = Join-Path $keysDir "r3drive-release.jks"
$props = Join-Path $keysDir "keystore.properties"

if ((Test-Path $store) -or (Test-Path $props)) {
    Write-Host "A key already exists in $keysDir; nothing changed."
    Write-Host "(Delete that folder only if you really want a new key.)"
    exit 0
}

$javaHome = [Environment]::GetEnvironmentVariable("JAVA_HOME", "User")
if (-not $javaHome) { $javaHome = Join-Path $DevRoot "jdk\jdk-21.0.13.1+2" }
$keytool = Join-Path $javaHome "bin\keytool.exe"
if (-not (Test-Path $keytool)) {
    Write-Host "keytool not found at $keytool. Run scripts\setup-android.cmd first."
    exit 1
}

New-Item -ItemType Directory -Force -Path $keysDir | Out-Null

# 32 random letters and digits.
$chars = [char[]]"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnpqrstuvwxyz23456789"
$bytes = New-Object byte[] 32
[System.Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
$password = -join ($bytes | ForEach-Object { $chars[$_ % $chars.Length] })

# keytool reads the password from an environment variable, so it never
# appears on a command line.
$env:R3_KEY_PASS = $password
try {
    & $keytool -genkeypair -keystore $store -storetype PKCS12 -alias r3drive `
        -keyalg RSA -keysize 4096 -validity 10000 -dname "CN=R3-Drive" `
        -storepass:env R3_KEY_PASS -keypass:env R3_KEY_PASS
    if ($LASTEXITCODE -ne 0) { Write-Host "keytool failed."; exit 1 }
} finally {
    Remove-Item env:R3_KEY_PASS -ErrorAction SilentlyContinue
}

@(
    "# R3-Drive Android signing key. Keep this folder private and backed up."
    "storeFile=$($store -replace '\\', '/')"
    "storePassword=$password"
    "keyAlias=r3drive"
    "keyPassword=$password"
) | Set-Content -Encoding ascii $props

Write-Host "Signing key made in $keysDir"
Write-Host "Back that folder up somewhere safe."
