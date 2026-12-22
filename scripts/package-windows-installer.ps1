$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
$manifestPath = Join-Path $repoRoot 'Cargo.toml'
$versionMatch = Select-String -Path $manifestPath -Pattern '^version = "([^"]+)"' |
    Select-Object -First 1
if (-not $versionMatch) {
    throw 'Could not determine package version from Cargo.toml'
}
$version = $versionMatch.Matches[0].Groups[1].Value

$compiler = Get-Command ISCC.exe -ErrorAction SilentlyContinue
if ($compiler) {
    $compilerPath = $compiler.Source
} else {
    $compilerPath = Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'
    if (-not (Test-Path -LiteralPath $compilerPath)) {
        $compilerPath = Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe'
    }
}
if (-not (Test-Path -LiteralPath $compilerPath)) {
    throw 'Inno Setup 6 ISCC.exe is required to package the Windows installer'
}

$scriptPath = Join-Path $repoRoot 'windows\rusmux.iss'
$installerPath = Join-Path $repoRoot "dist\release\rusmux-$version-windows-x86_64-setup.exe"
& $compilerPath "/DAppVersion=$version" '/Qp' $scriptPath
if ($LASTEXITCODE -ne 0) {
    throw "Inno Setup compilation failed with exit code $LASTEXITCODE"
}
if (-not (Test-Path -LiteralPath $installerPath)) {
    throw "Inno Setup did not create the expected installer: $installerPath"
}

$hash = (Get-FileHash -LiteralPath $installerPath -Algorithm SHA256).Hash.ToLowerInvariant()
$checksumPath = "$installerPath.sha256"
$checksum = '{0}  {1}' -f $hash, [IO.Path]::GetFileName($installerPath)
Set-Content -LiteralPath $checksumPath -Value $checksum -Encoding ascii
Write-Output "Created $installerPath"
