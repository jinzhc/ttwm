# tools/package.ps1 — 分发产包（用户定原则：exe + README + CONFIG.EXAMPLE + SHA）
#
# 用法：pwsh -File tools/package.ps1 -Version 1.8.1
# 产物：dist/ttwm.exe / README.md / CONFIG.EXAMPLE.TOML / SHA256SUMS.txt +
#       dist/ttwm-v<Version>.zip（dist/ 不入库）。
# CONFIG.EXAMPLE 由 ttwm 自身 --dump-default-config 生成（防与代码默认值漂移）。
# 注意：运行中的 ttwm 会锁 exe → 打包前先停 ttwm。

param([Parameter(Mandatory = $true)][string]$Version)
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
$dist = Join-Path $repo 'dist'
New-Item -ItemType Directory -Path $dist -Force | Out-Null

& cargo build --release --bin ttwm
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

$exe = Join-Path $repo 'target\release\ttwm.exe'
Copy-Item $exe (Join-Path $dist 'ttwm.exe') -Force
Copy-Item (Join-Path $repo 'README.md') (Join-Path $dist 'README.md') -Force
# 中文手册随包（存在才收，兼容无 README.zh.md 的仓库）
if (Test-Path (Join-Path $repo 'README.zh.md')) {
  Copy-Item (Join-Path $repo 'README.zh.md') (Join-Path $dist 'README.zh.md') -Force
}
# CONFIG.EXAMPLE 由 ttwm 自身生成；windows-subsystem exe 用 `&` 调用不等待
# （GUI 进程立即返回→竞态），必须 Start-Process -Wait
$cfgOut = Join-Path $dist 'CONFIG.EXAMPLE.TOML'
Start-Process -FilePath (Join-Path $dist 'ttwm.exe') -ArgumentList '--dump-default-config', $cfgOut -Wait -NoNewWindow
if (-not (Test-Path $cfgOut)) { throw "dump default config failed" }

$hash = (Get-FileHash (Join-Path $dist 'ttwm.exe') -Algorithm SHA256).Hash.ToLower()
Set-Content -Path (Join-Path $dist 'SHA256SUMS.txt') -Value "$hash  ttwm.exe" -Encoding ascii

$zip = Join-Path $dist "ttwm-v$Version.zip"
if (Test-Path $zip) { Remove-Item $zip }
$files = @((Join-Path $dist 'ttwm.exe'), (Join-Path $dist 'README.md'), (Join-Path $dist 'CONFIG.EXAMPLE.TOML'), (Join-Path $dist 'SHA256SUMS.txt'))
if (Test-Path (Join-Path $dist 'README.zh.md')) { $files += Join-Path $dist 'README.zh.md' }
Compress-Archive -Path $files -DestinationPath $zip

Get-ChildItem $dist | ForEach-Object { "{0,-24} {1,8:N1} KB" -f $_.Name, ($_.Length / 1KB) }
"package: $zip"
