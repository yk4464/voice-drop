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
    $previousConsoleEncoding = [Console]::OutputEncoding
    try {
        # cargo 输出 UTF-8 JSON，中文系统默认控制台为 GBK 时 ConvertFrom-Json 会解码失败。
        [Console]::OutputEncoding = [System.Text.Encoding]::UTF8
        $metadata = & cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
        if ($LASTEXITCODE -ne 0) { throw '无法读取 Cargo 项目。' }
    }
    finally {
        [Console]::OutputEncoding = $previousConsoleEncoding
    }
    $version = ($metadata.packages | Where-Object { $_.name -eq 'voice-drop' }).version
    if (-not $version) { throw '无法确定 VoiceDrop 的版本。' }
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
    $info = (Get-Item -LiteralPath $exe).VersionInfo
    if ($info.ProductVersion -ne $version -or $info.FileVersion -ne $version) {
        throw "程序版本与 Cargo 不一致，预期版本为 $version。"
    }

    $temp = Join-Path $destination ("VoiceDrop-{0}.zip" -f [Guid]::NewGuid().ToString('N'))
    try {
        Compress-Archive -LiteralPath $exe,$license,$notices -DestinationPath $temp -CompressionLevel Optimal
        # 在替换上一份压缩包前，按文件名和内容逐项检查，拒绝缺件及多余文件。
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $archive = [IO.Compression.ZipFile]::OpenRead($temp)
        try {
            $files = @($exe, $license, $notices)
            if ($archive.Entries.Count -ne $files.Count) { throw '压缩包中的文件数量不正确。' }
            foreach ($file in $files) {
                $name = [IO.Path]::GetFileName($file)
                $entry = $archive.GetEntry($name)
                if (-not $entry) { throw "压缩包缺少 $name。" }
                $stream = $entry.Open()
                try {
                    $packed = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash
                }
                finally { $stream.Dispose() }
                if ($packed -ne (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash) {
                    throw "$name 解压后与原文件不一致。"
                }
            }
        }
        finally { $archive.Dispose() }
        Move-Item -LiteralPath $temp -Destination $zip -Force
    }
    finally {
        if (Test-Path -LiteralPath $temp) { Remove-Item -LiteralPath $temp }
    }
    $hashes = Get-FileHash -LiteralPath $exe,$zip -Algorithm SHA256
    $hashes | ForEach-Object {
        '{0}  {1}' -f $_.Hash.ToLowerInvariant(), $_.Path.Substring($destination.TrimEnd('\').Length + 1).Replace('\', '/')
    } | Set-Content -LiteralPath (Join-Path $destination 'SHA256SUMS') -Encoding ascii
    $hashes
}
finally {
    $env:Path = $previousPath
    Pop-Location
}
