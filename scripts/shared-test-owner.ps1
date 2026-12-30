# Runs only the shared launcher's helper functions in the test's private environment.
param([string]$Cli, [int]$TestPid)
$ErrorActionPreference = 'Stop'
if (!(Test-Path -LiteralPath "$env:CODEX_HOME\config.toml" -PathType Leaf) -or
    (Split-Path -Leaf $env:CODEX_HOME) -ne 'home' -or
    (Split-Path -Parent $env:CODEX_HOME) -ne (Split-Path -Parent $env:USERPROFILE) -or
    (Split-Path -Leaf (Split-Path -Parent $env:CODEX_HOME)) -notlike 'run-*') {
    throw 'Expected disposable test home'
}
$marker = Join-Path $env:USERPROFILE 'shared-runtime.json'
if (Test-Path -LiteralPath $marker) { throw 'Test marker already exists' }
$path = Join-Path $PSScriptRoot 'start-shared.ps1'
$tokens = $null; $errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile($path, [ref]$tokens, [ref]$errors)
if ($errors.Count) { throw 'Invalid launcher' }
foreach ($item in $ast.EndBlock.Statements) {
    if ($item -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
        $item.Name -in @('Get-ReachSharedProcess','Get-ReachSharedListener','Get-ReachDesktopTransport')) {
        . ([scriptblock]::Create($item.Extent.Text))
    }
}
# The test uses a distinct pipe namespace. Never register a real desktop pipe.
function Get-ReachToolsPipeCount { return 1 }
$desktop = Get-Process -Id $TestPid
if ($desktop.ProcessName -ne 'node') { throw 'Expected test client' }
$owner = $null
try {
    $owner = Get-ReachSharedProcess $Cli $marker
    $port = Get-ReachSharedListener $owner
    $same = Get-ReachSharedProcess $Cli $marker
    if ($same.Id -ne $owner.Id) {
        Stop-Process -InputObject $same
        throw 'Duplicate owner'
    }
    [Console]::WriteLine("ws://127.0.0.1:$port")
    $peer = Get-ReachDesktopTransport $desktop $port
    if ($peer -ne $TestPid) { throw 'Wrong desktop socket' }
    [Console]::WriteLine("paired")
    [void][Console]::ReadLine()
} finally {
    if ($owner -and !$owner.HasExited) { Stop-Process -InputObject $owner }
}
