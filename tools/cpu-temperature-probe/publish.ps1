param([Parameter(Mandatory)][string]$OutputDirectory)
$ErrorActionPreference = 'Stop'
$project = Join-Path $PSScriptRoot 'CpuTemperatureProbe.csproj'
$options = @('-r', 'win-x64', '-p:SelfContained=true', '-p:PublishSingleFile=true')
$lockFile = Join-Path $PSScriptRoot 'packages.release.lock.json'
dotnet restore $project --locked-mode --lock-file-path $lockFile @options
if ($LASTEXITCODE) { throw '无法还原 CPU 采集器依赖' }
dotnet publish $project -c Release --no-restore @options -o $OutputDirectory `
    -p:IncludeNativeLibrariesForSelfExtract=true -p:EnableCompressionInSingleFile=true `
    -p:DebugType=None -p:DebugSymbols=false
if ($LASTEXITCODE) { throw '无法构建 CPU 采集器' }
& (Join-Path $OutputDirectory 'CpuTemperatureProbe.exe') --self-test
if ($LASTEXITCODE) { throw 'CPU 采集器自检失败' }
