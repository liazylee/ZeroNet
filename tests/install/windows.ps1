#Requires -Version 5.1 -PSEdition Desktop
#Requires -RunAsAdministrator
# Installs, upgrades and removes MeshNet for real, and looks from outside at what a person would
# rely on. It stops at nothing: it removes the MeshNet of this computer with its keys, makes a
# user, and switches the firewall on. Only for computers that are thrown away afterwards.
# README.md here says how to run it.
param(
    # With meshnet-agent, meshnet-control, meshnet-relay and examples\visitor.
    [Parameter(Mandatory)][string]$Programs,
    [Parameter(Mandatory)][string]$Setup,
    # The package from before there was a service: install.ps1 and the programs beside it.
    [Parameter(Mandatory)][string]$Old,
    # An installer whose meshnet-agent.exe does not start.
    [Parameter(Mandatory)][string]$Broken,
    # For everything that was said.
    [Parameter(Mandatory)][string]$Logs
)
Set-StrictMode -Version 1
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
if ($env:MESHNET_DISPOSABLE_COMPUTER -ne 'yes') {
    throw 'This changes the computer for real. Set MESHNET_DISPOSABLE_COMPUTER to "yes" only where nobody needs it afterwards.'
}

$folder = "$env:ProgramFiles\MeshNet"
$data = "$env:ProgramData\MeshNet"
$settings = 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment'
$control = 'ProtectedPrefix\Administrators\MeshNet\control'
$status = 'ProtectedPrefix\Administrators\MeshNet\agent'
$Programs, $Setup, $Old, $Broken = $Programs, $Setup, $Old, $Broken | ForEach-Object { (Resolve-Path -LiteralPath $_).ProviderPath }
$Logs = (New-Item -ItemType Directory -Force $Logs).FullName
$clock = [Diagnostics.Stopwatch]::StartNew()
$wrong = 0
$number = 0

# ---------------------------------------------------------------- saying how it went

function Write-Wrong([string]$what, $why) {
    $script:wrong++
    Write-Host "WRONG  $what"
    "$why" -split '\r?\n' | ForEach-Object { Write-Host "       $_" }
    # GitHub shows such a line beside the run.
    Write-Host "::error title=$($what -replace '[:,]', ' ')::$("$why" -replace '\r?\n', ' | ')"
}

# True within some seconds, or something is wrong. The check can say more in `$script:why`.
function Assert-That([string]$what, [scriptblock]$check, [int]$within = 0) {
    $script:why = ''
    $start = $clock.Elapsed
    do {
        try { $good = & $check } catch { $good = $false; $script:why = "$_" }
        $took = ($clock.Elapsed - $start).TotalSeconds
        if ($good) {
            Write-Host ('ok     {0}{1}' -f $what, $(if ($took -ge 1) { ', {0:n0} s' -f $took }))
            return
        }
        if ($within) { Start-Sleep -Milliseconds 300 }
    } while ($took -lt $within)
    Write-Wrong $what $script:why
}

function Assert-Same([string]$what, $is, $expected) {
    if ("$is" -ceq "$expected") { Write-Host "ok     $what" } else { Write-Wrong $what "it is '$is' in place of '$expected'" }
}

# If one part breaks, the others still say what they find.
function Start-Part([string]$name, [scriptblock]$what) {
    Write-Host ("`n== {0} ({1:n0} s)" -f $name, $clock.Elapsed.TotalSeconds)
    try { & $what } catch { Write-Wrong $name "$_`n$($_.ScriptStackTrace)" }
}

# ---------------------------------------------------------------- this computer

function Invoke-Program([string]$program, [string[]]$words) {
    $ErrorActionPreference = 'Continue'
    $said = (& $program @words 2>&1 | ForEach-Object { "$_" }) -join "`n"
    $script:why = "$LASTEXITCODE $said"
    [pscustomobject]@{ Code = $LASTEXITCODE; Said = $said }
}
function Invoke-Meshnet { Invoke-Program "$folder\meshnet.exe" $args }
function Get-State {
    $answer = Invoke-Meshnet spaces --json
    # 1 is a list that nobody can read. It still says how things are.
    if ($answer.Code -notin 0, 1) { throw $answer.Said }
    $answer.Said | ConvertFrom-Json
}
function Test-Phase([string]$phase) {
    $state = Get-State
    $script:why = "$($state.phase): $($state.why)"
    $state.phase -ceq $phase
}
# The numbers of all agents that run from the folder of the programs.
function Get-Agents {
    @(Get-CimInstance Win32_Process -Filter "Name = 'meshnet-agent.exe'" |
            Where-Object ExecutablePath -eq "$folder\meshnet-agent.exe" | ForEach-Object ProcessId) -join ' '
}
function Get-Rules { @(Get-NetFirewallRule -DisplayName 'MeshNet*' -ErrorAction SilentlyContinue | ForEach-Object DisplayName) -join ', ' }
function Get-Cards {
    @(Get-NetAdapter -IncludeHidden | Where-Object { "$($_.Name) $($_.InterfaceDescription)" -match 'meshnet|wintun' } |
            ForEach-Object { "$($_.Name) ($($_.InterfaceDescription), $($_.Status))" }) -join ', '
}
function Get-Address { "$((Get-NetIPAddress -InterfaceAlias meshnet0 -AddressFamily IPv4 -ErrorAction SilentlyContinue).IPAddress)" }
# Windows gives a new network its place in this list some seconds after the card is there.
function Get-Networks { @((Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\NetworkList\Profiles\*').ProfileName | Sort-Object) -join ', ' }
function Get-Network { Get-NetConnectionProfile -InterfaceAlias meshnet0 -ErrorAction SilentlyContinue }
function Get-MeshNetService { Get-CimInstance Win32_Service -Filter "Name = 'MeshNet'" }
function Get-MachinePath { (Get-Item $settings).GetValue('Path', $null, 'DoNotExpandEnvironmentNames') }
function Get-Hashes([string]$where) {
    ('meshnet-agent.exe', 'meshnet.exe', 'wintun.dll' | ForEach-Object { (Get-FileHash -LiteralPath "$where\$_").Hash }) -join ' '
}
function Get-KeyHashes { (Get-ChildItem -LiteralPath "$data\node" | Get-FileHash).Hash -join ' ' }

function Wait-Program([Diagnostics.Process]$process, [int]$seconds) {
    [void]$process.Handle # or its exit code is lost
    if (-not $process.WaitForExit($seconds * 1000)) { $process.Kill(); throw "a program does not end within $seconds s" }
    $process.ExitCode
}

# Also one that its program still has open.
function Read-Log([string]$path) {
    $file = New-Object IO.FileStream $path, 'Open', 'Read', 'ReadWrite, Delete'
    $reader = New-Object IO.StreamReader $file
    try { $reader.ReadToEnd() } finally { $reader.Dispose() }
}

# Returns its exit code. The logs are numbered in their order.
function Invoke-Setup([string]$program, [string]$name, [string]$more = '') {
    $script:number++
    $log = "$Logs\setup-{0:00}-$name.txt" -f $number
    $code = Wait-Program (Start-Process $program "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG=`"$log`" $more" -PassThru) 240
    $script:setupLog = Read-Log $log
    $code
}
function Uninstall-MeshNet([string]$name, [string]$more = '') {
    # Its log goes with it.
    if (Test-Path "$data\agent.log") { Get-Content -Encoding UTF8 "$data\agent.old.log", "$data\agent.log" -ErrorAction SilentlyContinue | Set-Content -Encoding UTF8 "$Logs\agent-before-$name.log" }
    Invoke-Setup "$folder\unins000.exe" $name $more
    # It deletes itself a moment after it has ended.
    for ($i = 0; $i -lt 50 -and (Test-Path $folder); $i++) { Start-Sleep -Milliseconds 200 }
}

function Invoke-Server([string]$method, [string]$page, $body) {
    $more = @{}
    if ($body) { $more.Body = $body | ConvertTo-Json -Compress }
    Invoke-RestMethod -Method $method -Uri "http://127.0.0.1:19072$page" -TimeoutSec 60 @more
}
function Get-Device([string]$space, [string]$name) {
    (Invoke-Server GET "/$space/devices").devices | Where-Object name -eq $name
}

function Install-Old {
    $words = "-NoProfile -ExecutionPolicy Bypass -File `"$Old\install.ps1`" -Join `"$($spaces.home)`" -Name desk"
    $process = Start-Process powershell.exe $words -PassThru -RedirectStandardOutput "$Logs\old.txt" -RedirectStandardError "$Logs\old-errors.txt"
    [void]$process.Handle
    while (-not $process.WaitForExit(500)) {
        foreach ($device in (Invoke-Server GET '/home/devices?state=pending').devices) {
            # As an admin does it: with what the new device shows.
            if ((Get-Content -Raw "$Logs\old.txt") -match 'Device fingerprint: ([0-9a-f-]+)') {
                [void](Invoke-Server POST "/home/devices/$($device.id)/approve" @{ fingerprint = $Matches[1] })
            }
        }
    }
    if ($process.ExitCode -ne 0) { throw "install.ps1 of 0.1.0: $($process.ExitCode) $(Get-Content -Raw "$Logs\old.txt") $(Get-Content -Raw "$Logs\old-errors.txt")" }
}

function Assert-Connected([string]$what, [string]$address, [int]$within = 60) {
    Assert-That "$what`: connected" {
        $answer = Invoke-Meshnet status --json
        $answer.Code -eq 0 -and ($answer.Said | ConvertFrom-Json).device.address -eq $address
    } $within
    Assert-That "$what`: the card is there with $address" { $script:why = Get-Address; $script:why -eq $address } 10
}
# Through the card, a program of this computer reaches another device.
function Assert-Ping([string]$what, [string]$address) {
    Assert-That $what { (Invoke-Program ping.exe '-n', '1', '-w', '1000', $address).Said -match 'TTL=' } 30
}
function Assert-Service([string]$what) {
    Assert-Same "$what`: one agent, and it is the service" (Get-Agents) (Get-MeshNetService).ProcessId
    Assert-That "$what`: one rule in the firewall" { $script:why = Get-Rules; $script:why -ceq 'MeshNet network' } 10
}

# Beside the service, somebody else has a place for commands.
function Open-OtherEnd { New-Object IO.Pipes.NamedPipeServerStream $control, 'InOut', -1 }

# As a user of this computer, with a login as at the screen.
function Start-AsUser([string]$words) {
    Start-Process powershell.exe "-NoProfile -ExecutionPolicy Bypass $words" -Credential $person -LoadUserProfile -WorkingDirectory $public -PassThru
}
function Invoke-AsUser([string]$when) {
    $to = "$public\$when.txt"
    $process = Start-AsUser "-File `"$public\user.ps1`" -When $when -To `"$to`" -Agent $((Get-MeshNetService).ProcessId)"
    if ($when -eq 'window') { return }
    [void](Wait-Program $process 120)
    Copy-Item $to "$Logs\user-$when.txt"
    $answers = @{}
    foreach ($line in Get-Content -LiteralPath $to -Encoding UTF8) { $name, $what = $line -split "`t", 2; $answers[$name] = $what }
    if (-not $answers['end']) { throw "the script of the user ended early: $($answers | Out-String)" }
    $answers
}

# ---------------------------------------------------------------- everything around it

$me = (& "$env:SystemRoot\System32\whoami.exe" /groups /fo csv | ConvertFrom-Csv).SID
Write-Host "$((Get-CimInstance Win32_OperatingSystem).Caption) $([Environment]::OSVersion.Version), $env:USERNAME, session $((Get-Process -Id $PID).SessionId), interactive: $($me -contains 'S-1-5-4')"
Write-Host "addresses: $((Get-NetIPAddress -AddressFamily IPv4 | ForEach-Object { "$($_.IPAddress)/$($_.PrefixLength) ($($_.InterfaceAlias))" }) -join ', ')"
Write-Host "firewall before: $((Get-NetFirewallProfile | ForEach-Object { "$($_.Name) $($_.Enabled) $($_.DefaultInboundAction)" }) -join ', ')"
Set-NetFirewallProfile -All -Enabled True -DefaultInboundAction Block
$server = Start-Process node.exe "`"$PSScriptRoot\server.mjs`" `"$Programs`" `"$env:TEMP\meshnet-around`" `"$Logs`"" -PassThru -NoNewWindow -RedirectStandardOutput "$Logs\around.txt" -RedirectStandardError "$Logs\around-errors.txt"
Assert-That 'a server, a relay and other devices run' { $script:why = Get-Content -Raw "$Logs\around-errors.txt"; (Get-Content -Raw "$Logs\around.txt") -match 'ready' } 60
$spaces = Invoke-Server GET '/spaces'
$secret = $spaces.lab.Split('/')[1]
$laptop = @{ home = (Get-Device home laptop).address; lab = (Get-Device lab laptop).address }

$public = (New-Item -ItemType Directory -Force "$env:PUBLIC\meshnet-trial").FullName
Copy-Item "$PSScriptRoot\windows-user.ps1" "$public\user.ps1"
$password = "Mn-$([Guid]::NewGuid())"
$person = New-Object Management.Automation.PSCredential "$env:COMPUTERNAME\trial", (ConvertTo-SecureString $password -AsPlainText -Force)
[void](New-LocalUser trial -Password $person.Password -PasswordNeverExpires)
Add-LocalGroupMember -SID S-1-5-32-545 -Member trial
[void](& icacls.exe $public /grant 'trial:(OI)(CI)M' '*S-1-5-19:(OI)(CI)M')
$pathBefore = Get-MachinePath

# As Explorer does it when an administrator presses "Continue" at a closed folder.
function Add-Entry([string]$rights) { [void](& icacls.exe $data /grant "trial:(OI)(CI)$rights") }
function Assert-Private([string]$what) {
    Assert-That "$what`: only administrators and the system have the folder" {
        $trusted = 'S-1-5-18', 'S-1-5-32-544'
        $sid = [Security.Principal.SecurityIdentifier]
        $others = foreach ($one in @(Get-Item -LiteralPath $data) + @(Get-ChildItem -LiteralPath $data -Recurse -Force)) {
            $acl = Get-Acl -LiteralPath $one.FullName
            if ($acl.GetOwner($sid).Value -notin $trusted) { "$($one.Name) belongs to $($acl.Owner)" }
            $acl.GetAccessRules($true, $true, $sid) | Where-Object { $_.IdentityReference.Value -notin $trusted } | ForEach-Object { "$($one.Name): $($_.IdentityReference) $($_.FileSystemRights)" }
        }
        $script:why = $others -join "`n"
        -not $others -and (Get-Acl -LiteralPath $data).AreAccessRulesProtected
    }
}
function Assert-OldRuns([string]$what) {
    Assert-Connected $what $before.Device.address 90
    Assert-Ping "$what`: it reaches another device" $laptop.home
    Assert-Same "$what`: the old programs" (Get-Hashes $folder) $before.Programs
    Assert-That "$what`: one agent" { $script:why = Get-Agents; $script:why -match '^\d+$' }
    Assert-That "$what`: the task runs, and will after a restart" { $script:why = (Get-ScheduledTask MeshNet).State; $script:why -eq 'Running' }
    Assert-That "$what`: its runner is there" { Test-Path "$folder\run.cmd" }
    Assert-That "$what`: there is no service" { -not (Get-MeshNetService) }
    Assert-That "$what`: there is no list of spaces" { -not (Test-Path "$data\spaces.json") }
    Assert-Same "$what`: the keys" (Get-KeyHashes) $before.Keys
    Assert-Same "$what`: PATH" (Get-MachinePath) $pathBefore
}
function Assert-SameDevice([string]$what) {
    $all = @(Get-Device home desk)
    Assert-Same "$what`: one device" $all.Count 1
    $fields = 'id', 'address', 'fingerprint', 'path_id', 'tunnel_key', 'state'
    Assert-Same "$what`: the same device" ($fields | ForEach-Object { $all[0].$_ }) ($fields | ForEach-Object { $before.Device.$_ })
    Assert-Same "$what`: the same keys" (Get-KeyHashes) $before.Keys
    $state = Get-State
    Assert-Same "$what`: the same space, and no other" "$($state.space.server) $($state.space.name) $($state.spaces.Count)" '127.0.0.1:19070 home 1'
    Assert-Same "$what`: the same name and fingerprint" "$($state.device.name) $($state.device.fingerprint)" "desk $($before.Device.fingerprint)"
}
function Assert-NothingRuns([string]$what) {
    Assert-That "$what`: no service" { -not (Get-MeshNetService) }
    Assert-Same "$what`: no agent" (Get-Agents) ''
    Assert-Same "$what`: no rule" (Get-Rules) ''
    Assert-That "$what`: no card" { $script:why = Get-Cards; -not $script:why } 10
}
function Assert-NothingLeft([string]$what) {
    Assert-NothingRuns $what
    $places = $folder, $data, "$env:ProgramData\Microsoft\Windows\Start Menu\Programs\MeshNet.lnk",
    'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{E202A092-CBFF-4274-8BA5-E45B9FB87AC3}_is1'
    foreach ($place in $places) { Assert-That "$what`: no $place" { -not (Test-Path -LiteralPath $place) } }
    Assert-Same "$what`: PATH" (Get-MachinePath) $pathBefore.TrimEnd(';')
}

try {
    # ------------------------------------------------------------ from the version before

    Start-Part 'version 0.1.0, as it is out there' {
        Install-Old
        $script:before = @{ Device = Get-Device home desk; Programs = Get-Hashes $Old; Keys = Get-KeyHashes }
        Assert-OldRuns '0.1.0'
        Assert-Same '0.1.0: its rule' (Get-Rules) 'MeshNet ping'
    }

    Start-Part 'an upgrade with programs that do not start' {
        $running = Get-Agents
        $code = Invoke-Setup $Broken 'broken'
        Assert-That 'the installer says that it failed' { $script:why = $code; $code -ne 0 }
        Assert-Same 'nobody was interrupted' (Get-Agents) $running
        Assert-OldRuns 'after it'
    }

    Start-Part 'an upgrade whose service cannot start' {
        $other = Open-OtherEnd
        try { $code = Invoke-Setup $Setup 'cannot-start' } finally { $other.Dispose() }
        Assert-Same 'the installer says that it failed' $code 10
        Assert-That 'and why' { $script:setupLog -match 'the service MeshNet is Stopped' }
        Assert-OldRuns 'after it'
    }

    Start-Part 'the upgrade' {
        Assert-Same 'the installer' (Invoke-Setup $Setup 'upgrade') 0
        Assert-Connected 'after it' $before.Device.address
        Assert-Ping 'it reaches another device' $laptop.home
        Assert-Service 'after it'
        Assert-SameDevice 'after it'
        Assert-That 'the task from before is gone' { -not (Get-ScheduledTask MeshNet -ErrorAction SilentlyContinue) }
        Assert-That 'its runner is gone' { -not (Test-Path "$folder\run.cmd") }
        Assert-That 'nobody waits for it' { -not (Get-CimInstance Win32_Process -Filter "Name = 'cmd.exe'" | Where-Object CommandLine -like '*run.cmd*') }
        Assert-Same 'the new agent' (Get-FileHash "$folder\meshnet-agent.exe").Hash (Get-FileHash "$Programs\meshnet-agent.exe").Hash
        Assert-Same 'PATH has the programs' (Get-MachinePath) "$($pathBefore.TrimEnd(';'));$folder"
    }

    Start-Part 'the same installer once more' {
        Assert-Same 'the installer' (Invoke-Setup $Setup 'again') 0
        Assert-Connected 'after it' $before.Device.address
        Assert-Service 'after it'
        Assert-SameDevice 'after it'
        Assert-Same 'PATH has the programs once' (Get-MachinePath) "$($pathBefore.TrimEnd(';'));$folder"
    }

    Start-Part 'an upgrade after somebody has looked into the folder' {
        Assert-Private 'before it'
        Add-Entry 'RX'
        Assert-Same 'one more may read: the installer' (Invoke-Setup $Setup 'others-read') 0
        Assert-Connected 'after it' $before.Device.address
        Assert-SameDevice 'after it'
        Assert-Private 'after it'

        Add-Entry 'M'
        Assert-Same 'one more may write: the installer says that it failed' (Invoke-Setup $Setup 'others-write') 10
        Assert-Connected 'what was there runs on' $before.Device.address
        Assert-SameDevice 'after it'
        # With what the installer says, somebody can repair it and keep the device.
        $commands = [regex]::Matches($script:setupLog, '(?m)^\s*(icacls .*?)\s*$') | ForEach-Object { $_.Groups[1].Value } | Select-Object -Unique
        Assert-That 'the installer says how to put that right' { $script:why = $script:setupLog -split "`n" -match 'error' -join "`n"; $commands }
        foreach ($command in $commands) { Write-Host "note   $command"; $answer = Invoke-Program cmd.exe '/d', '/c', $command; Assert-Same 'the command' $answer.Code 0 }
        Assert-Same 'after that, the installer' (Invoke-Setup $Setup 'repaired') 0
        Assert-Connected 'after it' $before.Device.address
        Assert-SameDevice 'after it'
        Assert-Private 'after it'
        # Whatever was found: the next parts begin with a folder in order.
        [void](& icacls.exe $data /remove trial /T)
        Start-Service MeshNet
    }

    Start-Part 'an upgrade while nobody can read the list of spaces' {
        $list = "$data\spaces.json"
        $good = [IO.File]::ReadAllBytes($list)
        [IO.File]::WriteAllText($list, 'no list')
        Assert-Same 'the installer' (Invoke-Setup $Setup 'damaged-list') 0
        Assert-That 'the service says what is wrong' { Test-Phase 'failed' } 10
        Assert-Same 'nobody has thrown the list away' ([IO.File]::ReadAllText($list)) 'no list'
        [IO.File]::WriteAllBytes($list, $good)
        Assert-Connected 'with the good list again' $before.Device.address
        Assert-SameDevice 'after it'
    }

    Start-Part 'an upgrade of the service that fails' {
        $running = Get-Agents
        $code = Invoke-Setup $Broken 'broken-again'
        Assert-That 'programs that do not start: the installer says so' { $script:why = $code; $code -ne 0 }
        Assert-Same 'nobody was interrupted' (Get-Agents) $running
        $other = Open-OtherEnd
        try { $code = Invoke-Setup $Setup 'cannot-start-again' } finally { $other.Dispose() }
        Assert-Same 'a service that cannot start: the installer says so' $code 10
        Assert-Connected 'as soon as it can, it runs again' $before.Device.address 100
        Assert-Service 'after it'
        Assert-SameDevice 'after it'
    }

    Start-Part 'removing it, and the keys stay' {
        Assert-Same 'the uninstaller' (Uninstall-MeshNet 'uninstall') 0
        Assert-NothingRuns 'after it'
        Assert-That 'the programs are gone' { $script:why = Get-ChildItem $folder -ErrorAction SilentlyContinue; -not (Test-Path $folder) }
        Assert-Same 'PATH is as before' (Get-MachinePath) $pathBefore.TrimEnd(';')
        Assert-Same 'what stays' ((Get-ChildItem $data).Name -join ' ') 'node spaces.json'
        Assert-Same 'the installer' (Invoke-Setup $Setup 'after-uninstall') 0
        Assert-Connected 'a new installation needs no key' $before.Device.address
        Assert-SameDevice 'after it'
    }

    Start-Part 'removing it with everything' {
        # It is no reason to keep the keys, and to say that they are gone.
        Add-Entry 'M'
        Assert-Same 'the uninstaller' (Uninstall-MeshNet 'forget' '/FORGET') 0
        Assert-NothingLeft 'after it'
        if (Test-Path $data) { Remove-Item $data -Recurse -Force }
    }

    # ------------------------------------------------------------ a first installation

    Start-Part 'a folder that an ordinary user has prepared' {
        $outside = (New-Item -ItemType Directory -Force "$public\outside").FullName
        $ways = @{ 'a folder' = "New-Item -ItemType Directory '$data'"; 'a link' = "New-Item -ItemType Junction '$data' -Target '$outside'" }
        foreach ($way in $ways.Keys) {
            $made = Wait-Program (Start-AsUser "-Command `"`$ErrorActionPreference = 'Stop'; $($ways[$way]); Set-Content '$data\spaces.json' '[]'`"") 60
            Assert-Same "somebody can make $way" $made 0
            Assert-Same "$way`: the installer says that it failed" (Invoke-Setup $Setup 'prepared') 10
            Assert-That "$way`: and why" { $script:setupLog -match 'other users could have changed what is in|is a link or a file' }
            Assert-NothingRuns $way
            Assert-Same "$way`: nothing was put there" ((Get-ChildItem $data).Name -join ' ') 'spaces.json'
            Assert-Same "$way`: it can be removed" (Uninstall-MeshNet 'prepared-uninstall' '/FORGET') 0
            Assert-That "$way`: and then it is gone" { -not (Test-Path $data) }
            if ($way -eq 'a link') { Assert-That "$way`: but not what it led to" { Test-Path "$outside\spaces.json" } }
            if (Test-Path $data) { [IO.Directory]::Delete($data, $way -ne 'a link') }
        }
    }

    Start-Part 'a first installation whose service cannot start' {
        Assert-NothingLeft 'before it'
        $other = Open-OtherEnd
        try { $code = Invoke-Setup $Setup 'first-cannot-start' } finally { $other.Dispose() }
        Assert-Same 'the installer says that it failed' $code 10
        Assert-NothingRuns 'after it'
        Start-Sleep -Seconds 20 # so long Windows would wait before it starts it again
        Assert-NothingRuns 'and later'
        Assert-Same 'PATH is as before' (Get-MachinePath) $pathBefore.TrimEnd(';')
    }

    Start-Part 'a new installation' {
        Assert-Same 'the installer' (Invoke-Setup $Setup 'fresh') 0
        Assert-That 'it waits for a key' { Test-Phase 'no_space' } 10
        Assert-Same 'without a card' (Get-Cards) ''
        Assert-Same 'and without a rule' (Get-Rules) ''
        $service = Get-MeshNetService
        Assert-Same 'the service: program and folder' $service.PathName "`"$folder\meshnet-agent.exe`" windows-service $data"
        Assert-Same 'the service: account and start' "$($service.StartName) $($service.StartMode) $($service.DelayedAutoStart)" 'LocalSystem Auto False'
        Assert-Same 'the service: what it is' $service.Description 'Connects this computer to its MeshNet space.'
        $failure = (Invoke-Program sc.exe 'qfailure', 'MeshNet').Said
        Assert-That 'the service: starts again after a failure' { $script:why = $failure; [regex]::Matches($failure, 'RESTART').Count -eq 3 }
        Write-Host "note   its rights: $((Invoke-Program sc.exe 'sdshow', 'MeshNet').Said.Trim())"
        $rights = (Get-Acl -LiteralPath $data).Sddl
        Assert-That 'the folder is private' { $script:why = $rights; $rights -match '^O:BAG:[^:]*D:P(AI)?\(A;OICI;FA;;;SY\)\(A;OICI;FA;;;BA\)$' }
        Assert-That 'the key is enough' { (Invoke-Meshnet join $spaces.lab --name desk).Code -eq 0 }
        $script:desk = (Get-Device lab desk).address
        Assert-Connected 'after it' $desk
        Assert-Service 'after it'
        Assert-Ping 'it reaches another device' $laptop.lab
        Assert-That 'meshnet diagnose finds nothing' { (Invoke-Meshnet diagnose).Code -eq 0 } 10
    }

    # Before anybody kills it: after that, Windows starts it once more at a time of its own choice.
    Start-Part 'stopped for new programs' {
        # Whatever happens from here on, for Windows it must stay the same network.
        Assert-That 'Windows knows the network' { $script:why = (Get-Network).Name; $script:why } 30
        Set-NetConnectionProfile -InterfaceAlias meshnet0 -NetworkCategory Private
        $script:networks = Get-Networks
        # The same order as the installer gives.
        $agent = "$Programs\meshnet-agent.exe"
        $held = 0
        foreach ($i in 1..10) {
            Assert-That "stop $i" { (Invoke-Program $agent 'stop').Code -eq 0 }
            try { [IO.File]::Open("$folder\meshnet-agent.exe", 'Open', 'ReadWrite', 'None').Dispose() } catch { $held++ }
            Assert-That "start $i" { (Invoke-Program $agent 'start').Code -eq 0 }
        }
        Assert-Same 'the program could be replaced at once each time' $held 0
        foreach ($i in 1..3) {
            Assert-Connected "before $i" $desk
            $first = (Invoke-Program sc.exe 'stop', 'MeshNet').Said
            Assert-That "stop while it stops, $i" { $answer = Invoke-Program $agent 'stop'; $script:why += " after $($first -replace '\s+', ' ')"; $answer.Code -eq 0 }
            Assert-Same "it is stopped, $i" (Get-MeshNetService).State 'Stopped'
            Assert-That "no agent, $i" { $script:why = Get-Agents; -not $script:why } 5
            [void](Invoke-Program sc.exe 'start', 'MeshNet')
            Assert-That "stop while it starts, $i" { (Invoke-Program $agent 'stop').Code -eq 0 }
            Assert-Same "it is stopped again, $i" (Get-MeshNetService).State 'Stopped'
            Start-Service MeshNet
        }
        Assert-Connected 'after all that' $desk
    }

    Start-Part 'killed, stopped and started' {
        # After five seconds, and after 15 for the second time.
        foreach ($time in 'first', 'second') {
            $killed = Get-Agents
            Stop-Process -Id $killed -Force
            Assert-That "after the $time kill, Windows starts it again" { $script:why = Get-Agents; $script:why -and $script:why -ne $killed } 25
            Assert-Connected "after the $time kill" $desk
            Assert-Service "after the $time kill"
        }
        Assert-Ping 'it reaches another device' $laptop.lab
        # Somebody starts it at once, while Windows still takes the old card away.
        foreach ($i in 1..3) {
            Stop-Process -Id (Get-Agents) -Force
            Assert-That "killed, and started at once, $i" { (Invoke-Program sc.exe 'start', 'MeshNet').Code -eq 0 } 5
            Assert-Connected "after that, $i" $desk 20
        }
        Assert-Service 'after that'
        foreach ($i in 1..5) {
            [void](Invoke-Meshnet pause)
            Assert-That "paused and at once resumed, $i" { (Invoke-Meshnet resume).Code -eq 0 }
            Assert-Connected "after that, $i" $desk 10
        }
        Assert-Ping 'it reaches another device' $laptop.lab
        Restart-Service MeshNet
        Assert-Connected 'after Restart-Service' $desk
        Assert-Service 'after Restart-Service'
        Stop-Service MeshNet
        Assert-Same 'stopped: no agent' (Get-Agents) ''
        Assert-Same 'stopped: no rule' (Get-Rules) ''
        Assert-That 'stopped: no card' { $script:why = Get-Cards; -not $script:why } 5
        Assert-Same 'stopped: what meshnet says' (Invoke-Meshnet status).Code 3
        Start-Service MeshNet
        Assert-Connected 'started' $desk
        Assert-Service 'started'
    }

    Start-Part 'the firewall command does not end' {
        # Windows starts another program in its place, one that waits for ten minutes.
        $instead = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\netsh.exe'
        [void](New-Item -Force $instead)
        Set-ItemProperty $instead Debugger "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe -NoProfile -Command Start-Sleep 600 #"
        try {
            Assert-Same 'pause' (Invoke-Meshnet pause).Code 0
            Assert-That 'paused: no card' { $script:why = Get-Cards; -not $script:why } 30
            [void](Invoke-Meshnet resume)
            Assert-Connected 'resumed, although nobody opens the door' $desk 60
            Assert-Ping 'it reaches another device' $laptop.lab
            Assert-That 'the log says that the door is closed' { (Read-Log "$data\agent.log") -match 'the Windows firewall may keep others out of this computer: netsh.exe does not end' }
            [void](Invoke-Program sc.exe 'stop', 'MeshNet')
            Assert-That 'it stops' { $script:why = (Get-MeshNetService).State; $script:why -eq 'Stopped' } 35
        } finally {
            Remove-Item $instead -Force
            Get-CimInstance Win32_Process -Filter "Name = 'powershell.exe'" | Where-Object CommandLine -like '*Start-Sleep 600*' | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }
            Assert-That 'it does not hang' { $script:why = (Get-MeshNetService).State; $script:why -notlike '*Pending' } 30
            Start-Service MeshNet
        }
        Assert-Connected 'after it' $desk
        Assert-Service 'after it'
    }

    Start-Part 'pause and leave' {
        Assert-Same 'pause' (Invoke-Meshnet pause).Code 0
        Assert-That 'paused: no card' { $script:why = Get-Cards; -not $script:why } 10
        Assert-That 'paused: no rule' { $script:why = Get-Rules; -not $script:why } 10
        Assert-Same 'paused: what meshnet says' (Invoke-Meshnet status).Code 4
        Assert-Same 'resume' (Invoke-Meshnet resume).Code 0
        Assert-Connected 'after it' $desk
        Assert-Service 'after it'
        Assert-Same 'pause again' (Invoke-Meshnet pause).Code 0
        Restart-Service MeshNet
        Assert-Connected 'a pause ends with a restart' $desk
        Assert-Same 'leave' (Invoke-Meshnet leave).Code 0
        Assert-That 'without a space: no card' { $script:why = Get-Cards; -not $script:why } 10
        Assert-That 'without a space: no rule' { $script:why = Get-Rules; -not $script:why } 10
        Assert-That 'without a space: it waits for a key' { Test-Phase 'no_space' }
        Assert-Same 'join again' (Invoke-Meshnet join $spaces.lab --name desk).Code 0
        Assert-Connected 'after it, with the same address' $desk
    }

    Start-Part 'another space, with other addresses' {
        [void](Invoke-Meshnet join $spaces.home --name desk-b)
        Assert-That 'it waits for the admin' { $script:why = (Get-State).joining.phase; $script:why -eq 'waiting' } 20
        Assert-Connected 'meanwhile the one in use stays' $desk
        $device = Get-Device home desk-b
        [void](Invoke-Server POST "/home/devices/$($device.id)/approve" @{ fingerprint = (Get-State).device.fingerprint })
        $address = (Get-Device home desk-b).address
        Assert-Connected 'approved, with another address' $address 30
        Assert-Service 'after it'
        Assert-Same 'the rule is for that address' (Get-NetFirewallRule -DisplayName 'MeshNet network' | Get-NetFirewallAddressFilter).LocalAddress $address
        Assert-Ping 'it reaches the device there' $laptop.home
        Assert-Same 'back to the first one' (Invoke-Meshnet use lab).Code 0
        Assert-Connected 'after it' $desk 30
        Assert-Ping 'it reaches the device there again' $laptop.lab
        Assert-Same 'the other one is forgotten' (Invoke-Meshnet leave home).Code 0
        Assert-Connected 'and the one in use stays' $desk
    }

    # ------------------------------------------------------------ what gets in

    Start-Part 'the door in the firewall' {
        $rule = Get-NetFirewallRule -DisplayName 'MeshNet network'
        $addresses = $rule | Get-NetFirewallAddressFilter
        Assert-Same 'the rule' "$($rule.Direction) $($rule.Action) $($rule.Enabled) $($rule.Profile) $(($rule | Get-NetFirewallPortFilter).Protocol)" 'Inbound Allow True Any Any'
        Assert-Same 'it is for our address only' $addresses.LocalAddress $desk
        Assert-That 'and for the virtual network only' { $script:why = $addresses.RemoteAddress; $script:why -in '10.78.0.0/24', '10.78.0.0/255.255.255.0' }
        # A program that no rule of this computer knows.
        Set-Content "$public\listener.ps1" @'
$listener = New-Object Net.Sockets.TcpListener ([Net.IPAddress]::Any), 18080
$listener.Start()
$words = [Text.Encoding]::ASCII.GetBytes('hello from desk')
while ($true) {
    $client = $listener.AcceptTcpClient()
    try { $client.GetStream().Write($words, 0, $words.Length) } catch { }
    $client.Close()
}
'@
        $listener = Start-Process powershell.exe "-NoProfile -ExecutionPolicy Bypass -File `"$public\listener.ps1`"" -PassThru -WindowStyle Hidden
        Assert-That 'a program listens' { Get-NetTCPConnection -LocalPort 18080 -State Listen } 20
        # The visitor asks from the virtual network, and does not care what the space allows.
        function Test-Visit([bool]$ping, [string]$words) {
            $visit = Invoke-Server POST '/visit/desk/18080'
            $script:why = $visit | ConvertTo-Json -Compress
            $visit.session -and $visit.ping -eq $ping -and $visit.words -ceq $words -and ($words -or $visit.tcp -ceq 'silence')
        }
        Assert-That 'the space allows ping: only that gets in' { Test-Visit $true '' } 60
        [void](Invoke-Server PATCH '/lab' @{ members_may = @('ping', 'tcp', 'udp') })
        Assert-That 'the space allows tcp: the program is reached' { Test-Visit $true 'hello from desk' } 60
        Write-Host "note   $script:why"
        # So it was this rule, and the firewall is awake.
        Remove-NetFirewallRule -DisplayName 'MeshNet network'
        Assert-That 'without the rule, Windows keeps everything out' { Test-Visit $false '' }
        Restart-Service MeshNet
        Assert-Connected 'after Restart-Service' $desk
        Assert-That 'the rule is back, and the program is reached' { Test-Visit $true 'hello from desk' } 60
        [void](Invoke-Server PATCH '/lab' @{ members_may = @('ping') })
        Assert-That 'the space takes tcp back' { Test-Visit $true '' } 60
        Stop-Process -Id $listener.Id
    }

    # ------------------------------------------------------------ who may do what

    Start-Part 'an ordinary user who is logged in' {
        $running = Get-Agents
        $user = Invoke-AsUser 'running'
        Assert-That 'is no administrator, and interactive' { $script:why = $user.groups; $user.groups -match 'S-1-5-4( |$)' -and $user.groups -notmatch 'S-1-5-32-544' }
        foreach ($order in 'status', 'spaces', 'pause', 'resume') { Assert-That "can: meshnet $order" { $script:why = $user["meshnet $order"]; $script:why -match '^0 ' } }
        foreach ($order in 'stop', 'delete', 'reconfigure', 'failure', 'rights') { Assert-That "cannot: sc.exe, $order" { $script:why = $user[$order]; $script:why -match '^5 ' } }
        Assert-That 'cannot: meshnet-agent stop' { $script:why = $user['agent stop']; $script:why -match '^1 .*administrator' }
        $denied = 'denied|^UnauthorizedAccess'
        foreach ($wish in 'kill', 'look into the folder', 'read the spaces', 'read the log', 'read a key', 'write into the folder', 'rename the folder',
            'delete the folder', 'write beside the programs', 'replace the program', 'one more end for commands', 'one more end for the status') {
            Assert-That "cannot: $wish" { $script:why = $user[$wish]; $script:why -match $denied }
        }
        Assert-Same 'the same service runs on' (Get-Agents) $running
        Stop-Service MeshNet
        $user = Invoke-AsUser 'stopped'
        foreach ($wish in 'take the place for commands', 'take the place for the status') { Assert-That "cannot, while it is stopped: $wish" { $script:why = $user[$wish]; $script:why -match $denied } }
        Assert-That 'can start it' { $script:why = $user.start; $script:why -match '^0 ' }
        Assert-Connected 'after it, whatever words came along' $desk
        Assert-That 'with its own folder' { $script:why = Get-Content "$data\agent.log" | Where-Object { $_ -match 'MeshNet \S+ starts, folder' } | Select-Object -Last 1; $script:why.EndsWith("folder $data") }
    }

    Start-Part 'who is not logged in at this computer' {
        Add-Type -Namespace Trial -Name Login -MemberDefinition @'
[DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern bool LogonUserW(string user, string domain, string password, int kind, int provider, out IntPtr token);
'@
        function Read-Pipe([string]$computer, [string]$name, [string]$say) {
            $rights = [IO.Pipes.PipeAccessRights]$(if ($say) { 'ReadWrite' } else { 'Read' })
            $client = New-Object IO.Pipes.NamedPipeClientStream $computer, $name, $rights, 'None', 'Identification', 'None'
            try {
                $client.Connect(3000)
                if ($say) { $bytes = [Text.Encoding]::UTF8.GetBytes("$say`n"); $client.Write($bytes, 0, $bytes.Length) }
                (New-Object IO.StreamReader $client).ReadToEnd()
            } finally { $client.Dispose() }
        }
        # 2 is a login at the screen, 3 one by the network.
        function Read-PipeAs([int]$kind, [string]$name, [string]$say) {
            $token = [IntPtr]::Zero
            if (-not [Trial.Login]::LogonUserW('trial', '.', $password, $kind, 0, [ref]$token)) { throw "no login: $([Runtime.InteropServices.Marshal]::GetLastWin32Error())" }
            $context = [Security.Principal.WindowsIdentity]::Impersonate($token)
            try { Read-Pipe '.' $name $say } finally { $context.Undo() }
        }
        $look = '{"do":"look"}'
        Assert-That 'an administrator may give commands' { $script:why = Read-Pipe '.' $control $look; $script:why -match '"may_change":true' }
        Assert-That 'a login at the screen, too' { $script:why = Read-PipeAs 2 $control $look; $script:why -match '"may_change":true' }
        Assert-That 'a login by the network may not even look there' { try { $script:why = Read-PipeAs 3 $control $look; $false } catch { $script:why = "$_"; "$_" -match 'denied' } }
        Assert-That 'but it may read the status' { $script:why = Read-PipeAs 3 $status ''; $script:why -match '"version":\s*1' }
        foreach ($place in $control, $status) {
            Assert-That "nobody comes from another computer: $($place.Split('\')[-1])" { try { $script:why = Read-Pipe 'localhost' $place $(if ($place -eq $control) { $look }); $false } catch { $script:why = "$_"; $true } }
            Write-Host "note   $script:why"
        }
        # As a service that somebody has broken into.
        Set-Content "$public\service.cmd" "@`"$folder\meshnet.exe`" pause >`"$public\service.txt`" 2>&1"
        [void](Register-ScheduledTask trial -Action (New-ScheduledTaskAction "$public\service.cmd") -User 'NT AUTHORITY\LOCAL SERVICE' -Force)
        Start-ScheduledTask trial
        Assert-That 'nor does a service with an account of its own' { $script:why = Get-Content -Raw "$public\service.txt"; $script:why -match 'not allowed' } 20
        Assert-That 'and nothing has changed' { Test-Phase 'connected' }
        Unregister-ScheduledTask trial -Confirm:$false
    }

    # ------------------------------------------------------------ the window

    Start-Part 'the window of an ordinary user' {
        function Read-Window([string]$text, [string]$press, [string]$picture) {
            (Invoke-Program node.exe "$PSScriptRoot\window.mjs", '19222', $text, $press, "$Logs\$picture.png").Code -eq 0
        }
        Stop-Service MeshNet
        Invoke-AsUser 'window'
        Assert-That 'it starts the service that was stopped' { (Get-MeshNetService).State -eq 'Running' } 30
        Assert-That 'and says that this computer is connected' { Read-Window 'Connected' '-' 'window-connected' }
        Write-Host "note   $script:why"
        Assert-That 'it is a window with a title' { $app = Get-Process meshnet-app; $script:why = "$($app.MainWindowHandle) $($app.MainWindowTitle)"; $app.MainWindowTitle -eq 'MeshNet' } 10
        try {
            Add-Type -AssemblyName System.Windows.Forms, System.Drawing
            $size = [Windows.Forms.Screen]::PrimaryScreen.Bounds.Size
            $picture = New-Object Drawing.Bitmap $size.Width, $size.Height
            [Drawing.Graphics]::FromImage($picture).CopyFromScreen(0, 0, 0, 0, $size)
            $picture.Save("$Logs\screen.png")
        } catch { Write-Host "note   no picture of the screen: $_" }
        Assert-That 'its button pauses' { (Read-Window 'Paused' 'Pause' 'window-paused') -and (Test-Phase 'paused') }
        Assert-That 'and resumes' { (Read-Window 'Connected' 'Resume' 'window-resumed') -and (Test-Phase 'connected') }
        $app = Get-Process meshnet-app
        Assert-Same 'an upgrade while it is open' (Invoke-Setup $Setup 'window-open') 0
        Assert-That 'the old window is closed' { $app.HasExited } 5
        Assert-Connected 'after it' $desk
        Assert-Same 'the folder of the programs' ((Get-ChildItem $folder).Name -join ' ') 'license.txt meshnet-agent.exe meshnet-app.exe meshnet.exe third-party-licenses.txt unins000.dat unins000.exe wintun-license.txt wintun.dll'
    }

    Start-Part 'what was written down' {
        $text = Read-Log "$data\agent.log"
        Assert-That 'the log says what happened, and when' { $text -match '(?m)^20\d\d-\d\d-\d\d.*the service runs' }
        Assert-That 'the log does not have the key' { -not $text.Contains($secret) }
        $files = Get-ChildItem $Logs -Filter '*.txt' | Where-Object { (Read-Log $_.FullName).Contains($secret) }
        Assert-That 'nor has any other' { $script:why = $files; -not $files }
        # After all those starts, and an upgrade.
        Assert-That 'Windows still knows the network, and what somebody chose for it' { $script:why = "$((Get-Network).Name) $((Get-Network).NetworkCategory)"; (Get-Network).NetworkCategory -eq 'Private' } 30
        Assert-Same 'and no other one has come' (Get-Networks) $networks
    }

    Start-Part 'removing the new installation with everything' {
        Assert-Same 'the uninstaller' (Uninstall-MeshNet 'last' '/FORGET') 0
        Assert-NothingLeft 'after it'
        $drivers = (Invoke-Program pnputil.exe '/enum-drivers', '/class', 'Net').Said -split "`n`n" -match 'wintun' -replace '\s+', ' '
        Write-Host "note   the driver: $(if ($drivers) { $drivers } else { 'nothing' }). wintun.sys: $(Test-Path "$env:SystemRoot\System32\drivers\wintun.sys"). $((Get-CimInstance Win32_SystemDriver -Filter "Name = 'wintun'" | ForEach-Object { "$($_.Name) $($_.State) $($_.PathName)" }))"
        foreach ($user in 'trial', $env:USERNAME) {
            $cache = "$env:SystemDrive\Users\$user\AppData\Local\MeshNet"
            if (Test-Path $cache) { Write-Host ('note   it leaves behind: {0}, {1:n1} MB' -f $cache, ((Get-ChildItem $cache -Recurse -Force -File | Measure-Object Length -Sum).Sum / 1MB)) }
        }
        Write-Host "note   devices that Windows remembers: $((Get-PnpDevice -Class Net | Where-Object FriendlyName -match 'wintun|meshnet' | ForEach-Object { "$($_.FriendlyName) $($_.Status)" }) -join ', ')"
    }
    Start-Part 'installed by the system itself, as programs that manage many computers do it' {
        Set-Content "$public\system.cmd" "@start /wait `"`" `"$Setup`" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG=`"$Logs\setup-by-the-system.txt`"`r`n@echo %ERRORLEVEL% >`"$public\system.txt`""
        [void](Register-ScheduledTask trial -Action (New-ScheduledTaskAction "$public\system.cmd") -User 'NT AUTHORITY\SYSTEM' -RunLevel Highest -Force)
        Start-ScheduledTask trial
        Assert-That 'the installer' { $script:why = Get-Content -Raw "$public\system.txt"; $script:why.Trim() -eq '0' } 60
        Unregister-ScheduledTask trial -Confirm:$false
        Assert-Same 'one agent, and it is the service' (Get-Agents) (Get-MeshNetService).ProcessId
        Assert-Same 'the key is enough' (Invoke-Meshnet join $spaces.lab --name desk-2).Code 0
        Assert-Connected 'after it' (Get-Device lab desk-2).address
        Assert-Same 'the uninstaller' (Uninstall-MeshNet 'after-the-system' '/FORGET') 0
        Assert-NothingLeft 'after it'
    }
} finally {
    Get-WinEvent -FilterHashtable @{ LogName = 'System'; ProviderName = 'Service Control Manager'; StartTime = (Get-Date).AddHours(-1) } -ErrorAction SilentlyContinue |
        Where-Object Message -match 'MeshNet|Wintun' | Sort-Object TimeCreated |
        ForEach-Object { "$($_.TimeCreated.ToString('HH:mm:ss')) $($_.Id) $($_.Message -replace '\s+', ' ')" } | Set-Content "$Logs\events.txt"
    if (-not $server.HasExited) { Stop-Process -Id $server.Id }
    Get-Process meshnet-app, meshnet-control, meshnet-relay -ErrorAction SilentlyContinue | Stop-Process -Force
}
Write-Host ("`n{0} wrong, after {1:n0} s" -f $wrong, $clock.Elapsed.TotalSeconds)
if ($wrong) { exit 1 }
Write-Host 'everything went as expected'
