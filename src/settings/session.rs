use std::{collections::VecDeque, time::Duration};

use super::{Page, SettingsWindow};

impl super::Form {
    pub fn input_ready(&self) -> bool {
        self.devices.iter().any(|device| {
            self.settings
                .device_id
                .as_ref()
                .map_or(device.is_default, |id| &device.id == id)
        })
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Activity {
    #[default]
    Idle,
    Testing,
    Opening,
    Recording,
    Paused,
    Processing,
    Exporting,
}

impl Activity {
    pub(super) fn capturing(self) -> bool {
        matches!(self, Self::Opening | Self::Recording | Self::Paused)
    }
}

#[derive(Default)]
pub(super) struct Meter {
    pub state: Activity,
    pub elapsed: Duration,
    pub trace: VecDeque<f32>,
    pub peak: f32,
    pub mic_level: f32,
    pub system_level: f32,
    pub maximum: f32,
    pub tested: bool,
    pub local: bool,
}

impl Meter {
    fn push(&mut self, elapsed: Duration, peak: f32) {
        self.elapsed = elapsed;
        self.maximum = self.maximum.max(peak);
        self.peak = peak.max(self.peak * 0.72);
        if self.trace.len() == 128 {
            self.trace.pop_front();
        }
        self.trace.push_back(peak);
    }

    pub fn reading(&self) -> String {
        let value = if self.tested { self.maximum } else { self.peak };
        if value < 0.0001 {
            "−∞ dB".into()
        } else {
            format!("{:.0} dB", (20. * value.log10()).round().min(0.))
        }
    }

    pub fn summary(&self) -> &'static str {
        if self.maximum < 0.0001 {
            "未检测到声音，请检查设备和静音开关"
        } else if self.maximum < 0.016 {
            "音量偏低，试试靠近麦克风"
        } else if self.maximum >= 0.99 {
            "峰值接近上限，试试降低输入音量"
        } else {
            "已检测到声音"
        }
    }
}

impl SettingsWindow {
    pub fn showing_record(&self) -> bool {
        self.is_visible() && self.ui.form.borrow().page == Page::Record
    }

    pub fn in_studio(&self) -> bool {
        self.is_visible() && self.ui.form.borrow().studio.is_some()
    }

    pub fn paused_at(&self, elapsed: Duration) {
        let mut f = self.ui.form.borrow_mut();
        if f.meter.state == Activity::Paused && f.meter.elapsed != elapsed {
            f.meter.elapsed = elapsed;
            drop(f);
            self.ui.invalidate();
        }
    }

    pub fn set_shortcut_state(&self, available: bool, paused: bool) {
        let mut form = self.ui.form.borrow_mut();
        if (form.available, form.paused) != (available, paused) {
            form.available = available;
            form.paused = paused;
            drop(form);
            self.ui.invalidate();
        }
    }

    pub fn set_activity(&self, state: Activity, local: bool) {
        let mut form = self.ui.form.borrow_mut();
        if form.meter.state == state && form.meter.local == local {
            return;
        }
        if form.meter.state == Activity::Testing
            && state == Activity::Idle
            && !form.meter.trace.is_empty()
        {
            form.meter.tested = true;
            form.meter.state = state;
            form.meter.local = false;
        } else if state.capturing() && form.meter.state.capturing() {
            form.meter.state = state;
        } else {
            form.meter = Meter {
                state,
                local,
                ..Default::default()
            };
        }
        drop(form);
        self.ui.clear_input(super::Control::is_session);
        self.ui.invalidate();
    }

    pub fn level(&self, elapsed: Duration, peak: f32) {
        let mut form = self.ui.form.borrow_mut();
        if !matches!(form.meter.state, Activity::Recording | Activity::Testing) {
            return;
        }
        form.meter.push(elapsed, peak);
        let on_record = form.page == Page::Record;
        let modal = form.onboarding.is_some() || form.palette.is_some();
        if on_record || modal {
            drop(form);
            if on_record && !modal {
                self.ui.invalidate_meter();
            } else {
                self.ui.invalidate();
            }
        }
    }

    /// 双路电平入口：主循环若分别拿到麦克风与系统声音峰值可调用此方法。
    pub fn dual_level(&self, mic_peak: f32, system_peak: f32) {
        let mut form = self.ui.form.borrow_mut();
        form.meter.mic_level = mic_peak.clamp(0., 1.);
        form.meter.system_level = system_peak.clamp(0., 1.);
        drop(form);
        self.ui.invalidate();
    }
}
