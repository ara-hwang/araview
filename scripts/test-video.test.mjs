// scripts/test-video.mjs를 가짜 개발 뷰어(제어 통로를 흉내 내는 소켓 서버)에 붙여 돌린다.
// 실제 재생은 Windows 앱에서만 되므로, 여기서는 점검 순서·판정·되돌리기를 검사한다.
import assert from "node:assert/strict"
import { rmSync } from "node:fs"
import net from "node:net"
import os from "node:os"
import path from "node:path"
import test from "node:test"
import { createClient, parseArgs, runVideoCheck, samePath, SAMPLES } from "./test-video.mjs"

const FPS = 24
const RATES = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 2, 3, 4]
const MEDIA = {
  "sample.mp4": { width: 320, height: 180, duration: 30, audioTracks: 2, subtitles: ["sample.srt", "sample.ko.smi"] },
  "sample-portrait.mp4": { width: 180, height: 320, duration: 5, audioTracks: 0, subtitles: [] },
  "sample-subs.mkv": { width: 320, height: 180, duration: 6, audioTracks: 1, subtitles: [], embedded: [3, 4] },
}

// SPEC §7.6의 동작을 단순하게 흉내 낸다. bugs로 일부러 틀린 동작을 넣을 수 있다.
function fakeViewer({ bugs = {}, initialPath = "C:\\photos\\cat.jpg", viewMode = "ltr" } = {}) {
  const settings = { volume: 0.6, muted: false, loop: false, autoplay: true, subtitles: true, resume: !bugs.noResume }
  const progress = new Map()
  const app = { path: initialPath, imageSize: { width: 800, height: 600 }, viewMode, session: null, log: [] }

  const now = () => performance.now() / 1000
  function position(s) {
    if (!s.playing) return s.position
    const p = s.position + (now() - s.since) * s.rate
    return Math.min(p, s.duration)
  }
  function freeze(s) {
    s.position = position(s)
    s.since = now()
  }
  function closeSession() {
    const s = app.session
    app.session = null
    if (!s || !s.ready || !settings.resume) return
    const p = position(s)
    if (p < 10 || p > s.duration * 0.95 || s.duration - p < 10) progress.delete(s.key)
    else progress.set(s.key, p)
  }
  function openPath(file) {
    closeSession()
    app.path = file
    const name = path.win32.basename(file).toLowerCase()
    const media = MEDIA[name] ?? { width: 3840, height: 2160, duration: 60, audioTracks: 1, subtitles: [], fps: 30 }
    app.imageSize = { width: media.width, height: media.height }
    const s = {
      key: file.toLowerCase(),
      ready: false,
      duration: media.duration,
      position: 0,
      since: now(),
      playing: false,
      rate: 1,
      audioTracks: bugs.oneAudioTrack ? 1 : media.audioTracks,
      tracks: [
        ...media.subtitles.map((sub) => path.join(path.dirname(file), sub)),
        ...(bugs.noEmbedded ? [] : (media.embedded ?? [])).map((number) => `embedded:${number}`),
      ],
      embedded: bugs.noEmbedded ? 0 : (media.embedded ?? []).length,
      fps: media.fps ?? 0,
      deliveredFrom: null,
      subtitle: null,
      offset: 0,
      frame: null,
    }
    s.subtitle = settings.subtitles ? (s.tracks[0] ?? null) : null
    app.session = s
    setTimeout(() => {
      if (app.session !== s) return
      s.ready = true
      s.frame = { width: media.width, height: media.height }
      if (settings.resume && progress.has(s.key)) s.position = progress.get(s.key)
      if (settings.autoplay) {
        s.playing = true
        s.since = now()
      }
      s.deliveredFrom = position(s)
    }, 30)
  }
  function act(id) {
    app.log.push(id)
    const s = app.session
    if (id.startsWith("view")) {
      app.viewMode = { viewSingle: "single", viewLtr: "ltr", viewRtl: "rtl", viewWebtoon: "webtoon" }[id]
      return
    }
    if (!s) return
    const seek = (to) => {
      freeze(s)
      s.position = Math.min(Math.max(to, 0), s.duration)
    }
    switch (id) {
      case "toggleGifPlayback":
        freeze(s)
        s.playing = !s.playing
        break
      // 실제 엔진처럼 다음·이전 프레임의 시작 시각으로 간다. 일시정지 위치는 프레임 중간일 수 있다.
      case "gifNextFrame":
        freeze(s)
        s.playing = false
        if (!bugs.stuckFrameStep) s.position = Math.min((Math.floor(s.position * FPS + 1e-6) + 1) / FPS, s.duration)
        break
      case "gifPrevFrame":
        freeze(s)
        s.playing = false
        if (!bugs.stuckFrameStep) s.position = Math.max((Math.ceil(s.position * FPS - 1e-6) - 1) / FPS, 0)
        break
      case "videoSeekForward":
        seek(position(s) + 5)
        break
      case "videoSeekBack":
        seek(position(s) - 5)
        break
      case "videoSpeedUp":
      case "videoSpeedDown": {
        freeze(s)
        const i = RATES.indexOf(s.rate) + (id === "videoSpeedUp" ? 1 : -1)
        s.rate = RATES[Math.min(Math.max(i, 0), RATES.length - 1)]
        break
      }
      case "videoSpeedReset":
        freeze(s)
        s.rate = 1
        break
      case "videoVolumeUp":
        settings.volume = Math.min(1, Math.round((settings.volume + 0.05) * 100) / 100)
        break
      case "videoVolumeDown":
        settings.volume = Math.max(0, Math.round((settings.volume - 0.05) * 100) / 100)
        break
      case "videoToggleMute":
        settings.muted = !settings.muted
        break
      case "videoToggleLoop":
        if (!bugs.stickyLoop) settings.loop = !settings.loop
        break
      case "videoToggleSubtitles":
        s.subtitle = s.subtitle ? null : (s.tracks[0] ?? null)
        break
      case "videoSubtitleDelayPlus":
        s.offset += 100
        break
      case "videoSubtitleDelayMinus":
        s.offset -= 100
        break
      default:
        throw new Error(`unknown action ${id}`)
    }
  }
  function state() {
    const s = app.session
    return {
      kind: "image",
      path: app.path,
      imageSize: app.imageSize,
      viewMode: app.viewMode,
      dialogOpen: false,
      gridOpen: false,
      frameStats: { intervals: 120, lastMs: 16.6, avgMs: 16.7, maxMs: 33.2 },
      video: s && {
        playing: s.playing && position(s) < s.duration,
        ready: s.ready,
        ended: position(s) >= s.duration,
        position: position(s),
        duration: s.ready ? s.duration : 0,
        volume: settings.volume,
        muted: settings.muted,
        rate: s.rate,
        loop: settings.loop,
        hasAudio: s.audioTracks > 0,
        audioTracks: s.audioTracks,
        frame: s.frame,
        subtitle: s.subtitle,
        subtitleTracks: s.tracks.length,
        embeddedSubtitleTracks: s.embedded,
        subtitleOffsetMs: s.offset,
        engineFrames: {
          delivered: Math.floor((position(s) - (s.deliveredFrom ?? 0)) * s.fps * (bugs.choppy ? 0.5 : 1)),
          dropped: bugs.choppy ? 30 : 0,
          frameRate: s.fps,
          intervalAvgMs: 33.3,
          intervalMaxMs: 41.0,
          copyAvgMs: 3.1,
          copyMaxMs: 6.2,
          latencyAvgMs: 7.5,
          latencyMaxMs: 12.0,
        },
        error: null,
      },
    }
  }
  function handle(request) {
    switch (request.cmd) {
      case "state":
      case "wait":
        break
      case "resetFrames":
        if (app.session) app.session.deliveredFrom = position(app.session)
        break
      case "action":
        act(request.id)
        break
      case "open":
        openPath(request.path)
        break
      default:
        return { ok: false, error: `unknown cmd ${request.cmd}` }
    }
    return { ok: true, cmd: request.cmd, state: state() }
  }
  return { app, settings, progress, handle }
}

async function serve(viewer) {
  const address =
    process.platform === "win32"
      ? `\\\\.\\pipe\\araview-video-check-test-${process.pid}-${Math.random().toString(16).slice(2)}`
      : path.join(os.tmpdir(), `araview-video-check-${process.pid}-${Math.random().toString(16).slice(2)}.sock`)
  const server = net.createServer((socket) => {
    socket.setEncoding("utf8")
    let buffer = ""
    socket.on("data", (chunk) => {
      buffer += chunk
      const end = buffer.indexOf("\n")
      if (end < 0) return
      const reply = viewer.handle(JSON.parse(buffer.slice(0, end)))
      socket.end(`${JSON.stringify(reply)}\n`)
    })
  })
  await new Promise((resolve) => server.listen(address, resolve))
  return {
    address,
    close: () =>
      new Promise((resolve) =>
        server.close(() => {
          if (process.platform !== "win32") rmSync(address, { force: true })
          resolve()
        }),
      ),
  }
}

async function check(viewer, options = {}) {
  const server = await serve(viewer)
  const lines = []
  try {
    const result = await runVideoCheck(createClient(server.address, 5000), {
      timeScale: 0.1,
      log: (line) => lines.push(line),
      ...options,
    })
    return { ...result, lines }
  } finally {
    await server.close()
  }
}

test("정상 동작하는 뷰어에서는 모든 단계가 PASS이고 처음 상태로 돌아간다", async () => {
  const viewer = fakeViewer()
  const { failures, steps } = await check(viewer)
  assert.deepEqual(failures, [])
  const passed = steps.filter((s) => s.status === "PASS").map((s) => s.name)
  for (const name of [
    "open sample.mp4",
    "audio tracks 2",
    "subtitle auto picks sample.srt",
    "next frame",
    "previous frame",
    "seek forward 5s",
    "portrait poster 180x320",
    "portrait playback frame is tall",
    "resume position",
    "resume record cleared",
    "open sample-subs.mkv",
    "embedded subtitle tracks 2",
    "embedded subtitle auto",
    "embedded subtitle toggle",
  ]) {
    assert.ok(passed.includes(name), name)
  }
  // 눈으로 볼 단계는 --look 없이 SKIP으로 남는다.
  assert.deepEqual(
    steps.filter((s) => s.status === "SKIP").map((s) => s.name),
    ["subtitle text", "audio track switch", "portrait upright", "embedded subtitle text"],
  )
  // 설정은 그대로, 샘플 이어보기 기록은 지우고, 처음 파일과 보기 모드로 돌아간다.
  assert.deepEqual(
    { volume: viewer.settings.volume, muted: viewer.settings.muted, loop: viewer.settings.loop },
    { volume: 0.6, muted: false, loop: false },
  )
  assert.equal(viewer.progress.size, 0)
  assert.equal(viewer.app.path, "C:\\photos\\cat.jpg")
  assert.equal(viewer.app.viewMode, "ltr")
})

test("틀린 동작은 그 단계만 FAIL로 남긴다", async () => {
  const { failures } = await check(fakeViewer({ bugs: { oneAudioTrack: true, noResume: true, stickyLoop: true } }))
  assert.deepEqual(failures.sort(), ["audio tracks 2", "loop toggle", "resume position"])
})

test("프레임 이동이 움직이지 않으면 다음·이전 프레임이 FAIL이다", async () => {
  const { failures } = await check(fakeViewer({ bugs: { stuckFrameStep: true } }))
  assert.deepEqual(failures.sort(), ["next frame", "previous frame"])
})

test("--look이면 눈으로 볼 단계를 묻고 답을 판정으로 남긴다", async () => {
  const questions = []
  const { steps, failures } = await check(fakeViewer(), {
    ask: async (question) => {
      questions.push(question)
      return !question.includes("TOP")
    },
  })
  assert.equal(questions.length, 4)
  assert.deepEqual(failures, ["portrait upright"])
  assert.equal(steps.filter((s) => s.status === "SKIP").length, 0)
})

test("자기 파일은 재생해 끊김을 판정하고 프레임 간격을 참고값으로 남긴다", async () => {
  const clip = "D:\\clips\\4k.mp4"
  const { failures, lines } = await check(fakeViewer(), { paths: [clip], playSeconds: 2 })
  assert.deepEqual(failures, [])
  assert.ok(lines.some((line) => line.startsWith("PASS play 4k.mp4")))
  assert.ok(lines.some((line) => /^INFO frames 4k\.mp4 - source=3840x2160 output=3840x2160 .*max=33\.2ms$/.test(line)))
  assert.ok(lines.some((line) => /^PASS deliver 4k\.mp4 - delivered=\d+\/\d+ dropped=0 \(30\.00fps\)$/.test(line)))
  assert.ok(lines.some((line) => /^INFO engine 4k\.mp4 - interval avg=33\.3ms .* copy avg=3\.1ms max=6\.2ms latency avg=7\.5ms$/.test(line)))
})

test("영상 안 자막을 못 읽으면 그 단계가 FAIL이다", async () => {
  const { failures } = await check(fakeViewer({ bugs: { noEmbedded: true } }))
  assert.deepEqual(failures.sort(), ["embedded subtitle toggle", "embedded subtitle tracks 2"])
})

test("엔진이 프레임을 절반만 넘기면 끊김으로 FAIL이다", async () => {
  const clip = "D:\\clips\\4k.mp4"
  const { failures, lines } = await check(fakeViewer({ bugs: { choppy: true } }), { paths: [clip], playSeconds: 3 })
  assert.deepEqual(failures, ["deliver 4k.mp4"])
  assert.ok(lines.some((line) => /^FAIL deliver 4k\.mp4 - delivered=\d+\/\d+ dropped=30 \(30\.00fps\)$/.test(line)))
})

test("앱이 돌려준 경로를 구분자·대소문자·\\\\?\\ 접두사와 상관없이 비교한다", () => {
  assert.ok(samePath("\\\\?\\D:\\AraView\\samples\\sample.mp4", "d:/araview/samples/sample.mp4"))
  assert.ok(!samePath("D:\\a\\sample.mp4", "D:\\a\\sample-portrait.mp4"))
  assert.ok(!samePath(null, "D:\\a.mp4"))
})

test("명령줄 인자를 읽는다", () => {
  const args = parseArgs(["--launch", "--look", "--path", "a.mp4", "--path", "b.mkv", "--play-seconds", "8"])
  assert.equal(args.launch, true)
  assert.equal(args.look, true)
  assert.deepEqual(args.paths.map((p) => path.basename(p)), ["a.mp4", "b.mkv"])
  assert.equal(args.playSeconds, 8)
  assert.throws(() => parseArgs(["--play-seconds", "0"]), /1~120/)
  assert.throws(() => parseArgs(["--path"]), /값이 필요/)
  assert.throws(() => parseArgs(["--bogus"]), /모르는 인자/)
  assert.ok(SAMPLES.landscape.endsWith(path.join("samples", "sample.mp4")))
})
