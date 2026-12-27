# Monitor a running Windows desktop by PID. Does not open a vault or send input.
param(
    [Parameter(Mandatory)][int]$ProcessId,
    [ValidateRange(5,1800)][int]$Seconds=60
)
$ErrorActionPreference='Stop'
$process=Get-Process -Id $ProcessId
if ($process.ProcessName -notin 'fdshell','fdshell-app') { throw 'Expected a running fdshell desktop' }
$timer=[Diagnostics.Stopwatch]::StartNew()
try {
    $lastCpu=$process.TotalProcessorTime.TotalSeconds
    $previous=0
    while ($timer.Elapsed.TotalSeconds -lt $Seconds) {
        Start-Sleep -Milliseconds 950
        $privateSet=$null
        try {
            $privateSet=(Get-CimInstance -ClassName Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=$ProcessId" -OperationTimeoutSec 3).WorkingSetPrivate
        } catch { }
        $process.Refresh()
        if ($process.HasExited) { break }
        $elapsed=$timer.Elapsed.TotalSeconds
        $cpu=$process.TotalProcessorTime.TotalSeconds
        [pscustomobject]@{
            seconds=[Math]::Round($elapsed,3)
            cpu_one_core_percent=[Math]::Round(($cpu-$lastCpu)*100/($elapsed-$previous),3)
            private_working_set=$privateSet
            working_set=$process.WorkingSet64
            peak_working_set=$process.PeakWorkingSet64
            private_bytes=$process.PrivateMemorySize64
            handles=$process.HandleCount
            threads=$process.Threads.Count
        }
        $lastCpu=$cpu
        $previous=$elapsed
    }
} finally { $process.Dispose() }
