# Offline synthetic data only. Optional -Render waits for the GPU, never for a network.
param([Parameter(Mandatory)][string]$Fixture, [ValidateRange(1,5)][int]$Runs=1, [switch]$Render)
$ErrorActionPreference = 'Stop'
$path = (Resolve-Path -LiteralPath $Fixture).Path
foreach($iteration in 1..$Runs){
    foreach($mode in @('off','on')){
        $info = [System.Diagnostics.ProcessStartInfo]::new($path)
        $info.UseShellExecute = $false
        $info.CreateNoWindow = $true
        $info.RedirectStandardError = $true
        $info.RedirectStandardOutput = $true
        $info.Environment['FDSHELL_BENCH_GLASS'] = $mode
        $probe = if ($Render) { 'multi_page_render_probe' } else { 'many_tabs_probe' }
        $info.Arguments = "--ignored --test-threads=1 --nocapture $probe"
        $p = [System.Diagnostics.Process]::Start($info)
        try {
            $output = $p.StandardOutput.ReadToEndAsync()
            Write-Output "RUN $iteration glass=$mode"
            while($null -ne ($line=$p.StandardError.ReadLine())){
                if($line -match '^MEM '){
                    $p.Refresh()
                    Write-Output "$line ws=$($p.WorkingSet64) peak=$($p.PeakWorkingSet64) private=$($p.PrivateMemorySize64) handles=$($p.HandleCount) cpu_ms=$([math]::Round($p.TotalProcessorTime.TotalMilliseconds, 2))"
                } else { Write-Output $line }
            }
            $p.WaitForExit()
            if($p.ExitCode -or $output.Result -notmatch '1 passed'){throw $output.Result}
        } finally { $p.Dispose() }
    }
}
