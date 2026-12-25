use super::Phase;

pub(super) const WIDTH: f32 = 334.0;
pub(super) const HEIGHT: f32 = 76.0;
const COLUMNS: usize = 19;
const SAMPLE_PERIOD: f64 = 0.036;
pub(super) const METER_WIDTH: f32 = 154.0;
const SETTLED: f64 = 0.65;
const BUTTON_OFFSET: f32 = METER_WIDTH / 2.0 + 21.0;
const EXPANDED_HEIGHT: f32 = 40.0;
const EXPANDED_WIDTH: f32 = BUTTON_OFFSET * 2.0 + EXPANDED_HEIGHT;
const BUTTONS: [Button; 3] = [Button::Cancel, Button::Finish, Button::Toggle];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Button {
    Cancel,
    Finish,
    Toggle,
}

#[derive(Default, Clone, Copy, Debug)]
pub(super) struct Spring {
    pub value: f32,
    speed: f32,
}

impl Spring {
    pub(super) fn reset(&mut self, value: f32) {
        *self = Self { value, speed: 0.0 };
    }

    // 欠阻尼弹簧的解析解，按实际经过的时间推进，避免高刷新率下动效变慢。
    pub(super) fn step(&mut self, target: f32, dt: f32, omega: f32, damping: f32) {
        let distance = self.value - target;
        let drag = damping * omega;
        let frequency = omega * (1.0 - damping * damping).sqrt();
        let (s, c) = (frequency * dt).sin_cos();
        let decay = (-drag * dt).exp();
        self.value =
            target + decay * (distance * c + (self.speed + drag * distance) * s / frequency);
        self.speed = decay
            * (self.speed * c - (drag * self.speed + omega * omega * distance) * s / frequency);
    }
}

pub(super) fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[derive(Default)]
pub(super) struct Pill {
    pub phase: Phase,
    pub visible: bool,
    pub meter: bool,
    pub hovered: bool,
    pub hot: Option<Button>,
    pub pressed: Option<Button>,
    pub can_pause: bool,
    pub paused: bool,
    pub width: Spring,
    pub height: Spring,
    pub pop: Spring,
    pub pause_icon: Spring,
    pub alpha: f32,
    pub bars: [Spring; COLUMNS],
    pub second: u64,
    submitted: bool,
    expansion: Spring,
    fold: Spring,
    highlights: [Spring; BUTTONS.len()],
    pressure: Spring,
    target: f32,
    closing: Option<f32>,
    hide_at: Option<f64>,
    since: f64,
    last: f64,
    meter_start: f64,
    next_sample: f64,
    peak: f32,
    energy: [f32; COLUMNS + 1],
}

impl Pill {
    pub fn measuring(&self) -> bool {
        self.phase == Phase::Recording && self.closing.is_none() && self.visible
    }

    pub fn in_motion(&self) -> bool {
        self.visible
            && (self.measuring()
                || self.closing.is_some()
                || self.hide_at.is_some()
                || self.last - self.since < SETTLED)
    }

    pub fn idle_delay_ms(&self) -> Option<u32> {
        let deadline = self.hide_at?;
        (self.last - self.since >= SETTLED).then(|| ((deadline - self.last) * 1000.).ceil() as u32)
    }

    #[cfg(test)]
    pub fn open(&self) -> f32 {
        ease(
            (self.width.value - 30.0)
                / if self.closing.is_some() {
                    122.0
                } else {
                    (self.target - 30.0).max(35.0)
                },
        )
    }

    // 波形和计时占用固定的中段。只有外轮廓向两侧伸展，点击范围跟随同一条轮廓。
    pub fn outline(&self) -> (f32, f32) {
        let t = self.expansion.value.max(0.);
        (
            (self.width.value + (EXPANDED_WIDTH - METER_WIDTH) * t).clamp(24., 308.),
            (self.height.value + (EXPANDED_HEIGHT - 36.) * t).clamp(18., 48.),
        )
    }

    pub fn offset(&self) -> f32 {
        let (width, height) = self.outline();
        (width - height) / 2.
    }

    pub fn reveal(&self) -> f32 {
        if !self.meter {
            return 0.;
        }
        ease((self.offset() - METER_WIDTH / 2.) / 19.) * ease(self.expansion.value / 0.8)
    }

    #[cfg(test)]
    pub fn highlight(&self, button: Button) -> f32 {
        self.highlights[button as usize].value.clamp(0., 1.)
    }

    #[cfg(test)]
    pub fn pressure(&self, button: Button) -> f32 {
        self.pressure.value.clamp(0., 1.) * self.highlight(button)
    }

    pub fn folded(&self) -> f32 {
        self.fold.value.clamp(0., 1.)
    }

    // 坐标以录音条中心为原点。移出时额外留 8 个像素，防止在边界反复开合。
    pub fn pointer(&mut self, x: f32, y: f32) {
        let radius = if self.hovered { 42.0 } else { 34.0 };
        let dx = (x.abs() - BUTTON_OFFSET).max(0.0);
        self.hovered = self.measuring() && !self.submitted && dx * dx + y * y <= radius * radius;
        self.hot = self.button_at(x, y);
    }

    fn hit_x(&self, x: f32, y: f32) -> Option<f32> {
        if !self.measuring() || self.submitted || self.alpha <= 0.0 {
            return None;
        }
        let (width, height) = self.outline();
        let radius = height / 2.;
        let x = x / self.pop.value;
        let dx = (x.abs() - (width / 2. - radius)).max(0.);
        let dy = (y - (1.0 - self.pop.value) * 24.0) / self.pop.value;
        (dx * dx + dy * dy <= radius * radius).then_some(x)
    }

    #[cfg(test)]
    pub fn contains(&self, x: f32, y: f32) -> bool {
        self.hit_x(x, y).is_some()
    }

    pub fn button_at(&self, x: f32, y: f32) -> Option<Button> {
        let x = self.hit_x(x, y)?;
        if x.abs() <= METER_WIDTH / 2. {
            return self.can_pause.then_some(Button::Toggle);
        }
        // 侧键尚未显现时不响应，移动中的按钮也不能抢走中段的点击。
        if !self.hovered || self.reveal() <= 0.65 || (x.abs() - BUTTON_OFFSET).abs() > 17. {
            return None;
        }
        Some(if x < 0.0 {
            Button::Cancel
        } else {
            Button::Finish
        })
    }

    #[cfg(test)]
    pub fn release(&mut self, x: f32, y: f32) -> Option<Button> {
        let button = self.pressed.take()?;
        if self.button_at(x, y) != Some(button) {
            return None;
        }
        if button == Button::Toggle {
            return Some(button);
        }
        self.submitted = true;
        self.hovered = false;
        self.hot = None;
        Some(button)
    }

    pub fn present(&mut self, phase: Phase, label_width: f32, now: f64) {
        self.hot = None;
        self.pressed = None;
        self.hovered = false;
        self.submitted = false;
        self.since = now;
        self.last = now;
        self.hide_at = None;
        if phase == Phase::Attached {
            self.close();
            return;
        }
        if !self.visible {
            self.width.reset(36.0);
            self.height.reset(24.0);
            self.pop.reset(0.91);
            self.alpha = 0.0;
            self.expansion.reset(0.0);
            self.highlights.fill(Spring::default());
            self.pressure.reset(0.);
        }
        self.closing = None;
        self.meter =
            phase == Phase::Recording || (self.visible && self.meter && phase == Phase::Processing);
        self.phase = phase;
        self.visible = true;
        self.target = match phase {
            Phase::Recording => {
                self.paused = false;
                self.fold.reset(0.);
                self.pause_icon.reset(0.);
                self.bars.fill(Spring::default());
                self.energy.fill(0.0);
                self.peak = 0.0;
                self.meter_start = now;
                self.next_sample = now;
                self.second = 0;
                METER_WIDTH
            }
            Phase::Processing if self.meter => 124.0,
            _ => (50.0 + label_width).clamp(92.0, 296.0),
        };
        self.hide_at = match phase {
            Phase::Error | Phase::Warning => Some(now + 2.4),
            Phase::Cancel | Phase::Success => Some(now + 0.93),
            _ => None,
        };
    }

    fn close(&mut self) {
        self.closing = Some(self.alpha);
        self.since = self.last;
        self.hide_at = None;
        self.target = 34.0;
    }

    pub fn step(&mut self, now: f64, peak: f32, animate: bool) {
        if !self.visible {
            return;
        }
        let mut dt = (now - self.last).clamp(0.0, 0.12) as f32;
        self.last = now;
        if self.hide_at.is_some_and(|time| now >= time) {
            self.close();
            // 静态提示期间没有逐帧绘制，停留时间不能计入收起动画的第一帧。
            dt = 0.;
        }
        let age = (now - self.since) as f32;
        let duration = if animate { 0.19 } else { 0.1 };
        if self.closing.is_some() && age >= duration {
            self.visible = false;
            return;
        }
        let height = if self.measuring() { 36.0 } else { 34.0 };
        let active = self
            .hot
            .filter(|&button| self.pressed.is_none_or(|p| p == button));
        for button in BUTTONS {
            let target = f32::from(active == Some(button));
            let highlight = &mut self.highlights[button as usize];
            if animate {
                highlight.step(target, dt, 48., 0.92);
            } else {
                highlight.reset(target);
            }
        }
        let pressure = f32::from(active.is_some() && self.pressed == active);
        if animate {
            if self.closing.is_some() {
                self.width.step(self.target, dt, 32.0, 0.9);
                self.height.step(20.0, dt, 32.0, 0.61);
                self.pop.step(0.9, dt, 28.0, 0.6);
            } else {
                self.width.step(self.target, dt, 26.0, 0.66);
                self.height.step(height, dt, 32.0, 0.61);
                self.pop.step(1.0, dt, 28.0, 0.6);
            }
            if self.hovered {
                self.expansion.step(1.0, dt, 32.0, 0.78);
            } else {
                self.expansion.step(0.0, dt, 39.0, 0.87);
            }
            self.pressure.step(pressure, dt, 60., 0.9);
        } else {
            if self.closing.is_none() {
                self.width.reset(self.target);
                self.height.reset(height);
            }
            self.expansion.reset(if self.hovered { 1.0 } else { 0.0 });
            self.pressure.reset(pressure);
            self.pop.reset(1.0);
        }
        self.alpha = match self.closing {
            Some(alpha) => alpha * (1.0 - ease(age / duration)),
            None => (self.alpha + dt / 0.084).min(1.0),
        };
        if self.meter {
            self.update_meter(now, dt, peak, animate);
        }
    }

    fn update_meter(&mut self, now: f64, dt: f32, peak: f32, animate: bool) {
        let resting = self.paused || !self.measuring();
        let target = f32::from(resting);
        if animate {
            // 图标先回应点击。录音结束时沿用收拢进度，结果就绪后直接切换提示。
            self.pause_icon.step(target, dt, 32., 0.82);
            self.fold
                .step(target, dt, if self.paused { 10.5 } else { 13. }, 0.78);
        } else {
            self.pause_icon.reset(target);
            self.fold.reset(target);
        }
        if resting {
            self.energy.fill(0.);
            self.peak = 0.;
            self.next_sample = now;
            // 只保留屏幕上的形状供收拢，不让实时电平弹簧在几帧内把轮廓抹平。
            let folded = self.folded() >= 0.999;
            for bar in &mut self.bars {
                bar.reset(if folded { 0. } else { bar.value });
            }
            return;
        }
        self.second = (now - self.meter_start) as u64;
        self.peak = self.peak.max(peak);
        if now >= self.next_sample {
            self.energy.copy_within(1.., 0);
            let db = 20.0 * self.peak.max(0.00001).log10();
            self.energy[COLUMNS] = ((db + 59.0) / 58.0).clamp(0.0, 1.0).powf(1.45);
            self.peak = 0.0;
            self.next_sample = (self.next_sample + SAMPLE_PERIOD).max(now + 0.003);
        }
        let fraction = ease((1.0 - (self.next_sample - now) / SAMPLE_PERIOD) as f32);
        for (i, bar) in self.bars.iter_mut().enumerate() {
            let shape =
                0.78 + 0.22 * ((i as f32 + 0.5) * std::f32::consts::PI / COLUMNS as f32).sin();
            let level = self.energy[i] + (self.energy[i + 1] - self.energy[i]) * fraction;
            bar.step(shape * level, dt, 65.0, 0.72);
        }
    }
}
