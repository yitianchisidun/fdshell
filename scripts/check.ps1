#requires -Version 7.3
[CmdletBinding()]
param(
    [switch] $Installer,
    [string] $Wix = 'wix',
    [string] $SignTool,
    [string] $CertificateThumbprint,
    [string] $TimestampUrl
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-StrictMode -Version Latest

$signArgs = @()
if ($SignTool -or $CertificateThumbprint -or $TimestampUrl) {
    if (-not ($Installer -and $SignTool -and $CertificateThumbprint -and $TimestampUrl)) {
        throw 'Signing requires -Installer, -SignTool, -CertificateThumbprint and -TimestampUrl.'
    }
    $signArgs = @('--sign', $SignTool, $CertificateThumbprint, $TimestampUrl)
}

Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    $allowed = @{
        'fdshell-app'       = @('processkit', 'fdshell-catalog', 'fdshell-contracts', 'fdshell-session', 'eframe', 'wgpu', 'sys-locale', 'arboard', 'winsafe', 'image', 'aes-gcm', 'argon2', 'rfd', 'serde', 'serde_json', 'memchr', 'windows-dpapi', 'zeroize', 'tokio', 'sqlx', 'redis', 'rumqttc', 'ed25519-dalek', 'rustls-native-certs', 'rustls', 'base64', 'tokio-native-tls', 'vt100', 'rusqlite', 'getrandom', 'hmac', 'sha2', 'url', 'futures-util', 'quick-xml')
        'fdshell-catalog'   = @('fdshell-contracts')
        'fdshell-session'   = @('fdshell-contracts')
        'fdshell-contracts' = @()
    }
    $metadata = cargo metadata --format-version 1 --no-deps --locked | ConvertFrom-Json
    if ($metadata.packages.Count -ne $allowed.Count) { throw 'Workspace membership changed. Update the architecture review.' }
    foreach ($package in $metadata.packages) {
        if (-not $allowed.ContainsKey($package.name)) { throw "Unknown crate: $($package.name)" }
        foreach ($dependency in $package.dependencies) {
            if ($dependency.name -notin $allowed[$package.name]) {
                throw "Dependency outside approved graph: $($package.name) -> $($dependency.name)"
            }
        }
    }
    Push-Location queuebridge
    try {
        go mod verify
        go vet ./...
        go test ./...
        if (gofmt -l .) { throw 'Format queuebridge with gofmt' }
    } finally { Pop-Location }
    python scripts/sync_brand.py --check
    python scripts/docker_tools.py --check
    python scripts/check_controls.py
    python scripts/check_locale.py
    python scripts/check_commands.py
    python scripts/sync_commands.py --check
    python scripts/sync_design.py --check
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo test --workspace --locked
    # Release diagnostics must not embed the build machine's profile or checkout.
    # Cargo separates encoded flags with US, so paths containing spaces stay intact.
    $originalFlags = $env:CARGO_ENCODED_RUSTFLAGS
    try {
        $cargoHome = $env:CARGO_HOME ?? (Join-Path $HOME '.cargo')
        $flags = if ($null -ne $originalFlags) { $originalFlags -split [char]31 }
                 else { $env:RUSTFLAGS -split ' ' }
        $env:CARGO_ENCODED_RUSTFLAGS = @(
            $flags | Where-Object { $_ }
            "--remap-path-prefix=$($metadata.workspace_root)=/fdshell"
            "--remap-path-prefix=$((Resolve-Path -LiteralPath $cargoHome).Path)=/cargo"
            "--remap-path-prefix=$($metadata.target_directory)=/target"
        ) -join [char]31
        cargo build --workspace --release --locked
    } finally {
        $env:CARGO_ENCODED_RUSTFLAGS = $originalFlags
    }
    if ($Installer) {
        $exe = Join-Path $metadata.target_directory 'release/fdshell-app.exe'
        python scripts/build_installer.py --wix $Wix --exe $exe @signArgs
    }
} finally {
    Pop-Location
}


