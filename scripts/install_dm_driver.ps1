$ErrorActionPreference = 'Stop'
$dir = Join-Path $env:LOCALAPPDATA 'fdshell\drivers'
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$jar = 'DmJdbcDriver8-8.1.5.45.jar'
$tmp = Join-Path $dir ([IO.Path]::GetRandomFileName())
try {
    Invoke-WebRequest -Uri "https://repo.maven.apache.org/maven2/com/dameng/DmJdbcDriver8/8.1.5.45/$jar" -OutFile $tmp
    if ((Get-FileHash -LiteralPath $tmp -Algorithm SHA256).Hash -ne '551CBDB59142AF00841828A8737CBEAE29BCB306DB8E026686B580AE01B240DB') { throw 'DM JDBC checksum mismatch' }
    Move-Item -LiteralPath $tmp -Destination (Join-Path $dir $jar) -Force
} finally {
    if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp }
}
