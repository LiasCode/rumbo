# Scope preferences and temporary variables to the installer, even under iex.
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    $bin = Join-Path $env:LOCALAPPDATA 'Programs\rumbo'
    $target = Join-Path $bin 'rumbo.exe'
    if ($env:RUMBO_UPDATE_FROM -and $env:RUMBO_UPDATE_FROM -ne $target) {
        throw "Update only manages $target; use the original installation method (such as cargo install)."
    }

    $machine = $env:PROCESSOR_ARCHITEW6432
    if (!$machine) {
        $machine = $env:PROCESSOR_ARCHITECTURE
    }
    switch ($machine) {
        'AMD64' { $arch = 'amd64' }
        'ARM64' { $arch = 'arm64' }
        default { throw 'Expected AMD64 or ARM64 Windows.' }
    }

    $releases = 'https://github.com/LiasCode/rumbo/releases'
    $version = $env:RUMBO_VERSION
    if ($version) {
        if ($version -cnotmatch '\Av?([0-9]+\.[0-9]+\.[0-9]+(-rc\.[0-9]+)?)\z') {
            throw 'Invalid release version.'
        }
        $version = $Matches[1]
        $manifest = "$releases/download/v$version/SHA256SUMS"
    } else {
        $manifest = "$releases/latest/download/SHA256SUMS"
    }

    $tmp = Join-Path $bin ([guid]::NewGuid().ToString())
    [void][IO.Directory]::CreateDirectory($tmp)
    try {
        $checksums = Join-Path $tmp 'SHA256SUMS'
        Invoke-WebRequest -UseBasicParsing -Uri $manifest -OutFile $checksums
        $lines = @(Get-Content -LiteralPath $checksums)
        if (!$version) {
            $stable = $lines -match ' rumbo-[0-9]+\.[0-9]+\.[0-9]+-windows-'
            if (!$stable) {
                throw 'No stable binary release found; set RUMBO_VERSION to a published candidate.'
            }
            $version = (@($stable)[0] -split '-')[1]
        }

        $name = "rumbo-$version-windows-$arch"
        $archive = "$name.zip"
        $pattern = '^[0-9a-f]{64}\s+' + [regex]::Escape($archive) + '$'
        $entries = @($lines -match $pattern)
        if ($entries.Count -ne 1) {
            throw "Missing or ambiguous checksum for $archive."
        }

        $zip = Join-Path $tmp $archive
        Invoke-WebRequest -UseBasicParsing -Uri "$releases/download/v$version/$archive" -OutFile $zip
        # Windows PowerShell on ARM64 may lack Get-FileHash and Expand-Archive.
        $sha = [Security.Cryptography.SHA256]::Create()
        $stream = [IO.File]::OpenRead($zip)
        try {
            $digest = [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '')
        } finally {
            $stream.Dispose()
            $sha.Dispose()
        }
        if ($digest -ne $entries[0].Substring(0, 64)) {
            throw "Checksum mismatch for $archive."
        }

        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [IO.Compression.ZipFile]::ExtractToDirectory($zip, $tmp)
        $binary = Join-Path $tmp "$name\rumbo.exe"
        if ((& $binary version) -ne "rumbo $version" -or $LASTEXITCODE -ne 0) {
            throw 'Unexpected binary version.'
        }

        # Windows can rename a running executable but cannot overwrite it.
        $backup = "$target.old"
        if (Test-Path -LiteralPath $target) {
            [IO.File]::Delete($backup)
            [IO.File]::Move($target, $backup)
        }
        try {
            [IO.File]::Move($binary, $target)
        } catch {
            if (Test-Path -LiteralPath $backup) {
                [IO.File]::Move($backup, $target)
            }
            throw
        }
    } finally {
        Remove-Item -LiteralPath $tmp -Recurse -Force
    }

    Write-Output "Installed rumbo $version at $target"
    $active = Get-Command rumbo -ErrorAction SilentlyContinue
    if ($active -and $active.Source -ne $target) {
        Write-Warning "$($active.Source) takes precedence (possibly an older Go installation)."
    }
    if (($env:Path -split ';') -notcontains $bin -or ($active -and $active.Source -ne $target)) {
        Write-Output "Put $bin first in your user Path and restart the terminal."
    }
}
