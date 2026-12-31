#Requires -Version 5.1 -PSEdition Desktop
#Requires -RunAsAdministrator
# Installs the MeshNet agent as a scheduled task that connects at every start of Windows.
#   .\install.ps1 -Join '<join line>' [-Name <name>]
#   .\install.ps1 -Uninstall
# Run again with a newer package, it replaces the programs and keeps the keys.
# If Windows does not allow scripts: powershell -ExecutionPolicy Bypass -File .\install.ps1 ...
[CmdletBinding(DefaultParameterSetName = 'Install')]
param(
    [Parameter(Mandatory, ParameterSetName = 'Install')][string]$Join,
    [Parameter(ParameterSetName = 'Install')][string]$Name,
    [Parameter(Mandatory, ParameterSetName = 'Uninstall')][switch]$Uninstall
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# Asked from Windows, because a user can change what $env:ProgramFiles says.
$programs = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'MeshNet'
$data = Join-Path ([Environment]::GetFolderPath('CommonApplicationData')) 'MeshNet'
$cmd = Join-Path ([Environment]::GetFolderPath('System')) 'cmd.exe'
$agent = "$programs\meshnet-agent.exe"
$runner = "$programs\run.cmd"
$keys = "$data\node"
$log = "$data\agent.log"
$oldLog = "$data\agent.old.log"
$taskName = 'MeshNet'
$ruleName = 'MeshNet ping'
$card = 'meshnet0'

# The line and the name go into a file that cmd.exe runs, so nothing else may be in them.
function Test-JoinLine([string]$line) {
    $hex = '[0-9a-fA-F]{64}'
    $address = '(?:[A-Za-z0-9._-]+|\[[0-9a-fA-F:.]+\]):[1-9][0-9]{0,4}'
    $line -cmatch "\Ahttps://$address#$hex,(?:public-ca|sha256:$hex(?:,sha256:$hex)*)\z"
}

function Test-DeviceName([string]$name) {
    $name -cmatch '\A[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\z'
}

# "OFFICE_PC" becomes "office-pc".
function ConvertTo-DeviceName([string]$computer) {
    $clean = $computer.Split('.')[0].ToLowerInvariant() -creplace '[^a-z0-9-]+', '-'
    $clean.Substring(0, [Math]::Min(63, $clean.Length)).Trim('-')
}

# "10.77.0.2" and 24 become "10.77.0.0/24".
function Get-Network([string]$address, [int]$length) {
    $bytes = [Net.IPAddress]::Parse($address).GetAddressBytes()
    for ($i = 0; $i -lt 4; $i++) {
        $bits = [Math]::Max(0, [Math]::Min(8, $length - 8 * $i))
        $bytes[$i] = $bytes[$i] -band (0xFF -shl (8 - $bits))
    }
    '{0}/{1}' -f ($bytes -join '.'), $length
}

# Asks once a second until there is an answer. Nothing if there is none in time.
function Wait-Answer([int]$seconds, [scriptblock]$question) {
    for ($i = 0; $i -lt $seconds; $i++) {
        $answer = & $question
        if ($answer) { return $answer }
        Start-Sleep -Seconds 1
    }
}

# Every user may create folders in ProgramData. So the folder gets its permissions as it is
# made, and one that is there already is used only if nobody else could change what is in it.
function New-PrivateFolder([string]$path, [string]$owner = 'BA') {
    if (-not (Test-Path -LiteralPath $path)) {
        $acl = New-Object Security.AccessControl.DirectorySecurity
        # Full control for SYSTEM and Administrators, and nothing from the folder above.
        $acl.SetSecurityDescriptorSddlForm("O:${owner}D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)")
        [void][IO.Directory]::CreateDirectory($path, $acl)
    }
    if (-not (Test-PrivateFolder $path)) {
        throw "$path is there already, and other users may have changed what is in it. Move it away and run this again."
    }
}

function Test-PrivateFolder([string]$path) {
    $trusted = 'S-1-5-18', 'S-1-5-32-544' # SYSTEM and Administrators
    $sid = [Security.Principal.SecurityIdentifier]
    $acl = Get-Acl -LiteralPath $path
    $others = @($acl.GetAccessRules($true, $true, $sid) |
            Where-Object { $_.AccessControlType -eq 'Allow' -and $_.IdentityReference.Value -notin $trusted })
    $isLink = (Get-Item -LiteralPath $path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint
    -not $isLink -and $acl.AreAccessRulesProtected -and $others.Count -eq 0 -and
    $acl.GetOwner($sid).Value -in $trusted
}

# The task runs this file, because a task alone cannot write a log. Each start begins a new one.
function Get-RunnerText([string]$line, [string]$name) {
    '@echo off'
    'rem Written by install.ps1 of MeshNet.'
    "move /y `"$log`" `"$oldLog`" >nul 2>&1"
    "`"$agent`" connect `"$keys`" `"$line`" `"$name`" >`"$log`" 2>&1"
}

function New-AgentTask {
    # A task does not notice that its program has failed. The second trigger starts the agent
    # every five minutes, and does nothing while it runs.
    $often = New-ScheduledTaskTrigger -Once -At (Get-Date).AddMinutes(5) -RepetitionInterval (New-TimeSpan -Minutes 5)
    $settings = New-ScheduledTaskSettingsSet -MultipleInstances IgnoreNew -ExecutionTimeLimit ([TimeSpan]::Zero) `
        -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -StartWhenAvailable -Priority 4
    New-ScheduledTask -Description 'Connects this computer to its MeshNet network.' `
        -Action (New-ScheduledTaskAction -Execute $cmd -Argument "/d /s /c `"`"$runner`"`"") `
        -Trigger (New-ScheduledTaskTrigger -AtStartup), $often `
        -Principal (New-ScheduledTaskPrincipal -UserId 'S-1-5-18' -LogonType ServiceAccount -RunLevel Highest) `
        -Settings $settings
}

function Get-AgentTask {
    Get-ScheduledTask -TaskPath '\' -TaskName $taskName -ErrorAction SilentlyContinue
}

function Remove-AgentTask {
    if (Get-AgentTask) { Unregister-ScheduledTask -TaskPath '\' -TaskName $taskName -Confirm:$false }
}

function Stop-Agent {
    $task = Get-AgentTask
    # Or it could start again while its files are replaced.
    if ($task) { [void]($task | Disable-ScheduledTask) }
    # Stopping the task ends cmd.exe, but maybe not the agent it waits for. An agent that
    # somebody has started from another folder is left alone.
    foreach ($process in @(Get-Process -Name 'meshnet-agent' -ErrorAction SilentlyContinue)) {
        if ($process.Path -eq $agent) {
            $process | Stop-Process -Force
            [void]$process.WaitForExit(10000)
        }
    }
    if ($task) { $task | Stop-ScheduledTask -ErrorAction SilentlyContinue }
}

function Remove-PingRule {
    Get-NetFirewallRule -Name $ruleName -ErrorAction SilentlyContinue | Remove-NetFirewallRule
}

function Get-CardNetwork {
    $found = Get-NetIPAddress -InterfaceAlias $card -AddressFamily IPv4 -ErrorAction SilentlyContinue |
        Where-Object { $_.IPAddress -notlike '169.254.*' } | Select-Object -First 1
    if ($found) { Get-Network $found.IPAddress $found.PrefixLength }
}

# Windows drops pings that arrive on a new network card. This lets in pings from the virtual
# network, and nothing else.
function Add-PingRule([string]$network) {
    Remove-PingRule
    [void](New-NetFirewallRule -Name $ruleName -DisplayName $ruleName -Direction Inbound -Action Allow `
            -Profile Any -Protocol ICMPv4 -IcmpType 8 -RemoteAddress $network)
}

function Get-LogText {
    [string](Get-Content -LiteralPath $log -Raw -Encoding UTF8 -ErrorAction SilentlyContinue)
}

function Install-Agent([string]$line, [string]$name) {
    if (-not (Test-JoinLine $line)) {
        throw "This is not a complete join line. It looks like https://mesh.example.org:443#<64 digits>,public-ca and needs single quotes around it."
    }
    if (-not $name) { $name = ConvertTo-DeviceName ([Net.Dns]::GetHostName()) }
    if (-not (Test-DeviceName $name)) {
        throw 'A name has 1 to 63 of a-z, 0-9 and -, and no - at the ends. Give one with -Name.'
    }
    $files = 'meshnet-agent.exe', 'meshnet.exe', 'wintun.dll'
    foreach ($file in $files) {
        if (-not (Test-Path -LiteralPath "$PSScriptRoot\$file" -PathType Leaf)) { throw "$PSScriptRoot\$file is missing." }
    }

    New-PrivateFolder $data
    $new = "$programs\new"
    [void](New-Item -ItemType Directory -Path $new -Force)
    try {
        foreach ($file in $files) {
            Copy-Item -LiteralPath "$PSScriptRoot\$file" -Destination $new -Force
            # Windows asks before it starts a downloaded program, and nobody sees a task's question.
            Unblock-File -LiteralPath "$new\$file"
        }
        # Without arguments the agent only explains itself, and ends with 2.
        & $cmd /d /s /c "`"$new\meshnet-agent.exe`" >nul 2>&1"
        if ($LASTEXITCODE -ne 2) {
            throw "This package does not work on this computer (code $LASTEXITCODE). The Microsoft Visual C++ runtime for x64 may be missing."
        }

        Stop-Agent
        if (-not (Wait-Answer 10 { -not (Get-NetAdapter -Name $card -ErrorAction SilentlyContinue) })) {
            throw "Another agent has the network card $card. Stop it and run this again."
        }
        foreach ($file in $files) { Move-Item -LiteralPath "$new\$file" -Destination "$programs\$file" -Force }
    } finally {
        Remove-Item -LiteralPath $new -Recurse -Force
    }
    Get-RunnerText $line $name | Set-Content -LiteralPath $runner -Encoding ascii
    # So that the log begins with this start.
    if (Test-Path -LiteralPath $log) { Move-Item -LiteralPath $log -Destination $oldLog -Force }
    # Not just replaced: rights that somebody else may have on an older one must go too.
    Remove-AgentTask
    [void](Register-ScheduledTask -TaskPath '\' -TaskName $taskName -InputObject (New-AgentTask) -Force)
    Start-ScheduledTask -TaskPath '\' -TaskName $taskName
    Write-Host "The MeshNet agent is installed, with the name $name. It starts with Windows."
    Show-Progress
}

# The agent shows its fingerprint when the control server has answered.
function Show-Progress {
    $pattern = '(?m)^device fingerprint: ([0-9a-f-]+)\s*$'
    [void](Wait-Answer 40 { (Get-LogText) -match "$pattern|(?m)^error: " })
    $text = Get-LogText
    if ($text -notmatch $pattern) {
        Write-Host 'It cannot join yet, and keeps trying. Its last words:'
        Write-Host (($text.TrimEnd() -split '\r?\n' | Select-Object -Last 5) -join "`n")
        Write-Host "More of them: $log"
        exit 1
    }
    Write-Host "`nDevice fingerprint: $($Matches[1])"
    if ($text -match ' is approved') {
        Write-Host 'This device is approved.'
    } else {
        Write-Host 'Give it to the admin, who compares it and approves this device.'
        Write-Host 'Then the agent connects by itself. Waiting a minute for that ...'
    }
    $network = Wait-Answer 60 { Get-CardNetwork }
    if ($network) {
        Add-PingRule $network
        Write-Host "Connected. The Windows firewall now lets in pings from $network."
    } else {
        Write-Host 'Not connected yet. Run this installer again after the approval: only then can it'
        Write-Host 'let pings from the virtual network through the Windows firewall.'
        Write-Host "What the agent says: $log"
    }
    Write-Host "This shows the state: & '$programs\meshnet.exe' status"
}

function Uninstall-Agent {
    Stop-Agent
    Remove-AgentTask
    Remove-PingRule
    $ours = @($programs)
    # A folder of somebody else could lead elsewhere.
    if ((Test-Path -LiteralPath $data) -and (Test-PrivateFolder $data)) { $ours += $log, $oldLog }
    foreach ($path in $ours) {
        if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Recurse -Force }
    }
    Write-Host 'The MeshNet agent is removed.'
    if (Test-Path -LiteralPath $keys) {
        Write-Host "The keys of this device stay in $keys. With them, a new installation is the same device."
    }
}

if ($Uninstall) { Uninstall-Agent } else { Install-Agent $Join $Name }
