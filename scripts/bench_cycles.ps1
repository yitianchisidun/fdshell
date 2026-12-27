# Record process counters after equal batches, using one Rust test process.
param([Parameter(Mandatory)][string]$Fixture)
$ErrorActionPreference='Stop'
$start=[System.Diagnostics.ProcessStartInfo]::new((Resolve-Path -LiteralPath $Fixture).Path)
$start.UseShellExecute=$false
$start.CreateNoWindow=$true
$start.RedirectStandardOutput=$true
$start.Arguments='--ignored --nocapture --test-threads=1 resource_cycles'
$app=[System.Diagnostics.Process]::Start($start)
try {
    $count=0
    while ($null -ne ($line=$app.StandardOutput.ReadLine())) {
        if ($line -notmatch 'resource-cycle (\d+)') { continue }
        $app.Refresh()
        $count++
        [pscustomobject]@{
            cycles=[int]$Matches[1]
            working_set=$app.WorkingSet64
            private_bytes=$app.PrivateMemorySize64
            handles=$app.HandleCount
            threads=$app.Threads.Count
        }
    }
    $app.WaitForExit()
    if ($app.ExitCode -or $count -ne 15) { throw "Incomplete resource test ($count samples)" }
} finally { $app.Dispose() }
