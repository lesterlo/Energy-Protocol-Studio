#Requires -RunAsAdministrator
# Exercise the actual per-machine package on a fresh Windows runner.
param (
    [Parameter(Mandatory)] [string] $Previous,
    [Parameter(Mandatory)] [string] $Installer,
    [Parameter(Mandatory)] [string] $Version,
    [Parameter(Mandatory)] [string] $BuildVersion
)

$ErrorActionPreference = 'Stop'
$name = 'Energy Protocol Tester'
$installDir = Join-Path $env:ProgramFiles $name
$shortcut = Join-Path ([Environment]::GetFolderPath('CommonPrograms')) "$name.lnk"
$app = Join-Path $installDir 'energy-protocol-tester.exe'
$work = Split-Path $Installer

function Get-Registration {
    Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*' |
        Where-Object DisplayName -eq $name
}

function Invoke-Installer($Action, $Package) {
    $log = "$work\msiexec.log"
    $process = Start-Process msiexec.exe -Wait -PassThru -ArgumentList `
        "$Action `"$Package`" /qn /norestart /l*v `"$log`""
    if ($process.ExitCode -ne 0) {
        Get-Content $log -Tail 100
        throw "msiexec $Action failed with exit code $($process.ExitCode)"
    }
}

function Test-InstalledApp {
    foreach ($file in @($shortcut, $app, "$installDir\LICENSE", "$installDir\NOTICE",
                         "$installDir\vcruntime140.dll", "$installDir\msvcp140.dll")) {
        if (!(Test-Path -LiteralPath $file -PathType Leaf)) { throw "Missing installed file $file" }
    }
    if ((Test-Path "$installDir\wpcap.dll") -or (Test-Path "$installDir\Packet.dll")) {
        throw 'The MSI must not redistribute Npcap.'
    }
    $actual = & $app --version
    if ($LASTEXITCODE -ne 0 -or $actual -cne $BuildVersion) {
        throw "Expected installed version $BuildVersion, got $actual"
    }
    $p = Start-Process -FilePath $app -ArgumentList mcp -Wait -PassThru -NoNewWindow `
        -RedirectStandardOutput "$work\stdout" -RedirectStandardError "$work\stderr"
    if ($p.ExitCode -ne 1 -or (Get-Item "$work\stdout").Length -ne 0 -or
        !(Select-String -Path "$work\stderr" -SimpleMatch 'Enable MCP in Energy Protocol Tester' -Quiet)) {
        throw 'Installed MCP relay did not report the disabled endpoint.'
    }
}

if ((Test-Path $installDir) -or (Test-Path $shortcut) -or (Get-Registration)) {
    throw 'Run installer tests only on a machine without Energy Protocol Tester.'
}
$originalConfig = $env:EPT_CONFIG_DIR
$env:EPT_CONFIG_DIR = (New-Item -ItemType Directory "$work\test config").FullName
$profile = Join-Path $env:EPT_CONFIG_DIR 'profiles.json'
Set-Content -Path $profile -Value '[]' -NoNewline
try {
    Invoke-Installer /i $Previous
    $old = @(Get-Registration)
    if ($old.Count -ne 1 -or $old[0].DisplayVersion -ne '0.0.0') { throw 'Baseline MSI was not registered.' }
    Test-InstalledApp
    Invoke-Installer /i $Installer
    $new = @(Get-Registration)
    if ($new.Count -ne 1 -or $new[0].DisplayVersion -ne $Version -or $old[0].PSChildName -eq $new[0].PSChildName) {
        throw 'Major upgrade did not replace the previous product registration.'
    }
    Test-InstalledApp
} finally {
    $env:EPT_CONFIG_DIR = $originalConfig
    foreach ($product in Get-Registration) {
        Invoke-Installer /x $product.PSChildName
    }
}
if ((Get-Registration) -or (Test-Path $installDir) -or (Test-Path $shortcut)) {
    throw 'Uninstall left the app, registration or Start Menu shortcut behind.'
}
if ((Get-Content -LiteralPath $profile -Raw) -cne '[]') { throw 'Uninstall changed user profiles.' }
