# Open a new Codex desktop and Reach on the same local App Server.
# Run this manually in place of the normal startup only after both apps exit.
$ErrorActionPreference = 'Stop'

function Get-ReachToolsPipeCount {
    return [IO.Directory]::GetFiles('\\.\pipe\', 'codex-app-tools-*').Count
}

function Assert-ReachDesktopClosed {
    if ((Get-Process -Name 'ChatGPT','codex-reach-server' -ErrorAction SilentlyContinue) -or
        (Get-ReachToolsPipeCount) -gt 0) {
        throw 'Codex 桌面或 Reach 已在运行。请等任务完成并正常退出后再使用共享启动。'
    }
}

function Get-ReachDesktopAlias($Package, $App) {
    # Directly running ChatGPT.exe can open a different, unpackaged desktop profile.
    $manifest = Get-AppxPackageManifest -Package $Package.PackageFullName
    $entry = $manifest.Package.Applications.Application | Where-Object {
        $_.Id -eq 'App' -and (Join-Path $Package.InstallLocation $_.Executable) -ieq $App
    }
    $name = 'chatgpt-desktop.exe'
    $path = Join-Path $env:LOCALAPPDATA "Microsoft\WindowsApps\$($Package.PackageFamilyName)\$name"
    if (!$entry -or !$entry.SelectSingleNode(".//*[local-name()='ExecutionAlias' and @Alias='$name']") -or
        !(Test-Path -LiteralPath $path -PathType Leaf)) {
        throw '未找到 Codex 桌面的 Windows 注册启动入口，未启动共享服务。'
    }
    return $path
}

function Get-ReachSharedListener($Process) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        if ($Process.HasExited) { throw '共享 App Server 已退出。' }
        $sockets = @(Get-NetTCPConnection -OwningProcess $Process.Id -State Listen -ErrorAction SilentlyContinue)
        if ($sockets.Count -gt 0) {
            if ($sockets.Count -ne 1 -or $sockets[0].LocalAddress -ne '127.0.0.1') {
                throw '未找到唯一的本机回环监听端口。'
            }
            return $sockets[0].LocalPort
        }
        Start-Sleep -Milliseconds 200
    } while ($timer.Elapsed.TotalSeconds -lt 15)
    throw '等待共享 App Server 启动超时。'
}

function Get-ReachSharedProcess($Cli, $Record) {
    # The server can outlive both clients. Reuse only this launcher's own process.
    if (Test-Path -LiteralPath $Record -PathType Leaf) {
        $last = Get-Content -LiteralPath $Record -Raw -Encoding UTF8 | ConvertFrom-Json
        $previous = Get-Process -Id $last.id -ErrorAction SilentlyContinue
        if ($previous -and $previous.StartTime.ToFileTimeUtc().ToString() -eq $last.start) {
            if ($previous.Path -ine $Cli) { throw '上次共享服务仍在运行，桌面安装版本已变化。' }
            return $previous
        }
    }
    $owner = Start-Process -FilePath $Cli -WorkingDirectory $env:USERPROFILE -WindowStyle Hidden -PassThru -ArgumentList @(
        '-c', 'features.local_thread_store_compression=false',
        '-c', 'features.background_paginated_rollout_migration=false',
        'app-server', '--listen', 'ws://127.0.0.1:0'
    )
    @{id=$owner.Id; start=$owner.StartTime.ToFileTimeUtc().ToString()} |
        ConvertTo-Json | Set-Content -LiteralPath $Record -Encoding UTF8
    return $owner
}

function Get-ReachDesktopTransport($Desktop, $Port) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        if ($Desktop.HasExited) { throw '本次启动的桌面已退出，未启动 Reach。' }
        $clients = Get-NetTCPConnection -RemoteAddress 127.0.0.1 -RemotePort $Port -State Established -ErrorAction SilentlyContinue
        foreach ($client in $clients) {
            $peer = Get-CimInstance -ClassName Win32_Process -Filter "ProcessId = $($client.OwningProcess)"
            if ($peer -and $peer.ExecutablePath -ieq $Desktop.Path -and
                ($peer.ProcessId -eq $Desktop.Id -or $peer.ParentProcessId -eq $Desktop.Id) -and
                (Get-ReachToolsPipeCount) -eq 1) {
                return $peer.ProcessId
            }
        }
        Start-Sleep -Milliseconds 300
    } while ($timer.Elapsed.TotalSeconds -lt 45)
    throw '无法确认本次桌面已连接共享 App Server，未启动 Reach。'
}

$gate = [Threading.Mutex]::new($false, 'Local\CodexReachSharedStartup')
if (!$gate.WaitOne(0)) { throw '共享启动正在进行。' }
try {
    Assert-ReachDesktopClosed
    if ($env:CODEX_APP_SERVER_FORCE_CLI -eq '1' -or $env:CODEX_APP_SERVER_WS_URL) {
        throw '当前环境已指定 Codex 连接方式，未作修改。'
    }
    $package = Get-AppxPackage -Name OpenAI.Codex
    if (!$package) { throw '未找到 Codex Windows 应用包。' }
    $app = Join-Path $package.InstallLocation 'app\ChatGPT.exe'
    $cli = Join-Path $package.InstallLocation 'app\resources\codex.exe'
    $reach = Join-Path $PSScriptRoot 'app\codex-reach-server.exe'
    foreach ($path in @($app, $cli, $reach, (Join-Path $PSScriptRoot 'server.json'))) {
        if (!(Test-Path -LiteralPath $path -PathType Leaf)) { throw '请核对 Codex、Reach 安装目录及初始化配置。' }
    }

    $aliasPath = Get-ReachDesktopAlias $package $app
    $owner = Get-ReachSharedProcess $cli (Join-Path $PSScriptRoot 'shared-runtime.json')
    Write-Host "共享 App Server PID $($owner.Id)。退出 Reach 不会终止它。"
    $port = Get-ReachSharedListener $owner
    Assert-ReachDesktopClosed
    $start = [Diagnostics.ProcessStartInfo]::new($aliasPath)
    $start.UseShellExecute = $false
    $start.WorkingDirectory = Split-Path -Parent $app
    $start.Environment['CODEX_APP_SERVER_WS_URL'] = "ws://127.0.0.1:$port"
    $desktop = [Diagnostics.Process]::Start($start)
    if ($desktop.Path -ine $app) { throw '启动的桌面与 Codex 安装包不匹配，未启动 Reach。' }
    $transport = Get-ReachDesktopTransport $desktop $port
    if ($owner.HasExited -or (Get-Process -Name 'codex-reach-server' -ErrorAction SilentlyContinue)) {
        throw '服务状态已变化，未另起 Reach。'
    }
    $oldHome = $env:CODEX_REACH_HOME
    try {
        $env:CODEX_REACH_HOME = $PSScriptRoot
        $options = @{
            FilePath = $reach
            ArgumentList = "--shared=$($port):$($desktop.Id):$transport"
            WorkingDirectory = Split-Path -Parent $reach
            WindowStyle = 'Hidden'
            RedirectStandardOutput = Join-Path $PSScriptRoot 'server.stdout.log'
            RedirectStandardError = Join-Path $PSScriptRoot 'server.stderr.log'
        }
        $service = Start-Process @options -PassThru
    } finally {
        $env:CODEX_REACH_HOME = $oldHome
    }
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while (!(Get-NetTCPConnection -OwningProcess $service.Id -State Listen -ErrorAction SilentlyContinue)) {
        if ($service.HasExited) { throw 'Reach 启动失败，请检查 server.stderr.log。' }
        if ($timer.Elapsed.TotalSeconds -gt 45) { throw '尚未确认 Reach 已开始监听，请查看服务日志。' }
        Start-Sleep -Milliseconds 300
    }
    Write-Host "已启动共享模式。桌面 PID $($desktop.Id)，App Server PID $($owner.Id)，Reach PID $($service.Id)。"
} finally {
    $gate.ReleaseMutex()
    $gate.Dispose()
}
