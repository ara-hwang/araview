#requires -Version 7
<#
.SYNOPSIS
  개발 빌드를 띄워 크롬·그리드·재생 컨트롤의 등장·퇴장 전환을 60fps로 녹화한다.
.DESCRIPTION
  `.github/workflows/showcase.yml`의 `transitions` 장면이 Windows 러너에서 쓴다. 조작은 모두 개발 빌드의
  제어 통로로 한다. 개발 빌드 설정(settings.json)을 바꾸고 앱을 다시 띄우므로 러너에서만 실행한다.
  `<OutDir>`에 기본 화면(transitions.mp4)과 UI 자동 숨김(autohide.mp4) 녹화, 장면 시각과 프레임 간격을
  담은 manifest.json을 남긴다.
#>
[CmdletBinding()]
param(
  [string] $OutDir = 'target/showcase',
  [double] $Width = 1280,
  [double] $Height = 800
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $env:GITHUB_ACTIONS) { throw '개발 빌드 설정을 덮어쓰므로 GitHub Actions 러너에서만 실행합니다.' }
$root = Split-Path $PSScriptRoot -Parent
Import-Module (Join-Path $PSScriptRoot 'AraViewControl.psm1') -Force
$OutDir = [System.IO.Path]::GetFullPath((Join-Path $root $OutDir))
[System.IO.Directory]::CreateDirectory($OutDir) | Out-Null
$scenes = [System.Collections.Generic.List[object]]::new()

# 러너는 Windows 애니메이션 효과가 꺼져 있을 수 있다. 꺼져 있으면 전환이 생략된다.
Add-Type -Namespace Capture -Name Motion -MemberDefinition @'
[DllImport("user32.dll", SetLastError = true)]
public static extern bool SystemParametersInfoW(uint action, uint param, IntPtr data, uint update);
[DllImport("user32.dll", EntryPoint = "SystemParametersInfoW", SetLastError = true)]
public static extern bool GetInfo(uint action, uint param, ref int data, uint update);
'@
[Capture.Motion]::SystemParametersInfoW(0x1043, 0, [IntPtr]1, 3) | Out-Null
$enabled = 0
[Capture.Motion]::GetInfo(0x1042, 0, [ref]$enabled, 0) | Out-Null
Write-Host "Windows 애니메이션 효과: $enabled"
if ($enabled -eq 0) { throw 'Windows 애니메이션 효과를 켜지 못했습니다.' }

# 도크가 보기 좋게 차도록 샘플 몇 장만 한 폴더에 모은다.
$folder = Join-Path ([System.IO.Path]::GetTempPath()) 'araview-transitions'
[System.IO.Directory]::CreateDirectory($folder) | Out-Null
$index = 0
foreach ($name in @('sample.jpg', 'exif-sample.jpg', 'sample.png', 'sample.webp', 'sample.svg', 'sample-animated.avif', 'sample.bmp',
    'sample.jxl', 'sample.avif', 'sample.tiff')) {
  $source = Join-Path $root "samples/$name"
  if (Test-Path $source) { $index++; Copy-Item $source (Join-Path $folder ('{0:00}-{1}' -f $index, $name)) -Force }
}
$first = (Get-ChildItem $folder | Sort-Object Name | Select-Object -First 1).FullName
$animated = (Get-ChildItem $folder -Filter '*sample-animated.avif' | Select-Object -First 1).FullName

function Start-Viewer([hashtable]$Settings) {
  Get-Process araview -ErrorAction SilentlyContinue | Stop-Process -Force
  Start-Sleep -Seconds 1
  $config = Join-Path $env:APPDATA 'com.araview.viewer.dev'
  [System.IO.Directory]::CreateDirectory($config) | Out-Null
  @{ settings = $Settings } | ConvertTo-Json -Depth 5 | Set-Content (Join-Path $config 'settings.json') -Encoding utf8NoBOM
  Start-AraViewApp -Path $first -TimeoutMs 60000 | Out-Null
  Start-Sleep -Seconds 2
  Set-AraViewWindowSize -Width $Width -Height $Height -WaitMs 600 | Out-Null
  Enable-AraViewWindow | Out-Null
  Wait-AraView -StableMs 500 -TimeoutMs 8000 | Out-Null
  Start-Sleep -Seconds 2
}

function Start-Recording([string]$Name) {
  $win = Get-AraViewTarget
  $w = [int]$win.Width - ([int]$win.Width % 2)
  $h = [int]$win.Height - ([int]$win.Height % 2)
  $info = [System.Diagnostics.ProcessStartInfo]::new('ffmpeg')
  foreach ($a in @('-hide_banner', '-loglevel', 'warning', '-y', '-f', 'gdigrab', '-framerate', '60', '-draw_mouse', '0',
      '-offset_x', "$([math]::Max(0, [int]$win.Left))", '-offset_y', "$([math]::Max(0, [int]$win.Top))",
      '-video_size', "${w}x$h", '-i', 'desktop', '-t', '120', '-c:v', 'libx264', '-preset', 'ultrafast', '-crf', '20',
      '-pix_fmt', 'yuv420p', '-movflags', '+faststart', (Join-Path $OutDir "$Name.mp4"))) { $info.ArgumentList.Add($a) }
  $info.RedirectStandardInput = $true
  $info.UseShellExecute = $false
  $process = [System.Diagnostics.Process]::Start($info)
  $script:clock = [System.Diagnostics.Stopwatch]::StartNew()
  $script:video = $Name
  Start-Sleep -Seconds 2
  return $process
}

function Stop-Recording($Process) {
  $Process.StandardInput.Write('q')
  $Process.StandardInput.Close()
  if (-not $Process.WaitForExit(30000)) { $Process.Kill() }
}

function Invoke-Scene([string]$Name, [scriptblock]$Body) {
  Invoke-AraViewRequest -Request @{ cmd = 'resetFrames' } | Out-Null
  $at = $script:clock.Elapsed.TotalSeconds
  $problem = $null
  try { & $Body | Out-Null } catch { $problem = "$_" }
  Start-Sleep -Milliseconds 500
  $stats = (Get-AraViewState).frameStats
  $scenes.Add([pscustomobject]@{ video = $script:video; name = $Name; at = $at; frames = $stats; error = $problem })
  Write-Host ("[{0}] {1:n1}s {2} {3}" -f $script:video, $at, $Name, $problem)
  Start-Sleep -Milliseconds 900
}

function Move-Pointer([double]$Y) {
  Send-AraViewMouse -Kind move -X 400 -Y $Y -Logical -WaitMs 50 | Out-Null
}

$recorder = $null
try {
  Start-Viewer @{ language = 'ko'; theme = 'light'; autoCheckUpdates = $false }
  $recorder = Start-Recording 'transitions'
  Invoke-Scene 'dock-status-hide' { Send-AraViewKey -Spec d }
  Invoke-Scene 'dock-status-show' { Send-AraViewKey -Spec d }
  Invoke-Scene 'dock-collapse' { Send-AraViewAction -Id toggleDock }
  Invoke-Scene 'dock-expand' { Send-AraViewAction -Id toggleDock }
  Invoke-Scene 'info-open' { Send-AraViewAction -Id toggleExif }
  Invoke-Scene 'info-close' { Send-AraViewAction -Id toggleExif }
  Invoke-Scene 'grid-open' { Send-AraViewAction -Id toggleGrid }
  Invoke-Scene 'grid-close' { Send-AraViewAction -Id toggleGrid }
  Invoke-Scene 'playback-panel' {
    Open-AraViewPath -Path $animated -WaitMs 4500
    if ((Get-AraViewState).playing -ne $true) { throw '움직이는 이미지가 재생되지 않습니다.' }
    Send-AraViewMouse -Kind move -X 400 -Y 300 -Logical -WaitMs 50
    Send-AraViewMouse -Kind move -X 420 -Y 310 -Logical -WaitMs 4000
  }
  Stop-Recording $recorder; $recorder = $null

  Start-Viewer @{ language = 'ko'; theme = 'light'; autoCheckUpdates = $false; autoHideUI = $true }
  Move-Pointer 300
  Start-Sleep -Seconds 1
  $recorder = Start-Recording 'autohide'
  Invoke-Scene 'bottom-reveal' { Move-Pointer ($Height - 4) }
  Invoke-Scene 'bottom-hide' { Move-Pointer 300 }
  Invoke-Scene 'top-reveal' { Move-Pointer 4 }
  Invoke-Scene 'top-hide' { Move-Pointer 300 }
  Stop-Recording $recorder; $recorder = $null

  # 녹화한 김에 가장자리 표시·숨김이 이미지 영역을 바꾸지 않는지도 확인한다.
  try { & (Join-Path $PSScriptRoot 'test-autohide.ps1') *>&1 | Tee-Object (Join-Path $OutDir 'test-autohide.txt') }
  catch { "FAIL $_" | Tee-Object (Join-Path $OutDir 'test-autohide.txt') -Append }
} finally {
  if ($null -ne $recorder) { Stop-Recording $recorder }
  $scenes | ConvertTo-Json -Depth 6 | Set-Content (Join-Path $OutDir 'manifest.json') -Encoding utf8
}
$failed = @($scenes | Where-Object { $_.error })
if ($failed.Count -gt 0) { throw "실패한 장면: $($failed.name -join ', ')" }
