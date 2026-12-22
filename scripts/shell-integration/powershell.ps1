if ($Host.Name -ne 'ConsoleHost' -or $global:__RusmuXPowerShellIntegration) {
    return
}

if (-not (Get-Module -ListAvailable -Name PSReadLine)) {
    Write-Warning 'RusmuX PowerShell integration requires PSReadLine.'
    return
}

Import-Module PSReadLine -ErrorAction Stop

$global:__RusmuXOriginalPrompt = (Get-Command prompt -CommandType Function).ScriptBlock
$global:__RusmuXOriginalCommandValidationHandler =
    (Get-PSReadLineOption).CommandValidationHandler

function global:prompt {
    $lastCommandSucceeded = $?
    $exitCode = if ($lastCommandSucceeded) {
        0
    } elseif ($null -ne $global:LASTEXITCODE -and $global:LASTEXITCODE -ne 0) {
        $global:LASTEXITCODE
    } else {
        1
    }
    $cwdUri = [System.Uri]::new((Get-Location).Path).AbsoluteUri
    [Console]::Write("$([char]27)]7;$cwdUri$([char]7)")
    [Console]::Write("$([char]27)]133;D;$exitCode$([char]7)$([char]27)]133;A$([char]7)")
    $promptText = @(& $global:__RusmuXOriginalPrompt) -join ''
    return "$promptText$([char]27)]133;B$([char]7)"
}

Set-PSReadLineOption -CommandValidationHandler {
    param([System.Management.Automation.Language.CommandAst] $CommandAst)
    if ($global:__RusmuXOriginalCommandValidationHandler) {
        $global:__RusmuXOriginalCommandValidationHandler.Invoke($CommandAst)
    }
    [Console]::Write("$([char]27)]133;C$([char]7)")
}

$global:__RusmuXPowerShellIntegration = $true
