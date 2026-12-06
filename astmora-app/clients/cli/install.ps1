<#
.SYNOPSIS
  Install the Astmora chat window on Windows.

.EXAMPLE
  irm __ASTMORA_BASE__/install.ps1 | iex
#>
$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

$Base = '__ASTMORA_BASE__'.TrimEnd('/')
if ($env:ASTMORA_INSTALL_DIR) {
  $Root = $env:ASTMORA_INSTALL_DIR
} elseif ($env:XDG_CONFIG_HOME) {
  $Root = Join-Path $env:XDG_CONFIG_HOME 'astmora'
} elseif ($env:APPDATA) {
  $Root = Join-Path $env:APPDATA 'astmora'
} else {
  $Root = Join-Path $env:USERPROFILE '.config\astmora'
}
$Bin = Join-Path $Root 'bin'
$Exe = Join-Path $Bin 'astmora.exe'
$Temp = "$Exe.download"
$ExeUrl = "$Base/install/astmora.exe"
$HashUrl = "$Base/install/astmora.exe.sha256"

function Write-Step($msg) { Write-Host "==> $msg" -ForegroundColor Cyan }
function Die($msg) { throw $msg }

$arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
if ($arch -ne 'AMD64' -and $arch -ne 'X64') {
  Die "目前只提供 64 位 Windows 安装包（当前是 $arch）"
}

Write-Step "从 $Base 安装 astmora"
New-Item -ItemType Directory -Force -Path $Bin | Out-Null
$ProgressPreference = 'SilentlyContinue'
try {
  Invoke-WebRequest -Uri $ExeUrl -OutFile $Temp -UseBasicParsing -TimeoutSec 180
} catch {
  Die "没有下载到程序。如果 astmora 正在运行，先关掉它。$ExeUrl"
}
$expected = ([string](Invoke-RestMethod -Uri $HashUrl -TimeoutSec 30)).Trim().ToLower()
$actual = (Get-FileHash -LiteralPath $Temp -Algorithm SHA256).Hash.ToLower()
if ($actual -ne $expected) {
  Remove-Item -LiteralPath $Temp -Force -ErrorAction SilentlyContinue
  Die "下载的程序校验没对上"
}
try {
  [System.IO.File]::Copy($Temp, $Exe, $true)
} catch {
  Remove-Item -LiteralPath $Temp -Force -ErrorAction SilentlyContinue
  Die "没有换成新程序。先关掉正在运行的 astmora，再安装一次。$($_.Exception.Message)"
}
Remove-Item -LiteralPath $Temp -Force -ErrorAction SilentlyContinue
$baseFile = Join-Path $Root 'base.txt'
[System.IO.File]::WriteAllBytes($baseFile, [System.Text.Encoding]::ASCII.GetBytes($Base))

if (-not $env:ASTMORA_NO_MODIFY_PATH) {
  try {
    $current = [Environment]::GetEnvironmentVariable('Path', 'User')
    $already = $false
    if ($current) {
      foreach ($part in $current.Split(';')) {
        if ($part.TrimEnd('\') -eq $Bin.TrimEnd('\')) { $already = $true }
      }
    }
    if (-not $already) {
      $newPath = if ($current) { "$Bin;$current" } else { $Bin }
      [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
      Write-Step "已加入用户 PATH。新开的终端可以直接执行 astmora"
    }
  } catch {
    Write-Step "没有改 PATH。可以直接执行 $Exe"
  }
}
if ($env:Path -notlike "*$Bin*") { $env:Path = "$Bin;$env:Path" }
Write-Step "安装好了。执行 astmora 打开对话窗口"
