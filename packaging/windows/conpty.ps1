# Fetch Microsoft's redistributable pseudoconsole (ConPTY) into OutDir, for the
# installer and the zip: conpty.dll, which the terminals load from beside the
# app, and OpenConsole.exe, the host it starts for each one. The ConPTY built
# into Windows drops a program's request for the mouse unless it turned on VT
# input first, so the wheel recalled prompts in Gentle Shell (#609).
#
# The package comes from microsoft/terminal's own releases and must match the
# pinned SHA-256, or nothing is packaged. To move to another version, change
# the three values together, and update ConPTY-LICENSE.txt if its license
# changed. Not nuget.org's 1.25.261218001: that build crashes on processors
# without AVX (microsoft/terminal#21082), and 1.25.261221001 isn't there.
param(
    [Parameter(Mandatory = $true)]
    [string]$OutDir
)

$ErrorActionPreference = 'Stop'
$release = 'v1.25.3551.0'
$package = 'Microsoft.Windows.Console.ConPTY.1.25.261221001.nupkg'
$sha256 = '96fed34fb8bc8b48eca8b092ca5a11ea39235938ad92827490a108877dcff237'
$files = @{
    'conpty.dll'      = 'runtimes/win-x64/native/conpty.dll'
    'OpenConsole.exe' = 'build/native/runtimes/x64/OpenConsole.exe'
}

New-Item -ItemType Directory -Force $OutDir | Out-Null
$out = (Resolve-Path -LiteralPath $OutDir).Path
$archive = Join-Path ([System.IO.Path]::GetTempPath()) "$([guid]::NewGuid()).zip"
try {
    $ProgressPreference = 'SilentlyContinue'
    Invoke-WebRequest -UseBasicParsing "https://github.com/microsoft/terminal/releases/download/$release/$package" -OutFile $archive
    $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $archive).Hash.ToLower()
    if ($actual -ne $sha256) {
        throw "$package doesn't match its pinned SHA-256: expected $sha256, got $actual"
    }
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [System.IO.Compression.ZipFile]::OpenRead($archive)
    try {
        foreach ($name in $files.Keys) {
            $entry = $zip.GetEntry($files[$name])
            if (-not $entry) { throw "$package has no $($files[$name])" }
            [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $out $name), $true)
        }
    } finally {
        $zip.Dispose()
    }
} finally {
    Remove-Item -Force -ErrorAction SilentlyContinue -LiteralPath $archive
}
Copy-Item (Join-Path $PSScriptRoot 'ConPTY-LICENSE.txt') $out
Write-Output "ConPTY: $package in $out"
