$ErrorActionPreference = 'Stop'
$serverPath = Join-Path $PSScriptRoot 'app\codex-reach-server.exe'
$startupLog = Join-Path $PSScriptRoot 'startup.log'
try {
    $existing = Get-CimInstance -ClassName Win32_Process -Filter "Name = 'codex-reach-server.exe'" |
        Where-Object { $_.ExecutablePath -ieq $serverPath }
    if ($existing) { exit 0 }

    # Each configured address is bound independently by the server.
    $env:CODEX_REACH_HOME = $PSScriptRoot
    $options = @{
        FilePath = $serverPath
        WorkingDirectory = Split-Path -Parent $serverPath
        WindowStyle = 'Hidden'
        RedirectStandardOutput = Join-Path $PSScriptRoot 'server.stdout.log'
        RedirectStandardError = Join-Path $PSScriptRoot 'server.stderr.log'
    }
    $server = Start-Process @options -PassThru
    Add-Content -LiteralPath $startupLog -Encoding UTF8 -Value "$(Get-Date -Format o) Started Codex Reach (PID $($server.Id))."
} catch {
    Add-Content -LiteralPath $startupLog -Encoding UTF8 -Value "$(Get-Date -Format o) Startup failed ($($_.Exception.GetType().Name))."
    exit 1
}
