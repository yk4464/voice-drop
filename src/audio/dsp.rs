use crate::config::DspConfig;

pub struct Preprocess;

impl Preprocess {
    pub fn new(_config: DspConfig, _rate: u32) -> Self {
        Self
    }

    pub fn process(&mut self, input: &[i16], out: &mut Vec<i16>) {
        out.extend_from_slice(input);
    }

    pub fn finish(&mut self, _out: &mut Vec<i16>) {}
}

pub fn apply_clear_voice(_samples: &mut [i16], _rate: u32) {}

pub fn time_stretch(input: &[i16], speed: f32, _rate: u32) -> Vec<i16> {
    if input.is_empty() {
        return Vec::new();
    }
    let speed = speed.clamp(0.25, 4.0);
    let len = ((input.len() as f64) / f64::from(speed)).round().max(1.0) as usize;
    (0..len)
        .map(|i| {
            let pos = (i as f64) * f64::from(speed);
            let a = pos.floor() as usize;
            let b = (a + 1).min(input.len() - 1);
            let t = (pos - a as f64) as f32;
            (f32::from(input[a.min(input.len() - 1)]) * (1. - t) + f32::from(input[b]) * t)
                .round() as i16
        })
        .collect()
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
