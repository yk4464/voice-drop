use std::f32::consts::{PI, TAU};

use crate::config::DspConfig;

const DB_FLOOR_EPS: f32 = 1e-12;

/// 二阶 IIR 滤波器（Transposed Direct Form II，f64 系数与状态保证低频数值稳定）。
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn new_highpass(rate: u32, cutoff_hz: f64, q: f64) -> Self {
        let rate = f64::from(rate.max(1000));
        let w0 = TAU as f64 * cutoff_hz / rate;
        let cos_w = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 + cos_w) * 0.5) / a0,
            b1: (-(1.0 + cos_w)) / a0,
            b2: ((1.0 + cos_w) * 0.5) / a0,
            a1: (-2.0 * cos_w) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn new_peaking(rate: u32, freq_hz: f64, q: f64, gain_db: f64) -> Self {
        let rate = f64::from(rate.max(1000));
        let w0 = TAU as f64 * freq_hz / rate;
        let cos_w = w0.cos();
        let a = 10f64.powf(gain_db / 40.0);
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha / a;
        Self {
            b0: (1.0 + alpha * a) / a0,
            b1: (-2.0 * cos_w) / a0,
            b2: (1.0 - alpha * a) / a0,
            a1: (-2.0 * cos_w) / a0,
            a2: (1.0 - alpha / a) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    /// 以恒定直流初值预置状态，消除开头直流阶跃产生的爆音瞬态。
    fn prime_dc(&mut self, x0: f32) {
        let x = f64::from(x0);
        self.z1 = -self.b0 * x;
        self.z2 = self.b2 * x;
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let x = f64::from(x);
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        if y.is_finite() {
            y as f32
        } else {
            self.z1 = 0.0;
            self.z2 = 0.0;
            0.0
        }
    }
}

/// 带绝对时间轴基准的滑动采样缓冲，支持摊还 O(1) 追加、随机读取与内存压缩。
struct SignalBuf {
    data: Vec<f32>,
    base: usize,
}

impl SignalBuf {
    fn new() -> Self {
        Self {
            data: Vec::new(),
            base: 0,
        }
    }

    fn end(&self) -> usize {
        self.base + self.data.len()
    }

    #[inline]
    fn push(&mut self, v: f32) {
        self.data.push(v);
    }

    #[inline]
    fn get(&self, idx: usize) -> f32 {
        if idx < self.base {
            return 0.0;
        }
        self.data.get(idx - self.base).copied().unwrap_or(0.0)
    }

    fn add_at(&mut self, idx: usize, v: f32) {
        if idx < self.base {
            return;
        }
        let rel = idx - self.base;
        if rel >= self.data.len() {
            self.data.resize(rel + 1, 0.0);
        }
        self.data[rel] += v;
    }

    /// 丢弃逻辑索引小于 `before` 的旧采样（仅在大于阈值时批量移动，避免频繁搬移）。
    fn compact(&mut self, before: usize) {
        if before > self.base.saturating_add(8192) {
            let n = (before - self.base).min(self.data.len());
            self.data.drain(..n);
            self.base += n;
        }
    }
}

/// 纯 Rust 迭代版基数 2 FFT（实信号逆变换取实部并乘 1/N）。
struct RealFft {
    n: usize,
    bitrev: Vec<usize>,
    tw_re: Vec<f32>,
    tw_im: Vec<f32>,
}

impl RealFft {
    fn new(n: usize) -> Self {
        let bits = n.trailing_zeros();
        let mut bitrev = vec![0usize; n];
        for (i, slot) in bitrev.iter_mut().enumerate() {
            *slot = ((i as u32).reverse_bits() >> (32 - bits)) as usize;
        }
        let mut tw_re = vec![1.0f32; n / 2];
        let mut tw_im = vec![0.0f32; n / 2];
        for k in 0..n / 2 {
            let ang = -TAU * k as f32 / n as f32;
            tw_re[k] = ang.cos();
            tw_im[k] = ang.sin();
        }
        Self {
            n,
            bitrev,
            tw_re,
            tw_im,
        }
    }

    fn run(&self, re: &mut [f32], im: &mut [f32], inverse: bool) {
        let n = self.n;
        for i in 0..n {
            let j = self.bitrev[i];
            if j > i {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let sign = if inverse { -1.0 } else { 1.0 };
        let mut len = 2usize;
        while len <= n {
            let half = len / 2;
            let step = n / len;
            for start in (0..n).step_by(len) {
                for j in 0..half {
                    let ti = j * step;
                    let wr = self.tw_re[ti];
                    let wi = sign * self.tw_im[ti];
                    let a = start + j;
                    let b = a + half;
                    let xr = re[b] * wr - im[b] * wi;
                    let xi = re[b] * wi + im[b] * wr;
                    let ra = re[a];
                    let ia = im[a];
                    re[a] = ra + xr;
                    im[a] = ia + xi;
                    re[b] = ra - xr;
                    im[b] = ia - xi;
                }
            }
            len <<= 1;
        }
        if inverse {
            let inv = 1.0 / n as f32;
            for v in re.iter_mut() {
                *v *= inv;
            }
        }
    }
}

/// 稳态底噪抑制：sqrt-Hann 分析/合成窗（hop = N/4 满足 COLA 完美重构），
/// 以低半频谱能量估计宽带底噪，温和功率谱减法 + 时频增益平滑，保持原始相位。
struct Denoiser {
    n: usize,
    bins: usize,
    fft: RealFft,
    window: Vec<f32>,
    ola_weight: Vec<f32>,
    noise_calib: f32,
    low_bins: usize,
    noise_est: f32,
    noise_init: bool,
    alpha_noise: f32,
    alpha_att: f32,
    alpha_rel: f32,
    gain: Vec<f32>,
    gain_raw: Vec<f32>,
    gain_freq: Vec<f32>,
    power: Vec<f32>,
    sorted: Vec<f32>,
    re: Vec<f32>,
    im: Vec<f32>,
}

impl Denoiser {
    fn new(rate: u32, n: usize) -> Self {
        let hop = n / 4;
        let window: Vec<f32> = (0..n)
            .map(|i| (PI * (i as f32 + 0.5) / n as f32).sin())
            .collect();
        // 分析乘一次 w，合成再乘 w * 2hop/n，重叠区 w^2 之和恰为 n/(2hop)， unity gain 完美重构。
        let norm = 2.0 * hop as f32 / n as f32;
        let ola_weight: Vec<f32> = window.iter().map(|w| w * norm).collect();
        let bins = n / 2 + 1;
        let low_bins = bins.div_ceil(2);
        // 白噪声功率服从指数分布，最低 q 分位均值与均值之比的解析校正系数。
        let q = low_bins as f32 / bins as f32;
        let noise_calib = q / (q + (1.0 - q) * (1.0 - q).ln());
        let dt = hop as f32 / rate.max(1000) as f32;
        Self {
            n,
            bins,
            fft: RealFft::new(n),
            window,
            ola_weight,
            noise_calib,
            low_bins,
            noise_est: 1e-6,
            noise_init: false,
            alpha_noise: 1.0 - (-dt / 0.10).exp(),
            alpha_att: 1.0 - (-dt / 0.012).exp(),
            alpha_rel: 1.0 - (-dt / 0.06).exp(),
            gain: vec![1.0; bins],
            gain_raw: vec![1.0; bins],
            gain_freq: vec![1.0; bins],
            power: vec![0.0; bins],
            sorted: vec![0.0; bins],
            re: vec![0.0; n],
            im: vec![0.0; n],
        }
    }

    fn process_frame(&mut self, input: &SignalBuf, start: usize, ola: &mut SignalBuf) {
        for i in 0..self.n {
            self.re[i] = input.get(start + i) * self.window[i];
            self.im[i] = 0.0;
        }
        self.fft.run(&mut self.re, &mut self.im, false);

        for k in 0..self.bins {
            let r = self.re[k];
            let m = self.im[k];
            let p = r * r + m * m;
            self.power[k] = p;
            self.sorted[k] = p;
        }
        self.sorted.sort_unstable_by(|a, b| a.total_cmp(b));
        let low_mean: f32 = self.sorted[..self.low_bins].iter().sum::<f32>() / self.low_bins as f32;
        let frame_noise = (low_mean * self.noise_calib).max(1e-12);
        if !self.noise_init {
            self.noise_est = frame_noise;
            self.noise_init = true;
        } else {
            self.noise_est += (frame_noise - self.noise_est) * self.alpha_noise;
        }
        let noise = self.noise_est.max(1e-12);

        const OVER_SUB: f32 = 1.8;
        const FLOOR_GAIN: f32 = 0.10; // 功率下限 0.01，最大衰减约 -20 dB
        let floor_pow = FLOOR_GAIN * FLOOR_GAIN;
        for k in 0..self.bins {
            let sub = 1.0 - OVER_SUB * (noise / self.power[k].max(1e-12));
            self.gain_raw[k] = if sub <= floor_pow {
                FLOOR_GAIN
            } else {
                sub.sqrt().min(1.0)
            };
        }
        // 三频点平滑抑制孤立谱线增益抖动带来的音乐噪声。
        self.gain_freq[0] = self.gain_raw[0];
        for k in 1..self.bins - 1 {
            self.gain_freq[k] =
                0.25 * self.gain_raw[k - 1] + 0.5 * self.gain_raw[k] + 0.25 * self.gain_raw[k + 1];
        }
        self.gain_freq[self.bins - 1] = self.gain_raw[self.bins - 1];

        for k in 0..self.bins {
            let target = self.gain_freq[k];
            let cur = self.gain[k];
            let alpha = if target < cur {
                self.alpha_att
            } else {
                self.alpha_rel
            };
            let g = cur + (target - cur) * alpha;
            self.gain[k] = g;
            self.re[k] *= g;
            self.im[k] *= g;
        }
        // 精确共轭对称保证逆变换为实信号，保持相位不变。
        for k in 1..self.n / 2 {
            let mirror = self.n - k;
            self.re[mirror] = self.re[k];
            self.im[mirror] = -self.im[k];
        }

        self.fft.run(&mut self.re, &mut self.im, true);
        for i in 0..self.n {
            ola.add_at(start + i, self.re[i] * self.ola_weight[i]);
        }
    }
}

/// 平滑噪声门：dB 域 3ms attack / 120ms release 包络，开启与关闭阈值相差 5dB 迟滞。
/// dB 域包络在语音结束后能较快越过关闭阈值，避免线性包络拖尾导致关门迟迟不触发。
struct Gate {
    env_db: f32,
    open: bool,
    gain: f32,
    alpha_att: f32,
    alpha_rel: f32,
    gain_open_alpha: f32,
    gain_close_alpha: f32,
    open_db: f32,
    close_db: f32,
}

impl Gate {
    const CLOSED_GAIN: f32 = 0.005_623_413; // -45 dB

    fn new(rate: u32, threshold_db: f32) -> Self {
        let rate_f = rate.max(1000) as f32;
        let open_db = if threshold_db.is_finite() {
            threshold_db.clamp(-70.0, -15.0)
        } else {
            -45.0
        };
        Self {
            env_db: -120.0,
            open: false,
            gain: Self::CLOSED_GAIN,
            alpha_att: 1.0 - (-1.0 / (rate_f * 0.003)).exp(),
            alpha_rel: 1.0 - (-1.0 / (rate_f * 0.12)).exp(),
            gain_open_alpha: 1.0 - (-1.0 / (rate_f * 0.004)).exp(),
            gain_close_alpha: 1.0 - (-1.0 / (rate_f * 0.012)).exp(),
            open_db,
            close_db: open_db - 5.0,
        }
    }

    fn process(&mut self, x: f32) -> f32 {
        let inst_db = 20.0 * x.abs().max(1e-7).log10();
        let alpha = if inst_db > self.env_db {
            self.alpha_att
        } else {
            self.alpha_rel
        };
        self.env_db += (inst_db - self.env_db) * alpha;
        if !self.open && self.env_db >= self.open_db {
            self.open = true;
        } else if self.open && self.env_db < self.close_db {
            self.open = false;
        }
        let target = if self.open { 1.0 } else { Self::CLOSED_GAIN };
        let g_alpha = if self.open {
            self.gain_open_alpha
        } else {
            self.gain_close_alpha
        };
        self.gain += (target - self.gain) * g_alpha;
        x * self.gain
    }
}

/// 温和软拐点压缩器（2.5:1，阈值 -22 dBFS，软拐点 6dB）。
struct SoftCompressor {
    env: f32,
    gain: f32,
    env_att: f32,
    env_rel: f32,
    gain_alpha: f32,
}

impl SoftCompressor {
    fn new(rate: u32) -> Self {
        let rate_f = rate.max(1000) as f32;
        Self {
            env: 0.0,
            gain: 1.0,
            env_att: 1.0 - (-1.0 / (rate_f * 0.005)).exp(),
            env_rel: 1.0 - (-1.0 / (rate_f * 0.12)).exp(),
            gain_alpha: 1.0 - (-1.0 / (rate_f * 0.01)).exp(),
        }
    }

    fn process(&mut self, x: f32) -> f32 {
        const THRESH_DB: f32 = -22.0;
        const KNEE_DB: f32 = 6.0;
        const RATIO: f32 = 2.5;
        let level = x.abs();
        let ea = if level > self.env {
            self.env_att
        } else {
            self.env_rel
        };
        self.env += (level - self.env) * ea;
        let db = 20.0 * self.env.max(1e-6).log10();
        let low = THRESH_DB - KNEE_DB * 0.5;
        let high = THRESH_DB + KNEE_DB * 0.5;
        let slope = 1.0 / RATIO - 1.0;
        let gr_db = if db <= low {
            0.0
        } else if db >= high {
            (THRESH_DB - db) * (1.0 - 1.0 / RATIO)
        } else {
            slope * (db - low) * (db - low) / (2.0 * KNEE_DB)
        };
        let target = 10f32.powf(gr_db / 20.0);
        self.gain += (target - self.gain) * self.gain_alpha;
        x * self.gain
    }
}

/// 实时人声清晰化（90Hz 高通 + 3kHz 存在感提升 + 温和压缩）。
struct ClearVoiceRt {
    hp: Biquad,
    presence: Biquad,
    comp: SoftCompressor,
    primed: bool,
}

impl ClearVoiceRt {
    fn new(rate: u32) -> Self {
        Self {
            hp: Biquad::new_highpass(rate, 90.0, std::f64::consts::SQRT_2 * 0.5),
            presence: Biquad::new_peaking(rate, 3000.0, 1.0, 2.5),
            comp: SoftCompressor::new(rate),
            primed: false,
        }
    }

    fn process(&mut self, x: f32) -> f32 {
        if !self.primed {
            self.hp.prime_dc(x);
            self.primed = true;
        }
        let y = self.presence.process(self.hp.process(x));
        self.comp.process(y)
    }
}

/// 前瞻峰值限制器 + C1 连续软拐点保护，输出永远不会硬削成方波。
struct Limiter {
    gain: f32,
    ceiling: f32,
    att_alpha: f32,
    rel_alpha: f32,
}

impl Limiter {
    fn new(rate: u32) -> Self {
        let rate_f = rate.max(1000) as f32;
        Self {
            gain: 1.0,
            ceiling: 10f32.powf(-1.6 / 20.0),
            att_alpha: 1.0 - (-1.0 / (rate_f * 0.0005)).exp(),
            rel_alpha: 1.0 - (-1.0 / (rate_f * 0.06)).exp(),
        }
    }

    fn process(&mut self, sample: f32, lookahead_peak: f32) -> f32 {
        let req = if lookahead_peak > self.ceiling {
            self.ceiling / lookahead_peak
        } else {
            1.0
        };
        let alpha = if req < self.gain {
            self.att_alpha
        } else {
            self.rel_alpha
        };
        self.gain += (req - self.gain) * alpha;
        soft_limit(sample * self.gain)
    }
}

/// 膝点 0.70、上限 0.85（约 -1.41 dBFS，对应 i16 27853）的 C1 连续软限幅。
fn soft_limit(v: f32) -> f32 {
    let a = v.abs();
    if a <= 0.70 {
        v
    } else {
        let sign = if v.is_sign_negative() { -1.0 } else { 1.0 };
        sign * (0.70 + 0.15 * ((a - 0.70) / 0.15).tanh())
    }
}

fn to_i16(v: f32) -> i16 {
    let scaled = v * 32768.0;
    if !scaled.is_finite() {
        return 0;
    }
    scaled.round().clamp(-27853.0, 27853.0) as i16
}

fn to_i16_wide(v: f32) -> i16 {
    let scaled = v * 32768.0;
    if !scaled.is_finite() {
        return 0;
    }
    scaled.round().clamp(-32500.0, 32500.0) as i16
}

/// 选择满足 12ms 前瞻预算的 2 次幂 STFT 帧长（48kHz 下为 512）。
fn stft_frame_size(rate: u32) -> usize {
    let max_n = ((rate.max(1000) as usize) * 12 / 1000).clamp(64, 1024);
    let mut n = 64usize;
    while n * 2 <= max_n {
        n *= 2;
    }
    n
}

/// 实时语音预处理。采用统一时间轴 + 固定前瞻预算的拉取式流水线：
/// 已接收 `R` 个输入时，`process` 恰好输出到时间轴位置 `max(0, R - L)`，
/// 因此一旦填满前瞻 `L`，每次 `process` 都恰好吐出本次输入数量的采样；
/// `finish` 用内部补零推进滤波器与 STFT，只补齐时间轴 `[emitted, R)` 的最后一段，
/// 保证累计输出采样数严格等于累计输入采样数（误差为 0），且首尾不重复、不丢样本。
pub struct Preprocess {
    config: DspConfig,
    bypass: bool,
    n_stft: usize,
    hop_stft: usize,
    lim_delay: usize,
    delay: usize,
    received: usize,
    emitted: usize,
    finished: bool,
    raw: SignalBuf,
    hp: SignalBuf,
    hp_filter: Biquad,
    hp_filter2: Biquad,
    hp_primed: bool,
    denoiser: Option<Denoiser>,
    ola: SignalBuf,
    next_frame: usize,
    gate: Option<Gate>,
    clear_voice: Option<ClearVoiceRt>,
    pre_out: SignalBuf,
    agc_gain_val: f32,
    agc_power: f32,
    agc_init: bool,
    agc_att_alpha: f32,
    agc_rel_alpha: f32,
    agc_gain_down_alpha: f32,
    agc_gain_up_alpha: f32,
    u_buf: SignalBuf,
    limiter: Option<Limiter>,
}

impl Preprocess {
    pub fn new(config: DspConfig, rate: u32) -> Self {
        let rate = rate.max(1000);
        let bypass = !config.active();
        let n_stft = if config.denoise {
            stft_frame_size(rate)
        } else {
            0
        };
        let hop_stft = if n_stft > 0 { n_stft / 4 } else { 0 };
        let use_limiter = config.agc || config.clear_voice;
        let lim_delay = if use_limiter {
            ((rate as f32 * 0.0025).round() as usize).max(4)
        } else {
            0
        };
        let delay = n_stft + lim_delay;
        let rate_f = rate as f32;
        let denoiser = if config.denoise {
            Some(Denoiser::new(rate, n_stft))
        } else {
            None
        };
        Self {
            config,
            bypass,
            n_stft,
            hop_stft,
            lim_delay,
            delay,
            received: 0,
            emitted: 0,
            finished: false,
            raw: SignalBuf::new(),
            hp: SignalBuf::new(),
            hp_filter: Biquad::new_highpass(rate, 80.0, std::f64::consts::SQRT_2 * 0.5),
            hp_filter2: Biquad::new_highpass(rate, 80.0, std::f64::consts::SQRT_2 * 0.5),
            hp_primed: false,
            denoiser,
            ola: SignalBuf::new(),
            next_frame: 0,
            gate: if config.gate {
                Some(Gate::new(rate, config.gate_threshold_db))
            } else {
                None
            },
            clear_voice: if config.clear_voice {
                Some(ClearVoiceRt::new(rate))
            } else {
                None
            },
            pre_out: SignalBuf::new(),
            agc_gain_val: 1.0,
            agc_power: 0.0,
            agc_init: false,
            agc_att_alpha: 1.0 - (-1.0 / (rate_f * 0.005)).exp(),
            agc_rel_alpha: 1.0 - (-1.0 / (rate_f * 0.25)).exp(),
            agc_gain_down_alpha: 1.0 - (-1.0 / (rate_f * 0.005)).exp(),
            agc_gain_up_alpha: 1.0 - (-1.0 / (rate_f * 0.06)).exp(),
            u_buf: SignalBuf::new(),
            limiter: if use_limiter {
                Some(Limiter::new(rate))
            } else {
                None
            },
        }
    }

    pub fn process(&mut self, input: &[i16], out: &mut Vec<i16>) {
        if self.bypass {
            out.extend_from_slice(input);
            self.received += input.len();
            self.emitted += input.len();
            return;
        }
        if self.finished {
            // finish 已在流尾推进过内部状态，此后若继续追加输入，直接按输入长度补足输出契约。
            out.extend_from_slice(input);
            self.received += input.len();
            self.emitted += input.len();
            return;
        }
        for &v in input {
            self.raw.push(f32::from(v) / 32768.0);
        }
        self.received += input.len();
        let target = self.received.saturating_sub(self.delay);
        self.pump(target, out);
    }

    pub fn finish(&mut self, out: &mut Vec<i16>) {
        if self.bypass || self.finished {
            return;
        }
        self.finished = true;
        // 补零仅为推动内部滤波器与 STFT 帧推进；self.received 保持真实输入总数不变，
        // 因此最终只多吐出 [emitted, received) 这一段尚未输出的真实尾样本。
        let pad = self.delay + self.n_stft + self.hop_stft + 64;
        for _ in 0..pad {
            self.raw.push(0.0);
        }
        self.pump(self.received, out);
    }

    fn pre_available(&self) -> usize {
        if self.config.denoise {
            self.next_frame * self.hop_stft
        } else {
            self.hp.end()
        }
    }

    fn pump(&mut self, emit_target: usize, out: &mut Vec<i16>) {
        let hp_target = self.raw.end();
        while self.hp.end() < hp_target {
            let idx = self.hp.end();
            let x = self.raw.get(idx);
            let y = if self.config.highpass {
                if !self.hp_primed {
                    self.hp_filter.prime_dc(x);
                    self.hp_filter2.prime_dc(x);
                    self.hp_primed = true;
                }
                self.hp_filter2.process(self.hp_filter.process(x))
            } else {
                x
            };
            self.hp.push(y);
        }

        if let Some(denoiser) = self.denoiser.as_mut() {
            let hop = self.hop_stft;
            let n = self.n_stft;
            while self.next_frame * hop + n <= self.hp.end() {
                let start = self.next_frame * hop;
                denoiser.process_frame(&self.hp, start, &mut self.ola);
                self.next_frame += 1;
            }
        }

        let pre_avail = self.pre_available();
        let pre_target = (emit_target + self.lim_delay).min(pre_avail);
        while self.pre_out.end() < pre_target {
            let idx = self.pre_out.end();
            let mut v = self.pre_read(idx);
            if let Some(gate) = self.gate.as_mut() {
                v = gate.process(v);
            }
            if let Some(cv) = self.clear_voice.as_mut() {
                v = cv.process(v);
            }
            self.pre_out.push(v);
        }

        if self.config.agc {
            let u_target = (emit_target + self.lim_delay).min(self.pre_out.end());
            while self.u_buf.end() < u_target {
                let idx = self.u_buf.end();
                let x = self.pre_out.get(idx);
                let p = x * x;
                let alpha = if !self.agc_init {
                    self.agc_init = true;
                    1.0
                } else if p > self.agc_power {
                    self.agc_att_alpha
                } else {
                    self.agc_rel_alpha
                };
                self.agc_power += (p - self.agc_power) * alpha;
                let rms = self.agc_power.max(0.0).sqrt().max(1e-4);
                // 目标 RMS -20dBFS，最大提升 +18dB，最大下压 -20dB。
                let desired = (0.1 / rms).clamp(0.1, 7.943_283);
                let g_alpha = if desired < self.agc_gain_val {
                    self.agc_gain_down_alpha
                } else {
                    self.agc_gain_up_alpha
                };
                self.agc_gain_val += (desired - self.agc_gain_val) * g_alpha;
                self.u_buf.push(x * self.agc_gain_val);
            }
        }

        while self.emitted < emit_target {
            let t = self.emitted;
            let u = if self.config.agc {
                self.u_buf.get(t)
            } else {
                self.pre_out.get(t)
            };
            let y = if let Some(limiter) = self.limiter.as_mut() {
                let u_end = if self.config.agc {
                    self.u_buf.end()
                } else {
                    self.pre_out.end()
                };
                let win_end = (t + self.lim_delay).min(u_end.saturating_sub(1));
                let mut peak = u.abs();
                for j in (t + 1)..=win_end {
                    let v = if self.config.agc {
                        self.u_buf.get(j)
                    } else {
                        self.pre_out.get(j)
                    };
                    peak = peak.max(v.abs());
                }
                limiter.process(u, peak)
            } else {
                u
            };
            let sample = if self.limiter.is_some() {
                to_i16(y)
            } else {
                to_i16_wide(y)
            };
            out.push(sample);
            self.emitted += 1;
        }

        self.raw.compact(self.hp.end());
        let hp_keep = if self.config.denoise {
            self.next_frame * self.hop_stft
        } else {
            self.pre_out.end().min(pre_target)
        };
        self.hp.compact(hp_keep);
        if self.config.denoise {
            self.ola.compact(self.pre_out.end());
        }
        let pre_keep = if self.config.agc {
            self.u_buf.end()
        } else {
            self.emitted
        };
        self.pre_out.compact(pre_keep);
        self.u_buf.compact(self.emitted);
    }

    #[inline]
    fn pre_read(&self, idx: usize) -> f32 {
        if self.config.denoise {
            self.ola.get(idx)
        } else {
            self.hp.get(idx)
        }
    }
}

/// 离线“清晰人声”：90Hz 高通去喷麦/低频漂移与直流 -> 3kHz 存在感 +3dB ->
/// 2.5:1 软拐点温和压缩 -> 峰值归一化到约 -1.5 dBFS（不削波、长度不变）。
pub fn apply_clear_voice(samples: &mut [i16], rate: u32) {
    if samples.is_empty() {
        return;
    }
    let rate = rate.max(1000);
    let mut hp = Biquad::new_highpass(rate, 90.0, std::f64::consts::SQRT_2 * 0.5);
    hp.prime_dc(f32::from(samples[0]) / 32768.0);
    let mut presence = Biquad::new_peaking(rate, 3000.0, 1.0, 3.0);
    let mut comp = SoftCompressor::new(rate);

    let mut buf = Vec::with_capacity(samples.len());
    for &s in samples.iter() {
        let x = f32::from(s) / 32768.0;
        let y = hp.process(x);
        let y = presence.process(y);
        let y = comp.process(y);
        buf.push(if y.is_finite() { y } else { 0.0 });
    }
    let peak = buf.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
    if peak < 1e-6 {
        // 静音或纯直流（高通后近零）保持全零，避免把底噪推满。
        samples.fill(0);
        return;
    }
    let target_peak = 10f32.powf(-1.5 / 20.0); // 约 -1.5 dBFS，低于 -1.0 dBFS
    let scale = target_peak / peak;
    for (dst, v) in samples.iter_mut().zip(buf.into_iter()) {
        let scaled = (v * scale * 32768.0).round();
        *dst = scaled.clamp(-27600.0, 27600.0) as i16;
    }
}

/// 不变调变速（WSOLA：固定 Hann 合成窗重叠相加 + 归一化互相关波形相似搜索）。
/// 输出长度精确为 `(input.len() / speed).round()`，`speed` 限制在 `0.5..=2.0`。
pub fn time_stretch(input: &[i16], speed: f32, rate: u32) -> Vec<i16> {
    if input.is_empty() {
        return Vec::new();
    }
    let speed = if speed.is_finite() {
        speed.clamp(0.5, 2.0)
    } else {
        1.0
    };
    if (speed - 1.0).abs() < 1e-4 {
        return input.to_vec();
    }
    let target_len = ((input.len() as f64) / (speed as f64)).round().max(1.0) as usize;
    let rate_usize = rate.max(1000) as usize;
    // 窗长约 22ms（48kHz 下 1056 采样），合成 hop 取窗长 1/4（75% 重叠）。
    let win = (rate_usize * 22 / 1000).clamp(128, 8192);
    let hs = (win / 4).max(16);
    let overlap = (win / 3).max(32).min(win - hs);
    let max_search = (rate_usize * 160 / 48_000).max(8);
    let s_search = max_search as isize;

    let window: Vec<f32> = (0..win)
        .map(|i| (0.5 - 0.5 * (TAU * (i as f32 + 0.5) / win as f32).cos()).max(1e-9))
        .collect();

    // 尾部零填充，保证任何候选与参考索引都在切片内（有效输入段内不读到填充区）。
    let work_len = input.len().max(win + hs + overlap + 64);
    let mut work = vec![0.0f32; work_len];
    for (i, &v) in input.iter().enumerate() {
        work[i] = f32::from(v);
    }
    let mut prefix_sq = vec![0.0f32; work_len + 1];
    for i in 0..work_len {
        prefix_sq[i + 1] = prefix_sq[i] + work[i] * work[i];
    }

    let n_seg = target_len.div_ceil(hs).max(1);
    let mut ola = vec![0.0f32; target_len + win + hs + 1];
    let mut norm = vec![0.0f32; target_len + win + hs + 1];
    let max_start = input.len().saturating_sub(win) as isize;
    let mut ref_seg = vec![0.0f32; overlap];
    let mut prev_start: isize = 0;

    fn ncc_sq_score(
        work: &[f32],
        prefix_sq: &[f32],
        ref_seg: &[f32],
        cand: isize,
        ref_energy: f32,
    ) -> f32 {
        let c = cand.max(0) as usize;
        let overlap = ref_seg.len();
        let slice = &work[c..c + overlap];
        let dot: f32 = slice.iter().zip(ref_seg.iter()).map(|(a, b)| a * b).sum();
        if dot <= 0.0 {
            return f32::NEG_INFINITY;
        }
        let cand_e = (prefix_sq[c + overlap] - prefix_sq[c]).max(DB_FLOOR_EPS);
        dot * dot / (cand_e * ref_energy.max(DB_FLOOR_EPS))
    }

    for k in 0..n_seg {
        let base = k * hs;
        let chosen = if k == 0 {
            0
        } else {
            let nom = (k as f64 * hs as f64 * speed as f64).round() as isize;
            let ref_base = prev_start + hs as isize;
            let mut ref_energy = 0.0f32;
            for (i, slot) in ref_seg.iter_mut().enumerate() {
                let r = work[(ref_base + i as isize).max(0) as usize];
                *slot = r;
                ref_energy += r * r;
            }

            let d_lo = (-s_search).max(-nom);
            let d_hi = s_search.min(max_start - nom);
            let mut best_cand = nom.clamp(0, max_start.max(0));
            if d_lo <= d_hi && ref_energy > DB_FLOOR_EPS {
                let mut best_score = f32::NEG_INFINITY;
                let mut coarse_best = best_cand - nom;
                let mut d = d_lo;
                while d <= d_hi {
                    let cand = nom + d;
                    let score = ncc_sq_score(&work, &prefix_sq, &ref_seg, cand, ref_energy)
                        - (d.abs() as f32) * 1e-5;
                    if score > best_score {
                        best_score = score;
                        coarse_best = d;
                    }
                    d += 2;
                }
                // 细搜覆盖粗搜最优点附近 ±3 采样。
                let f_lo = (coarse_best - 3).max(d_lo);
                let f_hi = (coarse_best + 3).min(d_hi);
                for df in f_lo..=f_hi {
                    let cand = nom + df;
                    let score = ncc_sq_score(&work, &prefix_sq, &ref_seg, cand, ref_energy)
                        - (df.abs() as f32) * 1e-5;
                    if score > best_score {
                        best_score = score;
                        coarse_best = df;
                    }
                }
                best_cand = (nom + coarse_best).clamp(0, max_start.max(0));
            }
            best_cand
        };

        let c = chosen.max(0) as usize;
        for j in 0..win {
            let w = window[j];
            ola[base + j] += work[c + j] * w;
            norm[base + j] += w;
        }
        prev_start = chosen;
    }

    let mut out = Vec::with_capacity(target_len);
    for i in 0..target_len {
        let v = if norm[i] > 1e-12 {
            ola[i] / norm[i]
        } else {
            0.0
        };
        out.push(v.round().clamp(-32768.0, 32767.0) as i16);
    }
    out
}

pub fn crossfade_join(base: &mut Vec<i16>, next: &[i16], fade_samples: usize) {
    let n = fade_samples.min(base.len()).min(next.len());
    if n == 0 {
        base.extend_from_slice(next);
        return;
    }
    let keep = base.len() - n;
    for i in 0..n {
        let t = (i + 1) as f32 / (n + 1) as f32;
        let v = f32::from(base[keep + i]) * (1. - t) + f32::from(next[i]) * t;
        base[keep + i] = v.round().clamp(-32768., 32767.) as i16;
    }
    base.extend_from_slice(&next[n..]);
}

pub fn detect_silence_regions(
    peaks: &[f32],
    duration_secs: f64,
    threshold_db: f32,
    min_silence_ms: u32,
) -> Vec<(f32, f32)> {
    if peaks.is_empty() || duration_secs <= 0.0 {
        return Vec::new();
    }
    let threshold = 10f32.powf(threshold_db / 20.);
    let step = duration_secs / peaks.len() as f64;
    let min_len = f64::from(min_silence_ms) / 1000.0;
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (i, p) in peaks.iter().chain(std::iter::once(&0.0)).enumerate() {
        let quiet = i < peaks.len() && *p < threshold;
        match (start, quiet) {
            (None, true) => start = Some(i),
            (Some(s), false) => {
                let t0 = s as f64 * step;
                let t1 = (i as f64 * step).min(duration_secs);
                if t1 - t0 >= min_len {
                    out.push(((t0 / duration_secs) as f32, (t1 / duration_secs) as f32));
                }
                start = None;
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Lcg(u64);

    impl Lcg {
        fn next_u32(&mut self) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 32) as u32
        }

        fn next_unit(&mut self) -> f32 {
            (self.next_u32() as f32 + 1.0) / (u32::MAX as f32 + 2.0)
        }

        fn gauss(&mut self) -> f32 {
            let u1 = self.next_unit().max(1e-7);
            let u2 = self.next_unit();
            (-2.0 * u1.ln()).sqrt() * (TAU * u2).cos()
        }
    }

    fn rms(samples: &[i16]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        let sum: f64 = samples.iter().map(|&v| f64::from(v) * f64::from(v)).sum();
        (sum / samples.len() as f64).sqrt() as f32
    }

    fn db(x: f32) -> f32 {
        20.0 * x.max(1e-9).log10()
    }

    /// 矩形窗单频幅度估计；观测窗包含整数个被测周期时无频谱泄漏。
    fn tone_amp(samples: &[i16], freq: f32, rate: u32) -> f64 {
        let n = samples.len();
        if n == 0 {
            return 0.0;
        }
        let w = std::f64::consts::TAU * f64::from(freq) / f64::from(rate);
        let mut re = 0.0f64;
        let mut im = 0.0f64;
        for (i, &s) in samples.iter().enumerate() {
            let ph = w * i as f64;
            let v = f64::from(s);
            re += v * ph.cos();
            im -= v * ph.sin();
        }
        2.0 * (re * re + im * im).sqrt() / n as f64
    }

    fn run_stream(
        config: DspConfig,
        rate: u32,
        input: &[i16],
        chunks: &[usize],
    ) -> (Vec<i16>, usize) {
        let mut pp = Preprocess::new(config, rate);
        let mut out = vec![12345i16]; // 验证 append 语义不清空已有内容
        let mut pos = 0usize;
        let mut max_backlog = 0usize;
        let mut ci = 0usize;
        while pos < input.len() {
            let n = chunks[ci % chunks.len()].min(input.len() - pos);
            ci += 1;
            let before = out.len();
            pp.process(&input[pos..pos + n], &mut out);
            let produced = out.len() - before;
            pos += n;
            assert_eq!(out[0], 12345, "process 不应清空 out 原有内容");
            if pos.saturating_sub(n) >= 1024 {
                // 填满前瞻后，每次应恰好吐出本次输入数量的采样，总积压恒定等于固定前瞻。
                assert_eq!(
                    produced, n,
                    "稳态单次输出应等于本次输入: produced={produced}, n={n}"
                );
            }
            max_backlog = max_backlog.max(pos - (out.len() - 1));
        }
        pp.finish(&mut out);
        let after_first_finish = out.len();
        pp.finish(&mut out);
        assert_eq!(
            out.len(),
            after_first_finish,
            "重复 finish 不应重复吐尾样本"
        );
        assert_eq!(
            after_first_finish - 1,
            input.len(),
            "finish 后累计输出必须严格等于累计输入"
        );
        (out[1..].to_vec(), max_backlog)
    }

    #[test]
    fn bypass_is_exact_passthrough_and_preserves_out_prefix() {
        let rate = 48_000;
        let input: Vec<i16> = (0..50_137)
            .map(|i| ((i as f32 * 0.07).sin() * 12000.0).round() as i16)
            .collect();
        let mut pp = Preprocess::new(DspConfig::default(), rate);
        let mut out = vec![777, -888];
        let mut pos = 0;
        for chunk in [137usize, 481, 512, 1024, 33, 1, 4097] {
            if pos >= input.len() {
                break;
            }
            let n = chunk.min(input.len() - pos);
            let before = out.len();
            pp.process(&input[pos..pos + n], &mut out);
            assert_eq!(out.len() - before, n, "全关时应零延迟直通");
            pos += n;
        }
        if pos < input.len() {
            pp.process(&input[pos..], &mut out);
        }
        pp.finish(&mut out);
        assert_eq!(&out[..2], &[777, -888]);
        assert_eq!(&out[2..], &input[..]);
    }

    #[test]
    fn all_switches_irregular_odd_chunks_exact_length_and_bounded() {
        let rate = 48_000;
        let cfg = DspConfig {
            denoise: true,
            highpass: true,
            agc: true,
            gate: true,
            gate_threshold_db: -45.0,
            clear_voice: true,
        };
        let mut lcg = Lcg(0x1234_5678_9abc_def0);
        let input: Vec<i16> = (0..120_333)
            .map(|i| {
                let tone = (TAU * 220.0 * i as f32 / rate as f32).sin() * 9000.0;
                let noise = lcg.gauss() * 4000.0;
                (tone + noise).round().clamp(-32768.0, 32767.0) as i16
            })
            .collect();
        let chunks = [137usize, 481, 1023, 33, 2047, 511, 99, 4095, 7, 1533];
        let (out, max_backlog) = run_stream(cfg, rate, &input, &chunks);
        assert_eq!(out.len(), input.len());
        assert!(
            max_backlog <= 720,
            "实时前瞻积压不得超过 15ms: {max_backlog}"
        );
        assert!(out.iter().all(|&v| v.unsigned_abs() <= 32500));
    }

    #[test]
    fn denoise_only_length_and_latency_contract() {
        let rate = 48_000;
        let cfg = DspConfig {
            denoise: true,
            ..DspConfig::default()
        };
        let mut lcg = Lcg(42);
        let input: Vec<i16> = (0..65_321).map(|_| (lcg.gauss() * 500.0) as i16).collect();
        let (out, max_backlog) = run_stream(cfg, rate, &input, &[137, 33, 481, 777, 1024, 19]);
        assert_eq!(out.len(), input.len());
        assert!(max_backlog <= 720, "denoise 前瞻 {max_backlog} 超过 15ms");
    }

    #[test]
    fn highpass_cuts_55hz_and_keeps_300hz() {
        let rate = 48_000u32;
        let cfg = DspConfig {
            highpass: true,
            ..DspConfig::default()
        };
        let n = (rate as usize) * 2;
        let input: Vec<i16> = (0..n)
            .map(|i| {
                let t = i as f32 / rate as f32;
                (((TAU * 55.0 * t).sin() * 0.65 + (TAU * 300.0 * t).sin() * 0.25) * 32768.0).round()
                    as i16
            })
            .collect();
        let (out, _) = run_stream(cfg, rate, &input, &[480, 137, 512, 333]);
        // 1.0s 内 55Hz 与 300Hz 均为整数周期，Goertzel/DFT 幅度正交无泄漏。
        let seg = rate as usize;
        let in_ref = &input[input.len() - seg..];
        let out_ref = &out[out.len() - seg..];
        let a55_in = tone_amp(in_ref, 55.0, rate);
        let a55_out = tone_amp(out_ref, 55.0, rate);
        let a300_in = tone_amp(in_ref, 300.0, rate);
        let a300_out = tone_amp(out_ref, 300.0, rate);
        let ratio55 = a55_out / a55_in.max(1.0);
        let ratio300 = a300_out / a300_in.max(1.0);
        println!("highpass: 55Hz 保留 {ratio55:.4}, 300Hz 保留 {ratio300:.4}");
        assert!(ratio55 < 0.4, "55Hz 衰减不足: 保留比例 {ratio55:.4}");
        assert!(ratio300 > 0.6, "300Hz 保留不足: 保留比例 {ratio300:.4}");
    }

    #[test]
    fn denoise_reduces_white_noise_and_keeps_harmonic_voice() {
        let rate = 48_000u32;
        let cfg = DspConfig {
            denoise: true,
            ..DspConfig::default()
        };
        // A. -38dBFS 稳态高斯白噪声 2 秒
        let mut lcg = Lcg(0xdead_beef_cafe_1234);
        let noise_rms_lin = 10f32.powf(-38.0 / 20.0);
        let noise: Vec<i16> = (0..(rate as usize * 2))
            .map(|_| (lcg.gauss() * noise_rms_lin * 32768.0).round() as i16)
            .collect();
        let (noise_out, _) = run_stream(cfg, rate, &noise, &[160, 320, 137, 512, 99]);
        let skip = (rate as f32 * 0.5) as usize;
        let end = noise_out.len().min(noise.len()) - skip;
        let in_rms = rms(&noise[skip..skip + end]);
        let out_rms = rms(&noise_out[skip..skip + end]);
        let reduction_db = db(in_rms) - db(out_rms);
        println!("denoise: 白噪声降低 {reduction_db:.2} dB");
        assert!(
            reduction_db >= 6.0,
            "白噪声 RMS 降噪不足: 降低 {reduction_db:.2} dB (in={in_rms:.1}, out={out_rms:.1})"
        );

        // B. -20dBFS 的 300~1500Hz 谐波复合人声 2 秒（纯稳态谐波，对噪声底估计最苛刻）
        let harmonics = [300.0f32, 600.0, 900.0, 1200.0, 1500.0];
        let raw: Vec<f32> = (0..(rate as usize * 2))
            .map(|i| {
                let t = i as f32 / rate as f32;
                harmonics
                    .iter()
                    .enumerate()
                    .map(|(h, &f)| (TAU * f * t + h as f32 * 0.4).sin() / (h as f32 + 1.0))
                    .sum::<f32>()
            })
            .collect();
        let raw_rms = (raw.iter().map(|v| v * v).sum::<f32>() / raw.len() as f32).sqrt();
        let target_rms = 10f32.powf(-20.0 / 20.0) * 32768.0;
        let voice: Vec<i16> = raw
            .iter()
            .map(|v| {
                (v * (target_rms / raw_rms))
                    .round()
                    .clamp(-32768.0, 32767.0) as i16
            })
            .collect();
        let (voice_out, _) = run_stream(cfg, rate, &voice, &[256, 137, 480, 321]);
        let vskip = (rate as f32 * 0.3) as usize;
        let vend = voice_out.len().min(voice.len()) - vskip;
        let vin_rms = rms(&voice[vskip..vskip + vend]);
        let vout_rms = rms(&voice_out[vskip..vskip + vend]);
        let retention = vout_rms / vin_rms;
        println!("denoise: 谐波人声 RMS 保留 {retention:.4}");
        assert!(
            retention >= 0.65,
            "谐波人声幅度保留不足: {retention:.4} (in={vin_rms:.1}, out={vout_rms:.1})"
        );
        // 同时检查各谐波频率分量幅度保留率。
        for &f in &harmonics {
            let ai = tone_amp(&voice[vskip..vskip + vend], f, rate);
            let ao = tone_amp(&voice_out[vskip..vskip + vend], f, rate);
            assert!(ao / ai.max(1e-6) >= 0.65, "谐波 {f}Hz 分量被过度削弱");
        }

        // C. 人声叠加同等 -38dBFS 底噪时仍应保留绝大部分人声能量。
        let mut mixed: Vec<i16> = voice
            .iter()
            .zip(noise.iter())
            .map(|(&v, &n)| (i32::from(v) + i32::from(n)).clamp(-32768, 32767) as i16)
            .collect();
        let clean_len = mixed.len();
        let (mixed_out, _) = run_stream(cfg, rate, &mixed, &[333, 1024, 77]);
        mixed.clear();
        let m_in_rms = rms(&voice[vskip..vskip + vend]);
        let m_out_rms = rms(&mixed_out[vskip..vskip + clean_len - vskip]);
        assert!(m_out_rms / m_in_rms >= 0.60);
    }

    #[test]
    fn gate_suppresses_background_and_transitions_smoothly() {
        let rate = 48_000u32;
        let cfg = DspConfig {
            gate: true,
            gate_threshold_db: -40.0,
            ..DspConfig::default()
        };
        let mut lcg = Lcg(777);
        let sec = rate as usize;
        let bg_rms = 10f32.powf(-60.0 / 20.0) * 32768.0; // 比 -40dB 阈值低 20dB
        let mut input = Vec::with_capacity(sec * 3);
        for _ in 0..sec {
            input.push((lcg.gauss() * bg_rms).round() as i16);
        }
        for i in 0..sec {
            let t = i as f32 / rate as f32;
            input.push(
                (((TAU * 350.0 * t).sin() * 0.09 + (TAU * 700.0 * t).sin() * 0.04) * 32768.0)
                    .round() as i16,
            );
        }
        for _ in 0..sec {
            input.push((lcg.gauss() * bg_rms).round() as i16);
        }
        let (out, _) = run_stream(cfg, rate, &input, &[137, 480, 61, 1024, 33]);

        let tail_start = 2 * sec + sec / 5;
        let in_bg_rms = rms(&input[tail_start..]);
        let out_bg_rms = rms(&out[tail_start..out.len().min(input.len())]);
        let atten_db = db(in_bg_rms) - db(out_bg_rms);
        println!("gate: 关门衰减 {atten_db:.2} dB");
        assert!(atten_db >= 20.0, "门关闭段衰减不足: {atten_db:.2} dB");

        let sp_a = sec + rate as usize / 8;
        let sp_b = 2 * sec - rate as usize / 8;
        let in_sp_rms = rms(&input[sp_a..sp_b]);
        let out_sp_rms = rms(&out[sp_a..sp_b]);
        assert!(
            out_sp_rms / in_sp_rms >= 0.85,
            "人声段未正常通过: 保留比例 {:.3}",
            out_sp_rms / in_sp_rms
        );

        let max_step = out
            .windows(2)
            .map(|w| (i32::from(w[1]) - i32::from(w[0])).unsigned_abs())
            .max()
            .unwrap_or(0);
        assert!(max_step < 2000, "门开关过渡出现跳变: 最大相邻差 {max_step}");
    }

    #[test]
    fn agc_boosts_quiet_signal_and_limits_peaks() {
        let rate = 48_000u32;
        let cfg = DspConfig {
            agc: true,
            ..DspConfig::default()
        };
        let amp = 32768.0 * 10f32.powf(-42.0 / 20.0);
        let quiet: Vec<i16> = (0..(rate as usize * 2))
            .map(|i| ((TAU * 220.0 * i as f32 / rate as f32).sin() * amp).round() as i16)
            .collect();
        let (q_out, backlog) = run_stream(cfg, rate, &quiet, &[480, 137, 512]);
        assert!(backlog <= 720);
        let skip = rate as usize / 2;
        let in_rms = rms(&quiet[skip..quiet.len()]);
        let seg_end = q_out.len().min(quiet.len());
        let out_rms = rms(&q_out[skip..seg_end]);
        let real_gain_db = db(out_rms) - db(in_rms);
        println!("agc: 小声信号提升 {real_gain_db:.2} dB");
        assert!(
            real_gain_db >= 8.0,
            "小声信号提升不足: {real_gain_db:.2} dB"
        );
        assert!(q_out.iter().all(|&v| v.unsigned_abs() <= 32500));

        // 先小声把 AGC 增益推高，再突然满量程冲击 + 从一开始就是满量程脉冲两种情形。
        let mut sudden: Vec<i16> = quiet[..rate as usize].to_vec();
        for i in 0..(rate as usize) {
            let t = i as f32 / rate as f32;
            let s = if (i / 240) % 2 == 0 {
                32000.0
            } else {
                -32000.0
            };
            let _ = t;
            sudden.push(s as i16);
        }
        let (s_out, _) = run_stream(cfg, rate, &sudden, &[333, 481, 137]);
        let peak = s_out
            .iter()
            .map(|v| i32::from(v.unsigned_abs()))
            .max()
            .unwrap_or(0);
        assert!(peak <= 32500, "AGC 后级限幅峰值超标: {peak}");

        let full_start: Vec<i16> = (0..(rate as usize))
            .map(|i| if i % 97 == 0 { 32767 } else { -32767 })
            .collect();
        let (f_out, _) = run_stream(cfg, rate, &full_start, &[1024, 33]);
        assert!(f_out.iter().all(|&v| v.unsigned_abs() <= 32500));
    }

    #[test]
    fn apply_clear_voice_removes_dc_limits_peak_and_keeps_length() {
        let rate = 48_000u32;
        let n = rate as usize * 2;
        let mut samples: Vec<i16> = (0..n)
            .map(|i| {
                let t = i as f32 / rate as f32;
                let drift = 2500.0 * (TAU * 2.5 * t).sin();
                let voice = (TAU * 220.0 * t).sin() * 0.16
                    + (TAU * 440.0 * t).sin() * 0.08
                    + (TAU * 2640.0 * t).sin() * 0.03;
                (9500.0 + drift + voice * 32768.0)
                    .round()
                    .clamp(-32768.0, 32767.0) as i16
            })
            .collect();
        let orig_len = samples.len();
        apply_clear_voice(&mut samples, rate);
        assert_eq!(samples.len(), orig_len);
        let peak = samples.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0);
        assert!(peak <= 32500, "峰值超出限制: {peak}");
        let limit_1dbfs = (32768.0 * 10f32.powf(-1.0 / 20.0)) as u32;
        assert!(
            u32::from(peak) <= limit_1dbfs,
            "峰值未控制在 -1.0dBFS 内: {peak}"
        );
        let rms_val = rms(&samples);
        assert!(
            rms_val > 100.0 && rms_val < 20_000.0,
            "RMS 不合理: {rms_val}"
        );
        let mean = samples.iter().map(|&v| f64::from(v)).sum::<f64>() / samples.len() as f64;
        assert!(mean.abs() < 150.0, "直流偏移未去除: mean={mean:.2}");
        // 跳过首尾各 0.2s 后残余直流应更小
        let mid = &samples[rate as usize / 5..n - rate as usize / 5];
        let mid_mean = mid.iter().map(|&v| f64::from(v)).sum::<f64>() / mid.len() as f64;
        assert!(mid_mean.abs() < 100.0, "中段直流残留偏大: {mid_mean:.2}");

        let mut zeros = vec![0i16; 1000];
        apply_clear_voice(&mut zeros, rate);
        assert!(zeros.iter().all(|&v| v == 0));
        apply_clear_voice(&mut [], rate);
    }

    #[test]
    fn preprocess_clear_voice_realtime_length_and_peak() {
        let rate = 48_000u32;
        let cfg = DspConfig {
            clear_voice: true,
            ..DspConfig::default()
        };
        let input: Vec<i16> = (0..50_000)
            .map(|i| ((TAU * 180.0 * i as f32 / rate as f32).sin() * 0.4 * 32768.0) as i16)
            .collect();
        let (out, backlog) = run_stream(cfg, rate, &input, &[137, 481, 1024, 33]);
        assert_eq!(out.len(), input.len());
        assert!(backlog <= 720);
        assert!(out.iter().all(|&v| v.unsigned_abs() <= 32500));
    }

    #[test]
    fn time_stretch_preserves_pitch_and_exact_length() {
        let rate = 48_000u32;
        let input: Vec<i16> = (0..rate as usize)
            .map(|i| (TAU * 440.0 * i as f32 / rate as f32).sin() * 16000.0)
            .map(|v| v.round() as i16)
            .collect();

        for speed in [1.25f32, 0.8] {
            let out = time_stretch(&input, speed, rate);
            let expected = (input.len() as f64 / f64::from(speed)).round() as usize;
            assert_eq!(out.len(), expected, "speed={speed} 输出长度不符");
            let margin = (0.05 * rate as f32) as usize;
            let inner = &out[margin..out.len() - margin];
            let crossings = inner
                .windows(2)
                .filter(|w| (w[0] < 0 && w[1] >= 0) || (w[0] >= 0 && w[1] < 0))
                .count();
            let secs = inner.len() as f64 / f64::from(rate);
            let hz = crossings as f64 / 2.0 / secs;
            println!("time_stretch speed={speed}: 主频 {hz:.2} Hz");
            assert!(
                (hz - 440.0).abs() < 15.0,
                "speed={speed} 变调了: 测得主频 {hz:.2}Hz"
            );
        }

        // 非整周期频率再验证一次不变调稳健性
        let tone333: Vec<i16> = (0..rate as usize)
            .map(|i| (TAU * 333.0 * i as f32 / rate as f32).sin() * 12000.0)
            .map(|v| v.round() as i16)
            .collect();
        for speed in [1.35f32, 0.73] {
            let out = time_stretch(&tone333, speed, rate);
            let margin = (0.05 * rate as f32) as usize;
            let inner = &out[margin..out.len() - margin];
            let crossings = inner
                .windows(2)
                .filter(|w| (w[0] < 0 && w[1] >= 0) || (w[0] >= 0 && w[1] < 0))
                .count();
            let hz = crossings as f64 / 2.0 / (inner.len() as f64 / f64::from(rate));
            assert!(
                (hz - 333.0).abs() < 15.0,
                "333Hz 在 speed={speed} 下偏移到 {hz:.2}Hz"
            );
        }

        assert_eq!(time_stretch(&input, 1.0, rate), input);
        assert_eq!(time_stretch(&input, 1.00005, rate), input);
        assert!(time_stretch(&[], 1.25, rate).is_empty());
        assert!(time_stretch(&[], 0.5, rate).is_empty());

        let o05 = time_stretch(&input, 0.5, rate);
        let o20 = time_stretch(&input, 2.0, rate);
        let ratio = o05.len() as f64 / o20.len() as f64;
        assert!(
            (ratio - 4.0).abs() < 0.01 * 4.0,
            "0.5 与 2.0 长度比异常: {ratio}"
        );
        assert!((o05.len() as f64 - input.len() as f64 * 2.0).abs() < input.len() as f64 * 0.01);
        assert!((o20.len() as f64 - input.len() as f64 * 0.5).abs() < input.len() as f64 * 0.01);

        // 超范围 clamp 与极短输入不崩且长度正确
        assert_eq!(time_stretch(&input, 0.1, rate).len(), o05.len());
        assert_eq!(time_stretch(&input, 5.0, rate).len(), o20.len());
        let tiny = vec![100i16, -200, 300, -400, 500];
        assert_eq!(time_stretch(&tiny, 2.0, rate).len(), 3);
        assert_eq!(time_stretch(&tiny, 0.5, rate).len(), 10);
    }

    #[test]
    fn tiny_input_and_alternative_rates_keep_exact_length() {
        for rate in [16_000u32, 44_100, 48_000] {
            let cfg = DspConfig {
                denoise: true,
                highpass: true,
                agc: true,
                gate: true,
                gate_threshold_db: -50.0,
                clear_voice: true,
            };
            for total in [0usize, 1, 5, 17, 63, 128, 511, 700, 5003] {
                let input: Vec<i16> = (0..total)
                    .map(|i| ((i * 37 % 2000) as i16) - 1000)
                    .collect();
                let mut pp = Preprocess::new(cfg, rate);
                let mut out = Vec::new();
                // 切成不规则小块送入
                let mut pos = 0;
                for chunk in [3usize, 1, 17, 64, 5, 129] {
                    if pos >= input.len() {
                        break;
                    }
                    let n = chunk.min(input.len() - pos);
                    pp.process(&input[pos..pos + n], &mut out);
                    pos += n;
                }
                if pos < input.len() {
                    pp.process(&input[pos..], &mut out);
                }
                pp.finish(&mut out);
                assert_eq!(out.len(), total, "rate={rate}, total={total} 输出长度不符");
            }
        }
    }

    #[test]
    fn crossfade_join_and_silence_regions_behavior() {
        let mut base = vec![6000i16; 2000];
        let next = vec![-6000i16; 2000];
        crossfade_join(&mut base, &next, 300);
        assert_eq!(base.len(), 3700);
        let max_step = base
            .windows(2)
            .map(|w| (i32::from(w[1]) - i32::from(w[0])).unsigned_abs())
            .max()
            .unwrap_or(0);
        assert!(max_step < 200, "拼接淡入淡出不平滑: 最大跳变 {max_step}");

        let mut empty = Vec::new();
        crossfade_join(&mut empty, &[1, 2, 3], 10);
        assert_eq!(empty, vec![1, 2, 3]);

        // 10s、每 bin 10ms：0.2s 静音不应识别，0.8s 静音应识别，首尾区间也在 0..1 坐标系。
        let mut peaks = vec![0.2f32; 1000];
        for p in &mut peaks[100..120] {
            *p = 0.0005; // 1.0..1.2s = 0.2s
        }
        for p in &mut peaks[300..380] {
            *p = 0.0005; // 3.0..3.8s = 0.8s
        }
        for p in &mut peaks[950..] {
            *p = 0.0005; // 9.5..10.0s 尾部 0.5s
        }
        let regions = detect_silence_regions(&peaks, 10.0, -45.0, 500);
        for &(a, b) in &regions {
            assert!(a >= 0.0 && b <= 1.0 && b > a, "区间越界或倒置: ({a}, {b})");
        }
        assert_eq!(
            regions.len(),
            2,
            "应只识别 0.8s 与 0.5s 两段静音: {regions:?}"
        );
        assert!((regions[0].0 - 0.3).abs() < 0.002 && (regions[0].1 - 0.38).abs() < 0.002);
        assert!(regions.iter().all(|&(a, _)| a > 0.2 || a > 0.9));
    }
}
