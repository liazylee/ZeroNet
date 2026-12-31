#Requires -Version 5.1
# Installs, upgrades and removes with the real installer, but into a folder of its own, without
# the rights of an administrator, and with a played meshnet-agent.exe that writes down what it
# is told. Touches neither an installed MeshNet nor the PATH of this computer.
#   packaging\windows\test.ps1 -App target\release\meshnet-app.exe
# Opens the window of MeshNet for a moment, minimized.
param([Parameter(Mandatory)][string]$App)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$trial = "$env:TEMP\meshnet-trial"
$home_ = "$trial\MeshNet"
$settings = 'HKCU:\Software\MeshNet-trial'
$compiler = "$env:LOCALAPPDATA\Programs", ${env:ProgramFiles(x86)}, $env:ProgramFiles |
    ForEach-Object { "$_\Inno Setup 6\ISCC.exe" } | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
$App = (Resolve-Path -LiteralPath $App).ProviderPath
if (Test-Path -LiteralPath $trial) { Remove-Item -LiteralPath $trial -Recurse -Force }
$env:MESHNET_TRIAL = $trial

function Assert-Same([string]$what, $is, $expected) {
    if ("$is" -cne "$expected") { throw "$what is '$is' in place of '$expected'. Log: $trial\log.txt" }
}

function New-Installer([string]$version) {
    $programs = "$trial\programs-$version"
    [void](New-Item -ItemType Directory -Force $programs)
    Add-Type -OutputType ConsoleApplication -OutputAssembly "$programs\meshnet-agent.exe" -TypeDefinition @"
using System; using System.IO;
class Agent$($version.Replace('.', '')) {
    static int Main(string[] words) {
        var order = string.Join(" ", words);
        File.AppendAllText(Path.Combine(Environment.GetEnvironmentVariable("MESHNET_TRIAL"), "steps.txt"), order + ", ");
        if (order == "version") { Console.WriteLine("$version"); return 0; }
        if (order != Environment.GetEnvironmentVariable("MESHNET_FAILS")) return 0;
        Console.Error.WriteLine("error: " + order + " does not work");
        return 1;
    }
}
"@
    Copy-Item -LiteralPath $App "$programs\meshnet-app.exe"
    foreach ($name in 'meshnet.exe', 'wintun.dll', 'licenses.txt') { Set-Content -LiteralPath "$programs\$name" "$name $version" }
    & $compiler /Qp "/DTrial=$trial" "/DPrograms=$programs" "/DWintun=$programs\wintun.dll" "/DVersion=$version" "/DLicenses=$programs\licenses.txt" `
        "/O$trial" "/FSetup-$version" "$PSScriptRoot\meshnet.iss" | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'The installer could not be made.' }
}

# Nobody sees a window or a question. The result is the code with which it ends.
function Invoke-Quietly([string]$program, [string]$option, [string]$fails = '') {
    $env:MESHNET_FAILS = $fails
    Set-Content -LiteralPath "$trial\steps.txt" '' -NoNewline
    $all = @("/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/LOG=`"$trial\log.txt`"", $option) | Where-Object { $_ }
    $process = Start-Process -FilePath $program -ArgumentList $all -PassThru
    if (-not $process.WaitForExit(90000)) { $process.Kill(); throw "$program does not end" }
    $process.ExitCode
}

function Get-Steps { (Get-Content -LiteralPath "$trial\steps.txt" -Raw) -replace ', $' }
function Get-AgentVersion { & "$home_\meshnet-agent.exe" version }
# As it is stored, with the names in it.
function Get-Path { (Get-Item $settings).GetValue('Path', $null, 'DoNotExpandEnvironmentNames') }

[void](New-Item -ItemType Directory -Force $trial)
[void](New-Item -Force $settings)
$path = '%SystemRoot%\system32;C:\a b;;"C:\c";'
Set-ItemProperty $settings Path $path -Type ExpandString
try {
    New-Installer '1.0.0'
    New-Installer '1.1.0'

    'the functions'
    [void](Invoke-Quietly "$trial\Setup-1.0.0.exe" '/FUNCTIONS')
    if (-not (Select-String -LiteralPath "$trial\log.txt" -SimpleMatch 'the functions are right')) { throw "see $trial\log.txt" }

    'a new installation'
    # As if there had been a version from before, which made the folder.
    [void](New-Item -ItemType Directory $home_)
    Assert-Same 'the code' (Invoke-Quietly "$trial\Setup-1.0.0.exe") 0
    Assert-Same 'the steps' (Get-Steps) 'stop, install'
    Assert-Same 'PATH' (Get-Path) "$path$home_"
    Assert-Same 'the kind of PATH' (Get-Item $settings).GetValueKind('Path') 'ExpandString'
    $files = 'license.txt meshnet-agent.exe meshnet-app.exe meshnet.exe third-party-licenses.txt unins000.dat unins000.exe wintun-license.txt wintun.dll'
    Assert-Same 'what is there' ((Get-ChildItem $home_).Name -join ' ') $files
    Assert-Same 'the menu' ((Get-ChildItem "$trial\menu").Name) 'MeshNet.lnk'

    'an upgrade while the window is open'
    $window = Start-Process "$home_\meshnet-app.exe" -WindowStyle Minimized -PassThru
    Start-Sleep -Seconds 3
    $second = Start-Process "$home_\meshnet-app.exe" -WindowStyle Minimized -PassThru
    if (-not $second.WaitForExit(8000)) { $second.Kill(); throw 'there is a second window' }
    if ($window.HasExited) { throw 'the window has closed by itself' }
    Assert-Same 'the code' (Invoke-Quietly "$trial\Setup-1.1.0.exe") 0
    if (-not $window.WaitForExit(1000)) { $window.Kill(); throw 'the old window is still open' }
    Assert-Same 'the steps' (Get-Steps) 'stop, install'
    Assert-Same 'the version' (Get-AgentVersion) '1.1.0'
    Assert-Same 'PATH' (Get-Path) "$path$home_"

    'an upgrade that does not work: the programs from before come back'
    Assert-Same 'the code' (Invoke-Quietly "$trial\Setup-1.0.0.exe" -fails 'install') 10
    Assert-Same 'the steps' (Get-Steps) 'stop, install, stop, start'
    Assert-Same 'the version' (Get-AgentVersion) '1.1.0'
    Assert-Same 'the command' (Get-Content "$home_\meshnet.exe") 'meshnet.exe 1.1.0'
    if (-not (Select-String -LiteralPath "$trial\log.txt" -SimpleMatch 'error: install does not work')) { throw 'nobody hears why' }

    'nothing can be stopped: nothing is changed'
    $code = Invoke-Quietly "$trial\Setup-1.0.0.exe" -fails 'stop'
    if ($code -notin 7, 8) { throw "the code is $code" }
    Assert-Same 'the steps' (Get-Steps) 'stop, stop, start'
    Assert-Same 'the version' (Get-AgentVersion) '1.1.0'

    'it cannot be removed: everything stays'
    [void](Invoke-Quietly "$home_\unins000.exe" -fails 'uninstall')
    Start-Sleep -Seconds 2
    Assert-Same 'the version' (Get-AgentVersion) '1.1.0'
    Assert-Same 'PATH' (Get-Path) "$path$home_"

    'removing it, and the keys stay'
    Assert-Same 'the code' (Invoke-Quietly "$home_\unins000.exe") 0
    Assert-Same 'the steps' (Get-Steps) 'uninstall'
    Assert-Same 'PATH' (Get-Path) $path.TrimEnd(';')
    # The uninstaller deletes itself a moment after it has ended.
    for ($i = 0; $i -lt 50 -and (Test-Path $home_); $i++) { Start-Sleep -Milliseconds 200 }
    if (Test-Path $home_) { throw "something stays: $((Get-ChildItem $home_).Name)" }

    'removing it with the keys, and a PATH that cannot be read'
    Remove-ItemProperty $settings Path
    Assert-Same 'the code' (Invoke-Quietly "$trial\Setup-1.0.0.exe") 0
    Assert-Same 'PATH' (Get-Path) ''
    Assert-Same 'the code' (Invoke-Quietly "$home_\unins000.exe" '/FORGET') 0
    Assert-Same 'the steps' (Get-Steps) 'uninstall --forget'
    'everything went as expected'
} finally {
    Remove-Item $settings -Recurse -Force
}
Start-Sleep -Seconds 2
Remove-Item -LiteralPath $trial -Recurse -Force
