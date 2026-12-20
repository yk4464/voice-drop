[CmdletBinding()]
param(
    [string]$Output = (Join-Path $PSScriptRoot 'artifacts')
)

$ErrorActionPreference = 'Stop'
$previousPath = $env:Path
$destination = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output)
Push-Location -LiteralPath $PSScriptRoot
try {
    if (-not (Get-Command cmake.exe -ErrorAction SilentlyContinue)) {
        $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
        if (Test-Path -LiteralPath $vswhere) {
            $cmake = & $vswhere -products '*' -find 'Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe' |
                Select-Object -First 1
            if ($cmake) { $env:Path = "$(Split-Path -Parent $cmake);$env:Path" }
        }
        if (-not (Get-Command cmake.exe -ErrorAction SilentlyContinue)) {
            throw '找不到 CMake，请安装 Visual Studio 的 C++ CMake 工具或将 cmake.exe 加入 PATH。'
        }
    }

    $target = 'x86_64-pc-windows-msvc'
    $metadata = & cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw '无法读取 Cargo 项目。' }
    & cargo build --locked --release --bin VoiceDrop --target $target
    if ($LASTEXITCODE -ne 0) { throw 'Rust 构建失败。' }

    $directory = Join-Path $destination 'win-x64'
    $exe = Join-Path $directory 'VoiceDrop.exe'
    $license = Join-Path $directory 'LICENSE'
    $notices = Join-Path $directory 'ThirdPartyNotices.txt'
    $zip = Join-Path $destination 'VoiceDrop-win-x64.zip'
    [void][IO.Directory]::CreateDirectory($directory)
    Copy-Item -LiteralPath (Join-Path $metadata.target_directory "$target\release\VoiceDrop.exe") -Destination $exe -Force
    Copy-Item -LiteralPath 'LICENSE' -Destination $license -Force
    Copy-Item -LiteralPath 'src\audio\ThirdPartyNotices.txt' -Destination $notices -Force

    $temp = Join-Path $destination ("VoiceDrop-{0}.zip" -f [Guid]::NewGuid().ToString('N'))
    try {
        Compress-Archive -LiteralPath $exe,$license,$notices -DestinationPath $temp -CompressionLevel Optimal
        Move-Item -LiteralPath $temp -Destination $zip -Force
    }
    finally {
        if (Test-Path -LiteralPath $temp) { Remove-Item -LiteralPath $temp }
    }
    Get-FileHash -LiteralPath $exe,$zip -Algorithm SHA256
}
finally {
    $env:Path = $previousPath
    Pop-Location
}
