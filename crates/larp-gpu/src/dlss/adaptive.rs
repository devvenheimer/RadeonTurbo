//! Five-second gameplay samples. A scale change recreates the render targets,
//! so prefer a stable scale over chasing individual slow frames.

/// Where a 1080p output starts: 5/6 of it, 1600x896, 31% fewer pixels than
/// native, so the first sample is made at a scale the card can hold its
/// frames at rather than at the edge of what it cannot.
pub const START: f64 = 5.0 / 6.0;

/// The scales tuning moves between, native last: at 1080p 1280x720,
/// 1376x784, 1472x832, 1600x896 ([`START`]), 1728x976 and 1920x1072, each
/// side rounded to the title's 16-pixel grid.
const STEPS: [f32; 6] = [2.0 / 3.0, 0.72, 0.77, 5.0 / 6.0, 0.90, 1.0];

#[derive(Default)]
pub(crate) struct Controller {
    streak: i8,
    settle: u8,
}

impl Controller {
    pub(crate) fn interrupt(&mut self) {
        self.streak = 0;
    }

    pub(crate) fn sample(
        &mut self,
        scale: f32,
        fps: f64,
        busy: Option<f64>,
        headroom_mib: Option<i64>,
    ) -> Option<f32> {
        if self.settle > 0 {
            self.settle -= 1;
            return None;
        }
        let Some(index) = STEPS.iter().position(|&s| s == scale) else {
            self.interrupt();
            return None;
        };
        // A low frame rate alone can mean CPU pressure. Only sacrifice
        // pixels if the queues stayed busy or local memory ran out.
        let pressure = busy.is_some_and(|p| p >= 85.0) || headroom_mib.is_some_and(|m| m < 0);
        let room = busy.is_some_and(|p| p <= 90.0) && headroom_mib.is_some_and(|m| m >= 256);
        // More than 128 MiB short, WDDM pages local memory out and back
        // every frame: the frame rate stays low however idle the queues look,
        // so under 30 FPS is pressure enough.
        let thrashing = headroom_mib.is_some_and(|m| m < -128);
        if index > 0 && ((fps < 28.5 && pressure) || (fps < 30.0 && thrashing)) {
            self.streak = self.streak.min(0) - 1;
        } else if index + 1 < STEPS.len() && fps >= 34.0 && room {
            self.streak = self.streak.max(0) + 1;
        } else {
            self.interrupt();
        }
        let next = match self.streak {
            -2 => index - 1,
            6 => index + 1,
            _ => return None,
        };
        self.interrupt();
        self.settle = 4;
        Some(STEPS[next])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scale's render size on a 1920x1080 output, as `dlss::render_size`
    /// rounds it: each side to the nearest 16-pixel line not past the output.
    fn at_1080p(scale: f32) -> (i32, i32) {
        let side = |output: i32| {
            let lines = (f64::from(output) * f64::from(scale) / 16.0 + 0.5).floor() as i32;
            lines.min(output / 16).max(1) * 16
        };
        (side(1920), side(1080))
    }

    #[test]
    fn start_is_a_fifth_of_1080p_short_of_native() {
        assert_eq!(START, 5.0 / 6.0);
        assert_eq!(STEPS[3], START as f32);
        assert_eq!(at_1080p(START as f32), (1600, 896));
        // 31% fewer pixels than native 1080p.
        assert_eq!(1600 * 896 * 100 / (1920 * 1080), 69);
    }

    #[test]
    fn the_ladder_runs_from_two_thirds_to_native() {
        assert_eq!(STEPS[0], 2.0 / 3.0);
        assert_eq!(STEPS[STEPS.len() - 1], 1.0);
        assert!(STEPS.windows(2).all(|w| w[0] < w[1]), "{STEPS:?}");
        let sizes: Vec<(i32, i32)> = STEPS.iter().copied().map(at_1080p).collect();
        assert_eq!(
            sizes,
            [
                (1280, 720),
                (1376, 784),
                (1472, 832),
                (1600, 896),
                (1728, 976),
                (1920, 1072),
            ]
        );
    }

    #[test]
    fn drops_only_for_sustained_gpu_or_memory_pressure() {
        let mut c = Controller::default();
        let high = STEPS[2];
        for _ in 0..10 {
            assert_eq!(c.sample(high, 24.0, Some(69.0), Some(100)), None);
        }
        assert_eq!(c.sample(high, 21.0, Some(98.0), None), None);
        c.interrupt();
        assert_eq!(c.sample(high, 27.0, Some(95.0), None), None);
        assert_eq!(c.sample(high, 26.0, Some(72.0), Some(-10)), Some(STEPS[1]));
        for _ in 0..5 {
            assert_eq!(c.sample(STEPS[1], 24.0, Some(98.0), None), None);
        }
        assert_eq!(c.sample(STEPS[1], 24.0, Some(98.0), None), Some(STEPS[0]));
        for _ in 0..30 {
            assert_eq!(c.sample(STEPS[0], 24.0, Some(98.0), None), None);
        }
    }

    #[test]
    fn steps_down_the_whole_ladder_and_no_further() {
        for from in (1..STEPS.len()).rev() {
            let mut c = Controller::default();
            assert_eq!(c.sample(STEPS[from], 24.0, Some(98.0), None), None);
            assert_eq!(
                c.sample(STEPS[from], 24.0, Some(98.0), None),
                Some(STEPS[from - 1])
            );
        }
        // Two thirds is the floor: sustained pressure there changes nothing.
        let mut c = Controller::default();
        for _ in 0..30 {
            assert_eq!(c.sample(STEPS[0], 20.0, Some(98.0), Some(-512)), None);
        }
    }

    #[test]
    fn severe_vram_oversubscription_steps_down_below_thirty_fps() {
        // Thrashing WDDM by more than 128 MiB: 29 FPS is enough.
        let mut c = Controller::default();
        assert_eq!(c.sample(STEPS[3], 29.0, Some(60.0), Some(-256)), None);
        assert_eq!(
            c.sample(STEPS[3], 29.0, Some(60.0), Some(-256)),
            Some(STEPS[2])
        );
        // 30 FPS is not below 30: no step down, however short the memory.
        let mut c = Controller::default();
        for _ in 0..10 {
            assert_eq!(c.sample(STEPS[3], 30.0, Some(60.0), Some(-256)), None);
        }
        // 100 MiB short is not thrashing and 29 FPS with idle queues is not
        // pressure: the ordinary rule holds, and neither steps down.
        let mut c = Controller::default();
        for _ in 0..10 {
            assert_eq!(c.sample(STEPS[3], 29.0, Some(60.0), Some(-100)), None);
        }
        // A little short steps down by the ordinary rule: below 28.5 FPS
        // with local memory short.
        let mut c = Controller::default();
        assert_eq!(c.sample(STEPS[3], 28.0, Some(60.0), Some(-10)), None);
        assert_eq!(
            c.sample(STEPS[3], 28.0, Some(60.0), Some(-10)),
            Some(STEPS[2])
        );
        // Thrashing at 40 FPS never rises, whatever the queues report.
        let mut c = Controller::default();
        for _ in 0..30 {
            assert_eq!(c.sample(STEPS[1], 40.0, Some(70.0), Some(-256)), None);
        }
    }

    #[test]
    fn rises_only_after_sustained_headroom_and_stops_at_native() {
        let mut c = Controller::default();
        for _ in 0..12 {
            assert_eq!(c.sample(STEPS[2], 36.0, Some(80.0), Some(80)), None);
            assert_eq!(c.sample(STEPS[2], 36.0, None, Some(300)), None);
        }
        for _ in 0..5 {
            assert_eq!(c.sample(STEPS[2], 35.0, Some(85.0), Some(320)), None);
        }
        assert_eq!(
            c.sample(STEPS[2], 35.0, Some(85.0), Some(320)),
            Some(STEPS[3])
        );
        // Each rung above that, to native and no further.
        for from in 3..STEPS.len() - 1 {
            let mut c = Controller::default();
            for _ in 0..5 {
                assert_eq!(c.sample(STEPS[from], 35.0, Some(85.0), Some(320)), None);
            }
            assert_eq!(
                c.sample(STEPS[from], 35.0, Some(85.0), Some(320)),
                Some(STEPS[from + 1])
            );
        }
        for _ in 0..30 {
            assert_eq!(c.sample(1.0, 40.0, Some(70.0), Some(800)), None);
        }
    }
}
