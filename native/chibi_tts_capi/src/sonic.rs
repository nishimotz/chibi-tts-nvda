//! Pure-Rust mono f32 port of Bill Cox's Sonic Library (Apache-2.0).
//!
//! Performs pitch-preserving time stretching (PICOLA for 0.5x..2.0x, fractional
//! pitch-period overlap-add for >=2.0x and <=0.5x) so high-speed screen-reader
//! speech stays sharp without collapsing phoneme durations inside the TTS model.

const MIN_PITCH: u32 = 65;
const MAX_PITCH: u32 = 400;
const AMDF_FREQ: u32 = 4000;

struct PitchTracker {
    min_period: usize,
    max_period: usize,
    max_required: usize,
    skip: usize,
    prev_period: usize,
    prev_min_diff: f32,
    down_buf: Vec<f32>,
}

impl PitchTracker {
    fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(1000);
        let min_period = (sr / MAX_PITCH).max(1) as usize;
        let max_period = (sr / MIN_PITCH).max(min_period as u32 + 1) as usize;
        let max_required = 2 * max_period;
        let skip = if sr > AMDF_FREQ {
            (sr / AMDF_FREQ).max(1) as usize
        } else {
            1
        };
        let down_len = max_required / skip;
        Self {
            min_period,
            max_period,
            max_required,
            skip,
            prev_period: 0,
            prev_min_diff: 0.0,
            down_buf: vec![0.0; down_len],
        }
    }

    fn down_sample(&mut self, samples: &[f32]) {
        let skip = self.skip;
        let inv = 1.0 / skip as f32;
        for (i, dst) in self.down_buf.iter_mut().enumerate() {
            let start = i * skip;
            let sum: f32 = samples[start..start + skip].iter().sum();
            *dst = sum * inv;
        }
    }

    fn find_in_range(samples: &[f32], min_period: usize, max_period: usize) -> (usize, f32, f32) {
        let mut best_period = min_period;
        let mut min_diff = f32::INFINITY;
        let mut max_diff = 0.0f32;
        let max_p = max_period.min(samples.len() / 2);
        let min_p = min_period.min(max_p).max(1);
        for period in min_p..=max_p {
            let mut diff = 0.0f32;
            for i in 0..period {
                diff += (samples[i] - samples[i + period]).abs();
            }
            let norm = diff / period as f32;
            // Require a small improvement before replacing with a longer period so
            // floating-point noise does not jump to a 2x subharmonic on pure tones.
            if best_period == min_period && !min_diff.is_finite() || norm < min_diff * 0.999 {
                min_diff = norm;
                best_period = period;
            }
            if norm > max_diff {
                max_diff = norm;
            }
        }
        if !min_diff.is_finite() {
            min_diff = 0.0;
        }
        (best_period, min_diff, max_diff)
    }

    fn prev_period_better(&self, min_diff: f32, max_diff: f32, prefer_new: bool) -> bool {
        if min_diff == 0.0 || self.prev_period == 0 {
            return false;
        }
        if prefer_new {
            if max_diff > min_diff * 3.0 {
                return false;
            }
            if min_diff * 2.0 <= self.prev_min_diff * 3.0 {
                return false;
            }
        } else if min_diff <= self.prev_min_diff {
            return false;
        }
        true
    }

    fn find_period(&mut self, samples: &[f32], prefer_new: bool) -> usize {
        let (period, min_diff, max_diff) = if self.skip == 1 {
            Self::find_in_range(samples, self.min_period, self.max_period)
        } else {
            self.down_sample(samples);
            let coarse_min = (self.min_period / self.skip).max(1);
            let coarse_max = (self.max_period / self.skip).max(coarse_min);
            let (coarse, _, _) = Self::find_in_range(&self.down_buf, coarse_min, coarse_max);
            let center = coarse * self.skip;
            let fine_min = center.saturating_sub(self.skip << 2).max(self.min_period);
            let fine_max = (center + (self.skip << 2)).min(self.max_period);
            Self::find_in_range(samples, fine_min, fine_max)
        };
        let ret = if self.prev_period_better(min_diff, max_diff, prefer_new) {
            self.prev_period
        } else {
            period
        };
        self.prev_min_diff = min_diff;
        self.prev_period = period;
        ret
    }
}

#[inline]
fn overlap_add(out: &mut Vec<f32>, ramp_down: &[f32], ramp_up: &[f32], num_samples: usize) {
    let inv = 1.0 / num_samples as f32;
    for t in 0..num_samples {
        let u = t as f32;
        let d = (num_samples - t) as f32;
        out.push((ramp_down[t] * d + ramp_up[t] * u) * inv);
    }
}

/// Time-stretch mono `input` audio at `sample_rate` by `speed` while preserving pitch.
/// `speed > 1.0` speeds up, `speed < 1.0` slows down.
pub fn change_speed(input: &[f32], sample_rate: u32, speed: f32) -> Vec<f32> {
    if input.is_empty() || (speed - 1.0).abs() < 1e-3 {
        return input.to_vec();
    }
    let speed = speed.clamp(0.25, 6.0);
    let expected = ((input.len() as f64) / (speed as f64)).round() as usize;
    let mut tracker = PitchTracker::new(sample_rate);
    let max_required = tracker.max_required;

    // Pad with silence to flush the entire input buffer cleanly (mirrors sonicFlushStream).
    let mut buf = Vec::with_capacity(input.len() + 2 * max_required);
    buf.extend_from_slice(input);
    buf.resize(input.len() + 2 * max_required, 0.0);

    let mut out = Vec::with_capacity(expected + max_required);
    let mut position: usize = 0;
    let mut time_error: f64 = 0.0;
    let speed_f64 = speed as f64;

    while position + max_required <= buf.len() {
        let samples = &buf[position..];
        if (speed > 1.0 && speed < 2.0 && time_error < 0.0)
            || (speed < 1.0 && speed > 0.5 && time_error > 0.0)
        {
            let avail = buf.len() - position;
            let to_copy_f = 1.0 - time_error * speed_f64 / (speed_f64 - 1.0);
            let to_copy = if to_copy_f <= 0.0 {
                0
            } else {
                (to_copy_f as usize).min(avail)
            };
            if to_copy == 0 {
                // Ensure forward progress if floating-point rounding gives 0.
                time_error = 0.0;
                continue;
            }
            out.extend_from_slice(&samples[..to_copy]);
            time_error += (to_copy as f64) * (speed_f64 - 1.0) / speed_f64;
            position += to_copy;
        } else {
            let period = tracker.find_period(samples, true);
            if speed > 1.0 {
                let new_samples = if speed >= 2.0 {
                    ((period as f32) / (speed - 1.0)).max(1.0) as usize
                } else {
                    period
                };
                let new_samples = new_samples.min(period);
                overlap_add(&mut out, samples, &samples[period..], new_samples);
                position += period + new_samples;
                if speed < 2.0 {
                    time_error += (new_samples as f64) - ((period + new_samples) as f64) / speed_f64;
                }
            } else {
                let new_samples = if speed <= 0.5 {
                    ((period as f32) * speed / (1.0 - speed)).max(1.0) as usize
                } else {
                    period
                };
                let new_samples = new_samples.min(period);
                out.extend_from_slice(&samples[..period]);
                overlap_add(&mut out, &samples[period..], samples, new_samples);
                position += new_samples;
                if speed > 0.5 {
                    time_error += ((period + new_samples) as f64) - (new_samples as f64) / speed_f64;
                }
            }
        }
    }

    if out.len() > expected {
        out.truncate(expected);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(sample_rate: u32, freq: f32, seconds: f32) -> Vec<f32> {
        let n = (sample_rate as f32 * seconds) as usize;
        (0..n)
            .map(|i| 0.5 * (2.0 * std::f32::consts::PI * freq * i as f32 / sample_rate as f32).sin())
            .collect()
    }

    #[test]
    fn duration_scales_across_speeds() {
        let sr = 24000;
        let input = sine(sr, 200.0, 1.0);
        for speed in [0.5f32, 0.75, 1.0, 1.5, 2.0, 2.5, 3.0, 4.0] {
            let out = change_speed(&input, sr, speed);
            let want = input.len() as f64 / speed as f64;
            let err = (out.len() as f64 - want).abs() / want;
            assert!(err < 0.03, "speed {speed}: got {} want {:.0} (err {:.3})", out.len(), want, err);
        }
    }

    #[test]
    fn pitch_is_preserved_at_2_5x() {
        let sr = 24000;
        let input = sine(sr, 200.0, 1.0);
        let out = change_speed(&input, sr, 2.5);
        // Count positive-going zero crossings across the middle half to verify fundamental frequency.
        let start = out.len() / 4;
        let end = out.len() * 3 / 4;
        let crossings: Vec<usize> = (start..end - 1)
            .filter(|&i| out[i] <= 0.0 && out[i + 1] > 0.0)
            .collect();
        let est_hz = (crossings.len() - 1) as f32 * sr as f32 / (crossings.last().unwrap() - crossings[0]) as f32;
        assert!((est_hz - 200.0).abs() < 2.0, "expected ~200 Hz, got {est_hz:.1} Hz");
    }
}
