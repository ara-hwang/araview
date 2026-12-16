# vendor

루트 `Cargo.toml`의 `[patch.crates-io]`로 덮어쓰는 업스트림 크레이트 포크.

| 크레이트            | 기준         | 라이선스    | 이유                                                                                                |
| ---                 | ---          | ---         | ---                                                                                                 |
| `gpui_platform_windows` | crates.io 0.3.0 | Apache-2.0 | `gpui-pre-windows/`에 유지. HDR에서 DirectComposition 비활성화, 입력 중 프레임 보충(`src/events.rs`, `src/window.rs`), 점프 목록 ICU 의존 제거(`src/destination_list.rs`) |
| `gpui_renderer_d3d11` | crates.io 0.3.0 | Apache-2.0 | HDR HWND 스왑체인, FP16 scRGB 출력 및 FP16 이미지 아틀라스(`src/hdr_output.rs`, `docs/hdr-display.md`) |
| `gpui-component`    | crates.io 1.0.0 | Apache-2.0 | 명령 팔레트 휠을 부드러운 스크롤로 처리: 목록의 자체 휠 스크롤을 끄고 핸들을 노출(`src/command/`). 중첩 다이얼로그 퇴장 중 남은 창으로 포커스 트랩 유지(`src/root.rs`). 버튼·스위치·선택 상자의 새 키보드 포커스에 자동 스크롤 요청(`src/focus_reveal.rs`, `button/`, `switch.rs`, `select.rs`) |
| `gpui`, `gpui_scheduler` | crates.io 0.3.0 | Apache-2.0 | `gpui-pre/`, `gpui-pre-scheduler/`에 유지. 테스트 시계의 나노초 정밀도(`CHRONO-MIGRATION.md`) |
| `rawler`            | crates.io 0.8.0 | LGPL-2.1 | Chrono 제거 백포트(`CHRONO-MIGRATION.md`) |

기준 대비 변경은 `AraView fork` 주석으로 표시한다. 업스트림을 올릴 때는 새 릴리스를 복사한 뒤 그 변경을 다시 적용한다.
