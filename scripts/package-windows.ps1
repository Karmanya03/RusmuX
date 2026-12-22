$ErrorActionPreference = 'Stop'

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$versionMatch = Select-String -Path (Join-Path $repoRoot 'Cargo.toml') -Pattern '^\s*version\s*=\s*"([^"]+)"' |
    Select-Object -First 1
if (-not $versionMatch) {
    throw 'Could not read the package version from Cargo.toml'
}
$version = $versionMatch.Matches[0].Groups[1].Value
$binary = Join-Path $repoRoot 'target\x86_64-pc-windows-msvc\release\rusmux.exe'
$manifest = Join-Path $repoRoot 'windows\rusmux.exe.manifest'
if (-not (Test-Path -LiteralPath $binary -PathType Leaf)) {
    throw "Expected release binary not found: $binary"
}
if (-not (Test-Path -LiteralPath $manifest -PathType Leaf)) {
    throw "Expected Windows manifest not found: $manifest"
}

$releaseDirectory = Join-Path $repoRoot 'dist\release'
$stageDirectory = Join-Path ([System.IO.Path]::GetTempPath()) ("rusmux-package-" + [guid]::NewGuid().ToString('N'))
$archiveName = "rusmux-$version-windows-x86_64.zip"
$archivePath = Join-Path $releaseDirectory $archiveName
$checksumPath = "$archivePath.sha256"

New-Item -ItemType Directory -Path $releaseDirectory -Force | Out-Null
New-Item -ItemType Directory -Path $stageDirectory | Out-Null
try {
    Copy-Item -LiteralPath $binary -Destination (Join-Path $stageDirectory 'rusmux.exe')
    Copy-Item -LiteralPath $manifest -Destination (Join-Path $stageDirectory 'rusmux.exe.manifest')
    Copy-Item -LiteralPath (Join-Path $repoRoot 'LICENSE') -Destination $stageDirectory
    Copy-Item -LiteralPath (Join-Path $repoRoot 'README.md') -Destination $stageDirectory
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'install-windows.ps1') -Destination $stageDirectory
    Compress-Archive -Path (Join-Path $stageDirectory '*') -DestinationPath $archivePath -Force

    $hash = (Get-FileHash -LiteralPath $archivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $archiveName" | Set-Content -LiteralPath $checksumPath -Encoding ASCII
    Write-Output "Packaged $archiveName"
}
finally {
    Remove-Item -LiteralPath $stageDirectory -Recurse -Force
}
