//! 크롬(상단바, 도크, 상태바, 정보 패널)과 오버레이의 등장·퇴장 전환.
//!
//! GPUI에는 CSS 같은 전환이 없고, 요소를 그리지 않으면 바로 사라진다. `Reveal`은 숨긴
//! 뒤에도 퇴장이 끝날 때까지 그릴 수 있게 "얼마나 보이는지"를 프레임마다 알려 준다.
//! 위치·크기 규칙은 DESIGN.md Motion을 따른다.

use std::time::{Duration, Instant};

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// 등장·퇴장 한 번에 걸리는 시간.
const DURATION: Duration = Duration::from_millis(160);
/// 건너뛴 프레임이 전환을 통째로 삼키지 않게 두는 프레임 간격 상한.
const MAX_STEP: Duration = Duration::from_millis(50);

/// 빠르게 출발해 감속하는 곡선(cubic ease-out).
fn ease_out(progress: f32) -> f32 {
    1. - (1. - progress.clamp(0., 1.)).powi(3)
}

/// 요소 하나의 표시 상태. 도중에 방향이 바뀌면 그 위치에서 되돌아간다.
#[derive(Clone, Copy, Debug, Default)]
pub struct Reveal {
    shown: bool,
    /// 이번 전환이 출발한 표시량.
    from: f32,
    amount: f32,
    elapsed: Duration,
    /// 전환 중에만 있다.
    last_frame: Option<Instant>,
}

impl Reveal {
    /// 전환 없이 바로 맞춘다.
    pub fn snap(&mut self, shown: bool) {
        let amount = if shown { 1. } else { 0. };
        *self = Self {
            shown,
            from: amount,
            amount,
            elapsed: Duration::ZERO,
            last_frame: None,
        };
    }

    /// 이번 프레임의 표시량을 구한다. 다음 프레임이 필요하면 `true`.
    pub fn step(&mut self, shown: bool, now: Instant, reduced_motion: bool) -> bool {
        if reduced_motion {
            self.snap(shown);
            return false;
        }
        if shown != self.shown {
            self.shown = shown;
            self.from = self.amount;
            self.elapsed = Duration::ZERO;
            self.last_frame = Some(now);
            return true;
        }
        let Some(last) = self.last_frame.replace(now) else {
            self.last_frame = None;
            return false;
        };
        self.elapsed += now.saturating_duration_since(last).min(MAX_STEP);
        if self.elapsed >= DURATION {
            self.snap(shown);
            return false;
        }
        let target = if shown { 1. } else { 0. };
        let progress = ease_out(self.elapsed.as_secs_f32() / DURATION.as_secs_f32());
        self.amount = self.from + (target - self.from) * progress;
        true
    }

    /// 그려야 하는지. 퇴장 중에도 `true`다.
    pub fn present(&self) -> bool {
        self.shown || self.leaving()
    }

    /// 숨겼지만 아직 퇴장 중인지. 이때는 자리를 차지하지 않고 겹쳐 그린다.
    pub fn leaving(&self) -> bool {
        !self.shown && self.last_frame.is_some()
    }

    /// 보이는 정도(0..=1).
    pub fn amount(&self) -> f32 {
        self.amount
    }
}

/// 요소가 드나드는 가장자리.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

/// `extent`(가장자리에 수직인 크기, 논리 px)만큼 `edge` 밖에서 미끄러져 들어오게 감싼다.
/// 차지하는 자리는 처음부터 원래 크기이고 내용만 그 안에서 움직이므로, 옆 요소가
/// 프레임마다 다시 배치되지 않는다.
pub fn slide(edge: Edge, extent: f32, reveal: &Reveal, child: AnyElement) -> AnyElement {
    let hidden = px(extent * (1. - reveal.amount()));
    let horizontal = matches!(edge, Edge::Top | Edge::Bottom);
    div()
        .flex_none()
        .overflow_hidden()
        .map(|clip| {
            if horizontal {
                clip.w_full()
            } else {
                clip.h_full()
            }
        })
        .child(
            div()
                .relative()
                .when(!horizontal, |content| content.h_full())
                .map(|content| match edge {
                    Edge::Top => content.top(-hidden),
                    Edge::Bottom => content.top(hidden),
                    Edge::Left => content.left(-hidden),
                    Edge::Right => content.left(hidden),
                })
                .child(child),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{Duration, Instant, Reveal};

    const FRAME: Duration = Duration::from_millis(16);

    /// 끝날 때까지 프레임을 돌리며 표시량을 모은다.
    fn run(reveal: &mut Reveal, shown: bool, now: &mut Instant) -> Vec<f32> {
        let mut amounts = Vec::new();
        while reveal.step(shown, *now, false) {
            amounts.push(reveal.amount());
            *now += FRAME;
            assert!(amounts.len() < 100, "transition must finish");
        }
        amounts
    }

    #[test]
    fn hiding_stays_present_until_the_exit_finishes() {
        let mut now = Instant::now();
        let mut reveal = Reveal::default();
        reveal.snap(true);
        let amounts = run(&mut reveal, false, &mut now);
        assert_eq!(amounts[0], 1.);
        assert!(amounts.windows(2).all(|pair| pair[1] < pair[0]));
        assert!(!reveal.present());
        assert_eq!(reveal.amount(), 0.);
    }

    #[test]
    fn reversing_midway_continues_from_the_current_position() {
        let mut now = Instant::now();
        let mut reveal = Reveal::default();
        for _ in 0..4 {
            reveal.step(true, now, false);
            now += FRAME;
        }
        let midway = reveal.amount();
        assert!(midway > 0. && midway < 1.);
        assert!(reveal.step(false, now, false));
        assert!(reveal.leaving());
        assert_eq!(reveal.amount(), midway);
        run(&mut reveal, false, &mut now);
        assert!(!reveal.present());
    }

    #[test]
    fn reduced_motion_and_idle_need_no_frames() {
        let now = Instant::now();
        let mut reveal = Reveal::default();
        assert!(!reveal.step(false, now, false));
        assert!(!reveal.step(true, now, true));
        assert_eq!(reveal.amount(), 1.);
        assert!(!reveal.step(false, now, true));
        assert!(!reveal.present());
    }

    #[test]
    fn a_long_frame_does_not_swallow_the_transition() {
        let now = Instant::now();
        let mut reveal = Reveal::default();
        reveal.step(true, now, false);
        assert!(reveal.step(true, now + Duration::from_secs(1), false));
        assert!(reveal.amount() < 1.);
    }
}
