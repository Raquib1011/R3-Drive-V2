# One-time: tools for building the Rust (Leptos) UI. Everything installs into
# CARGO_HOME / RUSTUP_HOME (the tools folder from setup-toolchain.ps1), nothing on C:. Log: logs\tools.log
# Continue: cargo writes progress to stderr, which Windows PowerShell 5 would
# otherwise treat as a fatal error when redirected.
$ErrorActionPreference = "Continue"
$root = Split-Path $PSScriptRoot -Parent
Set-Location $root
New-Item -ItemType Directory -Force -Path logs | Out-Null
$log = Join-Path $root "logs\tools.log"
"=== ui tools setup started $(Get-Date)" | Out-File -Encoding utf8 $log

function Run($what, [scriptblock]$cmd) {
    "--- $what" | Out-File -Append -Encoding utf8 $log
    & $cmd *>&1 | Out-File -Append -Encoding utf8 $log
    if ($LASTEXITCODE -ne 0) { "=== FAILED: $what" | Out-File -Append -Encoding utf8 $log; exit 1 }
}

Run "wasm target" { rustup target add wasm32-unknown-unknown }
Run "resolve dependencies" { cargo metadata --format-version 1 --color never | Out-Null }

# wasm-bindgen-cli must match the wasm-bindgen version in Cargo.lock exactly.
$lock = Get-Content (Join-Path $root "Cargo.lock") -Raw
if ($lock -notmatch 'name = "wasm-bindgen"\r?\nversion = "([^"]+)"') {
    "=== FAILED: wasm-bindgen not found in Cargo.lock" | Out-File -Append -Encoding utf8 $log; exit 1
}
$wbv = $Matches[1]
"wasm-bindgen version: $wbv" | Out-File -Append -Encoding utf8 $log

Run "wasm-bindgen-cli $wbv" { cargo install wasm-bindgen-cli --version $wbv --locked --color never }
Run "trunk" { cargo install trunk --locked --color never }
"=== DONE" | Out-File -Append -Encoding utf8 $log
