#!/usr/bin/env node
// 개발 뷰어에서 동영상 재생(SPEC §7.6)을 제어 통로로 점검한다. PowerShell 없이 Node만 쓴다.
//
// samples/의 두 샘플을 열어 단계마다 PASS/FAIL을 찍는다.
// - sample.mp4: 가로 320x180, 30초, 24fps, 소리 트랙 2개(440Hz kor, 880Hz eng),
//   같은 이름의 자막 sample.srt(UTF-8)와 sample.ko.smi(CP949).
// - sample-portrait.mp4: 휴대폰처럼 가로로 눕혀 저장하고 회전 행렬을 붙인 5초 세로 영상.
//   바르게 서면 위쪽 1/4이 노란 TOP 띠다.
// - sample-subs.mkv: sample.mp4 앞 6초에 영상 안 자막 트랙 둘(SRT kor "한국어", ASS eng)을 넣은 MKV.
// 재생, 일시정지, 프레임 이동, 탐색, 속도, 음량, 음소거, 반복, 소리 트랙 수, 자막 찾기·켜고 끄기·싱크,
// 회전, 이어보기, 영상 안 자막을 확인한다. 실제 마우스·키보드는 건드리지 않는다. 바꾼 음량·음소거·반복은 되돌리고,
// 샘플의 이어보기 기록은 지운다. 끝나면 처음 열려 있던 파일과 보기 모드로 돌아간다.
//
// 회전 방향, 자막 글자, 소리는 state로 읽을 수 없다. --look을 주면 그 화면에서 멈추고 물어
// 답을 PASS/FAIL로 남긴다. --path로 4K 영상 같은 자기 파일을 더 주면 몇 초 재생하며 엔진이 넘긴
// 프레임 수를 영상의 초당 프레임 수와 견줘 끊김을 판정하고(90% 이상 PASS), 출력 프레임 크기,
// 엔진 프레임 간격·CPU 복사 시간, GPUI 프레임 간격을 참고값으로 남긴다. 그 파일의 이어보기 기록은
// 바뀔 수 있다.
//
// 사용법(Windows, 개발 빌드 실행 중이거나 --launch):
//   node scripts/test-video.mjs [--launch] [--look] [--path <파일>]... [--play-seconds <초>]
//   npm run check:video -- --look

import { spawn } from "node:child_process"
import { existsSync } from "node:fs"
import net from "node:net"
import path from "node:path"
import { createInterface } from "node:readline/promises"
import { fileURLToPath } from "node:url"

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..")
export const DEFAULT_PIPE = String.raw`\\.\pipe\com.araview.viewer.dev-control`
export const SAMPLES = {
  landscape: path.join(ROOT, "samples", "sample.mp4"),
  portrait: path.join(ROOT, "samples", "sample-portrait.mp4"),
  embedded: path.join(ROOT, "samples", "sample-subs.mkv"),
}
/** 끊김 판정: 엔진이 넘긴 프레임이 영상 프레임 수의 이 비율 이상이어야 한다. */
export const DELIVERY_RATIO = 0.9
const MODE_ACTIONS = { single: "viewSingle", ltr: "viewLtr", rtl: "viewRtl", webtoon: "viewWebtoon" }

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms))

// 앱이 돌려주는 경로와 우리가 넘긴 경로를 같은 꼴로 맞춘다(구분자, 대소문자, \\?\ 접두사).
export function samePath(a, b) {
  if (typeof a !== "string" || typeof b !== "string") return false
  const norm = (p) =>
    p
      .replace(/^\\\\\?\\/, "")
      .replaceAll("/", "\\")
      .toLowerCase()
  return norm(a) === norm(b)
}

// ----- 제어 통로 -----

// 연결 하나에 JSON 한 줄을 보내고 한 줄을 받는다(docs/playbooks.md "Runtime check").
export function createClient(pipePath = DEFAULT_PIPE, timeoutMs = 15000) {
  function request(body) {
    return new Promise((resolve, reject) => {
      const socket = net.connect(pipePath)
      let buffer = ""
      let settled = false
      const settle = (fn, value) => {
        if (settled) return
        settled = true
        clearTimeout(timer)
        socket.destroy()
        fn(value)
      }
      const timer = setTimeout(
        () => settle(reject, new Error(`제어 통로 응답이 ${timeoutMs}ms 안에 오지 않았습니다(${body.cmd}).`)),
        timeoutMs,
      )
      socket.setEncoding("utf8")
      socket.on("connect", () => socket.write(`${JSON.stringify(body)}\n`))
      socket.on("data", (chunk) => {
        buffer += chunk
        const end = buffer.indexOf("\n")
        if (end >= 0) parse(buffer.slice(0, end))
      })
      socket.on("end", () => parse(buffer))
      socket.on("error", (error) =>
        settle(
          reject,
          new Error(
            `제어 통로에 연결하지 못했습니다(${pipePath}): ${error.message}. 개발 빌드가 실행 중인지 확인하세요(--launch).`,
          ),
        ),
      )
      function parse(line) {
        if (!line.trim()) return settle(reject, new Error("제어 통로가 빈 응답을 돌려주었습니다."))
        try {
          const reply = JSON.parse(line)
          if (!reply.ok) return settle(reject, new Error(`${body.cmd} 실패: ${reply.error}`))
          settle(resolve, reply)
        } catch (error) {
          settle(reject, error)
        }
      }
    })
  }
  return {
    request,
    state: async () => (await request({ cmd: "state" })).state,
    action: async (id, waitMs = 150) => (await request({ cmd: "action", id, waitMs })).state,
    open: async (file, waitMs = 300) => (await request({ cmd: "open", path: file, waitMs })).state,
    resetFrames: async () => (await request({ cmd: "resetFrames" })).state,
  }
}

// 개발 빌드를 띄우고 제어 통로가 열릴 때까지 기다린다.
export async function launch(client, exe = path.join(ROOT, "target", "debug", "araview.exe")) {
  try {
    await client.state()
    return false
  } catch {
    // 아직 안 떠 있다.
  }
  if (!existsSync(exe)) {
    throw new Error(`개발 빌드가 없습니다: ${exe}. 먼저 \`cargo build -p araview\`를 실행하세요.`)
  }
  spawn(exe, [], { detached: true, stdio: "ignore" }).unref()
  const deadline = Date.now() + 30000
  while (Date.now() < deadline) {
    await sleep(250)
    try {
      await client.state()
      return true
    } catch {
      // 계속 기다린다.
    }
  }
  throw new Error("개발 빌드를 띄웠지만 제어 통로가 열리지 않았습니다. 빌드가 최신인지 확인하세요.")
}

// ----- 점검 -----

/**
 * @param {ReturnType<typeof createClient>} client
 * @param {object} options
 * @param {string[]} [options.paths] 더 재생해 볼 자기 파일
 * @param {number} [options.playSeconds] 자기 파일 재생 시간
 * @param {(question: string) => Promise<boolean>} [options.ask] 눈·귀로 볼 단계를 묻는다. 없으면 SKIP
 * @param {(line: string) => void} [options.log]
 * @param {number} [options.timeScale] 기다림 배율(테스트용)
 * @param {{landscape: string, portrait: string, embedded: string}} [options.samples]
 */
export async function runVideoCheck(client, options = {}) {
  const {
    paths = [],
    playSeconds = 5,
    ask = null,
    log = (line) => console.log(line),
    timeScale = 1,
    samples = SAMPLES,
  } = options
  const t = (ms) => Math.max(1, Math.round(ms * timeScale))
  const steps = []

  // 상세에 찍는 소수는 셋째 자리까지만 보인다.
  const tidy = (text) => String(text).replace(/(\d+\.\d{3})\d+/g, "$1")
  const step = (name, passed, raw = "") => {
    const detail = tidy(raw)
    steps.push({ name, status: passed ? "PASS" : "FAIL", detail })
    log(`${passed ? "PASS" : "FAIL"} ${name}${detail ? ` - ${detail}` : ""}`)
  }
  const note = (name, detail) => {
    steps.push({ name, status: "INFO", detail })
    log(`INFO ${name} - ${detail}`)
  }
  const look = async (name, question) => {
    if (!ask) {
      steps.push({ name, status: "SKIP", detail: question })
      log(`SKIP ${name} - ${question} (--look로 확인)`)
      return
    }
    step(name, await ask(question), question)
  }

  const video = (state) => state?.video ?? null
  const fmt = (v) => (v ? JSON.stringify(v) : "video=null")
  const size = (s) => (s ? `${s.width}x${s.height}` : "null")

  async function waitState(condition, timeoutMs = 5000) {
    const deadline = Date.now() + Math.max(t(timeoutMs), 200)
    for (;;) {
      const state = await client.state()
      if (condition(state)) return state
      if (Date.now() > deadline) return state
      await sleep(t(100))
    }
  }

  // 새 파일 정보가 들어온 직후에는 이전 세션이 잠깐 남아 있을 수 있다. 길이를 알면 그것까지 맞춰 본다.
  function readyFor(state, file, duration = 0) {
    const v = video(state)
    if (!samePath(state?.path, file) || !v) return false
    if (v.error != null) return true
    if (!v.ready) return false
    return duration <= 0 || Math.abs(v.duration - duration) < 0.5
  }

  // 파일을 열고 세션이 준비될 때까지 기다린다. 이어보기 이동과 미룬 자동 재생이 끝나도록 조금 더 기다린다.
  async function openVideo(file, duration = 0) {
    await client.open(file)
    await waitState((s) => readyFor(s, file, duration), 15000)
    await sleep(t(800))
    return waitState((s) => readyFor(s, file, duration), 5000)
  }

  async function current() {
    return video(await client.state())
  }

  async function setPlaying(playing) {
    const v = await current()
    if (!v) return
    if (Boolean(v.playing) !== playing) await client.action("toggleGifPlayback")
    await waitState((s) => Boolean(video(s)?.playing) === playing, 3000)
  }

  // 5초 단위 뒤로 가기를 되풀이해 처음으로 간다.
  async function resetToStart(maxSteps = 8) {
    for (let i = 0; i < maxSteps; i++) {
      const v = await current()
      if (!v || v.position < 0.05) break
      await client.action("videoSeekBack", 200)
    }
    return waitState((s) => video(s)?.position < 0.2, 3000)
  }

  async function toggleTwice(actionId, field) {
    const before = (await current())[field]
    await client.action(actionId)
    const flipped = (await current())[field]
    await client.action(actionId)
    const after = (await current())[field]
    return { before, flipped, after }
  }

  // ----- 시작 상태 -----
  const initial = await client.state()
  if (initial.dialogOpen || initial.gridOpen) {
    throw new Error("다이얼로그와 그리드를 닫은 개발 뷰어가 필요합니다.")
  }
  const initialPath = initial.path ?? null
  const initialMode = initial.viewMode
  if (initialMode !== "single") await client.action("viewSingle", 300)

  try {
    // ----- 가로 샘플 열기 -----
    let state = await openVideo(samples.landscape, 30)
    let v = video(state)
    const opened = readyFor(state, samples.landscape, 30) && v.error == null
    step("open sample.mp4", opened, fmt(v))
    if (!opened) throw new Error("가로 샘플을 열지 못해 나머지 단계를 건너뜁니다.")

    // 이전 실행이 남긴 이어보기 기록이 있으면 처음으로 돌린다.
    await setPlaying(false)
    state = await resetToStart()
    v = video(state)
    step("duration 30s", Math.abs(v.duration - 30) < 0.5, `duration=${v.duration}`)
    const poster = state.imageSize
    step("poster size 320x180", poster?.width === 320 && poster?.height === 180, `imageSize=${size(poster)}`)

    state = await waitState((s) => video(s)?.frame != null, 3000)
    let frame = video(state).frame
    step(
      "playback frame 16:9",
      frame != null && frame.height > 0 && Math.abs(frame.width / frame.height - 16 / 9) < 0.05,
      `frame=${size(frame)}`,
    )

    // ----- 소리 트랙과 자막 -----
    v = await current()
    step("audio tracks 2", v.hasAudio && v.audioTracks === 2, `hasAudio=${v.hasAudio} audioTracks=${v.audioTracks}`)
    step("subtitle files 2 (srt, ko.smi)", v.subtitleTracks === 2, `subtitleTracks=${v.subtitleTracks}`)

    const subtitle = v.subtitle ?? null
    if (subtitle == null) {
      note("subtitle auto", "설정의 자막 자동 켜기(videoSubtitles)가 꺼져 있어 자동 선택은 확인하지 않았습니다")
    } else {
      const leaf = path.win32.basename(subtitle)
      step("subtitle auto picks sample.srt", leaf.toLowerCase() === "sample.srt", `subtitle=${leaf}`)
    }
    const subs = await toggleTwice("videoToggleSubtitles", "subtitle")
    step(
      "subtitle toggle",
      (subs.flipped == null) !== (subtitle == null) && (subs.after ?? null) === subtitle,
      `before=${subtitle} toggled=${subs.flipped} after=${subs.after}`,
    )

    const offset = (await current()).subtitleOffsetMs
    await client.action("videoSubtitleDelayPlus")
    const later = (await current()).subtitleOffsetMs
    await client.action("videoSubtitleDelayMinus")
    const back = (await current()).subtitleOffsetMs
    step("subtitle sync 0.1s", Math.abs(later - offset) === 100 && back === offset, `offset ${offset} -> ${later} -> ${back} ms`)

    // ----- 재생과 일시정지 -----
    const playMs = t(1500)
    const start = (await current()).position
    await setPlaying(true)
    await sleep(playMs)
    v = await current()
    step(
      "play advances",
      v.playing && v.position - start >= (playMs / 1000) * 0.66,
      `position ${start} -> ${v.position}`,
    )
    await setPlaying(false)
    const paused = await current()
    await sleep(t(500))
    const still = await current()
    step(
      "pause holds",
      !still.playing && Math.abs(still.position - paused.position) < 0.05,
      `position ${paused.position} -> ${still.position}`,
    )
    // 첫 자막(0~4초) 안에서 멈춰 있으니 그 글자를 묻는다.
    await look("subtitle text", '화면 아래 가운데에 "SRT 자막 1번" 글자가 깨지지 않고 보이나요?')

    // ----- 프레임 이동 (24fps, 한 프레임 약 0.042초) -----
    // 일시정지 위치는 재생 시계라 프레임 중간일 수 있고, 엔진은 프레임 시작 시각으로 간다.
    // 첫 이동은 프레임 경계에 맞추는 데 쓰고(제자리일 수도 있다), 두 번째 이동의 간격을 본다.
    let before = still.position
    await client.action("gifNextFrame")
    state = await waitState((s) => video(s)?.position > before + 0.01, 2000)
    const aligned = video(state).position
    await client.action("gifNextFrame")
    state = await waitState((s) => video(s)?.position > aligned + 0.01, 2000)
    const next = video(state).position
    step(
      "next frame",
      aligned - before > -0.005 && aligned - before < 0.09 && next - aligned > 0.02 && next - aligned < 0.09,
      `position ${before} -> ${aligned} -> ${next}`,
    )
    await client.action("gifPrevFrame")
    state = await waitState((s) => video(s)?.position < next - 0.01, 2000)
    const prev = video(state).position
    step("previous frame", next - prev > 0.02 && Math.abs(prev - aligned) < 0.02,`position ${next} -> ${prev} (expected ${aligned})`)

    // ----- 탐색 -----
    before = (await current()).position
    await client.action("videoSeekForward")
    state = await waitState((s) => video(s)?.position > before + 4, 2000)
    const forward = video(state).position
    step("seek forward 5s", Math.abs(forward - before - 5) < 0.3, `position ${before} -> ${forward}`)
    await client.action("videoSeekBack")
    state = await waitState((s) => video(s)?.position < forward - 4, 2000)
    const backward = video(state).position
    step("seek back 5s", Math.abs(backward - before) < 0.3, `position ${forward} -> ${backward}`)

    // ----- 속도 -----
    await client.action("videoSpeedUp")
    const faster = (await current()).rate
    await client.action("videoSpeedReset")
    const reset = (await current()).rate
    step("speed up and reset", faster > 1 && reset === 1, `rate ${faster} -> ${reset}`)

    // ----- 음량·음소거·반복 (설정에 남으므로 되돌린다) -----
    const volume = (await current()).volume
    const down = volume >= 0.05
    await client.action(down ? "videoVolumeDown" : "videoVolumeUp")
    const changed = (await current()).volume
    await client.action(down ? "videoVolumeUp" : "videoVolumeDown")
    const volumeBack = (await current()).volume
    step(
      "volume 5% step",
      Math.abs(Math.abs(changed - volume) - 0.05) < 0.011 && Math.abs(volumeBack - volume) < 0.001,
      `volume ${volume} -> ${changed} -> ${volumeBack}`,
    )
    const mute = await toggleTwice("videoToggleMute", "muted")
    step("mute toggle", mute.flipped !== mute.before && mute.after === mute.before, `muted ${mute.before} -> ${mute.flipped} -> ${mute.after}`)
    const loop = await toggleTwice("videoToggleLoop", "loop")
    step("loop toggle", loop.flipped !== loop.before && loop.after === loop.before, `loop ${loop.before} -> ${loop.flipped} -> ${loop.after}`)

    await look(
      "audio track switch",
      "Space로 재생한 채 자막 메뉴 > 소리 트랙에서 880 Hz(eng)를 고르면 소리가 높아지고, 440 Hz(kor)로 돌아오면 낮아지나요?",
    )
    await setPlaying(false)

    // ----- 이어보기: 15초 근처에서 세로 샘플로 넘어갔다가 돌아온다 -----
    await resetToStart()
    for (let i = 0; i < 3; i++) await client.action("videoSeekForward", 250)
    state = await waitState((s) => video(s)?.position > 14, 3000)
    const saved = video(state).position

    // ----- 세로 샘플 -----
    state = await openVideo(samples.portrait, 5)
    v = video(state)
    const portraitOpened = readyFor(state, samples.portrait, 5) && v.error == null
    step("open sample-portrait.mp4", portraitOpened, fmt(v))
    if (portraitOpened) {
      await setPlaying(false)
      const tall = state.imageSize
      step("portrait poster 180x320", tall?.width === 180 && tall?.height === 320, `imageSize=${size(tall)}`)
      state = await waitState((s) => video(s)?.frame != null, 3000)
      frame = video(state).frame
      step("portrait playback frame is tall", frame != null && frame.height > frame.width, `frame=${size(frame)}`)
      await look("portrait upright", "세로 영상의 노란 TOP 띠가 위에 있고 글자가 바로 서 있나요?")
    }

    await openVideo(samples.landscape, 30)
    state = await waitState((s) => video(s)?.position >= saved - 1, 4000)
    const resumed = video(state).position
    const resumeOk = resumed >= saved - 1 && resumed <= saved + 3
    step(
      "resume position",
      resumeOk,
      `saved=${saved} reopened=${resumed}${resumeOk ? "" : " (설정 > 보기 > 동영상의 이어보기가 꺼져 있으면 실패합니다)"}`,
    )

    // 처음 10초 안에서 세션을 닫으면 기록이 지워진다(SPEC §7.6).
    await setPlaying(false)
    await resetToStart()
    await openVideo(samples.portrait, 5)
    await openVideo(samples.landscape, 30)
    await setPlaying(false)
    const cleared = (await current()).position
    step("resume record cleared", cleared < 2, `reopened at ${cleared}`)

    // ----- 영상 안 자막 (MKV) -----
    state = await openVideo(samples.embedded, 6)
    v = video(state)
    const mkvOpened = readyFor(state, samples.embedded, 6) && v.error == null
    step("open sample-subs.mkv", mkvOpened, fmt(v))
    if (mkvOpened) {
      await setPlaying(false)
      // 영상 안 자막은 재생과 따로 읽으므로 조금 늦게 들어올 수 있다.
      state = await waitState((s) => video(s)?.embeddedSubtitleTracks >= 2, 5000)
      v = video(state)
      step(
        "embedded subtitle tracks 2",
        v.embeddedSubtitleTracks === 2 && v.subtitleTracks === 2,
        `embedded=${v.embeddedSubtitleTracks} total=${v.subtitleTracks}`,
      )
      const picked = v.subtitle ?? null
      if (picked == null) {
        note("embedded subtitle auto", "자막 자동 켜기(videoSubtitles)가 꺼져 있어 자동 선택은 확인하지 않았습니다")
      } else {
        step("embedded subtitle auto", /^embedded:\d+$/.test(picked), `subtitle=${picked}`)
      }
      // 켜져 있으면 껐다가 같은 트랙으로, 꺼져 있으면 영상 안 자막을 켰다가 끈다.
      const flip = await toggleTwice("videoToggleSubtitles", "subtitle")
      const isEmbedded = (value) => /^embedded:\d+$/.test(String(value))
      step(
        "embedded subtitle toggle",
        picked == null
          ? isEmbedded(flip.flipped) && flip.after == null
          : flip.flipped == null && flip.after === picked,
        `before=${picked} toggled=${flip.flipped} after=${flip.after}`,
      )
      if ((await current()).subtitle == null) await client.action("videoToggleSubtitles")
      // 첫 자막(0.5~2.5초) 안으로 옮겨 멈춘다.
      await resetToStart()
      for (let i = 0; i < 24; i++) await client.action("gifNextFrame", 30)
      await look(
        "embedded subtitle text",
        '화면 아래 가운데에 "내장 자막 1번"(한국어 화면) 또는 "Embedded cue 1"(영어 화면)이 보이나요?',
      )
    }

    // ----- 자기 파일 (참고값) -----
    for (const file of paths) {
      const name = path.win32.basename(file)
      state = await openVideo(file)
      v = video(state)
      if (!readyFor(state, file) || v.error != null) {
        step(`open ${name}`, false, fmt(v))
        continue
      }
      // 통계를 먼저 지우고 시작 위치를 읽는다. 그 사이 넘어간 프레임은 넘긴 수에만 든다.
      await client.resetFrames()
      const from = (await current()).position
      await setPlaying(true)
      await sleep(t(playSeconds * 1000))
      state = await client.state()
      v = video(state)
      const stats = state.frameStats ?? {}
      await setPlaying(false)
      const advanced = v.position - from
      step(`play ${name}`, advanced >= playSeconds * timeScale * 0.5, `advanced ${advanced.toFixed(2)}s in ${playSeconds}s`)
      const engine = v.engineFrames ?? null
      const fps = Number(engine?.frameRate ?? 0)
      if (engine && fps > 0 && advanced > 0) {
        // 재생한 영상 시간만큼 나와야 할 프레임 수와 엔진이 UI로 넘긴 수를 견준다.
        const expected = Math.floor(advanced * fps)
        step(
          `deliver ${name}`,
          engine.delivered >= expected * DELIVERY_RATIO,
          `delivered=${engine.delivered}/${expected} dropped=${engine.dropped} (${fps.toFixed(2)}fps)`,
        )
      } else {
        note(`deliver ${name}`, "초당 프레임 수를 몰라 끊김은 판정하지 않았습니다")
      }
      note(
        `frames ${name}`,
        `source=${size(state.imageSize)} output=${size(v.frame)} intervals=${stats.intervals} avg=${Number(stats.avgMs).toFixed(1)}ms max=${Number(stats.maxMs).toFixed(1)}ms`,
      )
      if (engine) {
        note(
          `engine ${name}`,
          `interval avg=${Number(engine.intervalAvgMs).toFixed(1)}ms max=${Number(engine.intervalMaxMs).toFixed(1)}ms copy avg=${Number(engine.copyAvgMs).toFixed(1)}ms max=${Number(engine.copyMaxMs).toFixed(1)}ms latency avg=${Number(engine.latencyAvgMs).toFixed(1)}ms`,
        )
      }
    }
  } finally {
    try {
      await setPlaying(false)
      if (initialPath) await client.open(initialPath)
      if (initialMode !== "single" && MODE_ACTIONS[initialMode]) await client.action(MODE_ACTIONS[initialMode], 300)
    } catch (error) {
      note("restore", `처음 상태로 돌리지 못했습니다: ${error.message}`)
    }
  }

  const failures = steps.filter((s) => s.status === "FAIL").map((s) => s.name)
  log("")
  log(failures.length ? `FAIL ${failures.length}개: ${failures.join(", ")}` : "모든 단계 PASS")
  return { steps, failures }
}

// ----- 명령줄 -----

export function parseArgs(argv) {
  const args = { paths: [], playSeconds: 5, launch: false, look: false, pipe: process.env.ARAVIEW_CONTROL_PIPE || DEFAULT_PIPE }
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i]
    const value = () => {
      if (i + 1 >= argv.length) throw new Error(`${arg} 뒤에 값이 필요합니다.`)
      return argv[++i]
    }
    if (arg === "--path") args.paths.push(path.resolve(value()))
    else if (arg === "--play-seconds") {
      args.playSeconds = Number(value())
      if (!(args.playSeconds >= 1 && args.playSeconds <= 120)) throw new Error("--play-seconds는 1~120초입니다.")
    } else if (arg === "--launch") args.launch = true
    else if (arg === "--look") args.look = true
    else if (arg === "--pipe") args.pipe = value()
    else if (arg === "-h" || arg === "--help") args.help = true
    else throw new Error(`모르는 인자: ${arg}`)
  }
  return args
}

async function main() {
  const args = parseArgs(process.argv.slice(2))
  if (args.help) {
    console.log("node scripts/test-video.mjs [--launch] [--look] [--path <파일>]... [--play-seconds <초>] [--pipe <이름>]")
    return
  }
  if (process.platform !== "win32" && args.pipe === DEFAULT_PIPE) {
    throw new Error("이 점검은 Windows 개발 빌드가 필요합니다.")
  }
  const client = createClient(args.pipe)
  if (args.launch) await launch(client)
  let ask = null
  let rl = null
  if (args.look) {
    if (!process.stdin.isTTY) throw new Error("--look은 대화형 터미널에서만 씁니다.")
    rl = createInterface({ input: process.stdin, output: process.stdout })
    ask = async (question) => /^(y|yes|ㅇ|네|예)$/i.test((await rl.question(`  ${question} [y/n] `)).trim())
  }
  try {
    const { failures } = await runVideoCheck(client, { paths: args.paths, playSeconds: args.playSeconds, ask })
    if (!args.look) console.log("회전 방향, 자막 글자, 소리 트랙 전환은 --look을 주면 그 화면에서 물어봅니다.")
    process.exitCode = failures.length ? 1 : 0
  } finally {
    rl?.close()
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch((error) => {
    console.error(error.message)
    process.exitCode = 1
  })
}
