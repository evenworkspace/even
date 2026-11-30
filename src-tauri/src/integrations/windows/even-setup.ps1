# Even Computer: first-logon setup for Windows guests. Runs once from the
# unattend stick. Writes its step to C:\even\phase.txt so Even (and agents)
# can follow along; Even reads it over SSH once sshd is up.
$ErrorActionPreference = 'Continue'
New-Item -ItemType Directory -Force -Path C:\even | Out-Null
Start-Transcript -Path C:\even\setup.log -Append | Out-Null
function Phase($p) { Set-Content -Path C:\even\phase.txt -Value $p; Write-Output "== $p $(Get-Date -Format s)" }
$src = Split-Path -Parent $MyInvocation.MyCommand.Path

Phase 'installing-drivers'
# virtio drivers (network card, GPU, input, RNG, balloon) from the stick. Without the
# network driver the guest has no NIC, so SSH would be unreachable.
$drv = Join-Path $src 'drivers'
if (Test-Path $drv) { pnputil.exe /add-driver "$drv\*.inf" /subdirs /install | Out-Null }
Start-Sleep -Seconds 5

Phase 'installing-ssh'
# OpenSSH server (Win32-OpenSSH, shipped on the stick so no download is needed).
$msi = Get-ChildItem -Path $src -Filter 'OpenSSH*.msi' | Select-Object -First 1
if ($msi) { Start-Process msiexec.exe -Wait -ArgumentList "/i `"$($msi.FullName)`" /qn /norestart" }
$sshd = Get-Service -Name sshd -ErrorAction SilentlyContinue
if (-not $sshd) {
  # Fallback: the Windows optional feature (needs internet).
  Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0 | Out-Null
}
New-ItemProperty -Path 'HKLM:\SOFTWARE\OpenSSH' -Name DefaultShell -Value 'C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe' -PropertyType String -Force | Out-Null
Set-Service -Name sshd -StartupType Automatic
Start-Service sshd
New-NetFirewallRule -Name even-sshd -DisplayName 'Even Computer SSH' -Protocol TCP -LocalPort 22 -Action Allow -Profile Any -ErrorAction SilentlyContinue | Out-Null
# Even's key for the admin account.
$keys = 'C:\ProgramData\ssh\administrators_authorized_keys'
New-Item -ItemType Directory -Force -Path C:\ProgramData\ssh | Out-Null
Copy-Item -Path (Join-Path $src 'authorized_keys') -Destination $keys -Force
icacls.exe $keys /inheritance:r /grant 'Administrators:F' /grant 'SYSTEM:F' | Out-Null
Restart-Service sshd

Phase 'configuring'
# Never sleep, blank or lock: a locked screen blinds agents (and the pane).
powercfg /change monitor-timeout-ac 0
powercfg /change standby-timeout-ac 0
powercfg /change hibernate-timeout-ac 0
powercfg /hibernate off
New-Item -Path 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\Personalization' -Force | Out-Null
Set-ItemProperty -Path 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\Personalization' -Name NoLockScreen -Value 1 -Type DWord
Set-ItemProperty -Path 'HKCU:\Control Panel\Desktop' -Name ScreenSaveActive -Value 0
# Quiet first-run noise.
New-Item -Path 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\CloudContent' -Force | Out-Null
Set-ItemProperty -Path 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\CloudContent' -Name DisableWindowsConsumerFeatures -Value 1 -Type DWord
# Private network profile so local tools behave.
Get-NetConnectionProfile -ErrorAction SilentlyContinue | Set-NetConnectionProfile -NetworkCategory Private -ErrorAction SilentlyContinue

Phase 'ready'
Stop-Transcript | Out-Null
