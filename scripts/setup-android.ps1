<#
.SYNOPSIS
  One-time: the tools that build the Android app, all in the tools folder
  (<DevRoot>, nothing on C:).

.DESCRIPTION
  - JDK 21 (Eclipse Temurin)        -> <DevRoot>\jdk\<release>
  - Android command-line tools       -> <DevRoot>\android\sdk\cmdline-tools\latest
  - platform-tools (adb), SDK platform, build-tools and NDK, via sdkmanager.
    This accepts Google's Android SDK licence terms.
  - Rust targets for Android phones (arm) and emulators (x86)
  - tauri-cli, the same minor version as tauri in Cargo.lock
  - <DevRoot>\gradle\gradle.properties: Gradle temp files on <DevRoot>, Kotlin
    compiled inside Gradle (otherwise its daemon writes to %LOCALAPPDATA%\kotlin)
  - User environment: JAVA_HOME, ANDROID_HOME, NDK_HOME, GRADLE_USER_HOME,
    ANDROID_USER_HOME, and adb on PATH

  <DevRoot>: -DevRoot if given, else the R3_DEV_ROOT user variable (saved by
  setup-toolchain.ps1 and this script), else a "dev" folder on the drive this
  repo is on.

  Safe to run again: finished steps are skipped. Log: logs\android-setup.log
  Run: scripts\setup-android.cmd
#>
param(
    [string]$DevRoot = ""
)

if (-not $DevRoot) { $DevRoot = [Environment]::GetEnvironmentVariable("R3_DEV_ROOT", "User") }
if (-not $DevRoot) { $DevRoot = Join-Path (Split-Path -Qualifier $PSScriptRoot) "dev" }

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"   # makes Invoke-WebRequest much faster
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

# ---------- Pinned versions (update together) ----------
$JdkUrl           = "https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.13.1%2B2/OpenJDK21U-jdk_x64_windows_hotspot_21.0.13.1_2.zip"
$JdkName          = "jdk-21.0.13.1+2"
$SdkRepoUrl       = "https://dl.google.com/android/repository"
$CmdlineToolsFile = "commandlinetools-win-17093898_latest.zip"
$NdkVersion       = "30.0.16248370"
# compileSdk / build-tools used by Tauri's Android project template
$SdkPackages      = @("platform-tools", "platforms;android-37.0", "build-tools;37.0.0", "ndk;$NdkVersion")
$RustTargets      = @("aarch64-linux-android", "armv7-linux-androideabi", "i686-linux-android", "x86_64-linux-android")

if ($DevRoot -match '^[Cc]:') { throw "The tools folder must not be on C:. Pick another drive, e.g. -DevRoot D:\dev" }

$root        = Split-Path $PSScriptRoot -Parent
$TmpDir      = Join-Path $DevRoot "tmp"
$JdkHome     = Join-Path $DevRoot "jdk\$JdkName"
$Sdk         = Join-Path $DevRoot "android\sdk"
$AndroidUser = Join-Path $DevRoot "android\user"
$GradleHome  = Join-Path $DevRoot "gradle"
$NdkHome     = Join-Path $Sdk "ndk\$NdkVersion"
$SdkManager  = Join-Path $Sdk "cmdline-tools\latest\bin\sdkmanager.bat"
$Tar         = Join-Path $env:SystemRoot "System32\tar.exe"   # Windows' own tar, which unpacks zips

New-Item -ItemType Directory -Force -Path (Join-Path $root "logs") | Out-Null
$log = Join-Path $root "logs\android-setup.log"
"=== android setup started $(Get-Date)" | Out-File -Encoding utf8 $log

function Write-Log([string]$msg) {
    $msg | Out-File -Append -Encoding utf8 $log
    Write-Host $msg
}

# Runs a native command, sends all its output to the log, and stops on a non-zero exit code.
# (Continue: Windows PowerShell 5 treats redirected stderr as a fatal error under "Stop".)
function Invoke-Native([string]$what, [scriptblock]$cmd) {
    Write-Log "--- $what"
    $ErrorActionPreference = "Continue"
    & $cmd *>&1 | ForEach-Object { "$_" } | Out-File -Append -Encoding utf8 $log
    $exit = $LASTEXITCODE
    $ErrorActionPreference = "Stop"
    if ($exit -ne 0) { throw "$what failed (exit code $exit)" }
}

# A new, empty folder for one download and its unpacked files.
function New-Stage([string]$name) {
    $dir = Join-Path $TmpDir "android-setup\$name"
    if (Test-Path $dir) { Remove-Item -Recurse -Force $dir }
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    return $dir
}

function Assert-Hash([string]$file, [string]$algorithm, [string]$expected) {
    $actual = (Get-FileHash -Algorithm $algorithm $file).Hash
    if ($actual -ne $expected.Trim()) { throw "$algorithm checksum mismatch for $file" }
    Write-Log "$algorithm checksum OK: $(Split-Path $file -Leaf)"
}

try {
    # ---------- 1. Folders + process env (so nothing below touches C:) ----------
    foreach ($d in $TmpDir, $Sdk, $AndroidUser, $GradleHome) { New-Item -ItemType Directory -Force -Path $d | Out-Null }
    $env:TEMP              = $TmpDir
    $env:TMP               = $TmpDir
    $env:JAVA_HOME         = $JdkHome
    $env:ANDROID_HOME      = $Sdk
    $env:NDK_HOME          = $NdkHome
    $env:ANDROID_USER_HOME = $AndroidUser
    $env:GRADLE_USER_HOME  = $GradleHome
    $env:Path = "$JdkHome\bin;$Sdk\platform-tools;$env:Path"

    # ---------- 2. JDK ----------
    if (-not (Test-Path (Join-Path $JdkHome "bin\java.exe"))) {
        $stage = New-Stage "jdk"
        $zip = Join-Path $stage (Split-Path $JdkUrl -Leaf)
        Write-Log "Downloading JDK (~200 MB) ..."
        Invoke-WebRequest -Uri $JdkUrl -OutFile $zip -UseBasicParsing
        Invoke-WebRequest -Uri "$JdkUrl.sha256.txt" -OutFile "$zip.sha256.txt" -UseBasicParsing
        Assert-Hash $zip SHA256 (((Get-Content "$zip.sha256.txt" -Raw).Trim() -split '\s+')[0])
        $out = Join-Path $stage "unpacked"
        New-Item -ItemType Directory -Path $out | Out-Null
        Invoke-Native "unpack JDK" { & $Tar -xf $zip -C $out }
        $top = @(Get-ChildItem $out -Directory)
        if ($top.Count -ne 1 -or -not (Test-Path (Join-Path $top[0].FullName "bin\java.exe"))) { throw "Unexpected JDK zip layout" }
        New-Item -ItemType Directory -Force -Path (Split-Path $JdkHome) | Out-Null
        Move-Item $top[0].FullName $JdkHome
        Remove-Item -Recurse -Force $stage
    } else {
        Write-Log "JDK already present at $JdkHome"
    }

    # ---------- 3. Android command-line tools (sdkmanager) ----------
    if (-not (Test-Path $SdkManager)) {
        $stage = New-Stage "cmdline-tools"
        # Google's package index has the checksum of every SDK download.
        [xml]$repo = (New-Object Net.WebClient).DownloadString("$SdkRepoUrl/repository2-3.xml")
        $complete = $repo.DocumentElement.remotePackage.archives.archive.complete |
            Where-Object { $_.url -eq $CmdlineToolsFile } | Select-Object -First 1
        if (-not $complete) { throw "$CmdlineToolsFile is not in Google's package index" }
        $sha1 = if ($complete.checksum -is [Xml.XmlElement]) { $complete.checksum.'#text' } else { $complete.checksum }
        $zip = Join-Path $stage $CmdlineToolsFile
        Write-Log "Downloading Android command-line tools (~140 MB) ..."
        Invoke-WebRequest -Uri "$SdkRepoUrl/$CmdlineToolsFile" -OutFile $zip -UseBasicParsing
        Assert-Hash $zip SHA1 $sha1
        $out = Join-Path $stage "unpacked"
        New-Item -ItemType Directory -Path $out | Out-Null
        Invoke-Native "unpack command-line tools" { & $Tar -xf $zip -C $out }
        if (-not (Test-Path (Join-Path $out "cmdline-tools\bin\sdkmanager.bat"))) { throw "Unexpected command-line tools zip layout" }
        New-Item -ItemType Directory -Force -Path (Join-Path $Sdk "cmdline-tools") | Out-Null
        Move-Item (Join-Path $out "cmdline-tools") (Join-Path $Sdk "cmdline-tools\latest")
        Remove-Item -Recurse -Force $stage
    } else {
        Write-Log "Command-line tools already present"
    }

    # ---------- 4. SDK packages (platform-tools, platform, build-tools, NDK) ----------
    $yes = @("y") * 50
    Invoke-Native "accept Android SDK licences" { $yes | & $SdkManager "--sdk_root=$Sdk" --licenses }
    # A package file avoids passing "platforms;android-NN" through cmd.exe, where ';' separates arguments.
    $pkgFile = Join-Path (New-Stage "packages") "packages.txt"
    [IO.File]::WriteAllLines($pkgFile, [string[]]$SdkPackages)
    Write-Log "Installing SDK packages (the NDK is ~700 MB) ..."
    Invoke-Native "install $($SdkPackages -join ', ')" { & $SdkManager "--sdk_root=$Sdk" "--package_file=$pkgFile" }
    Remove-Item -Recurse -Force (Split-Path $pkgFile)

    # ---------- 5. Rust targets ----------
    Invoke-Native "Rust Android targets" { rustup target add @RustTargets }

    # ---------- 6. tauri-cli, same minor version as tauri in Cargo.lock ----------
    $lock = Get-Content (Join-Path $root "Cargo.lock") -Raw
    if ($lock -notmatch 'name = "tauri"\r?\nversion = "(\d+)\.(\d+)\.\d+"') { throw "tauri not found in Cargo.lock" }
    $want = "$($Matches[1]).$($Matches[2])"
    $have = ""
    $cargoTauri = Join-Path $env:CARGO_HOME "bin\cargo-tauri.exe"
    if (Test-Path $cargoTauri) { $have = (& $cargoTauri --version) -replace '^tauri-cli\s+', '' }
    if ($have -notlike "$want.*") {
        $buildDir = Join-Path $TmpDir "tauri-cli-build"
        Write-Log "Compiling tauri-cli $want.x (~10-15 minutes) ..."
        Invoke-Native "tauri-cli ~$want" { cargo install tauri-cli --version "~$want" --locked --target-dir $buildDir --color never }
        Remove-Item -Recurse -Force $buildDir -ErrorAction SilentlyContinue
    } else {
        Write-Log "tauri-cli $have already installed"
    }

    # ---------- 7. Machine-local Gradle settings (not in the repo) ----------
    $tmpFwd = $TmpDir -replace '\\', '/'
    $gradleProps = @"
# Written by R3-Drive-V2 scripts/setup-android.ps1 (machine-local, not in the repo).
# Values here override the project's gradle.properties.
# Gradle's temp files go to $TmpDir instead of C:.
org.gradle.jvmargs=-Xmx2048m -Dfile.encoding=UTF-8 -Djava.io.tmpdir=$tmpFwd
# Compile Kotlin inside Gradle: the separate Kotlin daemon writes to %LOCALAPPDATA%\kotlin on C:.
kotlin.compiler.execution.strategy=in-process
"@ -replace "`r`n", "`n"
    # Windows PowerShell 5's "-Encoding UTF8" adds a BOM; write plain UTF-8 instead.
    [IO.File]::WriteAllText((Join-Path $GradleHome "gradle.properties"), $gradleProps, (New-Object Text.UTF8Encoding $false))

    # ---------- 8. Persist user environment ----------
    $vars = [ordered]@{
        JAVA_HOME         = $JdkHome
        ANDROID_HOME      = $Sdk
        NDK_HOME          = $NdkHome
        GRADLE_USER_HOME  = $GradleHome
        ANDROID_USER_HOME = $AndroidUser
        R3_DEV_ROOT       = $DevRoot
    }
    foreach ($name in $vars.Keys) { [Environment]::SetEnvironmentVariable($name, $vars[$name], "User") }
    $platformTools = Join-Path $Sdk "platform-tools"
    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $parts = @()
    if ($userPath) { $parts = @($userPath.Split(";") | Where-Object { $_ -and ($_ -ne $platformTools) }) }
    [Environment]::SetEnvironmentVariable("Path", (($parts + $platformTools) -join ";"), "User")

    # ---------- 9. Report ----------
    Invoke-Native "java" { & (Join-Path $JdkHome "bin\java.exe") -version }
    Invoke-Native "installed SDK packages" { & $SdkManager "--sdk_root=$Sdk" --list_installed }
    Invoke-Native "adb" { & (Join-Path $platformTools "adb.exe") version }
    Invoke-Native "Rust targets" { rustup target list --installed }
    Invoke-Native "tauri-cli" { cargo tauri --version }
    Write-Log "=== DONE. Close and reopen VS Code / terminals so they pick up the new variables."
} catch {
    Write-Log "=== FAILED: $_"
    exit 1
}
