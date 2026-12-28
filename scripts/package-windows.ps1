#Requires -Version 7.4
[CmdletBinding()]
param([switch] $TestInstall)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if (!$IsWindows -or ![Environment]::Is64BitProcess) {
    throw 'Use 64-bit PowerShell on Windows with the x64 MSVC build tools.'
}

function Write-InstallerIcon($Destination) {
    # An ICO entry with zero width and height identifies a 256x256 PNG.
    Add-Type -AssemblyName System.Drawing
    $source = [Drawing.Image]::FromFile((Resolve-Path packaging/icon.png).Path)
    $bitmap = [Drawing.Bitmap]::new($source, 256, 256)
    $png = [IO.MemoryStream]::new()
    $writer = [IO.BinaryWriter]::new([IO.File]::Create($Destination))
    try {
        $bitmap.Save($png, [Drawing.Imaging.ImageFormat]::Png)
        $writer.Write([byte[]] (0,0,1,0,1,0, 0,0,0,0,1,0,32,0))
        $writer.Write([int] $png.Length)
        $writer.Write([int] 22)
        $writer.Write($png.ToArray())
    } finally {
        $writer.Dispose()
        $png.Dispose()
        $bitmap.Dispose()
        $source.Dispose()
    }
}

function Copy-Runtime($Destination) {
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    $vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (!$vs) { throw 'Install the x64 Visual Studio C++ desktop tools.' }
    $runtime = Get-ChildItem "$vs\VC\Redist\MSVC\*\x64\Microsoft.VC14*.CRT" -Directory |
        Sort-Object { [version] $_.Parent.Parent.Name } -Descending | Select-Object -First 1
    if (!$runtime -or !(Test-Path "$runtime\vcruntime140.dll") -or !(Test-Path "$runtime\msvcp140.dll")) {
        throw 'Install the Visual Studio x64 VC runtime redistributable files.'
    }
    Copy-Item "$runtime\*.dll" $Destination
}

function Build-Installer($ProductVersion, $Destination) {
    wix build -acceptEula wix7 -arch x64 -pdbtype none -d "Version=$ProductVersion" `
        -d "Payload=$payload" packaging/windows/Product.wxs -o $Destination
    if (!(Test-Path -LiteralPath $Destination -PathType Leaf)) { throw 'WiX did not produce the MSI.' }
}

Push-Location "$PSScriptRoot/.."
$work = [IO.Directory]::CreateTempSubdirectory('ept-msi-').FullName
try {
    $wix = wix --version -acceptEula wix7
    if ($wix -notmatch '^7\.0\.1(\+|$)') { throw "Expected WiX 7.0.1, got $wix" }
    $metadata = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
    $version = ($metadata.packages | Where-Object name -eq 'energy-protocol-tester').version
    if ($version -notmatch '^\d+\.\d+\.\d+$') { throw "Expected a numeric Cargo version, got $version" }
    if ($env:GITHUB_REF_TYPE -eq 'tag' -and $env:GITHUB_REF_NAME -cne "v$version") {
        throw "Release tag must match the workspace version (v$version)"
    }

    # Read Cargo's executable path so custom target directories also work.
    $binary = cargo build --locked --release --target x86_64-pc-windows-msvc `
        -p energy-protocol-tester --message-format=json-render-diagnostics |
        ForEach-Object { $_ | ConvertFrom-Json } |
        Where-Object { $_.reason -eq 'compiler-artifact' -and $_.target.name -eq 'energy-protocol-tester' -and $_.executable } |
        Select-Object -ExpandProperty executable
    if (!$binary -or $binary.Count -ne 1) { throw 'Could not identify the Windows executable.' }

    $buildVersion = & $binary --version
    $fileVersion = $buildVersion
    $cleanRelease = $false
    if (Test-Path .git) {
        $sha = git rev-parse --verify HEAD
        $tag = git tag --points-at HEAD --list "v$version"
        if ($tag -ceq "v$version" -and $buildVersion -ceq "$version+0.g$($sha.Substring(0, 8))") {
            $cleanRelease = $true
            $fileVersion = $version
        }
    } elseif ((Test-Path BUILD_VERSION) -and $buildVersion -cmatch "^$([regex]::Escape($version))\+0\.g[0-9a-f]{8}$") {
        $fileVersion = $version
    }
    if ($env:GITHUB_REF_TYPE -eq 'tag' -and !$cleanRelease) {
        throw "Expected a clean build of v$version at HEAD, got $buildVersion"
    }

    $payload = (New-Item -ItemType Directory "$work\files").FullName
    Copy-Item $binary $payload
    Copy-Item LICENSE, packaging/NOTICE, packaging/licenses/Apache-2.0, packaging/licenses/EDL-1.0, `
        third_party/bacnet-stack/license/MIT, third_party/bacnet-stack/license/GPL-2.0, `
        third_party/bacnet-stack/license/GCC-exception-2.0 $payload
    Copy-Runtime $payload
    Write-InstallerIcon "$payload\app.ico"

    $name = "EnergyProtocolTester-$fileVersion-x64.msi"
    Build-Installer $version "$work\$name"
    if ($TestInstall) {
        Build-Installer '0.0.0' "$work\previous.msi"
        & "$PSScriptRoot/../packaging/windows/Test-Install.ps1" -Previous "$work\previous.msi" `
            -Installer "$work\$name" -Version $version -BuildVersion $buildVersion
    }
    New-Item -ItemType Directory -Force dist | Out-Null
    Move-Item -LiteralPath "$work\$name" -Destination "dist\$name" -Force
    Write-Host "Created dist/$name"
} finally {
    Remove-Item -LiteralPath $work -Recurse -Force
    Pop-Location
}
