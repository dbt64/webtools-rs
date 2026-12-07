param(
    [ValidateSet("fast", "solid")]
    [string]$Compression = "fast",
    [ValidateSet("stable", "beta")]
    [string]$Channel = "stable",
    [switch]$SkipChecks,
    [switch]$WithPortableZip,
    [string]$OutputDirectory,
    [string]$NodeExe
)

$ErrorActionPreference = "Stop"
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$stamp = Get-Date -Format "yyyyMMdd-HHmmss"

$packageManifest = Get-Content -Raw -LiteralPath (Join-Path $repoRoot "package.json") | ConvertFrom-Json
$productVersion = [string]$packageManifest.version
$versionPattern = '^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-((?:0|[1-9]\d*|[0-9A-Za-z-]*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9]\d*|[0-9A-Za-z-]*[A-Za-z-][0-9A-Za-z-]*))*))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$'
$versionMatch = [regex]::Match($productVersion, $versionPattern)
if (-not $versionMatch.Success) { throw "package.json version 不是合法的 SemVer: $productVersion" }

$major = [int64]$versionMatch.Groups[1].Value
$minor = [int64]$versionMatch.Groups[2].Value
$patch = [int64]$versionMatch.Groups[3].Value
if (@($major, $minor, $patch) | Where-Object { $_ -gt 65535 }) {
    throw "产品版本号超出 Windows 文件版本上限 (65535): $productVersion"
}
if ($Channel -eq "stable" -and $versionMatch.Groups[4].Success) {
    throw "预发布版本号必须使用 -Channel beta。"
}
$windowsFileVersion = "$major.$minor.$patch.0"

$expectedPackageManager = ([regex]::Match([string]$packageManifest.packageManager, '^pnpm@([0-9]+\.[0-9]+\.[0-9]+)$')).Groups[1].Value
if (-not $expectedPackageManager) { throw "package.json 必须锁定精确的 pnpm 版本。" }

if ($OutputDirectory) {
    $releaseRoot = [IO.Path]::GetFullPath($OutputDirectory)
} else {
    $channelTag = if ($Channel -eq "stable") { "release" } else { "beta" }
    $releaseRoot = Join-Path $repoRoot "release\webtools-$productVersion-$channelTag-$stamp"
}
if (Test-Path -LiteralPath $releaseRoot) { throw "目标输出目录已存在，拒绝覆盖: $releaseRoot" }

$testUninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\WebToolsInstallerSmokeTest"
if (-not $SkipChecks -and (Test-Path -LiteralPath $testUninstallKey)) {
    throw "检测到残留测试注册表项，请先清理: $testUninstallKey"
}

if (-not $NodeExe) {
    $nodeCommand = Get-Command node.exe -ErrorAction SilentlyContinue
    if ($nodeCommand) { $NodeExe = $nodeCommand.Source }
}
if (-not $NodeExe -or -not (Test-Path -LiteralPath $NodeExe)) { throw "未找到 node.exe，请检查 Node.js 环境或传入 -NodeExe。" }

$pnpmCommand = Get-Command pnpm.cmd -ErrorAction Stop
$env:Path = "$(Split-Path $pnpmCommand.Source);$env:Path"
$pnpmExe = $pnpmCommand.Source
Remove-Item Env:COREPACK_ROOT -ErrorAction SilentlyContinue
$pnpmVersion = ((& $pnpmExe --version) | Out-String).Trim()
if ($LASTEXITCODE -ne 0) { throw "无法查询 pnpm 版本（退出码 $LASTEXITCODE）。" }
if ($pnpmVersion -ne $expectedPackageManager) { throw "要求 pnpm $expectedPackageManager，当前为 $pnpmVersion。" }

$cargoCommand = Get-Command cargo.exe -ErrorAction Stop
$cargoExe = $cargoCommand.Source

$makensisCache = Join-Path $env:LOCALAPPDATA "electron-builder\Cache\nsis-3.0.4.1"
$makensis = Get-ChildItem -LiteralPath $makensisCache -Recurse -Filter "makensis.exe" -ErrorAction SilentlyContinue |
    Where-Object { $_.FullName -match "\\Bin\\makensis\.exe$" } |
    Select-Object -First 1 -ExpandProperty FullName
if (-not $makensis) { throw "未在 $makensisCache 中找到 makensis.exe，请先安装或执行过 electron-builder 缓存。" }

$stageRoot = Join-Path $releaseRoot "stage"
$applicationStage = Join-Path $stageRoot "application"
$managerBuild = Join-Path $releaseRoot "manager-build"
$managerStage = Join-Path $applicationStage "Manager"
$updaterStage = Join-Path $stageRoot "updater"
$logsDir = Join-Path $releaseRoot "logs"

$installerName = if ($Channel -eq "stable") {
    "WebTools-Setup-$productVersion.exe"
} else {
    "WebTools-Setup-$productVersion-$Channel.exe"
}
$installer = Join-Path $releaseRoot $installerName
$smokeInstall = Join-Path $releaseRoot "smoke-install\WebTools 测试 安装目录"

function Invoke-Checked {
    param([string]$FilePath, [string[]]$ArgumentList)
    Push-Location $repoRoot
    try {
        & $FilePath @ArgumentList
        if ($LASTEXITCODE -ne 0) { throw "$FilePath 失败，退出码 $LASTEXITCODE" }
    } finally { Pop-Location }
}

function Invoke-Nsis {
    param([string]$FilePath, [string[]]$ArgumentList)
    $startInfo = [System.Diagnostics.ProcessStartInfo]::new()
    $startInfo.FileName = $FilePath
    $startInfo.UseShellExecute = $false
    $startInfo.CreateNoWindow = $true
    $startInfo.RedirectStandardOutput = $true
    $startInfo.RedirectStandardError = $true
    $startInfo.WorkingDirectory = (Get-Location).ProviderPath
    $formattedArguments = foreach ($argument in $ArgumentList) {
        if ($argument.StartsWith('/D=', [StringComparison]::OrdinalIgnoreCase)) { $argument; continue }
        if ($argument.Contains(' ') -or $argument.Contains('"')) { '"' + $argument.Replace('"', '\"') + '"' }
        else { $argument }
    }
    $startInfo.Arguments = $formattedArguments -join ' '
    $process = [System.Diagnostics.Process]::Start($startInfo)
    if (-not $process) { throw "无法启动进程: $FilePath" }
    $standardOutput = $process.StandardOutput.ReadToEndAsync()
    $standardError = $process.StandardError.ReadToEndAsync()
    $timeoutMilliseconds = if ([IO.Path]::GetFileName($FilePath).Equals('makensis.exe', [StringComparison]::OrdinalIgnoreCase)) { 900000 } else { 300000 }
    if (-not $process.WaitForExit($timeoutMilliseconds)) {
        $process.Kill()
        throw "进程执行超时: $FilePath $($ArgumentList -join ' ')"
    }
    $process.WaitForExit()
    if ($process.ExitCode -ne 0) {
        throw "进程失败（退出码 $($process.ExitCode)）: $FilePath`n$($standardOutput.Result)`n$($standardError.Result)"
    }
}

$totalStopwatch = [System.Diagnostics.Stopwatch]::StartNew()

if (-not $SkipChecks) {
    Write-Output "== [1/5] 执行静态检查与自动化测试门禁 =="
    Invoke-Checked $pnpmExe @("run", "toolchain:check")
    Invoke-Checked $pnpmExe @("run", "typecheck")
    Invoke-Checked $pnpmExe @("test")
    Invoke-Checked $cargoExe @("test", "--locked", "--manifest-path", "Cargo.toml", "--workspace")
} else {
    Write-Output "== [1/5] 已跳过自动化测试门禁 (-SkipChecks) =="
}

Write-Output "== [2/5] 并行构建 Rust 原生宿主 / UpdateHelper 与 Electron Manager =="
New-Item -ItemType Directory -Path $applicationStage, $managerStage, $updaterStage, $logsDir -Force | Out-Null
$buildStopwatch = [System.Diagnostics.Stopwatch]::StartNew()

$rustStdout = Join-Path $logsDir "rust-build.out.log"
$rustStderr = Join-Path $logsDir "rust-build.err.log"
$electronStdout = Join-Path $logsDir "electron-build.out.log"
$electronStderr = Join-Path $logsDir "electron-build.err.log"

function Start-ParallelProcess {
    param([string]$FilePath, [string[]]$ArgumentList, [string]$StdoutPath, [string]$StderrPath)
    $startInfo = [System.Diagnostics.ProcessStartInfo]::new()
    $startInfo.FileName = $FilePath
    $startInfo.WorkingDirectory = $repoRoot
    $startInfo.UseShellExecute = $false
    $startInfo.CreateNoWindow = $true
    $startInfo.RedirectStandardInput = $true
    $startInfo.RedirectStandardOutput = $true
    $startInfo.RedirectStandardError = $true
    $formattedArguments = foreach ($argument in $ArgumentList) {
        if ($argument.Contains(' ') -or $argument.Contains('"')) { '"' + $argument.Replace('"', '\"') + '"' }
        else { $argument }
    }
    $startInfo.Arguments = $formattedArguments -join ' '
    $process = [System.Diagnostics.Process]::Start($startInfo)
    if (-not $process) { throw "无法启动并行进程: $FilePath" }
    $process.StandardInput.Close()
    return [pscustomobject]@{
        Process    = $process
        StdoutTask = $process.StandardOutput.ReadToEndAsync()
        StderrTask = $process.StandardError.ReadToEndAsync()
        StdoutPath = $StdoutPath
        StderrPath = $StderrPath
    }
}

function Complete-ParallelProcess {
    param($Handle, [string]$Label)
    $Handle.Process.WaitForExit()
    $stdoutText = $Handle.StdoutTask.GetAwaiter().GetResult()
    $stderrText = $Handle.StderrTask.GetAwaiter().GetResult()
    [IO.File]::WriteAllText($Handle.StdoutPath, $stdoutText, [Text.UTF8Encoding]::new($false))
    [IO.File]::WriteAllText($Handle.StderrPath, $stderrText, [Text.UTF8Encoding]::new($false))
    $code = $Handle.Process.ExitCode
    $Handle.Process.Dispose()
    if ($code -ne 0) {
        throw "$Label 失败（退出码 $code）:`n$stdoutText`n$stderrText"
    }
}

$env:WEBTOOLS_PRODUCT_VERSION = $productVersion
$env:WT_REQUIRE_PE_RESOURCES = "1"

Invoke-Checked $pnpmExe @("run", "build")

$rustArgs = @(
    "build", "--locked", "--release", "--features", "production",
    "--manifest-path", (Join-Path $repoRoot "Cargo.toml"),
    "-p", "slint-launcher", "-p", "update-helper"
)
$rustJob = Start-ParallelProcess -FilePath $cargoExe -ArgumentList $rustArgs -StdoutPath $rustStdout -StderrPath $rustStderr

$electronBuilder = Join-Path $repoRoot "node_modules\electron-builder\cli.js"
$electronArgs = @(
    $electronBuilder, "--win", "--x64", "--dir",
    "--config.directories.output=$managerBuild"
)
$electronJob = Start-ParallelProcess -FilePath $NodeExe -ArgumentList $electronArgs -StdoutPath $electronStdout -StderrPath $electronStderr

Complete-ParallelProcess -Handle $rustJob -Label "Rust 并行构建"
Complete-ParallelProcess -Handle $electronJob -Label "Electron 并行构建"
$buildStopwatch.Stop()
Write-Output ("并行编译完成，耗时: {0:N1}s" -f $buildStopwatch.Elapsed.TotalSeconds)

Write-Output "== [3/5] 组装产物、裁剪冗余语言包并校验 PE 版本 =="
$cargoTargetRoot = if ($env:CARGO_TARGET_DIR) {
    if ([IO.Path]::IsPathRooted($env:CARGO_TARGET_DIR)) { $env:CARGO_TARGET_DIR }
    else { Join-Path $repoRoot $env:CARGO_TARGET_DIR }
} else {
    Join-Path $repoRoot "target"
}

$rustHostSource = Join-Path $cargoTargetRoot "release\slint-launcher.exe"
$rustHelperSource = Join-Path $cargoTargetRoot "release\webtools_update_helper.exe"
$nativeHostExe = Join-Path $applicationStage "WebTools.NativeHost.exe"
$updateHelperExe = Join-Path $updaterStage "WebTools.UpdateHelper.exe"

if (-not (Test-Path -LiteralPath $rustHostSource -PathType Leaf)) { throw "缺少 Rust 原生宿主产物: $rustHostSource" }
if (-not (Test-Path -LiteralPath $rustHelperSource -PathType Leaf)) { throw "缺少 Rust 更新助手产物: $rustHelperSource" }

Copy-Item -LiteralPath $rustHostSource -Destination $nativeHostExe
Copy-Item -LiteralPath $rustHelperSource -Destination $updateHelperExe

$unpackedManager = Join-Path $managerBuild "win-unpacked"
$managerExe = Join-Path $unpackedManager "WebTools.exe"
if (-not (Test-Path -LiteralPath $managerExe -PathType Leaf)) {
    throw "electron-builder 输出缺少 win-unpacked\WebTools.exe"
}
Copy-Item -Path (Join-Path $unpackedManager "*") -Destination $managerStage -Recurse -Force

# 裁剪非目标 Electron Chromium 语言包以减小安装器体积并加快压缩
$localesDir = Join-Path $managerStage "locales"
if (Test-Path -LiteralPath $localesDir -PathType Container) {
    $keepLocales = @("zh-CN.pak", "en-US.pak")
    $removedCount = 0
    Get-ChildItem -LiteralPath $localesDir -Filter "*.pak" | ForEach-Object {
        if ($_.Name -notin $keepLocales) {
            Remove-Item -LiteralPath $_.FullName -Force
            $removedCount++
        }
    }
    Write-Output "已裁剪 Electron 冗余语言包: $removedCount 个"
}

New-Item -ItemType Directory -Path (Join-Path $applicationStage "tools") -Force | Out-Null
Copy-Item -LiteralPath (Join-Path $repoRoot "resources\everything") -Destination (Join-Path $applicationStage "tools") -Recurse
Copy-Item -LiteralPath (Join-Path $repoRoot "resources\app.ico") -Destination (Join-Path $applicationStage "app.ico")

$requiredStageFiles = @(
    $nativeHostExe,
    $updateHelperExe,
    (Join-Path $managerStage "WebTools.exe"),
    (Join-Path $managerStage "resources\app.asar"),
    (Join-Path $managerStage "resources\app.asar.unpacked\node_modules\ffmpeg-static\ffmpeg.exe"),
    (Join-Path $applicationStage "tools\everything\Everything.exe")
)
foreach ($required in $requiredStageFiles) {
    if (-not (Test-Path -LiteralPath $required -PathType Leaf)) {
        throw "必需的构建产物缺失: $required"
    }
}

foreach ($rustBin in @($nativeHostExe, $updateHelperExe)) {
    $info = (Get-Item -LiteralPath $rustBin).VersionInfo
    if ($info.FileVersion -ne $windowsFileVersion -or $info.ProductVersion -ne $productVersion -or $info.ProductName -ne "WebTools") {
        throw "PE 版本元数据不匹配 ($rustBin): FileVersion=$($info.FileVersion), ProductVersion=$($info.ProductVersion), ProductName=$($info.ProductName)"
    }
}
$managerVersion = (Get-Item -LiteralPath (Join-Path $managerStage "WebTools.exe")).VersionInfo
$managerVersionForms = @("$major.$minor.$patch", $windowsFileVersion)
if ($managerVersion.FileVersion -notin $managerVersionForms -or $managerVersion.ProductVersion -notin $managerVersionForms) {
    throw "Manager PE 版本资源不匹配: FileVersion=$($managerVersion.FileVersion), ProductVersion=$($managerVersion.ProductVersion)"
}

Write-Output "== [4/5] 编译 NSIS 安装包 (Compression=$Compression) =="
$nsisStopwatch = [System.Diagnostics.Stopwatch]::StartNew()
$installerScript = Join-Path $releaseRoot "native-production.nsi"
$installerScriptText = [System.IO.File]::ReadAllText((Join-Path $PSScriptRoot "native-production.nsi"))
[System.IO.File]::WriteAllText($installerScript, $installerScriptText, [System.Text.UTF8Encoding]::new($true))

Push-Location $releaseRoot
try {
    $nsisArguments = @(
        "-DWEBTOOLS_PRODUCT_VERSION=$productVersion",
        "-DWEBTOOLS_FILE_VERSION=$windowsFileVersion",
        "-DWEBTOOLS_CHANNEL=$Channel",
        "-DWEBTOOLS_COMPRESSOR=$Compression",
        "native-production.nsi"
    )
    Invoke-Nsis $makensis $nsisArguments
} finally {
    Pop-Location
}
$nsisStopwatch.Stop()

if (-not (Test-Path -LiteralPath $installer -PathType Leaf)) { throw "安装器未生成: $installer" }
$installerVersion = (Get-Item -LiteralPath $installer).VersionInfo
if ($installerVersion.ProductVersion -ne $productVersion) {
    throw "安装器 PE ProductVersion 不匹配: $($installerVersion.ProductVersion)"
}
Write-Output ("NSIS 编译完成，耗时: {0:N1}s, 安装包大小: {1:N2} MB" -f $nsisStopwatch.Elapsed.TotalSeconds, ((Get-Item -LiteralPath $installer).Length / 1MB))

if (-not $SkipChecks) {
    Write-Output "== [5/5] 执行隔离安装、覆盖升级与静默卸载冒烟验证 =="
    New-Item -ItemType Directory -Path (Split-Path -Parent $smokeInstall) -Force | Out-Null

    # 1) 首次静默安装到含中文和空格的路径
    Invoke-Nsis $installer @("/S", "/PHASE4FTEST", "/D=$smokeInstall")
    foreach ($required in @(
        (Join-Path $smokeInstall "WebTools.NativeHost.exe"),
        (Join-Path $smokeInstall "Manager\WebTools.exe"),
        (Join-Path $smokeInstall "Manager\resources\app.asar"),
        (Join-Path $smokeInstall "Manager\resources\app.asar.unpacked\node_modules\ffmpeg-static\ffmpeg.exe"),
        (Join-Path $smokeInstall "tools\everything\Everything.exe"),
        (Join-Path $smokeInstall "Uninstall.exe")
    )) {
        if (-not (Test-Path -LiteralPath $required -PathType Leaf)) { throw "首次冒烟安装缺少文件: $required" }
    }
    if (-not (Test-Path -LiteralPath $testUninstallKey)) { throw "测试卸载注册表项未写入。" }
    $regProps = Get-ItemProperty -LiteralPath $testUninstallKey
    if ([IO.Path]::GetFullPath($regProps.InstallLocation) -ne [IO.Path]::GetFullPath($smokeInstall)) {
        throw "测试注册表 InstallLocation 不匹配: $($regProps.InstallLocation)"
    }
    if ($regProps.DisplayVersion -ne $productVersion) {
        throw "测试注册表 DisplayVersion 不匹配: $($regProps.DisplayVersion)"
    }

    # 2) 同目录原子覆盖升级冒烟（验证备份已清理且新文件完整）
    Invoke-Nsis $installer @("/S", "/PHASE4FTEST", "/D=$smokeInstall")
    if (Test-Path -LiteralPath "$smokeInstall.__wt_backup") {
        throw "覆盖升级后遗留了备份目录: $smokeInstall.__wt_backup"
    }
    if (-not (Test-Path -LiteralPath (Join-Path $smokeInstall "WebTools.NativeHost.exe") -PathType Leaf)) {
        throw "覆盖升级后宿主可执行文件丢失。"
    }

    # 3) 静默卸载与残余验证
    Invoke-Nsis (Join-Path $smokeInstall "Uninstall.exe") @("/S")
    $cleanupClock = [System.Diagnostics.Stopwatch]::StartNew()
    while (((Test-Path -LiteralPath $smokeInstall) -or (Test-Path -LiteralPath $testUninstallKey)) -and $cleanupClock.Elapsed -lt [TimeSpan]::FromSeconds(15)) {
        Start-Sleep -Milliseconds 200
    }
    if ((Test-Path -LiteralPath $smokeInstall) -or (Test-Path -LiteralPath $testUninstallKey)) {
        throw "隔离安装未通过自身卸载程序清理干净。"
    }
    Write-Output "隔离安装 / 覆盖升级 / 自卸载冒烟: PASS"
} else {
    Write-Output "== [5/5] 已跳过安装冒烟验证 (-SkipChecks) =="
}

$hashLines = @()
$installerHash = (Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash.ToLowerInvariant()
$hashLines += "$installerHash  $installerName"

if ($WithPortableZip) {
    $portableName = if ($Channel -eq "stable") {
        "WebTools-Portable-$productVersion.zip"
    } else {
        "WebTools-Portable-$productVersion-$Channel.zip"
    }
    $portableZip = Join-Path $releaseRoot $portableName
    Compress-Archive -Path (Join-Path $applicationStage "*") -DestinationPath $portableZip -CompressionLevel Optimal
    $zipHash = (Get-FileHash -LiteralPath $portableZip -Algorithm SHA256).Hash.ToLowerInvariant()
    $hashLines += "$zipHash  $portableName"
    Write-Output "便携压缩包: $portableZip"
}

$checksumFile = Join-Path $releaseRoot "checksums.sha256"
[IO.File]::WriteAllText($checksumFile, ($hashLines -join [Environment]::NewLine) + [Environment]::NewLine, [Text.UTF8Encoding]::new($false))

$totalStopwatch.Stop()
Write-Output "正式安装包: $installer"
Write-Output "SHA-256 校验文件: $checksumFile"
Write-Output ("总构建耗时: {0:N1}s" -f $totalStopwatch.Elapsed.TotalSeconds)
