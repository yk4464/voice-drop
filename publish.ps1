[CmdletBinding()]
param(
    [string]$SdkPath = (Join-Path $env:LOCALAPPDATA 'VoiceDrop.Build\dotnet'),
    [string]$Output = (Join-Path $PSScriptRoot 'artifacts')
)

$ErrorActionPreference = 'Stop'
$dotnet = Join-Path $SdkPath 'dotnet.exe'
if (-not (Test-Path -LiteralPath $dotnet)) {
    $dotnet = (Get-Command dotnet.exe -ErrorAction Stop).Source
}

$project = Join-Path $PSScriptRoot 'src\VoiceDrop\VoiceDrop.csproj'
$directory = Join-Path $Output 'win-x64'
$exe = Join-Path $directory 'VoiceDrop.exe'
$zip = Join-Path $Output 'VoiceDrop-win-x64.zip'
$oldTelemetry = $env:DOTNET_CLI_TELEMETRY_OPTOUT
$oldCertificate = $env:DOTNET_GENERATE_ASPNET_CERTIFICATE
try {
    $env:DOTNET_CLI_TELEMETRY_OPTOUT = '1'
    $env:DOTNET_GENERATE_ASPNET_CERTIFICATE = 'false'
    if (-not ((& $dotnet --list-sdks) -match '^10\.')) { throw '请安装 .NET 10 SDK 或指定 -SdkPath。' }
    # 解压后的程序集可直接按需映射，避免常驻进程承担整个压缩包的解压开销。
    & $dotnet publish $project -c Release -r win-x64 --self-contained true -p:PublishSingleFile=true -p:IncludeNativeLibrariesForSelfExtract=true -p:EnableCompressionInSingleFile=false -p:DebugSymbols=false -p:DebugType=None -o $directory
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $exe)) { throw '发布失败。' }

    $temp = Join-Path $Output ("VoiceDrop-{0}.zip" -f [Guid]::NewGuid().ToString('N'))
    try {
        Compress-Archive -LiteralPath $exe -DestinationPath $temp -CompressionLevel Optimal
        Move-Item -LiteralPath $temp -Destination $zip -Force
    }
    finally {
        if (Test-Path -LiteralPath $temp) { Remove-Item -LiteralPath $temp }
    }
    Get-FileHash -LiteralPath $exe,$zip -Algorithm SHA256
}
finally {
    $env:DOTNET_CLI_TELEMETRY_OPTOUT = $oldTelemetry
    $env:DOTNET_GENERATE_ASPNET_CERTIFICATE = $oldCertificate
}
