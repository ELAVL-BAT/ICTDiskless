<#
.SYNOPSIS
    Creates a local Hyper-V test lab for ICTDiskless PXE/iPXE/iSCSI testing (IMPLEMENTATION_PLAN.md §14.4).

.DESCRIPTION
    Creates:
      - Hyper-V Internal switch "ICTD-Lab" with host IP 192.168.100.1/24
      - Diskless Generation 2 UEFI VM "ictd-uefi-01" (4 GB RAM, Secure Boot OFF, Network boot first)
      - Diskless Generation 1 BIOS VM "ictd-bios-01" (4 GB RAM, Legacy Network Adapter first)

    Note: Requires an elevated PowerShell prompt and the Hyper-V PowerShell module.
    VirtualBox (Intel PRO/1000) or a physical lab PC on a dedicated switch is recommended for
    full Windows iSCSI boot if Hyper-V's synthetic NIC driver is not boot-critical in your image.

.PARAMETER SwitchName
    Name of the Hyper-V Internal virtual switch. Default: ICTD-Lab.

.PARAMETER HostIp
    Static IPv4 address assigned to the host vEthernet adapter. Default: 192.168.100.1.

.PARAMETER PrefixLength
    IPv4 subnet prefix length for the lab switch. Default: 24.

.PARAMETER Recreate
    Removes and recreates the lab VMs (ictd-uefi-01 and ictd-bios-01) if they already exist.
#>

[CmdletBinding()]
param(
    [string]$SwitchName = "ICTD-Lab",
    [string]$HostIp = "192.168.100.1",
    [int]$PrefixLength = 24,
    [switch]$Recreate
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

function Assert-Administrator {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($identity)
    if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw "New-IctdTestLab.ps1 must be run from an elevated (Administrator) PowerShell prompt."
    }
}

Assert-Administrator

if (-not (Get-Module -ListAvailable -Name Hyper-V)) {
    throw "Hyper-V PowerShell module not found. Enable the Hyper-V feature and management tools first."
}
Import-Module Hyper-V -ErrorAction Stop

# 1. Create or verify Internal switch
$existingSwitch = Get-VMSwitch -Name $SwitchName -ErrorAction SilentlyContinue
if ($null -eq $existingSwitch) {
    Write-Host "[ICTD-Lab] Creating Internal VMSwitch '$SwitchName'..." -ForegroundColor Cyan
    New-VMSwitch -Name $SwitchName -SwitchType Internal | Out-Null
}
else {
    Write-Host "[ICTD-Lab] VMSwitch '$SwitchName' already exists ($($existingSwitch.SwitchType))."
}

# 2. Assign host IPv4 address 192.168.100.1/24 to vEthernet (ICTD-Lab)
$vEthAlias = "vEthernet ($SwitchName)"
$netAdapter = Get-NetAdapter -Name $vEthAlias -ErrorAction SilentlyContinue
if ($null -eq $netAdapter) {
    Start-Sleep -Seconds 2
    $netAdapter = Get-NetAdapter -Name $vEthAlias -ErrorAction Stop
}

$existingIp = Get-NetIPAddress -InterfaceIndex $netAdapter.ifIndex -AddressFamily IPv4 -ErrorAction SilentlyContinue |
    Where-Object { $_.IPAddress -eq $HostIp }
if ($null -eq $existingIp) {
    Write-Host "[ICTD-Lab] Configuring $HostIp/$PrefixLength on '$vEthAlias'..." -ForegroundColor Cyan
    Get-NetIPAddress -InterfaceIndex $netAdapter.ifIndex -AddressFamily IPv4 -ErrorAction SilentlyContinue |
        Remove-NetIPAddress -Confirm:$false -ErrorAction SilentlyContinue
    New-NetIPAddress `
        -InterfaceIndex $netAdapter.ifIndex `
        -IPAddress $HostIp `
        -PrefixLength $PrefixLength `
        -AddressFamily IPv4 | Out-Null
}
else {
    Write-Host "[ICTD-Lab] Host IP $HostIp/$PrefixLength already configured on '$vEthAlias'."
}

function Remove-ExistingLabVm {
    param([string]$VmName)
    $vm = Get-VM -Name $VmName -ErrorAction SilentlyContinue
    if ($null -ne $vm) {
        if ($vm.State -ne "Off") {
            Stop-VM -Name $VmName -TurnOff -Force
        }
        Remove-VM -Name $VmName -Force
    }
}

# 3. Generation 2 UEFI VM: ictd-uefi-01 (no disk, Secure Boot off, Network first)
$uefiVmName = "ictd-uefi-01"
if ($Recreate) {
    Remove-ExistingLabVm -VmName $uefiVmName
}
if ($null -eq (Get-VM -Name $uefiVmName -ErrorAction SilentlyContinue)) {
    Write-Host "[ICTD-Lab] Creating Generation 2 UEFI VM '$uefiVmName'..." -ForegroundColor Cyan
    New-VM `
        -Name $uefiVmName `
        -Generation 2 `
        -MemoryStartupBytes 4GB `
        -NoVHD `
        -SwitchName $SwitchName | Out-Null

    Set-VM -Name $uefiVmName -DynamicMemory -MemoryMinimumBytes 2GB -MemoryMaximumBytes 4GB -ProcessorCount 2
    $uefiNic = Get-VMNetworkAdapter -VMName $uefiVmName
    Set-VMFirmware -VMName $uefiVmName -EnableSecureBoot Off -FirstBootDevice $uefiNic
}
else {
    Write-Host "[ICTD-Lab] VM '$uefiVmName' already exists (use -Recreate to rebuild)."
}

# 4. Generation 1 BIOS VM: ictd-bios-01 (no disk, Legacy Network Adapter first)
$biosVmName = "ictd-bios-01"
if ($Recreate) {
    Remove-ExistingLabVm -VmName $biosVmName
}
if ($null -eq (Get-VM -Name $biosVmName -ErrorAction SilentlyContinue)) {
    Write-Host "[ICTD-Lab] Creating Generation 1 BIOS VM '$biosVmName'..." -ForegroundColor Cyan
    New-VM `
        -Name $biosVmName `
        -Generation 1 `
        -MemoryStartupBytes 4GB `
        -NoVHD `
        -SwitchName $SwitchName | Out-Null

    Set-VM -Name $biosVmName -DynamicMemory -MemoryMinimumBytes 2GB -MemoryMaximumBytes 4GB -ProcessorCount 2

    # Gen1 PXE boot requires a Legacy Network Adapter
    Get-VMNetworkAdapter -VMName $biosVmName | Remove-VMNetworkAdapter
    Add-VMNetworkAdapter -VMName $biosVmName -IsLegacy $true -SwitchName $SwitchName -Name "LegacyPXE" | Out-Null
    Set-VMBios -VMName $biosVmName -StartupOrder @("LegacyNetworkAdapter", "IDE", "CD", "Floppy")
}
else {
    Write-Host "[ICTD-Lab] VM '$biosVmName' already exists (use -Recreate to rebuild)."
}

Write-Host ""
Write-Host "[ICTD-Lab] Lab ready:" -ForegroundColor Green
Write-Host "  Switch      : $SwitchName ($vEthAlias = $HostIp/$PrefixLength)"
Write-Host "  UEFI VM     : $uefiVmName (Gen2, 4GB RAM, Secure Boot OFF, PXE first, no disk)"
Write-Host "  BIOS VM     : $biosVmName (Gen1, 4GB RAM, Legacy NIC PXE first, no disk)"
Write-Host "  Next step   : Configure ICTDiskless bind_ip = $HostIp, dhcp.mode = full, then start a VM."
