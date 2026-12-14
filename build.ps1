# CZL Mail 本地构建 (Windows): 出 exe 与 NSIS 安装包, 产物在 desktop\build\bin。
#
#   .\build.ps1                版本取最近的 git tag (如 v2026.12.0)
#   .\build.ps1 v2026.12.0     指定版本
#
# 产物与 CI 发版、在线更新器约定的文件名一致 (见 desktop/rust-core/src/update/package.rs):
#   czlmail.exe                    程序本体
#   czlmail-<架构>-installer.exe   安装包 (按用户装到 %LOCALAPPDATA%\CZL\CZL Mail)
#   SHA256SUMS                     与 CI 相同的格式, 便于核对
#
# 不要在开发机上直接运行打出来的安装包: 它会结束并覆盖本机正在用的正式版。
param([string]$Version)

$ErrorActionPreference = 'Stop'
# 与 desktop/src-tauri/windows/installer.nsi 所依据的上游模板同版本, 升级时两处一起改。
$TauriCliVersion = '2.13.1'

$root = $PSScriptRoot
$desktop = Join-Path $root 'desktop'

if (-not $Version) {
    $Version = (git -C $root describe --tags --abbrev=0 2>$null)
    if (-not $Version) { $Version = 'v0.0.0-dev' }
}
# tauri.conf.json 的 version 决定 exe 的版本资源与安装包里的版本号, 必须是纯数字的 x.y.z;
# 完整的 tag (含 -rc.0 之类的后缀) 经 CZLMAIL_VERSION 编进程序, 界面与在线更新按它比较。
$productVersion = ($Version -replace '^v', '') -replace '[-+].*$', ''
if ($productVersion -notmatch '^\d+\.\d+\.\d+$') { throw "版本号不合法: $Version" }

# 安装包文件名里的架构沿用 Go 的写法 (amd64 / arm64), 旧版更新器按它找 Release 里的资产。
switch ($env:PROCESSOR_ARCHITECTURE) {
    'AMD64' { $arch = 'amd64' }
    'ARM64' { $arch = 'arm64' }
    default { throw "不支持的架构 $($env:PROCESSOR_ARCHITECTURE)" }
}

foreach ($tool in 'pnpm', 'cargo') {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) { throw "找不到 $tool" }
}

# Tauri CLI: 已装的 cargo-tauri 版本对得上就用它, 否则经 npx 取固定版本 (预编译, 不用现编)。
$useCargoTauri = $false
if (Get-Command cargo-tauri -ErrorAction SilentlyContinue) {
    $installed = (cargo tauri --version 2>$null) -replace '^tauri-cli\s+', ''
    $useCargoTauri = ($installed -eq $TauriCliVersion)
}

Write-Host "构建版本 $Version (exe / 安装包版本 $productVersion, $arch)"

# 1. 前端静态导出 (desktop/frontend/out, 壳在编译期嵌入)
Push-Location (Join-Path $desktop 'frontend')
try {
    pnpm install --frozen-lockfile
    if ($LASTEXITCODE -ne 0) { throw "pnpm install 失败 (exit $LASTEXITCODE)" }
    pnpm build
    if ($LASTEXITCODE -ne 0) { throw "前端构建失败 (exit $LASTEXITCODE)" }
} finally {
    Pop-Location
}

# 2. 程序与安装包。版本号用临时配置合并进去, 不改写仓库里的 tauri.conf.json。
#    NSIS 由 Tauri CLI 自己下载 (连同它的插件), 不用另装。
$overrides = Join-Path ([IO.Path]::GetTempPath()) "czlmail-tauri-$PID.json"
[IO.File]::WriteAllText($overrides, (@{ version = $productVersion } | ConvertTo-Json -Compress))
$env:CZLMAIL_VERSION = $Version
Push-Location (Join-Path $desktop 'src-tauri')
try {
    $tauriArgs = @('build', '--ci', '--bundles', 'nsis', '--config', $overrides)
    if ($useCargoTauri) {
        cargo tauri @tauriArgs
    } else {
        npx --yes "@tauri-apps/cli@$TauriCliVersion" @tauriArgs
    }
    if ($LASTEXITCODE -ne 0) { throw "构建失败 (exit $LASTEXITCODE)" }
} finally {
    Pop-Location
    Remove-Item $overrides -ErrorAction SilentlyContinue
    Remove-Item Env:CZLMAIL_VERSION -ErrorAction SilentlyContinue
}

# 3. 按发版约定的名字放进 build\bin。Tauri 的安装包名带产品名与版本 (CZL Mail_<版本>_x64-setup.exe),
#    旧版更新器只认 czlmail-<架构>-installer.exe。
$release = Join-Path $desktop 'target\release'
$installer = Get-ChildItem (Join-Path $release 'bundle\nsis') -Filter "*_${productVersion}_*-setup.exe" |
    Sort-Object LastWriteTime -Descending | Select-Object -First 1
if (-not $installer) { throw '没有找到 NSIS 安装包' }

$bin = Join-Path $desktop 'build\bin'
New-Item -ItemType Directory -Force $bin | Out-Null
$installerOut = Join-Path $bin "czlmail-$arch-installer.exe"
Copy-Item (Join-Path $release 'czlmail.exe') (Join-Path $bin 'czlmail.exe') -Force
Copy-Item $installer.FullName $installerOut -Force

# sha256sum 的格式 (小写哈希 + 两个空格 + 文件名), 与 CI 的 SHA256SUMS 相同。
$hash = (Get-FileHash $installerOut -Algorithm SHA256).Hash.ToLowerInvariant()
[IO.File]::WriteAllText((Join-Path $bin 'SHA256SUMS'), "$hash  $(Split-Path $installerOut -Leaf)`n")

Write-Host ''
Write-Host '完成:'
Get-ChildItem $bin -File | Format-Table Name, Length, LastWriteTime -AutoSize
