#requires -Version 7
<#
.SYNOPSIS
  개발 빌드를 띄워 주요 화면을 PNG로 찍고, 가능하면 데스크톱 녹화(mp4)를 함께 남긴다.
.DESCRIPTION
  `.github/workflows/showcase.yml`이 Windows 러너에서 쓰는 쇼케이스 캡처다. 조작은 모두 개발 빌드의
  제어 통로(`scripts/AraViewControl.psm1`)로 하므로 실제 마우스·키보드를 건드리지 않는다.
  장면 하나가 실패해도 나머지는 계속 찍고, 결과는 `<OutDir>/manifest.json`에 장면별로 남긴다.
  ffmpeg가 PATH에 있으면 gdigrab으로 화면 전체를 녹화해 `<OutDir>/araview-demo.mp4`로 저장한다.
.EXAMPLE
  pwsh scripts/capture-showcase.ps1 -OutDir target/showcase
#>
[CmdletBinding()]
param(
  [string] $OutDir = 'target/showcase',
  [double] $Width = 1280,
  [double] $Height = 800,
  [int] $PauseMs = 2000,
  [switch] $NoRecord
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$root = Split-Path $PSScriptRoot -Parent
Import-Module (Join-Path $PSScriptRoot 'AraViewControl.psm1') -Force
$OutDir = [System.IO.Path]::GetFullPath((Join-Path $root $OutDir))
[System.IO.Directory]::CreateDirectory($OutDir) | Out-Null
$samples = Join-Path $root 'samples'
$scenes = [System.Collections.Generic.List[object]]::new()

function Sample([string]$Name) { Join-Path $samples $Name }

function Get-Video { (Get-AraViewState).video }

function Wait-Until([scriptblock]$Condition, [int]$TimeoutMs = 10000) {
  $deadline = [datetime]::UtcNow.AddMilliseconds($TimeoutMs)
  while ([datetime]::UtcNow -lt $deadline) {
    try { if (& $Condition) { return $true } } catch { }
    Start-Sleep -Milliseconds 150
  }
  return $false
}

function Open-Video([string]$Name) {
  Open-AraViewPath -Path (Sample $Name) -WaitMs 500 | Out-Null
  $ready = Wait-Until { $v = Get-Video; $null -ne $v -and $v.ready } 15000
  Start-Sleep -Milliseconds 800
  return $ready
}

function Set-Playing([bool]$Playing) {
  $v = Get-Video
  if ($null -eq $v) { return }
  if ([bool]$v.playing -ne $Playing) { Send-AraViewAction -Id toggleGifPlayback -WaitMs 150 | Out-Null }
  Wait-Until { [bool](Get-Video).playing -eq $Playing } 3000 | Out-Null
}

function Reset-VideoStart {
  for ($i = 0; $i -lt 8; $i++) {
    $v = Get-Video
    if ($null -eq $v -or $v.position -lt 0.05) { break }
    Send-AraViewAction -Id videoSeekBack -WaitMs 200 | Out-Null
  }
}

# 재생 패널은 포인터가 창 안에서 움직일 때 나타난다. 가상 포인터만 움직인다.
function Show-Chrome {
  $state = Get-AraViewState
  $w = [double]$state.window.width
  $h = [double]$state.window.height
  Send-AraViewMouse -Kind move -X ($w / 2) -Y ($h * 0.6) -Logical -WaitMs 100 | Out-Null
  Send-AraViewMouse -Kind move -X ($w / 2 + 8) -Y ($h * 0.62) -Logical -WaitMs 300 | Out-Null
}

function Save-Shot([string]$Name) {
  Start-Sleep -Milliseconds 400
  $shot = Get-AraViewShot -Out (Join-Path $OutDir "$Name.png")
  return $shot | Select-Object -Property Width, Height, Mean, Method, Blank
}

function Invoke-Scene([string]$Name, [string]$Note, [scriptblock]$Body) {
  Write-Host "== $Name : $Note"
  $entry = [ordered]@{ name = $Name; note = $Note; ok = $false; shot = $null; state = $null; error = $null }
  try {
    & $Body
    $entry.shot = Save-Shot $Name
    $entry.ok = -not $entry.shot.Blank
    $state = Get-AraViewState
    $entry.state = $state | Select-Object -Property kind, name, index, count, viewMode, zoom, infoOpen, gridOpen,
    dialogOpen, error, errorKind, video
  } catch {
    $entry.error = "$_"
    Write-Host "   실패: $_"
  }
  $scenes.Add([pscustomobject]$entry)
  Start-Sleep -Milliseconds $PauseMs
}

function Close-Overlays {
  $state = Get-AraViewState
  if ($state.gridOpen) { Send-AraViewAction -Id toggleGrid -WaitMs 300 | Out-Null }
  if ($state.infoOpen) { Send-AraViewAction -Id toggleExif -WaitMs 300 | Out-Null }
  if ($state.dialogOpen) { Send-AraViewKey -Spec escape -WaitMs 300 | Out-Null }
}

# ----- 실행과 녹화 -----
$launch = Start-AraViewApp -Path (Sample 'sample.jpg') -TimeoutMs 60000
Write-Host "launched: $($launch | ConvertTo-Json -Compress)"
Start-Sleep -Seconds 3
try { Set-AraViewWindowSize -Width $Width -Height $Height -WaitMs 600 | Out-Null } catch { Write-Host "resize 실패: $_" }
try { Enable-AraViewWindow | Out-Null } catch { Write-Host "activate 실패: $_" }
Start-Sleep -Seconds 2

$recorder = $null
$recording = Join-Path $OutDir 'araview-demo.mp4'
if (-not $NoRecord -and (Get-Command ffmpeg -ErrorAction SilentlyContinue)) {
  # 창 영역만 녹화한다(뒤의 콘솔 창과 바탕 화면은 빼고). libx264는 짝수 크기가 필요하다.
  $grab = @()
  try {
    $win = Get-AraViewTarget
    $left = [math]::Max(0, [int]$win.Left)
    $top = [math]::Max(0, [int]$win.Top)
    $w = [int]$win.Width - ([int]$win.Width % 2)
    $h = [int]$win.Height - ([int]$win.Height % 2)
    if ($w -gt 0 -and $h -gt 0) { $grab = @('-offset_x', "$left", '-offset_y', "$top", '-video_size', "${w}x$h") }
  } catch { Write-Host "창 영역을 읽지 못해 화면 전체를 녹화합니다: $_" }
  $info = [System.Diagnostics.ProcessStartInfo]::new('ffmpeg')
  foreach ($a in @('-hide_banner', '-loglevel', 'warning', '-y', '-f', 'gdigrab', '-framerate', '12', '-draw_mouse', '0') +
    $grab + @('-i', 'desktop', '-t', '240', '-vf', 'scale=trunc(iw/2)*2:trunc(ih/2)*2', '-c:v', 'libx264',
      '-preset', 'veryfast', '-crf', '28', '-pix_fmt', 'yuv420p', '-movflags', '+faststart', $recording)) {
    $info.ArgumentList.Add($a)
  }
  $info.RedirectStandardInput = $true
  $info.UseShellExecute = $false
  $recorder = [System.Diagnostics.Process]::Start($info)
  Start-Sleep -Seconds 2
  Write-Host "recording -> $recording"
}

try {
  Close-Overlays

  Invoke-Scene '01-image' '이미지 보기(sample.jpg), 아래 독' {
    Open-AraViewPath -Path (Sample 'sample.jpg') -WaitMs 800 | Out-Null
    Wait-AraView -StableMs 500 -TimeoutMs 8000 | Out-Null
  }

  Invoke-Scene '02-dock-video-badge' '독에 동영상 썸네일과 ▶ 배지(sample.mp4 근처)' {
    Open-AraViewPath -Path (Sample 'sample.mrw') -WaitMs 800 | Out-Null
    Wait-AraView -StableMs 500 -TimeoutMs 8000 | Out-Null
  }

  Invoke-Scene '03-info-panel' '정보 패널(exif-sample.jpg)' {
    Open-AraViewPath -Path (Sample 'exif-sample.jpg') -WaitMs 800 | Out-Null
    Send-AraViewAction -Id toggleExif -WaitMs 600 | Out-Null
  }
  Close-Overlays

  Invoke-Scene '04-context-menu' '이미지 우클릭 메뉴' {
    $s = Get-AraViewState
    Send-AraViewMouse -Kind click -Button right -X ($s.window.width / 2) -Y ($s.window.height / 2) -Logical -WaitMs 500 | Out-Null
  }
  Send-AraViewKey -Spec escape -WaitMs 300 | Out-Null
  Close-Overlays

  Invoke-Scene '05-dock-hidden' 'D 키로 독 완전 숨김' {
    Send-AraViewKey -Spec d -WaitMs 600 | Out-Null
  }
  Invoke-Scene '06-dock-shown-again' 'D 키를 한 번 더 눌러 독 다시 표시' {
    Send-AraViewKey -Spec d -WaitMs 600 | Out-Null
  }

  Invoke-Scene '07-grid' '그리드(동영상 ▶ 배지 포함)' {
    Send-AraViewAction -Id toggleGrid -WaitMs 800 | Out-Null
    Wait-AraView -StableMs 500 -TimeoutMs 8000 | Out-Null
  }
  Close-Overlays

  Invoke-Scene '08-video-playing' '동영상 재생 중(sample.mp4)과 재생 패널' {
    if (-not (Open-Video 'sample.mp4')) { throw 'sample.mp4가 준비되지 않았습니다' }
    Set-Playing $true
    Start-Sleep -Seconds 3
    Show-Chrome
  }

  Invoke-Scene '09-video-subtitle' '멈춘 동영상과 SRT 자막(약 6초 지점)' {
    Set-Playing $false
    Reset-VideoStart
    Send-AraViewAction -Id videoSeekForward -WaitMs 300 | Out-Null
    for ($i = 0; $i -lt 24; $i++) { Send-AraViewAction -Id gifNextFrame -WaitMs 30 | Out-Null }
    if ($null -eq (Get-Video).subtitle) { Send-AraViewAction -Id videoToggleSubtitles -WaitMs 300 | Out-Null }
    Show-Chrome
  }

  Invoke-Scene '10-video-info-panel' '동영상 정보 패널' {
    Send-AraViewAction -Id toggleExif -WaitMs 600 | Out-Null
  }
  Close-Overlays

  Invoke-Scene '11-video-context-menu' '동영상 우클릭 메뉴' {
    $s = Get-AraViewState
    Send-AraViewMouse -Kind click -Button right -X ($s.window.width / 2) -Y ($s.window.height / 2) -Logical -WaitMs 500 | Out-Null
  }
  Send-AraViewKey -Spec escape -WaitMs 300 | Out-Null
  Close-Overlays

  Invoke-Scene '12-video-two-page' '양쪽 보기에서 동영상 재생 안내' {
    Send-AraViewAction -Id viewLtr -WaitMs 800 | Out-Null
  }
  Invoke-Scene '13-video-webtoon' '웹툰 보기에서 동영상 재생 안내' {
    Send-AraViewAction -Id viewWebtoon -WaitMs 800 | Out-Null
  }
  Send-AraViewAction -Id viewSingle -WaitMs 600 | Out-Null

  Invoke-Scene '14-mkv-embedded-subtitle' 'MKV 내장 자막(sample-subs.mkv, 약 1초 지점)' {
    if (-not (Open-Video 'sample-subs.mkv')) { throw 'sample-subs.mkv가 준비되지 않았습니다' }
    Set-Playing $false
    Reset-VideoStart
    if ($null -eq (Get-Video).subtitle) { Send-AraViewAction -Id videoToggleSubtitles -WaitMs 300 | Out-Null }
    for ($i = 0; $i -lt 24; $i++) { Send-AraViewAction -Id gifNextFrame -WaitMs 30 | Out-Null }
    Show-Chrome
  }

  Invoke-Scene '15-video-portrait' '세로 동영상 회전(sample-portrait.mp4)' {
    if (-not (Open-Video 'sample-portrait.mp4')) { throw 'sample-portrait.mp4가 준비되지 않았습니다' }
    Set-Playing $false
    Show-Chrome
  }

  Invoke-Scene '16-video-playing-again' '다시 재생(sample.mp4, 이어보기)' {
    if (-not (Open-Video 'sample.mp4')) { throw 'sample.mp4가 준비되지 않았습니다' }
    Set-Playing $true
    Start-Sleep -Seconds 4
  }
  Set-Playing $false
} finally {
  if ($null -ne $recorder) {
    try {
      $recorder.StandardInput.Write('q')
      $recorder.StandardInput.Close()
      if (-not $recorder.WaitForExit(30000)) { $recorder.Kill() }
    } catch { Write-Host "녹화 종료 실패: $_" }
  }
  $scenes | ConvertTo-Json -Depth 8 | Set-Content -Path (Join-Path $OutDir 'manifest.json') -Encoding utf8
}

foreach ($scene in $scenes) {
  $mark = if ($scene.ok) { 'OK  ' } else { 'FAIL' }
  Write-Host ("[{0}] {1} - {2} {3}" -f $mark, $scene.name, $scene.note, $scene.error)
}
