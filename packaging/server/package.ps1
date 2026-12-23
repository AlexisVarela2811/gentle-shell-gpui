# Builds dist/gentle-shell-server-<version>-windows-x86_64.zip containing
# gentle-shell-server.exe (static CRT: no Visual C++ Redistributable),
# README.md and LICENSE: the headless server for Windows.
#
#   ./packaging/server/package.ps1 -Version 0.1.0
param(
    [Parameter(Mandatory = $true)]
    [string]$Version,
    [string]$Target = 'x86_64-pc-windows-msvc'
)

$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '../..')
Set-Location $root

cargo --config packaging/windows/cargo-config.toml build --profile dist --locked -p gentle-shell-server --target $Target
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$exe = "target/$Target/dist/gentle-shell-server.exe"
& ./packaging/windows/check-runtime.ps1 -Exe $exe -Version $Version

$stage = Join-Path ([System.IO.Path]::GetTempPath()) "gentle-shell-server-$Version"
Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $stage
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item $exe (Join-Path $stage 'gentle-shell-server.exe')
Copy-Item packaging/server/README.md (Join-Path $stage 'README.md')
Copy-Item LICENSE (Join-Path $stage 'LICENSE')

New-Item -ItemType Directory -Force dist | Out-Null
$zip = "dist/gentle-shell-server-$Version-windows-x86_64.zip"
Compress-Archive -Force -Path (Join-Path $stage '*') -DestinationPath $zip
Remove-Item -Recurse -Force $stage
Write-Output $zip
