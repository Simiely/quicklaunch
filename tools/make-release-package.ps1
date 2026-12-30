param(
    [string]$Version = "",
    [string]$DistDir = "",
    [switch]$SkipTests,
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    $cargo = Get-Content -LiteralPath (Join-Path $root 'Cargo.toml') -Raw -Encoding UTF8
    $m = [regex]::Match($cargo, '(?m)^version\s*=\s*"([^"]+)"')
    if (-not $m.Success) { throw 'Cargo.toml 中找不到 version' }
    $actual = $m.Groups[1].Value
    if ($Version -and ($Version.TrimStart('v') -ne $actual)) {
        throw "Cargo.toml 版本 v$actual 与 -Version $Version 不一致；请先同步版本号"
    }
    $version = $actual

    if (-not $SkipTests) {
        & cargo test --release
        if ($LASTEXITCODE -ne 0) { throw "cargo test --release 失败（$LASTEXITCODE）" }
    }
    if (-not $SkipBuild) {
        & cargo build --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release 失败（$LASTEXITCODE）" }
    }

    $exe = Join-Path $root 'target\release\quicklaunch.exe'
    if (-not (Test-Path -LiteralPath $exe)) { throw "未找到构建产物：$exe" }

    $dist = if ($DistDir) { $DistDir } else { Join-Path $root 'dist' }
    New-Item -ItemType Directory -Path $dist -Force | Out-Null
    $zip = Join-Path $dist "QuickLaunch-$version-win-x64.zip"
    if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
    Compress-Archive -LiteralPath $exe -DestinationPath $zip -CompressionLevel Optimal
    if (-not (Test-Path -LiteralPath $zip)) { throw "打包失败：$zip" }

    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive = [System.IO.Compression.ZipFile]::OpenRead($zip)
    try {
        $names = @($archive.Entries | Where-Object { $_.Name -ne '' } | ForEach-Object { $_.FullName.Replace('\', '/') })
        if (($names.Count -ne 1) -or ($names[0] -ne 'quicklaunch.exe')) {
            throw "更新包内容不符合约定（必须只有根目录 quicklaunch.exe）：$($names -join ', ')"
        }
    } finally {
        $archive.Dispose()
    }

    $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash.ToLowerInvariant()
    $size = (Get-Item -LiteralPath $zip).Length
    Write-Output "PACKAGE: $zip"
    Write-Output "VERSION: $version"
    Write-Output "SIZE: $size"
    Write-Output "SHA256: $hash"
} finally {
    Pop-Location
}
