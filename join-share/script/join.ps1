# MetaService join script for Windows. Served by the hub with the four placeholders filled in.
# The owner pastes one line in an ELEVATED PowerShell (Run as Administrator):
#   irm https://<hub>/j/<link>?os=windows&cpu=x86_64 | iex
# It installs WireGuard if missing, generates a WireGuard keypair, registers with the hub,
# waits for operator approval, downloads & verifies the helper, installs the tunnel service
# and the logon task, enrolls, and starts the helper.
# The script never reads a password: everything it needs admin for is this one elevation.

$ErrorActionPreference = 'Stop'
$LINK = '@LINK@'
$PUBLIC_URL = '@PUBLIC_URL@'
$WANT_OS = '@OS@'
$WANT_CPU = '@CPU@'

function Say($text) { Write-Host "join: $text" }
function Fail($text) { Write-Host "join: FAILED: $text"; exit 1 }

# --- checks -------------------------------------------------------------------------------------
if ($env:PROCESSOR_ARCHITECTURE -notmatch 'AMD64|ARM64') { Fail "this CPU ($env:PROCESSOR_ARCHITECTURE) does not match the link ($WANT_CPU)." }
$IsAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $IsAdmin) { Fail "this PowerShell is not elevated. Right-click PowerShell and choose 'Run as administrator', then paste the command again." }

$JoinHome = "$env:USERPROFILE\.metaservice-join"
$HelperExe = "$JoinHome\bin\metaservice-agent.exe"
$ArchDir = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { 'arm64' } else { 'x86_64' }

# --- an old join leaves first (the same question the Linux script asks) -------------------------
if (Test-Path "$JoinHome\joined.env") {
  Say "This computer is already joined (state in $JoinHome)."
  $answer = Read-Host 'Leave that join first, then join again? [y/N]'
  if ($answer -ne 'y' -and $answer -ne 'Y') { Fail "the old join is still there, so nothing was joined." }
  Say "Leaving the old join:"
  if (Test-Path "$JoinHome\leave.ps1") { & "$JoinHome\leave.ps1" } else { Fail "the old join's leave script is missing; remove $JoinHome by hand." }
  if (Test-Path $JoinHome) { Fail "the old join is still there after leaving it." }
  Say "Old join removed. Joining again:"
}

# --- WireGuard ----------------------------------------------------------------------------------
$WgExe = "$env:ProgramFiles\WireGuard\wireguard.exe"
$WgCli = "$env:ProgramFiles\WireGuard\wg.exe"
if (-not (Test-Path $WgExe)) {
  Say "Installing WireGuard (winget)..."
  winget install --id WireGuard.WireGuard --accept-source-agreements --accept-package-agreements 2>&1 | Out-Null
  if (-not (Test-Path $WgExe)) { Fail "WireGuard did not install. Install it from https://wireguard.com/install and run this command again." }
}
if (-not (Test-Path $WgCli)) { Fail "WireGuard CLI (wg.exe) not found at $WgCli." }

# --- generate WireGuard keypair and measure host share ------------------------------------------
$WgPrivKey = (& $WgCli genkey).Trim()
if (-not $WgPrivKey) { Fail "could not generate WireGuard private key." }
$WgPubKey = ($WgPrivKey | & $WgCli pubkey).Trim()
if (-not $WgPubKey) { Fail "could not derive WireGuard public key." }

$Cores = [int]$env:NUMBER_OF_PROCESSORS
if ($Cores -lt 1) { $Cores = 1 }
$Cs = Get-CimInstance Win32_ComputerSystem
$RamMb = [int][Math]::Floor($Cs.TotalPhysicalMemory / 1MB)
$Drive = Get-PSDrive -Name C
$DiskGb = [int][Math]::Floor($Drive.Free / 1GB)

# --- register with the hub ----------------------------------------------------------------------
$RegisterBody = @{
  wg_public_key = $WgPubKey
  os = $WANT_OS
  cpu = $WANT_CPU
  hostname = $env:COMPUTERNAME
  share = @{
    cores = $Cores
    ram_mb = $RamMb
    disk_gb = $DiskGb
  }
} | ConvertTo-Json -Depth 4

$Register = Invoke-RestMethod -Method Post -Uri "$PUBLIC_URL/j/$LINK/register" -ContentType 'application/json' -Body $RegisterBody
$PendingId = $Register.pending
$PendingSecret = $Register.secret
$Code = $Register.code

Say "Your code: $Code  — type it in the panel under 'Waiting for approval'."
Say "Waiting for the approval..."

# --- wait for approval, then fetch the helper and build tunnel config ---------------------------
$Deadline = (Get-Date).AddMinutes(15)
$Approved = $null
$StatusUrl = "$PUBLIC_URL/j/$LINK/status?pending=$PendingId&secret=$PendingSecret"
while ((Get-Date) -lt $Deadline) {
  Start-Sleep -Seconds 5
  try { $Approved = Invoke-RestMethod -Uri $StatusUrl } catch { continue }
  if ($Approved.state -eq 'approved') { break }
  if ($Approved.state -eq 'refused') { Fail "the operator refused this join." }
  if ($Approved.state -eq 'expired') { Fail "this join request expired." }
}
if (-not $Approved -or $Approved.state -ne 'approved') { Fail "the approval never came within 15 minutes." }

# --- helper download + SHA-256 verification -----------------------------------------------------
New-Item -ItemType Directory -Force -Path "$JoinHome\bin", "$JoinHome\state" | Out-Null
$DownloadUrl = if ($Approved.download.url) { $Approved.download.url } else { "$PUBLIC_URL/dl/windows-$ArchDir/metaservice-agent?pending=$PendingId&secret=$PendingSecret" }
Say "Downloading the helper for Windows $ArchDir..."
Invoke-WebRequest -Uri $DownloadUrl -OutFile "$HelperExe" -UseBasicParsing
if ($Approved.download.sha256) {
  $ActualHash = (Get-FileHash -Path "$HelperExe" -Algorithm SHA256).Hash.ToLowerInvariant()
  if ($ActualHash -ne $Approved.download.sha256.ToLowerInvariant()) {
    Remove-Item -Force "$HelperExe" -ErrorAction SilentlyContinue
    Fail "downloaded helper checksum mismatch."
  }
}

# --- WireGuard tunnel config + service ----------------------------------------------------------
$WgConf = @"
[Interface]
PrivateKey = $WgPrivKey
Address = $($Approved.wireguard.address)

[Peer]
PublicKey = $($Approved.wireguard.hub_public_key)
Endpoint = $($Approved.wireguard.endpoint)
AllowedIPs = $($Approved.wireguard.allowed_ips)
PersistentKeepalive = $($Approved.wireguard.keepalive)
"@
Set-Content -Path "$JoinHome\mesh.conf" -Value $WgConf -Encoding Ascii

Say "Installing the tunnel service..."
& $WgExe /installtunnelservice "$JoinHome\mesh.conf" 2>&1 | Out-Null
if ($LASTEXITCODE -ne 0) { Fail "the tunnel service did not install (wireguard.exe exit $LASTEXITCODE)." }

# --- enrol + scheduled task ---------------------------------------------------------------------
$TokenFile = "$JoinHome\state\enrollment.token"
Set-Content -Path $TokenFile -Value $Approved.machine.enrollment_token -NoNewline -Encoding Ascii
Say "Enrolling..."
& $HelperExe enroll --root $Approved.machine.parent_url --name $Approved.machine.name --enrollment-token-file $TokenFile --state-dir "$JoinHome\state" 2>&1 | Out-Null
$EnrollExit = $LASTEXITCODE
Remove-Item -Force $TokenFile -ErrorAction SilentlyContinue
if ($EnrollExit -ne 0) { Fail "the helper did not enrol (exit $EnrollExit)." }

$RunArgs = "run --bind $($Approved.machine.helper_bind) --port $($Approved.machine.helper_port) --state-dir `"$JoinHome\state`""
$Action = New-ScheduledTaskAction -Execute $HelperExe -Argument $RunArgs
$Trigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
Register-ScheduledTask -TaskName 'MetaServiceHelper' -Action $Action -Trigger $Trigger -Description 'MetaService helper (joined machine)' -Force | Out-Null
Start-ScheduledTask -TaskName 'MetaServiceHelper'
Start-Sleep -Seconds 3

$Task = Get-ScheduledTask -TaskName 'MetaServiceHelper' -ErrorAction SilentlyContinue
if (-not $Task -or $Task.State -eq 'Running') { Say "Helper is running." } else { Say "Helper task state: $($Task.State) (check it if the machine stays offline in the panel)." }

Say ""
Say "Joined as $($Approved.machine.name). It shows as online in the panel in a few seconds."
Say "To leave later: run $JoinHome\leave.ps1 as administrator."
