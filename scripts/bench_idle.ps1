# Only temporary desktops. -Fixture accepts the app test executable and creates
# isolated synthetic profiles for an alternating on/off comparison.
param(
    [Parameter(Mandatory)][string]$Exe,
    [ValidateRange(1,10)][int]$Runs = 3,
    [ValidateRange(5,120)][int]$Seconds = 10,
    [string]$Fixture,
    [switch]$Maximized,
    [ValidateRange(1,5)][int]$LaunchesPerProfile = 1
)
$ErrorActionPreference = 'Stop'
$binary = (Resolve-Path -LiteralPath $Exe).Path
$timer = [System.Diagnostics.Stopwatch]::StartNew()
$modes = if ($Fixture) {
    $sample = (Resolve-Path -LiteralPath $Fixture).Path
    @('off','on','on','off')
} else { @('default') }
foreach ($round in 1..($Runs * @($modes).Count)) {
    $mode = @($modes)[($round - 1) % @($modes).Count]
    $root = [System.IO.Directory]::CreateTempSubdirectory('fdshell-idle-')
    $start = [System.Diagnostics.ProcessStartInfo]::new($binary)
    $start.UseShellExecute = $false
    $start.WorkingDirectory = $root.FullName
    $start.Environment['LOCALAPPDATA'] = $root.FullName
    $start.Environment['APPDATA'] = $root.FullName
    $closed = $true
    try {
        if ($Fixture) {
            $seed = [System.Diagnostics.ProcessStartInfo]::new($sample)
            $seed.UseShellExecute = $false
            $seed.CreateNoWindow = $true
            $seed.RedirectStandardOutput = $true
            $seed.Environment['FDSHELL_IDLE_ROOT'] = $root.FullName
            $seed.Environment['FDSHELL_IDLE_GLASS'] = $mode
            $seed.Arguments = '--ignored --test-threads=1 prepare_idle_sample'
            $setup = [System.Diagnostics.Process]::Start($seed)
            try {
                $log = $setup.StandardOutput.ReadToEnd()
                $setup.WaitForExit()
                if ($setup.ExitCode -ne 0 -or $log -notmatch '1 passed' -or
                    -not (Test-Path -LiteralPath (Join-Path $root.FullName 'fdshell/connections.fds'))) {
                    throw "Fixture preparation failed $log"
                }
            } finally { $setup.Dispose() }
        }
        if ($Maximized) {
            # Mirror the initial geometry, changing only the startup state.
            $cache = [IO.Directory]::CreateDirectory((Join-Path $root.FullName 'fdshell/Cache'))
            $layout = '{"size":[1240,780],"maximized":true,"navigation":282,"files":288}'
            [IO.File]::WriteAllText((Join-Path $cache.FullName 'layout-v1.json'), $layout)
        }
        # Reuse only this round's private directory. Never clear driver
        # caches or close a desktop process from another launch.
        foreach ($launch in 1..$LaunchesPerProfile) {
            $app = $null
            $closed = $false
            try {
                $app = [System.Diagnostics.Process]::Start($start)
                $timer.Restart()
                while ($app.MainWindowHandle -eq [IntPtr]::Zero) {
                    if ($app.HasExited -or $timer.Elapsed.TotalSeconds -gt 15) { throw 'No desktop' }
                    Start-Sleep -Milliseconds 50
                    $app.Refresh()
                }
                $show = $timer.ElapsedMilliseconds
                Start-Sleep -Seconds 4
                $app.Refresh()
                $begin = $app.TotalProcessorTime
                $timer.Restart()
                $working = $privateSum = $resident = $topResident = $count = 0L
                # The performance counter is optional on stripped-down Windows images.
                $counter = $true
                for ($i=0; $i -lt $Seconds; $i++) {
                    Start-Sleep -Seconds 1
                    $app.Refresh()
                    if ($app.HasExited) { throw 'Desktop exited' }
                    $working += $app.WorkingSet64
                    $privateSum += $app.PrivateMemorySize64
                    if ($counter) {
                        try {
                            $data = Get-CimInstance -ClassName Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=$($app.Id)" -OperationTimeoutSec 3
                            if ($data.WorkingSetPrivate -gt 0) {
                                $resident += $data.WorkingSetPrivate
                                $topResident = [Math]::Max([long]$topResident, [long]$data.WorkingSetPrivate)
                                $count++
                            }
                        } catch { $counter = $false }
                    }
                }
                $app.Refresh()
                $elapsed = $timer.Elapsed.TotalSeconds
                if ($app.HasExited) { throw 'Desktop exited' }
                [pscustomobject]@{
                    run = $round
                    launch = $launch
                    glass = $mode
                    requested_maximized = [bool]$Maximized
                    samples = $Seconds
                    mean_working_set = [math]::Round($working / $Seconds)
                    mean_private_bytes = [math]::Round($privateSum / $Seconds)
                    window_ms = $show
                    seconds = [math]::Round($elapsed, 3)
                    cpu_one_core_percent = [math]::Round(100 * ($app.TotalProcessorTime - $begin).TotalSeconds / $elapsed, 3)
                    private_bytes = $app.PrivateMemorySize64
                    working_set = $app.WorkingSet64
                    peak_working_set = $app.PeakWorkingSet64
                    mean_private_working_set = if ($count) { [math]::Round($resident / $count) }
                    sampled_peak_private_working_set = if ($count) { $topResident }
                    private_working_set_samples = $count
                    handles = $app.HandleCount
                    threads = $app.Threads.Count
                }
            } finally {
                if ($app -and -not $app.HasExited) {
                    # During a cold driver initialization the first close can arrive
                    # while the window is changing state. Only retry a normal close.
                    for ($attempt=0; $attempt -lt 2 -and -not $app.HasExited; $attempt++) {
                        $app.Refresh()
                        if ($app.CloseMainWindow()) { [void]$app.WaitForExit(10000) }
                        else { Start-Sleep -Milliseconds 500 }
                    }
                    if (-not $app.HasExited) { throw "Close the isolated desktop $($app.Id)" }
                }
                if ($app) { $app.Dispose() }
                $closed = $true
            }
        }
    } finally {
        $dir = Get-Item -LiteralPath $root.FullName
        if ($closed -and $dir.Name.StartsWith('fdshell-idle-') -and $dir.Parent.FullName -eq (Get-Item -LiteralPath ([IO.Path]::GetTempPath())).FullName.TrimEnd('\') -and -not $dir.LinkType) {
            Remove-Item -LiteralPath $dir.FullName -Force -Recurse
        }
    }
}
