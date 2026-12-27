import assert from "node:assert/strict"
import test from "node:test"
import { compareVersions, latestStable, nextVersion } from "./release.mjs"

const kst = (text) => new Date(`${text}+09:00`)

test("한국 날짜로 YY.MMDD.R을 만들고 옛 번호 태그는 세지 않음", () => {
  assert.equal(nextVersion(kst("2026-12-27T13:00:00"), ["v2.10.0", "v2.9.8"]), "26.1227.1")
  assert.equal(nextVersion(kst("2026-12-27T13:00:00")), "26.1227.1")
})

test("1~9월은 앞자리 0 없이 쓰고 날짜 순서를 지킴", () => {
  assert.equal(nextVersion(kst("2027-01-05T09:00:00")), "27.105.1")
  assert.equal(nextVersion(kst("2027-09-30T09:00:00")), "27.930.1")
  assert.equal(nextVersion(kst("2027-10-01T09:00:00")), "27.1001.1")
  // Cargo와 세미버전은 0으로 시작하는 숫자를 받지 않는다. 한 해의 모든 날을 확인한다.
  let previous = "26.1231.9"
  for (let day = 0; day < 365; day++) {
    const version = nextVersion(new Date(kst("2027-01-01T12:00:00").getTime() + day * 86_400_000))
    assert.match(version, /^27\.[1-9]\d{2,3}\.1$/)
    assert.ok(compareVersions(version, previous) > 0, `${version} > ${previous}`)
    previous = version
  }
})

test("같은 날 다시 내면 그날의 가장 큰 순서 다음 번호", () => {
  const now = kst("2026-12-27T20:00:00")
  assert.equal(nextVersion(now, ["v2.10.0", "v26.1227.1"]), "26.1227.2")
  assert.equal(nextVersion(now, ["v26.1227.9", "v26.1227.10", "v26.1226.12"]), "26.1227.11")
  assert.equal(nextVersion(now, ["v26.1227.3-beta.1", "v25.1227.4", "legacy"]), "26.1227.1")
})

test("실행하는 곳의 시간대와 상관없이 한국 시간 자정에 날짜가 바뀜", () => {
  assert.equal(nextVersion(new Date("2026-12-31T14:59:59Z")), "26.1231.1")
  assert.equal(nextVersion(new Date("2026-12-31T15:00:00Z")), "27.101.1")
})

test("날짜 버전은 옛 번호와 이전 날짜보다 높음", () => {
  const order = ["2.10.0", "26.1227.1", "26.1227.2", "26.1227.10", "26.1231.1", "27.101.1", "27.1001.1"]
  for (let i = 1; i < order.length; i++) {
    assert.ok(compareVersions(order[i], order[i - 1]) > 0, `${order[i]} > ${order[i - 1]}`)
  }
})

test("태그 목록에서 가장 높은 정식 버전만 고름", () => {
  assert.equal(latestStable([]), null)
  assert.equal(latestStable(["v2.6.1", "v2.7.0-beta.46", "v2.7.0", "legacy"]), "2.7.0")
  assert.equal(latestStable(["v2.10.0", "v2.9.9"]), "2.10.0")
  assert.equal(latestStable(["v26.1231.2", "v27.105.1", "v2.10.0"]), "27.105.1")
})

test("세미버전 비교", () => {
  assert.ok(compareVersions("2.8.0", "2.7.9") > 0)
  assert.ok(compareVersions("2.7.10", "2.7.9") > 0)
  assert.ok(compareVersions("2.8.0", "2.8.0-beta.5") > 0)
  assert.equal(compareVersions("2.8.0+build.7", "2.8.0"), 0)
})
