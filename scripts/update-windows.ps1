param(
    [string]$Version
)

$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$repository = 'Karmanya03/RusmuX'
$localAppData = $env:LOCALAPPDATA
if ([string]::IsNullOrWhiteSpace($localAppData)) {
    if ([string]::IsNullOrWhiteSpace($env:USERPROFILE)) {
        throw 'LOCALAPPDATA and USERPROFILE are not set'
    }
    $localAppData = Join-Path $env:USERPROFILE 'AppData\Local'
}
$installDirectory = Join-Path $localAppData 'Programs\RusmuX'
$installedExe = Join-Path $installDirectory 'rusmux.exe'
$hadExisting = Test-Path -LiteralPath $installedExe -PathType Leaf

if ($hadExisting) {
    $running = Get-Process -Name 'rusmux' -ErrorAction SilentlyContinue | Where-Object {
        try {
            $_.Path -and ((Resolve-Path -LiteralPath $_.Path).Path -ieq (Resolve-Path -LiteralPath $installedExe).Path)
        } catch {
            $false
        }
    }
    if ($running) {
        throw "RusmuX is running from $installDirectory. Close all RusmuX windows and run the update again."
    }
}

$oldVersion = 'not installed'
if ($hadExisting) {
    try {
        $versionOutput = & $installedExe --version 2>$null
        if ($LASTEXITCODE -eq 0 -and "$versionOutput" -match '([0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?)') {
            $oldVersion = $Matches[1]
        } else {
            $oldVersion = 'unknown'
        }
    } catch {
        $oldVersion = 'unknown'
    }
}

if ([string]::IsNullOrWhiteSpace($Version)) {
    $release = Invoke-RestMethod -UseBasicParsing `
        -Headers @{ 'User-Agent' = 'RusmuX-updater' } `
        -Uri "https://api.github.com/repos/$repository/releases/latest"
    $Version = $release.tag_name
}
$Version = $Version.TrimStart('v')
if ($Version -notmatch '^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$') {
    throw "Invalid release version: $Version"
}

if ($hadExisting) {
    Write-Output "Updating RusmuX $oldVersion -> $Version (overwriting $installDirectory)"
} else {
    Write-Output "RusmuX is not installed yet; installing $Version for the current user."
}

$archiveName = "rusmux-$Version-windows-x86_64.zip"
$releaseBase = "https://github.com/$repository/releases/download/v$Version"
$temporaryDirectory = Join-Path ([System.IO.Path]::GetTempPath()) ("rusmux-update-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $temporaryDirectory | Out-Null

try {
    $archivePath = Join-Path $temporaryDirectory $archiveName
    $checksumPath = "$archivePath.sha256"
    Invoke-WebRequest -UseBasicParsing -Uri "$releaseBase/$archiveName" -OutFile $archivePath
    Invoke-WebRequest -UseBasicParsing -Uri "$releaseBase/$archiveName.sha256" -OutFile $checksumPath

    $checksumLine = (Get-Content -LiteralPath $checksumPath -Raw).Trim()
    $checksumParts = $checksumLine -split '\s+', 2
    if ($checksumParts.Count -ne 2 -or
        $checksumParts[0] -notmatch '^[A-Fa-f0-9]{64}$' -or
        $checksumParts[1] -ne $archiveName) {
        throw 'Release checksum file has an invalid format or asset name'
    }
    $actualHash = (Get-FileHash -LiteralPath $archivePath -Algorithm SHA256).Hash
    if ($actualHash -ine $checksumParts[0]) {
        throw 'Release archive SHA-256 verification failed'
    }

    $extractDirectory = Join-Path $temporaryDirectory 'extracted'
    Expand-Archive -LiteralPath $archivePath -DestinationPath $extractDirectory
    $executable = Join-Path $extractDirectory 'rusmux.exe'
    $manifest = Join-Path $extractDirectory 'rusmux.exe.manifest'
    if (-not (Test-Path -LiteralPath $executable -PathType Leaf) -or
        -not (Test-Path -LiteralPath $manifest -PathType Leaf)) {
        throw 'The verified archive does not contain rusmux.exe and its asInvoker manifest'
    }

    New-Item -ItemType Directory -Path $installDirectory -Force | Out-Null
    Copy-Item -LiteralPath $executable -Destination $installDirectory -Force
    Copy-Item -LiteralPath $manifest -Destination $installDirectory -Force
    Copy-Item -LiteralPath (Join-Path $extractDirectory 'LICENSE') -Destination $installDirectory -Force
    Copy-Item -LiteralPath (Join-Path $extractDirectory 'README.md') -Destination $installDirectory -Force

    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $pathEntries = @($userPath -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    if (-not ($pathEntries | Where-Object { $_.TrimEnd('\') -ieq $installDirectory.TrimEnd('\') })) {
        $pathEntries += $installDirectory
        [Environment]::SetEnvironmentVariable('Path', ($pathEntries -join ';'), 'User')
    }
    if ($hadExisting) {
        Write-Output "RusmuX updated to $Version at $installDirectory"
    } else {
        Write-Output "RusmuX $Version installed for the current user at $installDirectory"
    }
    Write-Output 'Open a new terminal session to use rusmux from PATH.'
}
finally {
    Remove-Item -LiteralPath $temporaryDirectory -Recurse -Force
}
