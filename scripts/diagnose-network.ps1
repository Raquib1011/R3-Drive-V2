# Read-only network check for R3-Drive. Changes nothing. Writes logs\network.log.
$out = Join-Path (Split-Path $PSScriptRoot -Parent) "logs\network.log"
New-Item -ItemType Directory -Force -Path (Split-Path $out) | Out-Null
& {
    "=== $(Get-Date)"
    "--- network profiles"
    Get-NetConnectionProfile | Format-Table Name, InterfaceAlias, NetworkCategory, IPv4Connectivity -AutoSize | Out-String -Width 200
    "--- IPv4 addresses"
    Get-NetIPAddress -AddressFamily IPv4 | Where-Object { $_.IPAddress -notlike "169.254*" } |
        Format-Table InterfaceAlias, IPAddress, PrefixLength -AutoSize | Out-String -Width 200
    "--- firewall profiles"
    Get-NetFirewallProfile | Format-Table Name, Enabled, DefaultInboundAction, AllowLocalFirewallRules -AutoSize | Out-String -Width 200
    "--- R3-Drive port rules"
    Get-NetFirewallRule -DisplayName "R3-Drive LAN*" -ErrorAction SilentlyContinue |
        Format-Table DisplayName, Enabled, Action, Profile -AutoSize | Out-String -Width 200
    "--- rules tied to any R3-Drive.exe"
    Get-NetFirewallApplicationFilter | Where-Object { $_.Program -like "*R3-Drive.exe" } | ForEach-Object {
        $r = $_ | Get-NetFirewallRule
        "{0} | {1} | {2} | {3} | {4} | {5}" -f $r.DisplayName, $r.Direction, $r.Action, $r.Profile, $r.Enabled, $_.Program
    }
    "--- listening on 7878 / 7879"
    Get-NetTCPConnection -LocalPort 7878 -State Listen -ErrorAction SilentlyContinue | ForEach-Object {
        "TCP {0}:{1} pid {2} {3}" -f $_.LocalAddress, $_.LocalPort, $_.OwningProcess, (Get-Process -Id $_.OwningProcess).Path
    }
    Get-NetUDPEndpoint -LocalPort 7879 -ErrorAction SilentlyContinue | ForEach-Object {
        "UDP {0}:{1} pid {2} {3}" -f $_.LocalAddress, $_.LocalPort, $_.OwningProcess, (Get-Process -Id $_.OwningProcess).Path
    }
    "--- security products"
    Get-CimInstance -Namespace root/SecurityCenter2 -ClassName FirewallProduct -ErrorAction SilentlyContinue | ForEach-Object { "Firewall: " + $_.displayName }
    Get-CimInstance -Namespace root/SecurityCenter2 -ClassName AntiVirusProduct -ErrorAction SilentlyContinue | ForEach-Object { "Antivirus: " + $_.displayName }
    "=== done"
} *>&1 | Out-File -Encoding utf8 $out
