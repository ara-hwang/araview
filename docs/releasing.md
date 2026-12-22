# 릴리스와 업데이트

maintainer용 안내입니다. 사용자용 업데이트 확인 방법은 `usage.md#업데이트-확인`을 봅니다. 배포 규격 진실은 `../SPEC.md` §20을 따릅니다.

## 브랜치

- 기능, 수정, 릴리스 모두 `main`에서 합니다. 릴리스도 `main`에서 내고 별도 릴리스 브랜치를 두지 않습니다.
- 태그는 `vX.Y.Z` 하나뿐이며 항상 정식 릴리스(Latest)로 게시합니다. 프리릴리스 채널은 없습니다.
- 앱은 `releases/latest`의 `update-feed.json`을 보므로 프리릴리스가 있더라도 사용자에게 노출되지 않습니다.
- 예전 안정 브랜치 `release`는 베타 채널을 없애면서 `main`에 병합했고 더 쓰지 않습니다.

## 릴리스 시작

릴리스는 `npm run release -- <버전>` 한 줄로 시작합니다. 이 명령이 버전 커밋·태그·푸시를 하면 `.github/workflows/release.yml`이 검증과 Windows 빌드를 병렬로 수행하고, 둘 다 성공한 뒤 별도 잡에서 서명·피드 생성·게시를 합니다. 컴파일 잡에는 서명 키나 게시 권한을 주지 않습니다.

`ci.yml`은 문서 검사, Rust 검사(fmt, clippy, 감사·라이선스), 테스트를 맡고 릴리스에서 재사용합니다. PR과 `main` 푸시는 변경 경로에 따라 필요한 검사만 돌며, 캐시 키와 잡 구성의 정본은 워크플로 YAML입니다. 공개 저장소라 GitHub 호스팅 표준 러너는 무료입니다.

### 릴리스 (`main`)

```bash
git switch main
git pull --ff-only
npm run release -- 2.7.0          # 정확한 버전
npm run release -- patch          # patch | minor | major
npm run release -- patch --dry-run  # 계획만 출력
```

현재 버전이 `X.Y.Z-beta.N`이면 `patch`(필요하면 `minor`/`major`)는 접미사를 뗀 `X.Y.Z`를 냅니다. 이미 정식으로 나갔으면 가장 높은 정식 태그에서 올리고, 정확한 버전은 최신 정식 태그보다 크기만 하면 됩니다. 베타보다 낮은 정식 버전으로 내리는 이동도 허용하며 계획 출력에 그 사실을 남깁니다.

`scripts/release.mjs`가 다음을 순서대로 수행합니다.

1. `main` 브랜치, 깨끗한 작업 트리, `origin/main`과 동기화 상태, 태그 중복 여부를 확인합니다.
2. `app/Cargo.toml`과 `Cargo.lock`, `vcpkg.json`의 버전을 올립니다. `cargo metadata --locked`와 `npm run docs:check`로 검증하고, 실패하면 파일을 되돌립니다.
3. `chore: 버전 X.Y.Z`로 커밋하고 태그를 만든 뒤 `main`과 태그를 한 번에(`--atomic`) 푸시합니다. 푸시 전에 확인을 묻고, `--yes`로 생략할 수 있습니다.

자동화 회귀 검사는 `node --test scripts/release-version.test.mjs scripts/workflows.test.mjs`로 실행합니다. 버전 계산, 태그 문서 검사, 캐시 쓰기 범위와 서명·게시 의존성을 검증하며 공개 릴리스를 만들지 않습니다. 워크플로 YAML과 Actions 표현식은 문서 검사 잡의 `actionlint`로 검사합니다. 1.7.12가 아직 인식하지 못하는 GitHub의 기존 `queue: max` 구문 오류만 좁게 제외하고 나머지 검사는 유지합니다.

### PC 없이 시작 (Actions)

휴대폰 브라우저 등에서 Actions 탭의 [Start release](https://github.com/ara-hwang/araview/actions/workflows/start-release.yml)를 엽니다.

1. Run workflow를 누르고 브랜치는 `main`으로 둡니다.
2. 버전에 `X.Y.Z` 또는 `patch`, `minor`, `major`를 입력합니다. 계획만 보려면 dry-run을 켭니다.
3. 실행하면 확인 질문 없이 공개 릴리스가 시작됩니다. 진행은 Release 워크플로에서 봅니다.

`start-release.yml`은 위와 같은 `scripts/release.mjs`로 버전 커밋과 태그를 푸시하고, `release.yml`을 그 태그와 `publish` 입력으로 호출합니다. `GITHUB_TOKEN`으로 푸시한 태그는 `push` 트리거를 깨우지 않기 때문입니다. 버전 커밋에는 `main` CI가 따로 돌지 않지만 릴리스가 전체 검증을 합니다.

태그까지 푸시됐는데 Release 실행이 생기지 않았으면 Start release를 다시 돌리지 않습니다. Release를 수동 실행하면서 그 태그를 고르고 `publish`를 켭니다. `main`에 봇의 푸시를 막는 보호 규칙을 두면 이 방법은 쓸 수 없습니다.

### 공통 확인

- 트리거는 `v숫자.숫자.숫자` 태그 푸시 또는 그 태그에서 `publish`를 켠 수동 실행입니다. 첫 단계에서 태그·`app/Cargo.toml`·`Cargo.lock` 버전과 `TAURI_SIGNING_PRIVATE_KEY` Secrets를 확인하고, 어긋나면 빌드 전에 실패합니다.
- 릴리스 자산은 `AraView-<버전>-setup.exe`, `update-feed.json`, 2.5.0 이하 설치본용 `latest-gpui.json`입니다. 검증·빌드 후 서명 잡이 서명된 아티팩트만 모아 릴리스를 한 번에 만듭니다.
- 릴리스 본문은 `.github/RELEASE_TEMPLATE.md`를 채워 만듭니다. `{{CHANGES}}`(직전 정식 태그 이후 커밋을 접두사로 분류한 목록. 프리릴리스 태그는 기준에서 뺍니다), `{{COMPARE}}`(비교 링크) 자리표시자를 워크플로가 치환하므로, 문구를 바꾸려면 이 파일만 고치면 됩니다. 설치 안내는 본문에 넣지 않습니다. 앱의 업데이트 대화상자에는 변경 목록만 보입니다.
- 릴리스 노트는 커밋 제목의 접두사로 자동 분류됩니다. `feat`는 "새 기능", `fix`는 "수정", `refactor`와 `perf`는 "개선", `feat!:`처럼 느낌표가 붙은 커밋은 "변경"에 들어갑니다. `docs`, `chore`, `ci`, `build`, `test`, `style`과 머지 커밋은 제외됩니다. 제목이 그대로 노출되므로 사용자에게 읽히는 문장으로 씁니다.
- 저장소 Secrets에 `TAURI_SIGNING_PRIVATE_KEY`와 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`를 등록해야 합니다(아래 "서명키 발급과 등록"). 이름은 예전 Tauri 시절 그대로이고 키 형식은 minisign입니다.
- 실패하면 Actions에서 해당 실행을 재실행합니다. 코드를 고쳐야 하면 태그를 지우고(`git push --delete origin vX.Y.Z`, `git tag -d vX.Y.Z`) 고친 커밋에 다시 붙입니다. 이미 만들어진 릴리스가 있으면 함께 지웁니다.
- 저장소 기본 워크플로 권한이 read여도 `contents: write`를 job에서 직접 선언하므로 별도 토큰 없이 동작합니다. `RELEASE_TOKEN` 시크릿이 있으면 그것을 우선 씁니다.

## 성능 기준선

"즉시 열림"(`PRODUCT.md`)을 수치로 판정할 수 있게 `crates/araview-core/benches/core_ops.rs`에 코어 연산 벤치를 둡니다. 큰 JPEG/PNG/TIFF full 디코드, 썸네일 생성(캐시 미스), 해상도 상한 sidecar 생성(캐시 미스), 폴더 목록 스캔·자연 정렬을 재며, 샘플은 실행할 때 임시 폴더에 12MP(4000x3000)로 만듭니다. 캐시도 임시 폴더라 사용자의 실제 캐시는 건드리지 않습니다.

```bash
cargo bench -p araview-core                                  # 측정 (앱과 같은 네이티브 의존성 필요)
node scripts/bench.mjs record --label 2.7.0                  # 기준선 저장
node scripts/bench.mjs compare crates/araview-core/benches/baselines/2.6.0.json
```

- 기준선 JSON은 `crates/araview-core/benches/baselines/<버전>.json`에 두고, 릴리스
  브랜치의 버전 커밋과 함께 남깁니다. 파일에는 벤치별 p50·p95·평균(ns)과 표본 수가
  들어갑니다.
- `compare`는 현재 측정(`target/criterion`)을 기준선과 나란히 찍고, p50이 `--limit`
  (기본 10%) 넘게 느려진 벤치가 있으면 exit 1로 실패합니다. 새 벤치와 사라진 벤치는
  실패가 아니라 표에 `신규`·`사라짐`으로 표시됩니다.
- 같은 장비·같은 전원 상태에서 재는 것이 원칙입니다. 노트북 배터리, 다른 앱의 부하,
  디스크 캐시 상태가 p50을 십수 퍼센트 흔듭니다. 회귀가 의심되면 세 번 재서 중간값을
  봅니다.
- CI에서 상시 돌리지 않습니다. 러너 성능이 들쭉날쭉해 회귀 판정이 되지 않기 때문에,
  측정은 릴리스 전 로컬에서 합니다.

## 태그 없이 파이프라인 시험

Actions 탭에서 Release 워크플로를 `publish`를 끈 채 수동 실행(`workflow_dispatch`)하면 검증, Windows 빌드, 서명, 피드 생성까지 같은 과정을 돌리고 릴리스는 만들지 않습니다. `publish`는 기본으로 꺼져 있고, 끄면 태그를 선택해도 게시하지 않습니다. 브랜치에서 `publish`를 켜면 첫 단계에서 실패합니다. 설치 프로그램, `.sig`, `update-feed.json`, `latest-gpui.json`, `feed-notes.md`, `release-notes.md`가 `release-dry-run` 아티팩트로 남습니다. 워크플로나 빌드 스크립트를 고친 뒤 태그를 달기 전에 쓰세요.

### main 캐시 예열과 시간 측정

Actions에서 CI를 브랜치 `main`, 입력 `warm-cache: true`로 수동 실행하면 app 테스트와 release sccache를 예열합니다. 서명 키 없이 실행하며 서명·피드·게시는 하지 않고, 다른 브랜치나 일반 PR/main 검사에는 release 컴파일을 추가하지 않습니다.

캐시 유무, 앱만 변경, 의존성 변경을 나눠 컴파일·패키징·캐시 복원/저장 시간과 전체 소요를 기록합니다. 캐시 조건이 다르면 단축률로 직접 비교하지 않으며, 기존 태그 캐시 삭제는 이 작업에 포함하지 않습니다.

## 업데이트 피드

앱의 업데이트 확인은 인증 없이 읽을 수 있는 공개 저장소 릴리스의 자산을 씁니다. 소스 저장소가 공개이므로 원본 저장소가 곧 피드입니다.

- 앱은 `https://github.com/ara-hwang/araview/releases/latest/download/update-feed.json` 하나를 읽습니다. `releases/latest`는 프리릴리스를 제외하므로 프리릴리스가 정식 사용자에게 노출되지 않습니다.
- 채널 선택은 없습니다. 베타 채널을 없애기 전에 남은 설정 키(`updateChannel`, `updateChannelChosen`)는 앱이 읽을 때 무시하고 다음 저장에서 지웁니다.
- 피드는 `version`, `notes`, `pub_date`, `platforms.windows-x86_64.{url,signature}`를 가집니다. `signature`는 설치 프로그램의 `.sig` 내용이고, 앱은 내려받은 설치 프로그램을 `app/update-pubkey.txt`의 공개키로 확인한 뒤에만 실행합니다.
- 버전 비교는 세미버전 규칙을 따릅니다. 설치된 버전보다 낮은 버전으로는 내려가지 않습니다. 베타 채널 시절 앱(`X.Y.Z-beta.N`)은 `X.Y.Z`가 나오면 정식으로 올라갑니다.
- 앱은 다운로드가 끝나면 설치 프로그램을 실행하고 종료합니다. 설치 프로그램 실행 이후의 실패(사용자 취소, 디스크 부족 등)는 앱이 이미 종료된 뒤라 앱에서 피드백할 수 없고 NSIS 창이 표시합니다.
- 1.x(Tauri) 앱은 `latest.json`을 봅니다. 릴리스마다 `.github/legacy-feed/latest.json`(1.2.3의 피드)을 함께 올려 1.x가 2.x로 자동 갱신되지 않게 합니다. 1.x 사용자는 릴리스의 설치 프로그램을 직접 받아 설치해야 하고, 같은 폴더에 덮어써서 설정과 최근 파일이 이어집니다.
- 1.x 유지보수 브랜치는 `legacy/1.x`입니다. 팁은 태그 `v1.2.3`과 같은 커밋입니다.
- 예전 별도 피드 저장소(`araview-updates`)는 삭제했습니다. 0.2.9 이하 설치본은 그 피드를 보므로 자동 업데이트를 받지 못합니다.

## 서명키 발급과 등록 (maintainer 1회)

서명은 Tauri CLI의 `signer`로 하고(저장소에는 의존성을 두지 않고 `npx`로 받아 씁니다), 키 형식은 minisign입니다. 기존 1.x와 같은 키를 그대로 씁니다. 새로 만들어야 하면 다음과 같이 합니다.

```powershell
npx --yes @tauri-apps/cli@2.11.4 signer generate -w "<비밀키 경로>"
```

- 비밀키는 maintainer가 repo 밖의 안전한 위치에 보관하고, 실제 경로는 이 문서나 커밋에 기록하지 않습니다. `*.key`는 `.gitignore`에 있습니다.
- 공개키(`araview.key.pub` 내용)는 `app/update-pubkey.txt`에 넣습니다. 키를 바꾸면 이전 키로 서명한 설치본의 업데이트 확인이 새 릴리스를 거부하므로, 키 교체는 사용자가 직접 새 설치 프로그램을 받아야 하는 변경입니다.
- 비밀키와 비밀번호는 repo Secrets에 등록합니다. CI에는 키 파일이 없으므로 비밀키는 파일 내용을 넣습니다.

```powershell
gh secret set TAURI_SIGNING_PRIVATE_KEY --repo ara-hwang/araview --body ((Get-Content -Raw "<비밀키 경로>").Trim())
gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD --repo ara-hwang/araview
```

값 끝에 개행이 붙으면 base64 디코드가 실패하므로 `.Trim()`으로 공백을 제거합니다.

## 로컬 설치 프로그램

```powershell
pwsh scripts/Build-Installer.ps1
```

- 릴리스 빌드와 NSIS 설치 프로그램(`target/AraView-<버전>-setup.exe`)을 만듭니다. 서명과 업로드는 하지 않습니다.
- 설치 프로그램은 1.x 설치본과 같은 정체성(설치 폴더 `%LOCALAPPDATA%\AraView`, 실행 파일 `araview.exe`, 제거 항목 `AraView`, 시작 메뉴 바로가기 `AraView`)을 씁니다. 그래서 1.x 위에 설치하면 같은 자리를 덮어쓰고 기존 파일 연결, 탐색기 PSD 썸네일 등록, 바로가기가 그대로 유효합니다.
- 실제 설치본을 건드리지 않고 설치 흐름을 시험하려면 `-Suffix " Test"`로 정체성에 접미사를 붙여 만듭니다.
- 서명 없이 만든 설치 프로그램은 릴리스 배포에 쓸 수 없습니다.
