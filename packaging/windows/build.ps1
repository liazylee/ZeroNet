#Requires -Version 5.1
# Makes target\packages\MeshNet-Setup.exe, from programs that are built already:
#   $env:RUSTFLAGS = '-C target-feature=+crt-static'
#   cargo build --release --locked -p meshnet-agent -p meshnet-cli -p meshnet-desktop
#   packaging\windows\build.ps1 -Programs target\release -Wintun <wintun.dll>
# Needs Python 3 and Inno Setup 6 (winget install JRSoftware.InnoSetup). wintun.dll is not in this
# repository: take the one for amd64 from https://www.wintun.net.
# The installer is not signed by a known publisher: that needs a certificate.
param(
    [Parameter(Mandatory)][string]$Programs,
    [Parameter(Mandatory)][string]$Wintun,
    [string]$To
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $To) { $To = "$PSScriptRoot\..\..\target\packages" }

function Find-Compiler {
    $places = "$env:LOCALAPPDATA\Programs", ${env:ProgramFiles(x86)}, $env:ProgramFiles
    $found = $places | ForEach-Object { "$_\Inno Setup 6\ISCC.exe" } | Where-Object { Test-Path -LiteralPath $_ }
    if (-not $found) { throw 'Inno Setup 6 is missing. Install it with: winget install JRSoftware.InnoSetup' }
    @($found)[0]
}

# Many computers do not have that library, and Windows says so only in a window that nobody
# expects.
function Test-NeedsRuntime([string]$program) {
    $text = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($program))
    $text -match 'VCRUNTIME140'
}

$Programs = (Resolve-Path -LiteralPath $Programs).ProviderPath
$Wintun = (Resolve-Path -LiteralPath $Wintun).ProviderPath
foreach ($name in 'meshnet-agent.exe', 'meshnet.exe', 'meshnet-app.exe') {
    if (Test-NeedsRuntime "$Programs\$name") {
        throw "$name needs the Visual C++ runtime. Build it with RUSTFLAGS as written at the top of this file."
    }
}
# It is a driver, which Windows loads with all rights.
$signature = Get-AuthenticodeSignature -LiteralPath $Wintun
if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch '^CN=WireGuard LLC,') {
    throw "$Wintun is not signed by WireGuard LLC."
}
$version = (Select-String -LiteralPath "$PSScriptRoot\..\..\Cargo.toml" -Pattern '^version = "(.*)"$').Matches[0].Groups[1].Value
[void](New-Item -ItemType Directory -Force $To)
$To = (Resolve-Path -LiteralPath $To).ProviderPath
$licenses = "$To\third-party-licenses-windows.txt"
& python "$PSScriptRoot\..\licenses.py" x86_64-pc-windows-msvc $licenses | Out-Host
if ($LASTEXITCODE -ne 0) { throw 'The licences of the libraries could not be collected.' }
& (Find-Compiler) /Qp "/DPrograms=$Programs" "/DWintun=$Wintun" "/DLicenses=$licenses" "/DVersion=$version" "/O$To" "$PSScriptRoot\meshnet.iss"
if ($LASTEXITCODE -ne 0) { throw 'The installer could not be made.' }
Get-Item -LiteralPath "$To\MeshNet-Setup.exe"
