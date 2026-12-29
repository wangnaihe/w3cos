//! Sample-rate DSP for Web Audio processing nodes.
//!
//! No extra crates: biquad/IIR, delay, compressor, waveshaper, overlap-add
//! convolution and the analyser FFT are all implemented here so ordinary AOT
//! linkage does not pick up an FFT library.

use std::f64::consts::PI;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BiquadType {
    Lowpass,
    Highpass,
    Bandpass,
    Lowshelf,
    Highshelf,
    Peaking,
    Notch,
    Allpass,
}

impl BiquadType {
    pub fn parse(name: &str) -> Self {
        match name {
            "highpass" => Self::Highpass,
            "bandpass" => Self::Bandpass,
            "lowshelf" => Self::Lowshelf,
            "highshelf" => Self::Highshelf,
            "peaking" => Self::Peaking,
            "notch" => Self::Notch,
            "allpass" => Self::Allpass,
            _ => Self::Lowpass,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct BiquadCoeffs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl BiquadCoeffs {
    pub fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
        }
    }
}

/// Web Audio filter characteristics (https://webaudio.github.io/web-audio-api/#filters-characteristics).
pub fn biquad_coeffs(
    kind: BiquadType,
    sample_rate: f64,
    frequency: f64,
    q: f64,
    gain_db: f64,
) -> BiquadCoeffs {
    let nyquist = sample_rate.max(1.0) / 2.0;
    let f0 = frequency.clamp(0.0, nyquist);
    if f0 <= 0.0 && matches!(kind, BiquadType::Lowpass) {
        return BiquadCoeffs::identity();
    }
    let w0 = 2.0 * PI * f0 / sample_rate.max(1.0);
    let cos_w0 = w0.cos();
    let sin_w0 = w0.sin();
    let q = if q.abs() < 1e-12 { 1e-12 } else { q };
    let alpha = sin_w0 / (2.0 * q);
    let a = 10f64.powf(gain_db / 40.0);
    let (b0, b1, b2, a0, a1, a2) = match kind {
        BiquadType::Lowpass => (
            (1.0 - cos_w0) / 2.0,
            1.0 - cos_w0,
            (1.0 - cos_w0) / 2.0,
            1.0 + alpha,
            -2.0 * cos_w0,
            1.0 - alpha,
        ),
        BiquadType::Highpass => (
            (1.0 + cos_w0) / 2.0,
            -(1.0 + cos_w0),
            (1.0 + cos_w0) / 2.0,
            1.0 + alpha,
            -2.0 * cos_w0,
            1.0 - alpha,
        ),
        BiquadType::Bandpass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos_w0, 1.0 - alpha),
        BiquadType::Notch => (
            1.0,
            -2.0 * cos_w0,
            1.0,
            1.0 + alpha,
            -2.0 * cos_w0,
            1.0 - alpha,
        ),
        BiquadType::Allpass => (
            1.0 - alpha,
            -2.0 * cos_w0,
            1.0 + alpha,
            1.0 + alpha,
            -2.0 * cos_w0,
            1.0 - alpha,
        ),
        BiquadType::Peaking => (
            1.0 + alpha * a,
            -2.0 * cos_w0,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * cos_w0,
            1.0 - alpha / a,
        ),
        BiquadType::Lowshelf => {
            let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
            (
                a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
                2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0),
                a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
                (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
                -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0),
                (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
            )
        }
        BiquadType::Highshelf => {
            let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
            (
                a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0),
                a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
                (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
                2.0 * ((a - 1.0) - (a + 1.0) * cos_w0),
                (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
            )
        }
    };
    if a0.abs() < 1e-18 {
        return BiquadCoeffs::identity();
    }
    BiquadCoeffs {
        b0: b0 / a0,
        b1: b1 / a0,
        b2: b2 / a0,
        a1: a1 / a0,
        a2: a2 / a0,
    }
}

/// Direct-form I state per channel: x1, x2, y1, y2.
pub fn biquad_process(
    input: &[f32],
    output: &mut [f32],
    coeffs: &BiquadCoeffs,
    state: &mut [f32; 4],
) {
    let mut x1 = state[0];
    let mut x2 = state[1];
    let mut y1 = state[2];
    let mut y2 = state[3];
    let b0 = coeffs.b0 as f32;
    let b1 = coeffs.b1 as f32;
    let b2 = coeffs.b2 as f32;
    let a1 = coeffs.a1 as f32;
    let a2 = coeffs.a2 as f32;
    for (sample, dest) in input.iter().zip(output.iter_mut()) {
        let x0 = *sample;
        let y0 = b0 * x0 + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
        x2 = x1;
        x1 = x0;
        y2 = y1;
        y1 = y0;
        *dest = y0;
    }
    state[0] = x1;
    state[1] = x2;
    state[2] = y1;
    state[3] = y2;
}

pub fn biquad_frequency_response(
    coeffs: &BiquadCoeffs,
    sample_rate: f64,
    frequency: f64,
) -> (f32, f32) {
    transfer_response(
        &[coeffs.b0, coeffs.b1, coeffs.b2],
        &[1.0, coeffs.a1, coeffs.a2],
        sample_rate,
        frequency,
    )
}

pub fn iir_process(
    input: &[f32],
    output: &mut [f32],
    feedforward: &[f64],
    feedback: &[f64],
    xhist: &mut Vec<f32>,
    yhist: &mut Vec<f32>,
) {
    let a0 = feedback.first().copied().unwrap_or(1.0);
    if a0.abs() < 1e-18 {
        output[..input.len()].fill(0.0);
        return;
    }
    if xhist.len() < feedforward.len() {
        xhist.resize(feedforward.len(), 0.0);
    }
    if yhist.len() < feedback.len() {
        yhist.resize(feedback.len(), 0.0);
    }
    for (sample, dest) in input.iter().zip(output.iter_mut()) {
        xhist[0] = *sample;
        let mut acc = 0.0;
        for (coeff, x) in feedforward.iter().zip(xhist.iter()) {
            acc += coeff * f64::from(*x);
        }
        for (coeff, y) in feedback.iter().zip(yhist.iter()).skip(1) {
            acc -= coeff * f64::from(*y);
        }
        let y0 = (acc / a0) as f32;
        *dest = y0;
        yhist[0] = y0;
        for index in (1..xhist.len()).rev() {
            xhist[index] = xhist[index - 1];
        }
        for index in (1..yhist.len()).rev() {
            yhist[index] = yhist[index - 1];
        }
    }
}

pub fn iir_frequency_response(
    feedforward: &[f64],
    feedback: &[f64],
    sample_rate: f64,
    frequency: f64,
) -> (f32, f32) {
    transfer_response(feedforward, feedback, sample_rate, frequency)
}

fn transfer_response(b: &[f64], a: &[f64], sample_rate: f64, frequency: f64) -> (f32, f32) {
    let w = 2.0 * PI * frequency / sample_rate.max(1.0);
    let (mut br, mut bi) = (0.0, 0.0);
    let (mut ar, mut ai) = (0.0, 0.0);
    for (k, coeff) in b.iter().enumerate() {
        let angle = w * k as f64;
        br += coeff * angle.cos();
        bi -= coeff * angle.sin();
    }
    for (k, coeff) in a.iter().enumerate() {
        let angle = w * k as f64;
        ar += coeff * angle.cos();
        ai -= coeff * angle.sin();
    }
    let denom = ar * ar + ai * ai;
    if denom < 1e-30 {
        return (f32::NAN, f32::NAN);
    }
    let re = (br * ar + bi * ai) / denom;
    let im = (bi * ar - br * ai) / denom;
    let mag = (re * re + im * im).sqrt() as f32;
    let phase = im.atan2(re) as f32;
    (mag, phase)
}

pub fn delay_tick(input: f32, delay_samples: f64, line: &mut [f32], write: usize) -> f32 {
    let len = line.len();
    if len == 0 {
        return input;
    }
    let delay_samples = delay_samples.clamp(0.0, (len - 1) as f64);
    line[write % len] = input;
    if delay_samples <= 0.0 {
        return input;
    }
    let read = write as f64 - delay_samples;
    let read = if read < 0.0 { read + len as f64 } else { read };
    let i0 = read.floor() as usize % len;
    let i1 = (i0 + 1) % len;
    let frac = (read - read.floor()) as f32;
    line[i0] + (line[i1] - line[i0]) * frac
}

/// Peak detector + soft-knee compressor. `reduction_db` is the last-frame
/// gain reduction (negative when compressing).
pub fn compress(
    input: &[Vec<f32>],
    sample_rate: f64,
    threshold: f32,
    knee: f32,
    ratio: f32,
    attack: f32,
    release: f32,
    detector: &mut f32,
) -> (Vec<Vec<f32>>, f32) {
    let frames = input.first().map(Vec::len).unwrap_or(0);
    let channels = input.len().max(1);
    let mut output = vec![vec![0.0f32; frames]; channels];
    if frames == 0 {
        return (output, 0.0);
    }
    let attack_s = attack.max(0.0) as f64;
    let release_s = release.max(0.0) as f64;
    let attack_coeff = if attack_s <= 0.0 {
        1.0
    } else {
        1.0 - (-1.0 / (attack_s * sample_rate.max(1.0))).exp()
    };
    let release_coeff = if release_s <= 0.0 {
        1.0
    } else {
        1.0 - (-1.0 / (release_s * sample_rate.max(1.0))).exp()
    };
    let makeup = makeup_gain(threshold, knee, ratio);
    let mut reduction = 0.0f32;
    for frame in 0..frames {
        let mut peak = 0.0f32;
        for channel in input {
            peak = peak.max(channel[frame].abs());
        }
        let peak_db = lin_to_db(peak);
        let compressed = compression_curve(peak_db, threshold, knee, ratio);
        let desired = compressed - peak_db;
        if desired < *detector {
            *detector += ((desired - *detector) as f64 * attack_coeff) as f32;
        } else {
            *detector += ((desired - *detector) as f64 * release_coeff) as f32;
        }
        reduction = *detector;
        let gain = db_to_lin(*detector + makeup);
        for channel in 0..channels {
            let sample = input.get(channel).map(|c| c[frame]).unwrap_or(0.0);
            output[channel][frame] = sample * gain;
        }
    }
    (output, reduction)
}

fn compression_curve(input_db: f32, threshold: f32, knee: f32, ratio: f32) -> f32 {
    let ratio = ratio.max(1.0);
    let knee = knee.max(0.0);
    if knee > 0.0 && input_db > threshold - knee / 2.0 && input_db < threshold + knee / 2.0 {
        let x = input_db - threshold + knee / 2.0;
        input_db + (1.0 / ratio - 1.0) * x * x / (2.0 * knee)
    } else if input_db > threshold {
        threshold + (input_db - threshold) / ratio
    } else {
        input_db
    }
}

fn makeup_gain(threshold: f32, knee: f32, ratio: f32) -> f32 {
    let full_scale = compression_curve(0.0, threshold, knee, ratio);
    -full_scale
}

fn lin_to_db(value: f32) -> f32 {
    20.0 * value.max(1e-10).log10()
}

fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Oversample {
    None,
    TwoX,
    FourX,
}

impl Oversample {
    pub fn parse(name: &str) -> Self {
        match name {
            "2x" => Self::TwoX,
            "4x" => Self::FourX,
            _ => Self::None,
        }
    }
}

pub fn waveshape(input: &[f32], curve: &[f32], oversample: Oversample) -> Vec<f32> {
    if curve.len() < 2 {
        return input.to_vec();
    }
    match oversample {
        Oversample::None => input
            .iter()
            .map(|sample| curve_at(curve, *sample))
            .collect(),
        Oversample::TwoX => oversampled(input, curve, 2),
        Oversample::FourX => oversampled(input, curve, 4),
    }
}

fn oversampled(input: &[f32], curve: &[f32], factor: usize) -> Vec<f32> {
    let mut up = vec![0.0f32; input.len() * factor];
    for (index, sample) in input.iter().enumerate() {
        let next = input.get(index + 1).copied().unwrap_or(*sample);
        for step in 0..factor {
            let t = step as f32 / factor as f32;
            up[index * factor + step] = curve_at(curve, sample + (next - sample) * t);
        }
    }
    let mut down = vec![0.0f32; input.len()];
    for (index, dest) in down.iter_mut().enumerate() {
        let mut sum = 0.0;
        for step in 0..factor {
            sum += up[index * factor + step];
        }
        *dest = sum / factor as f32;
    }
    down
}

fn curve_at(curve: &[f32], x: f32) -> f32 {
    let n = curve.len();
    let position = (n - 1) as f32 * (x + 1.0) / 2.0;
    if position <= 0.0 {
        return curve[0];
    }
    if position >= (n - 1) as f32 {
        return curve[n - 1];
    }
    let index = position.floor() as usize;
    let frac = position - index as f32;
    curve[index] + (curve[index + 1] - curve[index]) * frac
}

/// Impulse-response scale from the Web Audio `normalize` flag.
pub fn convolver_scale(ir: &[Vec<f32>], sample_rate: f64, normalize: bool) -> f32 {
    if !normalize {
        return 1.0;
    }
    let mut energy = 0.0f64;
    for channel in ir {
        for sample in channel {
            energy += f64::from(*sample) * f64::from(*sample);
        }
    }
    if energy <= 0.0 {
        return 1.0;
    }
    (1.0 / (energy / sample_rate.max(1.0)).sqrt()) as f32
}

/// Direct (time-domain) convolution of one quantum. `overlap` holds the tail
/// written into the next quantum. Fine for typical IR lengths in tests and
/// short real-time impulses; long IRs stay correct, just more work per block.
pub fn convolve_block(
    input: &[Vec<f32>],
    ir: &[Vec<f32>],
    scale: f32,
    overlap: &mut Vec<Vec<f32>>,
) -> Vec<Vec<f32>> {
    let frames = input.first().map(Vec::len).unwrap_or(0);
    let in_ch = input.len().max(1);
    let ir_ch = ir.len().max(1);
    let out_ch = in_ch.max(ir_ch);
    let ir_len = ir.first().map(Vec::len).unwrap_or(0);
    if frames == 0 || ir_len == 0 {
        return vec![vec![0.0; frames]; out_ch];
    }
    let tail = ir_len.saturating_sub(1);
    if overlap.len() != out_ch {
        *overlap = vec![vec![0.0; tail]; out_ch];
    }
    for channel in overlap.iter_mut() {
        if channel.len() < tail {
            channel.resize(tail, 0.0);
        }
    }
    let mut output = vec![vec![0.0f32; frames]; out_ch];
    for out in 0..out_ch {
        let ir_channel = &ir[out.min(ir_ch - 1)];
        let in_channel = &input[out.min(in_ch - 1)];
        for n in 0..frames {
            let mut acc = 0.0f32;
            for k in 0..ir_len {
                let x = if n >= k { in_channel[n - k] } else { 0.0 };
                acc += x * ir_channel[k] * scale;
            }
            let delayed = overlap[out].get(n).copied().unwrap_or(0.0);
            output[out][n] = acc + delayed;
        }
        let mut next = vec![0.0f32; tail];
        for n in 0..tail {
            let mut acc = 0.0f32;
            for k in (n + 1)..ir_len {
                let x_index = frames + n - k;
                if x_index < frames {
                    acc += in_channel[x_index] * ir_channel[k] * scale;
                }
            }
            next[n] = acc;
        }
        overlap[out] = next;
    }
    output
}

#[derive(Clone, Debug)]
pub struct AnalyserBuffer {
    inner: Arc<Mutex<AnalyserInner>>,
}

#[derive(Debug)]
struct AnalyserInner {
    time: Vec<f32>,
    write: usize,
    fft_size: usize,
    prev_mag: Vec<f32>,
}

impl AnalyserBuffer {
    pub fn new(fft_size: usize) -> Self {
        let fft_size = fft_size.clamp(32, 32768).next_power_of_two();
        Self {
            inner: Arc::new(Mutex::new(AnalyserInner {
                time: vec![0.0; fft_size],
                write: 0,
                fft_size,
                prev_mag: vec![0.0; fft_size / 2],
            })),
        }
    }

    pub fn set_fft_size(&self, fft_size: usize) {
        let fft_size = fft_size.clamp(32, 32768).next_power_of_two();
        if let Ok(mut inner) = self.inner.lock() {
            if inner.fft_size == fft_size {
                return;
            }
            inner.fft_size = fft_size;
            inner.time = vec![0.0; fft_size];
            inner.write = 0;
            inner.prev_mag = vec![0.0; fft_size / 2];
        }
    }

    pub fn write_mono(&self, samples: &[f32]) {
        if let Ok(mut inner) = self.inner.lock() {
            let len = inner.fft_size;
            if inner.time.len() != len {
                inner.time.resize(len, 0.0);
            }
            for sample in samples {
                let index = inner.write % len;
                inner.time[index] = *sample;
                inner.write += 1;
            }
        }
    }

    pub fn time_domain(&self) -> Vec<f32> {
        let Ok(inner) = self.inner.lock() else {
            return Vec::new();
        };
        let len = inner.fft_size;
        let mut out = vec![0.0f32; len];
        for index in 0..len {
            let pos = inner.write.saturating_sub(len) + index;
            out[index] = inner.time.get(pos % len).copied().unwrap_or(0.0);
        }
        out
    }

    pub fn float_frequency(&self, smoothing: f32, min_db: f32, max_db: f32) -> Vec<f32> {
        let time = self.time_domain();
        let bins = time.len() / 2;
        if bins == 0 {
            return Vec::new();
        }
        let mag = fft_magnitudes_db(&time);
        let Ok(mut inner) = self.inner.lock() else {
            return mag;
        };
        if inner.prev_mag.len() != bins {
            inner.prev_mag = vec![0.0; bins];
        }
        let smoothing = smoothing.clamp(0.0, 1.0);
        for (index, value) in mag.iter().enumerate() {
            let previous = inner.prev_mag[index];
            let smoothed = if previous == 0.0 && *value == f32::NEG_INFINITY {
                f32::NEG_INFINITY
            } else {
                let current = if value.is_finite() { *value } else { min_db };
                let prev = if previous.is_finite() {
                    previous
                } else {
                    min_db
                };
                smoothing * prev + (1.0 - smoothing) * current
            };
            inner.prev_mag[index] = smoothed;
        }
        inner
            .prev_mag
            .iter()
            .map(|value| value.clamp(min_db, max_db))
            .collect()
    }
}

fn fft_magnitudes_db(time: &[f32]) -> Vec<f32> {
    let n = time.len();
    let bins = n / 2;
    let mut re: Vec<f32> = time
        .iter()
        .enumerate()
        .map(|(index, sample)| *sample * blackman(index, n))
        .collect();
    let mut im = vec![0.0f32; n];
    fft(&mut re, &mut im);
    (0..bins)
        .map(|k| {
            let mag = (re[k] * re[k] + im[k] * im[k]).sqrt() / n as f32;
            if mag <= 1e-20 {
                f32::NEG_INFINITY
            } else {
                20.0 * mag.log10()
            }
        })
        .collect()
}

fn blackman(index: usize, n: usize) -> f32 {
    if n <= 1 {
        return 1.0;
    }
    let x = 2.0 * PI * index as f64 / (n - 1) as f64;
    (0.42 - 0.5 * x.cos() + 0.08 * (2.0 * x).cos()) as f32
}

fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    if n == 0 || !n.is_power_of_two() {
        return;
    }
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let half = len / 2;
        let angle = -2.0 * PI / len as f64;
        let (wlen_re, wlen_im) = (angle.cos() as f32, angle.sin() as f32);
        let mut i = 0;
        while i < n {
            let mut w_re = 1.0f32;
            let mut w_im = 0.0f32;
            for k in 0..half {
                let u_re = re[i + k];
                let u_im = im[i + k];
                let v_re = re[i + k + half] * w_re - im[i + k + half] * w_im;
                let v_im = re[i + k + half] * w_im + im[i + k + half] * w_re;
                re[i + k] = u_re + v_re;
                im[i + k] = u_im + v_im;
                re[i + k + half] = u_re - v_re;
                im[i + k + half] = u_im - v_im;
                let next_re = w_re * wlen_re - w_im * wlen_im;
                w_im = w_re * wlen_im + w_im * wlen_re;
                w_re = next_re;
            }
            i += len;
        }
        len *= 2;
    }
}

pub fn byte_from_float_frequency(db: f32, min_db: f32, max_db: f32) -> u8 {
    if !db.is_finite() {
        return 0;
    }
    let span = (max_db - min_db).max(1e-6);
    ((255.0 * (db - min_db) / span).clamp(0.0, 255.0)) as u8
}

pub fn byte_from_time_domain(sample: f32) -> u8 {
    ((128.0 * (sample + 1.0)).clamp(0.0, 255.0)) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_iir_passes_samples_through() {
        let input = [0.25, -0.5, 0.125];
        let mut output = [0.0; 3];
        let mut x = Vec::new();
        let mut y = Vec::new();
        iir_process(&input, &mut output, &[1.0], &[1.0], &mut x, &mut y);
        assert_eq!(output, input);
    }

    #[test]
    fn waveshaper_identity_curve_is_linear() {
        let curve: Vec<f32> = (0..5).map(|i| -1.0 + i as f32 * 0.5).collect();
        let out = waveshape(&[0.0, 0.5, -1.0, 1.0], &curve, Oversample::None);
        assert!((out[0]).abs() < 1e-6);
        assert!((out[1] - 0.5).abs() < 1e-6);
        assert!((out[2] + 1.0).abs() < 1e-6);
        assert!((out[3] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn impulse_convolver_is_passthrough() {
        let input = vec![vec![0.25, -0.5, 0.125]];
        let ir = vec![vec![1.0]];
        let mut overlap = Vec::new();
        let out = convolve_block(&input, &ir, 1.0, &mut overlap);
        assert_eq!(out[0], vec![0.25, -0.5, 0.125]);
    }

    #[test]
    fn analyser_records_time_domain_and_dc_frequency() {
        let buffer = AnalyserBuffer::new(32);
        buffer.write_mono(&[1.0; 32]);
        let time = buffer.time_domain();
        assert_eq!(time.len(), 32);
        assert!(time.iter().all(|sample| (*sample - 1.0).abs() < 1e-6));
        let freq = buffer.float_frequency(0.0, -100.0, 0.0);
        assert!(freq[0] > freq[1], "DC bin should dominate a constant");
    }

    #[test]
    fn biquad_lowpass_dc_gain_is_unity() {
        let coeffs = biquad_coeffs(BiquadType::Lowpass, 8_000.0, 1_000.0, 1.0, 0.0);
        let (mag, _) = biquad_frequency_response(&coeffs, 8_000.0, 0.0);
        assert!((mag - 1.0).abs() < 1e-4, "{mag}");
        let mut state = [0.0; 4];
        let input = [1.0; 64];
        let mut output = [0.0; 64];
        biquad_process(&input, &mut output, &coeffs, &mut state);
        assert!((output[63] - 1.0).abs() < 1e-3, "{}", output[63]);
    }
}
