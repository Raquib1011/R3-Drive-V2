<#
  Lets devices on your local network reach R3-Drive, and nothing more:
  - opens TCP 7878 (file sharing) and UDP 7879 (the "Nearby" list)
  - only for devices on the same local network (RemoteAddress LocalSubnet)
  - only while connected to a Private network (your home Wi-Fi)
  Internet access and every other program are left exactly as they were.

  Run through Allow-LAN-Access.cmd / Remove-LAN-Access.cmd (they ask for admin).
#>
param([switch]$Remove)
$ErrorActionPreference = "Stop"

# Our own rules (so running this twice doesn't duplicate them).
Get-NetFirewallRule -DisplayName "R3-Drive LAN*" -ErrorAction SilentlyContinue | Remove-NetFirewallRule

if ($Remove) {
    Write-Host "R3-Drive's firewall rules were removed." -ForegroundColor Green
    return
}

# If a Windows Firewall prompt for R3-Drive.exe was cancelled, Windows adds
# "block" rules for it, and block always beats allow. Remove only those.
Get-NetFirewallApplicationFilter |
    Where-Object { $_.Program -like "*\R3-Drive.exe" } |
    Get-NetFirewallRule |
    Where-Object { $_.Action -eq "Block" } |
    Remove-NetFirewallRule

New-NetFirewallRule -DisplayName "R3-Drive LAN (TCP 7878)" -Direction Inbound -Protocol TCP -LocalPort 7878 `
    -RemoteAddress LocalSubnet -Profile Private -Action Allow | Out-Null
New-NetFirewallRule -DisplayName "R3-Drive LAN discovery (UDP 7879)" -Direction Inbound -Protocol UDP -LocalPort 7879 `
    -RemoteAddress LocalSubnet -Profile Private -Action Allow | Out-Null
Write-Host "Allowed R3-Drive on ports 7878/7879 for devices on your local network (Private networks only)." -ForegroundColor Green

# The rules only apply on Private networks. Offer to fix a home network that
# Windows marked as Public. This does not change internet access.
Add-Type -AssemblyName System.Windows.Forms
foreach ($p in Get-NetConnectionProfile | Where-Object { $_.NetworkCategory -eq "Public" }) {
    $msg = "Your network '$($p.Name)' is set to Public, so other devices can't reach R3-Drive on it.`n`n" +
           "Set it to Private? Only do this for a network you trust, like your home Wi-Fi.`n`n" +
           "Your internet keeps working either way."
    $choice = [System.Windows.Forms.MessageBox]::Show($msg, "R3-Drive: allow local network", "YesNo", "Question")
    if ($choice -eq "Yes") {
        Set-NetConnectionProfile -InterfaceIndex $p.InterfaceIndex -NetworkCategory Private
        Write-Host "'$($p.Name)' is now Private." -ForegroundColor Green
    } else {
        Write-Host "Left '$($p.Name)' as Public. R3-Drive won't be reachable on it."
    }
}

Write-Host ""
Write-Host "Current networks:"
Get-NetConnectionProfile | Format-Table Name, NetworkCategory -AutoSize | Out-String | Write-Host
