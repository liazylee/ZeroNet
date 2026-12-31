#Requires -Version 5.1
# What windows.ps1 does as an ordinary user who is logged in. Writes one line for each question
# into a file: its name, a tab, and what happened.
param(
    [Parameter(Mandatory)][ValidateSet('running', 'stopped', 'window')][string]$When,
    [Parameter(Mandatory)][string]$To,
    [int]$Agent
)
$ErrorActionPreference = 'Stop'
$programs = "$env:ProgramFiles\MeshNet"
$data = "$env:ProgramData\MeshNet"
$control = 'ProtectedPrefix\Administrators\MeshNet\control'
$status = 'ProtectedPrefix\Administrators\MeshNet\agent'

function Tell([string]$name, $what) {
    "$name`t$("$what".Trim() -replace '\s+', ' ')" | Add-Content -LiteralPath $To -Encoding UTF8
}

# "done", or the kind of the error.
function Try-It([string]$name, [scriptblock]$what) {
    try {
        [void](& $what)
        Tell $name 'done'
    } catch {
        $problem = $_.Exception
        while ($problem.InnerException) { $problem = $problem.InnerException }
        Tell $name "$($problem.GetType().Name): $($problem.Message)"
    }
}

function Try-Program([string]$name, [string]$program, [string[]]$words) {
    $ErrorActionPreference = 'Continue'
    $said = & $program @words 2>&1 | ForEach-Object { "$_" }
    Tell $name "$LASTEXITCODE $said"
}

function New-End([string]$name) {
    $pipe = New-Object IO.Pipes.NamedPipeServerStream $name, 'InOut', -1
    $pipe.Dispose()
}

Tell 'who' "$(& "$env:SystemRoot\System32\whoami.exe"), session $((Get-Process -Id $PID).SessionId), profile $env:USERPROFILE"
switch ($When) {
    'running' {
        Tell 'groups' ((& "$env:SystemRoot\System32\whoami.exe" /groups /fo csv | ConvertFrom-Csv).SID -join ' ')
        foreach ($order in 'status', 'spaces', 'pause', 'resume') { Try-Program "meshnet $order" "$programs\meshnet.exe" $order }
        Try-Program 'stop' 'sc.exe' 'stop', 'MeshNet'
        Try-Program 'delete' 'sc.exe' 'delete', 'MeshNet'
        Try-Program 'reconfigure' 'sc.exe' 'config', 'MeshNet', 'binPath=', 'C:\Windows\System32\cmd.exe'
        Try-Program 'failure' 'sc.exe' 'failure', 'MeshNet', 'reset=', '0', 'command=', 'cmd.exe', 'actions=', 'run/0'
        Try-Program 'rights' 'sc.exe' 'sdset', 'MeshNet', 'D:(A;;GA;;;WD)'
        Try-Program 'agent stop' "$programs\meshnet-agent.exe" 'stop'
        Try-It 'kill' { Stop-Process -Id $Agent -Force }
        Try-It 'look into the folder' { Get-ChildItem -LiteralPath $data -Force }
        Try-It 'read the spaces' { [IO.File]::ReadAllText("$data\spaces.json") }
        Try-It 'read the log' { [IO.File]::ReadAllText("$data\agent.log") }
        Try-It 'read a key' { [IO.File]::ReadAllText("$data\node\tunnel.key") }
        Try-It 'write into the folder' { [IO.File]::WriteAllText("$data\x", 'x') }
        Try-It 'rename the folder' { [IO.Directory]::Move($data, "$data-2") }
        Try-It 'delete the folder' { [IO.Directory]::Delete($data) }
        Try-It 'write beside the programs' { [IO.File]::WriteAllText("$programs\x", 'x') }
        Try-It 'replace the program' { [IO.File]::Move("$programs\meshnet.exe", "$programs\x.exe") }
        Try-It 'one more end for commands' { New-End $control }
        Try-It 'one more end for the status' { New-End $status }
    }
    'stopped' {
        Try-It 'take the place for commands' { New-End $control }
        Try-It 'take the place for the status' { New-End $status }
        # Whoever starts a service may give it words.
        Try-Program 'start' 'sc.exe' 'start', 'MeshNet', 'C:\Users\Public'
    }
    'window' {
        # Windows may give a program that starts like this the folders of whoever has started it.
        if ($env:LOCALAPPDATA -notlike "*\$env:USERNAME\*") { $env:LOCALAPPDATA = Split-Path $To }
        $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = '--remote-debugging-port=19222'
        $app = Start-Process "$programs\meshnet-app.exe" -PassThru
        [void]$app.Handle
        $app.WaitForExit()
        Tell 'window' "ended with $($app.ExitCode)"
    }
}
Tell 'end' $When
