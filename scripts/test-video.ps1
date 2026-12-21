#requires -Version 7
<#
.SYNOPSIS
  개발 뷰어에서 동영상 재생(SPEC §7.6)을 제어 통로로 점검한다.
.DESCRIPTION
  samples/의 두 샘플을 열어 단계마다 PASS/FAIL을 찍는다.
  - sample.mp4: 가로 320x180, 30초, 24fps, 소리 트랙 2개(440Hz kor, 880Hz eng),
    같은 이름의 자막 sample.srt(UTF-8)와 sample.ko.smi(CP949).
  - sample-portrait.mp4: 휴대폰처럼 가로로 눕혀 저장하고 회전 행렬을 붙인 5초 세로 영상.
    바르게 서면 위쪽 1/4이 노란 TOP 띠다.
  재생, 일시정지, 프레임 이동, 탐색, 속도, 음량, 음소거, 반복, 소리 트랙 수, 자막 찾기·켜고 끄기·싱크,
  회전, 이어보기를 확인한다. 사용자 입력 장치는 건드리지 않는다. 바꾼 음량·음소거·반복은 되돌리고,
  샘플의 이어보기 기록은 지운다. 끝나면 처음 열려 있던 파일과 보기 모드로 돌아간다.

  회전 방향과 자막 글자, 소리는 제어 통로로 읽을 수 없다. -OutDir에 캡처를 남기니 눈으로 본다.
  -Path로 4K 영상 같은 자기 파일을 더 주면 -PlaySeconds 동안 재생하며 출력 프레임 크기와
  GPUI 프레임 간격을 잰다(참고값). 그 파일의 이어보기 기록은 바뀔 수 있다.

  다이얼로그와 그리드를 닫은 개발 빌드가 실행 중이어야 한다(scripts/araview-drive.ps1 launch).
.EXAMPLE
  pwsh scripts/test-video.ps1
.EXAMPLE
  pwsh scripts/test-video.ps1 -Path D:\clips\4k-60fps.mp4 -PlaySeconds 10
#>
[CmdletBinding()]
param(
  [string[]]$Path = @(),
  [string]$OutDir = (Join-Path ([System.IO.Path]::GetTempPath()) 'araview-video-check'),
  [ValidateRange(1, 120)][int]$PlaySeconds = 5
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (-not $IsWindows) { throw '이 점검은 Windows 개발 빌드가 필요합니다.' }
Import-Module (Join-Path $PSScriptRoot 'AraViewControl.psm1') -Force

$samples = Join-Path (Split-Path $PSScriptRoot -Parent) 'samples'
$landscape = (Resolve-Path -LiteralPath (Join-Path $samples 'sample.mp4')).Path
$portrait = (Resolve-Path -LiteralPath (Join-Path $samples 'sample-portrait.mp4')).Path
$extra = @($Path | ForEach-Object { (Resolve-Path -LiteralPath $_).Path })
$null = [System.IO.Directory]::CreateDirectory($OutDir)
$failures = [System.Collections.Generic.List[string]]::new()
$shots = [System.Collections.Generic.List[string]]::new()

# ----- 도우미 -----

function Write-Step([string]$Name, [bool]$Passed, [string]$Detail = '') {
  if (-not $Passed) { $failures.Add($Name) }
  $mark = if ($Passed) { 'PASS' } else { 'FAIL' }
  $suffix = if ($Detail) { " - $Detail" } else { '' }
  Write-Output "$mark $Name$suffix"
}

function Write-Note([string]$Name, [string]$Detail) {
  Write-Output "INFO $Name - $Detail"
}

function Get-Field($Object, [string]$Name) {
  if ($null -eq $Object) { return $null }
  $property = $Object.PSObject.Properties[$Name]
  if ($null -eq $property) { return $null }
  return $property.Value
}

function Get-Video($State) {
  return Get-Field $State 'video'
}

function Format-Video($Video) {
  if ($null -eq $Video) { return 'video=null' }
  return ($Video | ConvertTo-Json -Compress -Depth 5)
}

# 조건이 맞을 때까지 상태를 다시 읽는다. 시간이 다 되면 마지막 상태를 돌려준다.
function Wait-State([scriptblock]$Condition, [int]$TimeoutMs = 5000) {
  $deadline = [datetime]::UtcNow.AddMilliseconds($TimeoutMs)
  while ($true) {
    $state = Get-AraViewState
    if (& $Condition $state) { return $state }
    if ([datetime]::UtcNow -gt $deadline) { return $state }
    Start-Sleep -Milliseconds 100
  }
}

# 새 파일 정보가 들어온 직후에는 이전 세션이 잠깐 남아 있을 수 있다. 길이를 알면 그것까지 맞춰 본다.
function Test-ReadyFor($State, [string]$File, [double]$Duration = 0) {
  $video = Get-Video $State
  if ($State.path -ne $File -or $null -eq $video) { return $false }
  if ($null -ne (Get-Field $video 'error')) { return $true }
  if (-not (Get-Field $video 'ready')) { return $false }
  return $Duration -le 0 -or [math]::Abs($video.duration - $Duration) -lt 0.5
}

# 파일을 열고 세션이 준비될 때까지 기다린다. 이어보기 이동과 미룬 자동 재생이 끝나도록 조금 더 기다린다.
function Open-Video([string]$File, [double]$Duration = 0) {
  $null = Open-AraViewPath -Path $File -WaitMs 300
  $null = Wait-State { param($s) Test-ReadyFor $s $File $Duration } 15000
  Start-Sleep -Milliseconds 800
  return Wait-State { param($s) Test-ReadyFor $s $File $Duration } 5000
}

function Invoke-VideoAction([string]$Id, [int]$WaitMs = 150) {
  return Send-AraViewAction -Id $Id -WaitMs $WaitMs
}

function Set-Playing([bool]$Playing) {
  $video = Get-Video (Get-AraViewState)
  if ($null -eq $video) { return }
  if ([bool]$video.playing -ne $Playing) { $null = Invoke-VideoAction 'toggleGifPlayback' }
  $null = Wait-State { param($s) [bool](Get-Video $s).playing -eq $Playing } 3000
}

# 5초 단위 뒤로 가기를 되풀이해 처음으로 간다.
function Reset-ToStart([int]$MaxSteps = 8) {
  for ($i = 0; $i -lt $MaxSteps; $i++) {
    $video = Get-Video (Get-AraViewState)
    if ($null -eq $video -or $video.position -lt 0.05) { break }
    $null = Invoke-VideoAction 'videoSeekBack' 200
  }
  return Wait-State { param($s) (Get-Video $s).position -lt 0.2 } 3000
}

function Save-Shot([string]$Name) {
  $file = Join-Path $OutDir $Name
  $shot = Get-AraViewShot -Out $file
  if ($shot.Blank) {
    Write-Note "capture $Name" '화면이 잠겨 있거나 창이 화면에 없어 검게 찍혔습니다'
  } else {
    $shots.Add($file)
  }
}

# ----- 시작 상태 -----

$initial = Get-AraViewState
if ($initial.dialogOpen -or $initial.gridOpen) {
  throw '다이얼로그와 그리드를 닫은 개발 뷰어가 필요합니다.'
}
$modeActions = @{ single = 'viewSingle'; ltr = 'viewLtr'; rtl = 'viewRtl'; webtoon = 'viewWebtoon' }
$initialPath = Get-Field $initial 'path'
$initialMode = $initial.viewMode
if ($initialMode -ne 'single') { $null = Send-AraViewAction -Id 'viewSingle' -WaitMs 300 }

try {
  # ----- 가로 샘플 열기 -----
  $state = Open-Video $landscape 30
  $video = Get-Video $state
  $opened = (Test-ReadyFor $state $landscape 30) -and $null -eq (Get-Field $video 'error')
  Write-Step 'open sample.mp4' $opened (Format-Video $video)
  if (-not $opened) { throw '가로 샘플을 열지 못해 나머지 단계를 건너뜁니다.' }

  # 이전 실행이 남긴 이어보기 기록이 있으면 처음으로 돌린다.
  Set-Playing $false
  $state = Reset-ToStart
  $video = Get-Video $state

  Write-Step 'duration 30s' ([math]::Abs($video.duration - 30) -lt 0.5) "duration=$($video.duration)"
  $size = Get-Field $state 'imageSize'
  Write-Step 'poster size 320x180' ($size.width -eq 320 -and $size.height -eq 180) "imageSize=$($size.width)x$($size.height)"

  $state = Wait-State { param($s) $null -ne (Get-Video $s).frame } 3000
  $frame = (Get-Video $state).frame
  $frameOk = $null -ne $frame -and $frame.height -gt 0 -and
    [math]::Abs($frame.width / $frame.height - 16 / 9) -lt 0.05
  $frameText = if ($null -ne $frame) { "$($frame.width)x$($frame.height)" } else { 'null' }
  Write-Step 'playback frame 16:9' $frameOk "frame=$frameText"

  # ----- 소리 트랙과 자막 -----
  $video = Get-Video (Get-AraViewState)
  Write-Step 'audio tracks 2' ($video.hasAudio -and $video.audioTracks -eq 2) "hasAudio=$($video.hasAudio) audioTracks=$($video.audioTracks)"
  Write-Step 'subtitle files 2 (srt, ko.smi)' ($video.subtitleTracks -eq 2) "subtitleTracks=$($video.subtitleTracks)"

  $subtitle = Get-Field $video 'subtitle'
  if ($null -eq $subtitle) {
    Write-Note 'subtitle auto' '설정의 자막 자동 켜기(videoSubtitles)가 꺼져 있어 자동 선택은 확인하지 않았습니다'
  } else {
    $leaf = Split-Path -Leaf $subtitle
    Write-Step 'subtitle auto picks sample.srt' ($leaf -eq 'sample.srt') "subtitle=$leaf"
  }

  $null = Invoke-VideoAction 'videoToggleSubtitles'
  $toggled = Get-Field (Get-Video (Get-AraViewState)) 'subtitle'
  $null = Invoke-VideoAction 'videoToggleSubtitles'
  $restored = Get-Field (Get-Video (Get-AraViewState)) 'subtitle'
  Write-Step 'subtitle toggle' ((($null -eq $toggled) -ne ($null -eq $subtitle)) -and "$restored" -eq "$subtitle") "before=$subtitle toggled=$toggled after=$restored"

  $offset = (Get-Video (Get-AraViewState)).subtitleOffsetMs
  $null = Invoke-VideoAction 'videoSubtitleDelayPlus'
  $later = (Get-Video (Get-AraViewState)).subtitleOffsetMs
  $null = Invoke-VideoAction 'videoSubtitleDelayMinus'
  $back = (Get-Video (Get-AraViewState)).subtitleOffsetMs
  Write-Step 'subtitle sync 0.1s' ([math]::Abs($later - $offset) -eq 100 -and $back -eq $offset) "offset $offset -> $later -> $back ms"

  # ----- 재생과 일시정지 -----
  $start = (Get-Video (Get-AraViewState)).position
  Set-Playing $true
  Start-Sleep -Milliseconds 1500
  $video = Get-Video (Get-AraViewState)
  Write-Step 'play advances' ($video.playing -and ($video.position - $start) -ge 1.0) "position $start -> $($video.position)"
  # 첫 자막(0~4초)이 보이는 동안 찍는다.
  Save-Shot 'landscape-subtitle.png'
  Set-Playing $false
  $paused = Get-Video (Get-AraViewState)
  Start-Sleep -Milliseconds 500
  $still = Get-Video (Get-AraViewState)
  Write-Step 'pause holds' ((-not $still.playing) -and [math]::Abs($still.position - $paused.position) -lt 0.05) "position $($paused.position) -> $($still.position)"

  # ----- 프레임 이동 (24fps, 한 프레임 약 0.042초) -----
  $before = $still.position
  $null = Invoke-VideoAction 'gifNextFrame'
  $state = Wait-State { param($s) (Get-Video $s).position -gt $before + 0.01 } 2000
  $next = (Get-Video $state).position
  $delta = $next - $before
  Write-Step 'next frame' ($delta -gt 0.02 -and $delta -lt 0.09) "position $before -> $next"
  $null = Invoke-VideoAction 'gifPrevFrame'
  $state = Wait-State { param($s) (Get-Video $s).position -lt $next - 0.01 } 2000
  $prev = (Get-Video $state).position
  Write-Step 'previous frame' ([math]::Abs($prev - $before) -lt 0.03) "position $next -> $prev (expected $before)"

  # ----- 탐색 -----
  $before = (Get-Video (Get-AraViewState)).position
  $null = Invoke-VideoAction 'videoSeekForward'
  $state = Wait-State { param($s) (Get-Video $s).position -gt $before + 4 } 2000
  $forward = (Get-Video $state).position
  Write-Step 'seek forward 5s' ([math]::Abs($forward - $before - 5) -lt 0.3) "position $before -> $forward"
  $null = Invoke-VideoAction 'videoSeekBack'
  $state = Wait-State { param($s) (Get-Video $s).position -lt $forward - 4 } 2000
  $backward = (Get-Video $state).position
  Write-Step 'seek back 5s' ([math]::Abs($backward - $before) -lt 0.3) "position $forward -> $backward"

  # ----- 속도 -----
  $null = Invoke-VideoAction 'videoSpeedUp'
  $faster = (Get-Video (Get-AraViewState)).rate
  $null = Invoke-VideoAction 'videoSpeedReset'
  $reset = (Get-Video (Get-AraViewState)).rate
  Write-Step 'speed up and reset' ($faster -gt 1 -and $reset -eq 1) "rate $faster -> $reset"

  # ----- 음량·음소거·반복 (설정에 남으므로 되돌린다) -----
  $volume = (Get-Video (Get-AraViewState)).volume
  $down = $volume -ge 0.05
  $null = Invoke-VideoAction $(if ($down) { 'videoVolumeDown' } else { 'videoVolumeUp' })
  $changed = (Get-Video (Get-AraViewState)).volume
  $null = Invoke-VideoAction $(if ($down) { 'videoVolumeUp' } else { 'videoVolumeDown' })
  $volumeBack = (Get-Video (Get-AraViewState)).volume
  Write-Step 'volume 5% step' ([math]::Abs([math]::Abs($changed - $volume) - 0.05) -lt 0.011 -and [math]::Abs($volumeBack - $volume) -lt 0.001) "volume $volume -> $changed -> $volumeBack"

  $muted = [bool](Get-Video (Get-AraViewState)).muted
  $null = Invoke-VideoAction 'videoToggleMute'
  $flipped = [bool](Get-Video (Get-AraViewState)).muted
  $null = Invoke-VideoAction 'videoToggleMute'
  $mutedBack = [bool](Get-Video (Get-AraViewState)).muted
  Write-Step 'mute toggle' ($flipped -ne $muted -and $mutedBack -eq $muted) "muted $muted -> $flipped -> $mutedBack"

  $looping = [bool](Get-Video (Get-AraViewState)).loop
  $null = Invoke-VideoAction 'videoToggleLoop'
  $flipped = [bool](Get-Video (Get-AraViewState)).loop
  $null = Invoke-VideoAction 'videoToggleLoop'
  $loopBack = [bool](Get-Video (Get-AraViewState)).loop
  Write-Step 'loop toggle' ($flipped -ne $looping -and $loopBack -eq $looping) "loop $looping -> $flipped -> $loopBack"

  # ----- 이어보기: 15초 근처에서 세로 샘플로 넘어갔다가 돌아온다 -----
  $state = Reset-ToStart
  for ($i = 0; $i -lt 3; $i++) { $null = Invoke-VideoAction 'videoSeekForward' 250 }
  $state = Wait-State { param($s) (Get-Video $s).position -gt 14 } 3000
  $saved = (Get-Video $state).position

  # ----- 세로 샘플 -----
  $state = Open-Video $portrait 5
  $video = Get-Video $state
  $opened = (Test-ReadyFor $state $portrait 5) -and $null -eq (Get-Field $video 'error')
  Write-Step 'open sample-portrait.mp4' $opened (Format-Video $video)
  if ($opened) {
    Set-Playing $false
    $size = Get-Field $state 'imageSize'
    Write-Step 'portrait poster 180x320' ($size.width -eq 180 -and $size.height -eq 320) "imageSize=$($size.width)x$($size.height)"
    $state = Wait-State { param($s) $null -ne (Get-Video $s).frame } 3000
    $frame = (Get-Video $state).frame
    $frameOk = $null -ne $frame -and $frame.height -gt $frame.width
    $frameText = if ($null -ne $frame) { "$($frame.width)x$($frame.height)" } else { 'null' }
    Write-Step 'portrait playback frame is tall' $frameOk "frame=$frameText"
    Start-Sleep -Milliseconds 300
    Save-Shot 'portrait.png'
  }

  $null = Open-Video $landscape 30
  $state = Wait-State { param($s) (Get-Video $s).position -ge $saved - 1 } 4000
  $resumed = (Get-Video $state).position
  $resumeOk = $resumed -ge $saved - 1 -and $resumed -le $saved + 3
  $hint = if ($resumeOk) { '' } else { ' (설정 > 보기 > 동영상의 이어보기가 꺼져 있으면 실패합니다)' }
  Write-Step 'resume position' $resumeOk "saved=$saved reopened=$resumed$hint"

  # 처음 10초 안에서 세션을 닫으면 기록이 지워진다(SPEC §7.6).
  Set-Playing $false
  $null = Reset-ToStart
  $null = Open-Video $portrait 5
  $null = Open-Video $landscape 30
  Set-Playing $false
  $cleared = (Get-Video (Get-AraViewState)).position
  Write-Step 'resume record cleared' ($cleared -lt 2) "reopened at $cleared"

  # ----- 자기 파일 (참고값) -----
  foreach ($file in $extra) {
    $name = Split-Path -Leaf $file
    $state = Open-Video $file
    $video = Get-Video $state
    if (-not (Test-ReadyFor $state $file) -or $null -ne (Get-Field $video 'error')) {
      Write-Step "open $name" $false (Format-Video $video)
      continue
    }
    $start = $video.position
    $null = Invoke-AraViewRequest -Request @{ cmd = 'resetFrames' }
    Set-Playing $true
    Start-Sleep -Seconds $PlaySeconds
    $state = Get-AraViewState
    $video = Get-Video $state
    $stats = $state.frameStats
    Set-Playing $false
    $advanced = $video.position - $start
    $frameText = if ($null -ne $video.frame) { "$($video.frame.width)x$($video.frame.height)" } else { 'null' }
    $size = Get-Field $state 'imageSize'
    Write-Step "play $name" ($advanced -ge $PlaySeconds * 0.5) "advanced ${advanced}s in ${PlaySeconds}s"
    Write-Note "frames $name" ("source={0}x{1} output={2} intervals={3} avg={4:N1}ms max={5:N1}ms" -f $size.width, $size.height, $frameText, $stats.intervals, $stats.avgMs, $stats.maxMs)
  }
} finally {
  Set-Playing $false
  if ($initialPath) {
    try { $null = Open-AraViewPath -Path $initialPath -WaitMs 300 } catch { Write-Note 'restore' "처음 파일을 다시 열지 못했습니다: $initialPath" }
  }
  if ($initialMode -ne 'single' -and $modeActions.ContainsKey($initialMode)) {
    $null = Send-AraViewAction -Id $modeActions[$initialMode] -WaitMs 300
  }
}

Write-Output ''
if ($shots.Count -gt 0) {
  Write-Output '눈으로 확인할 캡처:'
  foreach ($file in $shots) {
    $leaf = Split-Path -Leaf $file
    $what = switch ($leaf) {
      'portrait.png' { '노란 TOP 띠가 위에 있고 글자가 바로 서 있어야 합니다' }
      'landscape-subtitle.png' { '화면 아래 가운데에 "SRT 자막 1번" 글자가 깨지지 않고 보여야 합니다' }
      default { '' }
    }
    Write-Output "  $file - $what"
  }
}
Write-Output '소리는 직접 들어 봅니다: 자막 메뉴의 소리 트랙에서 440 Hz(kor)와 880 Hz(eng)를 바꿔 높낮이가 바뀌는지 봅니다.'

if ($failures.Count -gt 0) {
  Write-Output "FAIL $($failures.Count)개: $($failures -join ', ')"
  exit 1
}
Write-Output '모든 단계 PASS'
