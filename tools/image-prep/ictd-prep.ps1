<#
.SYNOPSIS
    Prepares a Windows master image for ICTDiskless iSCSI network booting (IMPLEMENTATION_PLAN.md §10.4).

.DESCRIPTION
    Run as Administrator INSIDE the master Windows installation (during an install/edit session,
    or on a reference PC prior to Disk2vhd capture with -EnableIscsiBoot).

    Steps performed:
      1. Disable hibernation and Fast Startup (HiberbootEnabled = 0).
      2. Disable automatic pagefile and clear pagefile settings.
      3. Disable System Restore on C:\.
      4. Disable scheduled disk defragmentation.
      5. Disable physical NIC power management and set PnPCapabilities = 24.
      6. Disable Energy-Efficient Ethernet (*EEE = 0) on physical NICs.
      7. Configure bcdedit to disable Automatic Repair / boot status failure prompts.
      8. Set Windows Update policy to prevent boot-time update storms in restore mode.
      9. Set Microsoft iSCSI Initiator timeouts (MaxRequestHoldTime = 120, LinkDownTime = 30).
     10. Tune Defender catchup scans for fast diskless boot (when Defender is active).
     11. (-EnableIscsiBoot) Set msiscsi and active physical NIC driver Start = 0 (boot-start).
     12. Install ictd-agent.exe to C:\Program Files\ICTDiskless\ and register ICTDisklessAgent service.
     13. (-Finalize) Clean temp files, event logs, DNS cache, and remove client.json.

.PARAMETER EnableIscsiBoot
    Also configures msiscsi and the active physical wired NIC driver for boot-start (Start = 0).
    Use this for Method B (converting a local disk installation before Disk2vhd capture).

.PARAMETER Finalize
    Performs final cleanup before shutting down and committing the master image: clears temp files,
    clears Windows event logs, flushes DNS, and deletes C:\ProgramData\ICTDiskless\client.json.

.PARAMETER AgentExePath
    Path to ictd-agent.exe to install into C:\Program Files\ICTDiskless\. Defaults to .\ictd-agent.exe.
#>

[CmdletBinding()]
param(
    [switch]$EnableIscsiBoot,
    [switch]$Finalize,
    [string]$AgentExePath = ".\ictd-agent.exe"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

function Assert-Administrator {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($identity)
    if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw "ictd-prep.ps1 must be run from an elevated (Administrator) PowerShell prompt."
    }
}

function Set-RegistryDword {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$Name,
        [Parameter(Mandatory = $true)][int]$Value
    )
    if (-not (Test-Path -LiteralPath $Path)) {
        New-Item -Path $Path -Force | Out-Null
    }
    New-ItemProperty -Path $Path -Name $Name -Value $Value -PropertyType DWord -Force | Out-Null
}

function Write-Step {
    param([string]$Message)
    Write-Host "[ICTD-Prep] $Message" -ForegroundColor Cyan
}

Assert-Administrator

# 1. Disable hibernation and Fast Startup (required so L1 offline hostname injection is never bypassed)
Write-Step "Disabling hibernation and Fast Startup..."
& powercfg.exe /h off | Out-Null
Set-RegistryDword `
    -Path "HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Power" `
    -Name "HiberbootEnabled" `
    -Value 0

# 2. Disable pagefile to avoid network paging and writeback bloat
Write-Step "Disabling automatic pagefile..."
try {
    $cs = Get-CimInstance -ClassName Win32_ComputerSystem
    if ($cs.AutomaticManagedPagefile) {
        Set-CimInstance -InputObject $cs -Property @{ AutomaticManagedPagefile = $false } | Out-Null
    }
    Get-CimInstance -ClassName Win32_PageFileSetting -ErrorAction SilentlyContinue |
        Remove-CimInstance -ErrorAction SilentlyContinue
    $memMgmt = "HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management"
    if (Test-Path -LiteralPath $memMgmt) {
        Set-ItemProperty -Path $memMgmt -Name "PagingFiles" -Value ([string[]]@()) -ErrorAction SilentlyContinue
    }
}
catch {
    Write-Warning "Could not fully clear pagefile configuration: $($_.Exception.Message)"
}

# 3. Disable System Restore
Write-Step "Disabling System Restore on C:\..."
try {
    Disable-ComputerRestore -Drive "C:\" -ErrorAction Stop
}
catch {
    Write-Warning "Disable-ComputerRestore reported: $($_.Exception.Message)"
}

# 4. Disable scheduled defragmentation / trim
Write-Step "Disabling ScheduledDefrag task..."
try {
    & schtasks.exe /Change /TN "\Microsoft\Windows\Defrag\ScheduledDefrag" /Disable 2>&1 | Out-Null
}
catch {
    Write-Warning "Could not disable ScheduledDefrag: $($_.Exception.Message)"
}

# 5. Disable NIC power management (prevent link sleep -> disk loss -> BSOD)
Write-Step "Disabling physical NIC power management and setting PnPCapabilities=24..."
$physicalNics = @()
if (Get-Command Get-NetAdapter -ErrorAction SilentlyContinue) {
    $physicalNics = @(Get-NetAdapter -Physical -ErrorAction SilentlyContinue)
    if (Get-Command Disable-NetAdapterPowerManagement -ErrorAction SilentlyContinue) {
        foreach ($nic in $physicalNics) {
            try {
                Disable-NetAdapterPowerManagement -Name $nic.Name -ErrorAction SilentlyContinue
            }
            catch {
                Write-Warning "Disable-NetAdapterPowerManagement failed for '$($nic.Name)': $($_.Exception.Message)"
            }
        }
    }
}
else {
    Write-Warning "Get-NetAdapter cmdlet not available on this Windows build; falling back to registry PnPCapabilities=24."
}

$nicClassRoot = "HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4d36e972-e325-11ce-bfc1-08002be10318}"
if (Test-Path -LiteralPath $nicClassRoot) {
    $nicGuids = @($physicalNics | ForEach-Object { $_.InterfaceGuid })
    Get-ChildItem -Path $nicClassRoot -ErrorAction SilentlyContinue | ForEach-Object {
        $props = Get-ItemProperty -Path $_.PSPath -ErrorAction SilentlyContinue
        if ($null -ne $props -and ($props.PSObject.Properties.Name -contains "NetCfgInstanceId")) {
            if ($nicGuids.Count -eq 0 -or $nicGuids -contains $props.NetCfgInstanceId) {
                Set-RegistryDword -Path $_.PSPath -Name "PnPCapabilities" -Value 24
            }
        }
    }
}

# 6. Disable Energy-Efficient Ethernet (*EEE) / Green Ethernet
Write-Step "Disabling Energy-Efficient Ethernet (*EEE) on physical NICs..."
if ($physicalNics.Count -gt 0 -and (Get-Command Get-NetAdapterAdvancedProperty -ErrorAction SilentlyContinue) -and (Get-Command Set-NetAdapterAdvancedProperty -ErrorAction SilentlyContinue)) {
    foreach ($nic in $physicalNics) {
        foreach ($kw in @("*EEE", "EEE", "*GreenEthernet")) {
            $adv = Get-NetAdapterAdvancedProperty -Name $nic.Name -RegistryKeyword $kw -ErrorAction SilentlyContinue
            if ($null -ne $adv) {
                try {
                    Set-NetAdapterAdvancedProperty -Name $nic.Name -RegistryKeyword $kw -RegistryValue 0 -ErrorAction Stop
                    Write-Host "  Set $kw = 0 on '$($nic.Name)'"
                }
                catch {
                    Write-Warning "Could not set $kw = 0 on '$($nic.Name)': $($_.Exception.Message)"
                }
            }
        }
    }
}
elseif (Test-Path -LiteralPath $nicClassRoot) {
    Get-ChildItem -Path $nicClassRoot -ErrorAction SilentlyContinue | ForEach-Object {
        $props = Get-ItemProperty -Path $_.PSPath -ErrorAction SilentlyContinue
        if ($null -ne $props) {
            foreach ($kw in @("*EEE", "EEE", "*GreenEthernet")) {
                if ($props.PSObject.Properties.Name -contains $kw) {
                    Set-ItemProperty -Path $_.PSPath -Name $kw -Value "0" -ErrorAction SilentlyContinue
                    Write-Host "  Set registry $kw = 0 under $($_.PSChildName)"
                }
            }
        }
    }
}

# 7. Boot recovery policy (prevent Automatic Repair loop after unclean power loss)
Write-Step "Configuring bcdedit recovery policy..."
& bcdedit.exe /set "{default}" recoveryenabled No | Out-Null
& bcdedit.exe /set "{default}" bootstatuspolicy IgnoreAllFailures | Out-Null

# 8. Windows Update policy (prevent update storms at every restore-mode boot)
Write-Step "Setting Windows Update policy (disable automatic updates in restore mode)..."
$wuAuPath = "HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU"
Set-RegistryDword -Path $wuAuPath -Name "NoAutoUpdate" -Value 1
Set-RegistryDword -Path $wuAuPath -Name "AUOptions" -Value 2

# 9. iSCSI Initiator timeouts (MaxRequestHoldTime = 120s, LinkDownTime = 30s)
Write-Step "Configuring Microsoft iSCSI Initiator timeouts (MaxRequestHoldTime=120, LinkDownTime=30)..."
$scsiClassRoot = "HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4D36E97B-E325-11CE-BFC1-08002BE10318}"
$iscsiConfigured = $false
if (Test-Path -LiteralPath $scsiClassRoot) {
    Get-ChildItem -Path $scsiClassRoot -ErrorAction SilentlyContinue | ForEach-Object {
        $props = Get-ItemProperty -Path $_.PSPath -ErrorAction SilentlyContinue
        $desc = if ($null -ne $props -and ($props.PSObject.Properties.Name -contains "DriverDesc")) {
            [string]$props.DriverDesc
        } else { "" }
        $matchId = if ($null -ne $props -and ($props.PSObject.Properties.Name -contains "MatchingDeviceId")) {
            [string]$props.MatchingDeviceId
        } else { "" }

        if ($desc -like "*iSCSI*" -or $matchId -like "*iscsi*") {
            $paramKey = Join-Path $_.PSPath "Parameters"
            Set-RegistryDword -Path $paramKey -Name "MaxRequestHoldTime" -Value 120
            Set-RegistryDword -Path $paramKey -Name "LinkDownTime" -Value 30
            $iscsiConfigured = $true
            Write-Host "  Updated iSCSI parameters under $paramKey"
        }
    }
}
if (-not $iscsiConfigured) {
    Write-Warning "Microsoft iSCSI Initiator class key not found under $scsiClassRoot; iSCSI timeouts were not applied."
}

# 10. Optional Defender boot optimization
Write-Step "Tuning Windows Defender catchup scans for fast boot..."
try {
    if (Get-Command Set-MpPreference -ErrorAction SilentlyContinue) {
        Set-MpPreference -DisableCatchupFullScan $true -DisableCatchupQuickScan $true -ErrorAction SilentlyContinue
    }
}
catch {
    Write-Warning "Could not adjust Defender preferences (Tamper Protection may be active): $($_.Exception.Message)"
}

# 11. Optional: Enable iSCSI boot-start drivers (Method B: local disk -> Disk2vhd / VM VHDX)
if ($EnableIscsiBoot) {
    Write-Step "Enabling boot-start (Start=0) for iScsiPrt (msiscsi.sys) and active wired NIC driver..."
    $iscsiSys = Join-Path $env:SystemRoot "System32\drivers\msiscsi.sys"
    if (-not (Test-Path -LiteralPath $iscsiSys)) {
        Write-Warning "CRITICAL: $iscsiSys is missing — this Windows build cannot boot over iSCSI!"
    }

    $iscsiPrtKey = "HKLM:\SYSTEM\CurrentControlSet\Services\iScsiPrt"
    if (Test-Path -LiteralPath $iscsiPrtKey) {
        Set-RegistryDword -Path $iscsiPrtKey -Name "Start" -Value 0
        Write-Host "  Set Start = 0 for kernel iSCSI port driver 'iScsiPrt'"
    }
    else {
        Write-Warning "CRITICAL: iScsiPrt kernel driver key not found at $iscsiPrtKey — image cannot boot over iSCSI!"
    }

    $msiscsiSvcKey = "HKLM:\SYSTEM\CurrentControlSet\Services\MSiSCSI"
    if (Test-Path -LiteralPath $msiscsiSvcKey) {
        Set-RegistryDword -Path $msiscsiSvcKey -Name "Start" -Value 2
        Write-Host "  Set Start = 2 (Auto) for 'MSiSCSI' service"
    }
    else {
        Write-Warning "MSiSCSI service key not found at $msiscsiSvcKey"
    }

    $activeWired = @(Get-CimInstance -ClassName Win32_NetworkAdapter -ErrorAction SilentlyContinue |
        Where-Object { $_.PhysicalAdapter -eq $true -and $_.NetConnectionStatus -eq 2 -and -not [string]::IsNullOrWhiteSpace($_.ServiceName) })

    if ($activeWired.Count -eq 0) {
        $activeWired = @(Get-CimInstance -ClassName Win32_NetworkAdapter -ErrorAction SilentlyContinue |
            Where-Object { $_.PhysicalAdapter -eq $true -and -not [string]::IsNullOrWhiteSpace($_.ServiceName) })
    }

    foreach ($wmiNic in $activeWired) {
        $svcName = $wmiNic.ServiceName
        $svcKey = "HKLM:\SYSTEM\CurrentControlSet\Services\$svcName"
        if (Test-Path -LiteralPath $svcKey) {
            Set-RegistryDword -Path $svcKey -Name "Start" -Value 0
            Write-Host "  Set Start = 0 for NIC service '$svcName' ($($wmiNic.Name))"
        }
    }
}

# 12. Install ictd-agent.exe and register ICTDisklessAgent service
$agentExplicitlyPassed = $PSBoundParameters.ContainsKey("AgentExePath")
if (Test-Path -LiteralPath $AgentExePath) {
    Write-Step "Installing ictd-agent.exe to C:\Program Files\ICTDiskless\..."
    $installDir = "C:\Program Files\ICTDiskless"
    New-Item -Path $installDir -ItemType Directory -Force | Out-Null
    $destAgent = Join-Path $installDir "ictd-agent.exe"

    $existingSvc = Get-Service -Name "ICTDisklessAgent" -ErrorAction SilentlyContinue
    if ($null -ne $existingSvc -and $existingSvc.Status -ne "Stopped") {
        Stop-Service -Name "ICTDisklessAgent" -Force -ErrorAction SilentlyContinue
        $existingSvc.WaitForStatus("Stopped", [TimeSpan]::FromSeconds(10))
    }

    Copy-Item -LiteralPath $AgentExePath -Destination $destAgent -Force
    & $destAgent install-service
    if ($LASTEXITCODE -ne 0) {
        throw "ictd-agent.exe install-service failed with exit code $LASTEXITCODE"
    }
    & sc.exe failure ICTDisklessAgent reset= 86400 actions= restart/5000/restart/5000/restart/5000 | Out-Null
}
elseif ($agentExplicitlyPassed) {
    throw "Specified AgentExePath not found: $AgentExePath"
}
else {
    Write-Warning "ictd-agent.exe not found at '$AgentExePath'; skipping agent service installation."
}

# 13. Finalize cleanup before sealing/committing master image
if ($Finalize) {
    Write-Step "Running -Finalize cleanup..."
    foreach ($tempDir in @($env:TEMP, "C:\Windows\Temp")) {
        if (-not [string]::IsNullOrWhiteSpace($tempDir) -and (Test-Path -LiteralPath $tempDir)) {
            Get-ChildItem -Path $tempDir -Force -ErrorAction SilentlyContinue |
                Remove-Item -Recurse -Force -ErrorAction SilentlyContinue
        }
    }

    Write-Step "Clearing Windows Event Logs..."
    try {
        $logs = & wevtutil.exe el 2>$null
        foreach ($logName in $logs) {
            if (-not [string]::IsNullOrWhiteSpace($logName)) {
                & wevtutil.exe cl "$logName" 2>$null | Out-Null
            }
        }
    }
    catch {
        Write-Warning "Some event logs could not be cleared: $($_.Exception.Message)"
    }

    Write-Step "Flushing DNS cache and removing any residual client.json..."
    & ipconfig.exe /flushdns | Out-Null
    $clientJson = "C:\ProgramData\ICTDiskless\client.json"
    if (Test-Path -LiteralPath $clientJson) {
        Remove-Item -LiteralPath $clientJson -Force
        Write-Host "  Removed $clientJson"
    }
}

Write-Step "Image preparation complete. Shut down cleanly before committing or capturing the master VHDX."
