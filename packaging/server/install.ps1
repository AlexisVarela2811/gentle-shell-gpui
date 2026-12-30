# Installs gentle-shell-server, the headless Gentle Shell server, on Windows
# 10 or 11 from the project's GitHub releases, checking its SHA-256 against
# the release's SHA256SUMS. No administrator needed.
#
#   irm https://raw.githubusercontent.com/Gentleman-Programming/gentle-shell-gpui/main/packaging/server/install.ps1 | iex
#
# With options, run it as a script block:
#
#   & ([scriptblock]::Create((irm …/install.ps1))) -Service -ServiceArgs '--tailnet'
#
#   -Version X.Y.Z   install that release (default: the latest)
#   -InstallDir DIR  default: %LOCALAPPDATA%\Programs\gentle-shell-server,
#                    added to your user PATH
#   -Service         then run `gentle-shell-server install`, which starts it
#                    now and when you sign in; -ServiceArgs go to it
#   -DryRun          print what would happen, change nothing
#
# Environment: GENTLE_SHELL_SERVER_REPO (owner/repo of the releases) and
# GENTLE_SHELL_SERVER_BASE_URL (where the release files are, for a mirror).
param(
    [string]$Version = '',
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\gentle-shell-server'),
    [switch]$Service,
    [string[]]$ServiceArgs = @(),
    [switch]$DryRun
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
# Windows PowerShell 5.1 may default to TLS 1.0, which GitHub refuses.
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

$repo = if ($env:GENTLE_SHELL_SERVER_REPO) { $env:GENTLE_SHELL_SERVER_REPO } else { 'Gentleman-Programming/gentle-shell-gpui' }

switch ($env:PROCESSOR_ARCHITECTURE) {
    'AMD64' { $arch = 'x86_64' }
    # Windows on Arm runs the x86-64 build under emulation.
    'ARM64' { $arch = 'x86_64' }
    default { throw "No build for $($env:PROCESSOR_ARCHITECTURE); builds exist for x86-64." }
}

if (-not $Version) {
    # The page's redirect, not the API: the API's anonymous quota is shared by
    # everyone on the same network and answers 403 once it is spent.
    $request = [Net.WebRequest]::Create("https://github.com/$repo/releases/latest")
    $request.AllowAutoRedirect = $false
    $response = $request.GetResponse()
    $Version = ([string]$response.Headers['Location'] -split '/releases/tag/')[-1]
    $response.Close()
    if ($Version -notmatch '^v\d') { throw "Could not read the latest release of $repo; pass -Version" }
}
$Version = $Version -replace '^v', ''
$base = if ($env:GENTLE_SHELL_SERVER_BASE_URL) { $env:GENTLE_SHELL_SERVER_BASE_URL } else { "https://github.com/$repo/releases/download/v$Version" }
$asset = "gentle-shell-server-$Version-windows-$arch.zip"
Write-Output "gentle-shell-server $Version for windows/$arch into $InstallDir"

$tmp = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
New-Item -ItemType Directory -Force $tmp | Out-Null
try {
    Invoke-WebRequest -UseBasicParsing "$base/$asset" -OutFile (Join-Path $tmp $asset)
    Invoke-WebRequest -UseBasicParsing "$base/SHA256SUMS" -OutFile (Join-Path $tmp 'SHA256SUMS')
    $expected = Get-Content (Join-Path $tmp 'SHA256SUMS') |
        ForEach-Object { $parts = $_ -split '\s+', 2; if ($parts.Count -eq 2 -and $parts[1].TrimStart('*') -eq $asset) { $parts[0] } } |
        Select-Object -First 1
    if (-not $expected) { throw "$asset is not in the release's SHA256SUMS" }
    $actual = (Get-FileHash -Algorithm SHA256 (Join-Path $tmp $asset)).Hash.ToLower()
    if ($actual -ne $expected.ToLower()) { throw "Checksum mismatch for $asset (expected $expected, got $actual)" }
    Expand-Archive -Force (Join-Path $tmp $asset) (Join-Path $tmp 'out')
    $exe = Join-Path $tmp 'out\gentle-shell-server.exe'
    if (-not (Test-Path $exe)) { throw 'The archive holds no gentle-shell-server.exe' }

    $target = Join-Path $InstallDir 'gentle-shell-server.exe'
    if ($DryRun) {
        Write-Output "+ copy $exe -> $target"
    } else {
        New-Item -ItemType Directory -Force $InstallDir | Out-Null
        # A running server keeps the old file open: Windows lets it be
        # renamed, not replaced.
        if (Test-Path $target) {
            $old = "$target.old"
            Remove-Item -Force -ErrorAction SilentlyContinue $old
            Move-Item -Force $target $old
        }
        Copy-Item $exe $target
        Remove-Item -Force -ErrorAction SilentlyContinue "$target.old"
        Write-Output "installed $(& $target version)"
    }

    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $entries = @($userPath -split ';' | Where-Object { $_ })
    if ($entries -notcontains $InstallDir) {
        if ($DryRun) {
            Write-Output "+ add $InstallDir to the user PATH"
        } else {
            [Environment]::SetEnvironmentVariable('Path', (($entries + $InstallDir) -join ';'), 'User')
            Write-Output "added $InstallDir to your user PATH (new terminals and SSH sessions see it)"
        }
    }

    if (-not (Get-Command gentle-shell -ErrorAction SilentlyContinue)) {
        Write-Output "note: Gentle Shell itself (gentle-shell) was not found here; the server starts it for each session."
        Write-Output "      Install it and sign in to a provider on this machine first."
    }
    if (-not (Get-Service sshd -ErrorAction SilentlyContinue)) {
        Write-Output "note: OpenSSH Server is not installed; Gentle Shell Desktop reaches this machine over SSH or Tailscale."
        Write-Output "      As administrator: Add-WindowsCapability -Online -Name OpenSSH.Server~~~~0.0.1.0; Start-Service sshd"
    }

    if ($Service) {
        if ($DryRun) {
            Write-Output "+ $target install $($ServiceArgs -join ' ')"
        } else {
            & $target install @ServiceArgs
            if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        }
    } elseif (-not $DryRun) {
        Write-Output "Next: 'gentle-shell-server install' starts it now and when you sign in; or connect from"
        Write-Output "Gentle Shell Desktop with ssh://$env:USERNAME@$env:COMPUTERNAME, which starts it on demand."
    }
} finally {
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $tmp
}
