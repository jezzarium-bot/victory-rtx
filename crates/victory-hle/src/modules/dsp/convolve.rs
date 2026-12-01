//! The DSP's convolution, computed on the CPU.
//!
//! The title hands over each impulse response already in the coprocessor's
//! layout. Read from the responses the retail title passes to `XDspActivate`
//! (every block below checked against its neighbours): blocks of `N = 2 * B`
//! floats (`B` = 512 or 1024 frames), each the unscaled `N`-point FFT of an
//! `N`-sample window of the response that starts one block (`B` samples) before
//! that block's own `B` samples (window k covers samples `(k-1)*B .. (k+1)*B`,
//! zeros before 0). The bins are interleaved re/im, `0` to `B - 1` in natural
//! order; bin 0's imaginary slot is 0 (the Nyquist bin is not kept). A last
//! block that starts with the word `0xFFFFACE1` holds the hardware's schedule
//! and is not response data.
//!
//! With windows like that, an input block zero-padded to `N` samples and
//! multiplied with window `k` gives, in the second half of the inverse FFT,
//! that block's part of the output `k` blocks later: each output block is the
//! second half of `IFFT(sum over k of X[t-k] * H[k]) / N`. How the hardware
//! scales its result is not known; `dsp::GAIN` makes up for it.

use std::sync::OnceLock;

const BLOCK_512: usize = 512;
const BLOCK_1024: usize = 1024;
const TRAILER: u32 = 0xFFFF_ACE1;

/// A complex radix-2 FFT of `n` points (`n` is a power of two).
struct Fft {
    n: usize,
    cos: Vec<f32>,
    sin: Vec<f32>,
    rev: Vec<u16>,
}

impl Fft {
    fn new(n: usize) -> Self {
        debug_assert!(n.is_power_of_two() && n <= 2048);
        let bits = n.trailing_zeros();
        let rev = (0..n)
            .map(|i| (i.reverse_bits() >> (usize::BITS - bits)) as u16)
            .collect();
        let (cos, sin) = (0..n / 2)
            .map(|k| {
                let a = -2.0 * std::f64::consts::PI * k as f64 / n as f64;
                (a.cos() as f32, a.sin() as f32)
            })
            .unzip();
        Self { n, cos, sin, rev }
    }

    /// In place; `inverse` flips the sign of the exponent and does not scale.
    fn run(&self, re: &mut [f32], im: &mut [f32], inverse: bool) {
        let n = self.n;
        debug_assert_eq!(re.len(), n);
        debug_assert_eq!(im.len(), n);
        for i in 0..n {
            let j = self.rev[i] as usize;
            if i < j {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let sign = if inverse { -1.0 } else { 1.0 };
        let mut len = 2;
        while len <= n {
            let half = len / 2;
            let step = n / len;
            for start in (0..n).step_by(len) {
                for k in 0..half {
                    let (wr, wi) = (self.cos[k * step], sign * self.sin[k * step]);
                    let (a, b) = (start + k, start + k + half);
                    let (br, bi) = (re[b] * wr - im[b] * wi, re[b] * wi + im[b] * wr);
                    re[b] = re[a] - br;
                    im[b] = im[a] - bi;
                    re[a] += br;
                    im[a] += bi;
                }
            }
            len *= 2;
        }
    }
}

fn fft_for(n: usize) -> &'static Fft {
    match n {
        1024 => {
            static FFT_1024: OnceLock<Fft> = OnceLock::new();
            FFT_1024.get_or_init(|| Fft::new(1024))
        }
        2048 => {
            static FFT_2048: OnceLock<Fft> = OnceLock::new();
            FFT_2048.get_or_init(|| Fft::new(2048))
        }
        other => unreachable!("unsupported FFT length {other}"),
    }
}

/// One mono partitioned overlap-save convolution channel's state.
pub(super) struct Convolver {
    block: usize,
    n: usize,
    fft: &'static Fft,
    /// The response's windows: `parts` blocks of `block` bins, split re/im.
    h_re: Vec<f32>,
    h_im: Vec<f32>,
    parts: usize,
    /// The last `parts` input spectra, a ring; `head` is the newest.
    x_re: Vec<f32>,
    x_im: Vec<f32>,
    /// Reusable pre-allocated FFT scratch buffers (zero heap allocation in `process`).
    work_re: Vec<f32>,
    work_im: Vec<f32>,
    sum_re: Vec<f32>,
    sum_im: Vec<f32>,
    head: usize,
    /// Input blocks in a row that were silent: once the ring holds only
    /// silence, the output is silence without any arithmetic.
    quiet: usize,
}

impl Convolver {
    /// Builds a mono convolver for a block size of `512` or `1024` frames.
    /// `None` when the block size or response layout is invalid.
    pub(super) fn new_for(block: usize, ir: &[f32]) -> Option<Self> {
        if block != BLOCK_512 && block != BLOCK_1024 {
            return None;
        }
        let n = block * 2;
        if ir.is_empty() || !ir.len().is_multiple_of(n) {
            return None;
        }
        let mut blocks = ir.len() / n;
        if ir[(blocks - 1) * n].to_bits() == TRAILER {
            blocks -= 1;
        }
        // Trailing windows of zeros add nothing.
        while blocks > 0 && ir[(blocks - 1) * n..blocks * n].iter().all(|&v| v == 0.0) {
            blocks -= 1;
        }
        let parts = blocks.max(1);
        let mut h_re = vec![0f32; parts * block];
        let mut h_im = vec![0f32; parts * block];
        for k in 0..blocks {
            let src = &ir[k * n..(k + 1) * n];
            for bin in 0..block {
                let (r, i) = (src[2 * bin], src[2 * bin + 1]);
                // A non-finite value is not response data; leave it out.
                h_re[k * block + bin] = if r.is_finite() { r } else { 0.0 };
                h_im[k * block + bin] = if i.is_finite() { i } else { 0.0 };
            }
        }
        Some(Self {
            block,
            n,
            fft: fft_for(n),
            h_re,
            h_im,
            parts,
            x_re: vec![0f32; parts * block],
            x_im: vec![0f32; parts * block],
            work_re: vec![0f32; n],
            work_im: vec![0f32; n],
            sum_re: vec![0f32; n],
            sum_im: vec![0f32; n],
            head: 0,
            quiet: usize::MAX,
        })
    }

    /// 1024-frame constructor kept for existing callers and tests.
    #[cfg(test)]
    pub(super) fn new(ir: &[f32]) -> Option<Self> {
        Self::new_for(BLOCK_1024, ir)
    }

    /// One block: `block` input samples in, `block` output samples out, times `gain`.
    pub(super) fn process(&mut self, input: &[f32], output: &mut [f32], gain: f32) {
        let block = self.block;
        let n = self.n;
        debug_assert_eq!(input.len(), block);
        debug_assert_eq!(output.len(), block);

        let silent = input.iter().all(|&v| v == 0.0 || !v.is_finite());
        self.quiet = if silent { self.quiet.saturating_add(1) } else { 0 };
        self.head = (self.head + 1) % self.parts;
        let slot = self.head * block;
        if silent {
            self.x_re[slot..slot + block].fill(0.0);
            self.x_im[slot..slot + block].fill(0.0);
            if self.quiet >= self.parts {
                output.fill(0.0);
                return;
            }
        } else {
            self.work_re.fill(0.0);
            self.work_im.fill(0.0);
            for (r, &v) in self.work_re.iter_mut().zip(input) {
                *r = if v.is_finite() { v } else { 0.0 };
            }
            self.fft.run(&mut self.work_re, &mut self.work_im, false);
            self.x_re[slot..slot + block].copy_from_slice(&self.work_re[..block]);
            self.x_im[slot..slot + block].copy_from_slice(&self.work_im[..block]);
        }

        // Sum over k of X[t-k] * H[k].
        self.sum_re.fill(0.0);
        self.sum_im.fill(0.0);
        for k in 0..self.parts {
            let x = ((self.head + self.parts - k) % self.parts) * block;
            let h = k * block;
            let (xr, xi) = (&self.x_re[x..x + block], &self.x_im[x..x + block]);
            let (hr, hi) = (&self.h_re[h..h + block], &self.h_im[h..h + block]);
            for bin in 0..block {
                self.sum_re[bin] += xr[bin] * hr[bin] - xi[bin] * hi[bin];
                self.sum_im[bin] += xr[bin] * hi[bin] + xi[bin] * hr[bin];
            }
        }

        // The spectrum of a real signal: the upper half mirrors the lower (Nyquist stays 0).
        for bin in 1..block {
            self.sum_re[n - bin] = self.sum_re[bin];
            self.sum_im[n - bin] = -self.sum_im[bin];
        }
        self.sum_im[0] = 0.0;
        self.fft.run(&mut self.sum_re, &mut self.sum_im, true);
        let scale = gain / n as f32;
        for (o, &v) in output.iter_mut().zip(&self.sum_re[block..]) {
            *o = v * scale;
        }
    }
}

/// Mono or planar 2-channel stereo convolution stream (`512` or `1024` frames/block).
pub(super) enum StreamConvolver {
    Mono(Box<Convolver>),
    Stereo {
        left: Box<Convolver>,
        right: Box<Convolver>,
    },
}

fn has_trailer_block(ir: &[f32], n: usize) -> bool {
    !ir.is_empty()
        && ir.len().is_multiple_of(n)
        && ir[ir.len() - n].to_bits() == TRAILER
}

impl StreamConvolver {
    /// Creates a stream convolver matching `frames` (`0x200` or `0x400`) and `channels` (`1` or `2`).
    ///
    /// For 2-channel streams: when `ir` splits evenly into two independent responses that each
    /// terminate in a [`TRAILER`] block, left and right receive distinct convolvers; otherwise both
    /// channels share `ir`.
    pub(super) fn new(frames: u32, channels: u32, ir: &[f32]) -> Option<Self> {
        let block = match frames {
            0x200 => BLOCK_512,
            0x400 => BLOCK_1024,
            _ => return None,
        };
        let n = block * 2;
        match channels {
            1 => Some(Self::Mono(Box::new(Convolver::new_for(block, ir)?))),
            2 => {
                let (left_ir, right_ir) = if ir.len().is_multiple_of(2) {
                    let (a, b) = ir.split_at(ir.len() / 2);
                    if has_trailer_block(a, n) && has_trailer_block(b, n) {
                        (a, b)
                    } else {
                        (ir, ir)
                    }
                } else {
                    (ir, ir)
                };
                Some(Self::Stereo {
                    left: Box::new(Convolver::new_for(block, left_ir)?),
                    right: Box::new(Convolver::new_for(block, right_ir)?),
                })
            }
            _ => None,
        }
    }

    /// Processes one block of mono (`[samples]`) or planar stereo (`[ch0 | ch1]`) audio.
    pub(super) fn process(&mut self, input: &[f32], output: &mut [f32], gains: [f32; 2]) {
        match self {
            Self::Mono(conv) => conv.process(input, output, gains[0]),
            Self::Stereo { left, right } => {
                let block = left.block;
                debug_assert_eq!(input.len(), block * 2);
                debug_assert_eq!(output.len(), block * 2);
                let (in_l, in_r) = input.split_at(block);
                let (out_l, out_r) = output.split_at_mut(block);
                left.process(in_l, out_l, gains[0]);
                right.process(in_r, out_r, gains[1]);
            }
        }
    }
}

/// Builds a response in the hardware layout for a `block`-frame stream (`512` or `1024`).
#[cfg(test)]
pub(super) fn layout_for(block: usize, ir: &[f32]) -> Vec<f32> {
    let n = block * 2;
    let fft = fft_for(n);
    // One window more than the response has blocks: its first half holds the last block.
    let blocks = ir.len().div_ceil(block) + 1;
    let mut out = vec![0f32; (blocks + 1) * n];
    for k in 0..blocks {
        let mut re = vec![0f32; n];
        let mut im = vec![0f32; n];
        for (i, r) in re.iter_mut().enumerate() {
            let t = (k * block + i) as isize - block as isize;
            if t >= 0 && (t as usize) < ir.len() {
                *r = ir[t as usize];
            }
        }
        fft.run(&mut re, &mut im, false);
        for bin in 0..block {
            out[k * n + 2 * bin] = re[bin];
            out[k * n + 2 * bin + 1] = if bin == 0 { 0.0 } else { im[bin] };
        }
    }
    out[blocks * n] = f32::from_bits(TRAILER);
    out
}

/// Builds a 1024-frame response in the hardware layout from time-domain samples.
#[cfg(test)]
pub(super) fn layout(ir: &[f32]) -> Vec<f32> {
    layout_for(BLOCK_1024, ir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn direct_convolve(input: &[f32], ir: &[f32], gain: f32) -> Vec<f32> {
        (0..input.len())
            .map(|n| {
                let sum: f32 = (0..=n)
                    .filter(|&m| n - m < ir.len())
                    .map(|m| input[m] * ir[n - m])
                    .sum();
                sum * gain
            })
            .collect()
    }

    #[test]
    fn matches_a_direct_convolution_across_blocks() {
        let ir: Vec<f32> = (0..2500)
            .map(|i| ((i * 37 % 101) as f32 - 50.0) / 400.0 * (-(i as f32) / 900.0).exp())
            .collect();
        let mut c = Convolver::new(&layout(&ir)).unwrap();
        let input: Vec<f32> = (0..BLOCK_1024 * 5)
            .map(|i| ((i * 13 % 29) as f32 - 14.0) / 20.0)
            .collect();
        let mut got = vec![0f32; BLOCK_1024 * 5];
        for (i, o) in input.chunks(BLOCK_1024).zip(got.chunks_mut(BLOCK_1024)) {
            c.process(i, o, 1.0);
        }
        let want = direct_convolve(&input, &ir, 1.0);
        for (n, (&g, &w)) in got.iter().zip(&want).enumerate() {
            assert!((g - w).abs() < 2e-3, "sample {n}: {g} vs {w}");
        }
    }

    #[test]
    fn matches_direct_convolution_for_512_frame_mono_streams() {
        let ir: Vec<f32> = (0..1300)
            .map(|i| ((i * 29 % 89) as f32 - 44.0) / 350.0 * (-(i as f32) / 500.0).exp())
            .collect();
        let mut c = Convolver::new_for(BLOCK_512, &layout_for(BLOCK_512, &ir)).unwrap();
        let input: Vec<f32> = (0..BLOCK_512 * 5)
            .map(|i| ((i * 11 % 31) as f32 - 15.0) / 24.0)
            .collect();
        let mut got = vec![0f32; BLOCK_512 * 5];
        for (i, o) in input.chunks(BLOCK_512).zip(got.chunks_mut(BLOCK_512)) {
            c.process(i, o, 0.75);
        }
        let want = direct_convolve(&input, &ir, 0.75);
        for (n, (&g, &w)) in got.iter().zip(&want).enumerate() {
            assert!((g - w).abs() < 2e-3, "512-frame sample {n}: {g} vs {w}");
        }
    }

    #[test]
    fn stereo_streams_convolve_both_channels_with_shared_or_dual_irs() {
        // 1024-frame stereo with shared IR
        let ir_shared = [0.0, 0.5, 0.25];
        let ir_layout = layout_for(BLOCK_1024, &ir_shared);
        let mut shared = StreamConvolver::new(0x400, 2, &ir_layout).unwrap();
        let in_l: Vec<f32> = (0..BLOCK_1024).map(|i| ((i % 9) as f32 - 4.0) / 8.0).collect();
        let in_r: Vec<f32> = (0..BLOCK_1024).map(|i| ((i % 7) as f32 - 3.0) / 6.0).collect();
        let mut planar_in = Vec::with_capacity(BLOCK_1024 * 2);
        planar_in.extend_from_slice(&in_l);
        planar_in.extend_from_slice(&in_r);
        let mut planar_out = vec![0f32; BLOCK_1024 * 2];
        shared.process(&planar_in, &mut planar_out, [0.8, 0.4]);

        let want_l = direct_convolve(&in_l, &ir_shared, 0.8);
        let want_r = direct_convolve(&in_r, &ir_shared, 0.4);
        for n in 0..BLOCK_1024 {
            assert!((planar_out[n] - want_l[n]).abs() < 2e-3);
            assert!((planar_out[BLOCK_1024 + n] - want_r[n]).abs() < 2e-3);
        }

        // 512-frame stereo with distinct per-channel IRs terminated by TRAILER
        let ir_l = [0.0, 1.0];
        let ir_r = [0.0, 0.0, 0.5];
        let mut dual_ir = layout_for(BLOCK_512, &ir_l);
        dual_ir.extend_from_slice(&layout_for(BLOCK_512, &ir_r));
        let mut dual = StreamConvolver::new(0x200, 2, &dual_ir).unwrap();
        let in_512: Vec<f32> = (0..BLOCK_512 * 2).map(|i| ((i % 13) as f32) / 13.0).collect();
        let mut out_512 = vec![0f32; BLOCK_512 * 2];
        dual.process(&in_512, &mut out_512, [1.0, 0.5]);

        let want_dual_l = direct_convolve(&in_512[..BLOCK_512], &ir_l, 1.0);
        let want_dual_r = direct_convolve(&in_512[BLOCK_512..], &ir_r, 0.5);
        for n in 0..BLOCK_512 {
            assert!(
                (out_512[n] - want_dual_l[n]).abs() < 2e-3,
                "dual L sample {n}: {} vs {}",
                out_512[n],
                want_dual_l[n]
            );
            assert!(
                (out_512[BLOCK_512 + n] - want_dual_r[n]).abs() < 2e-3,
                "dual R sample {n}: {} vs {}",
                out_512[BLOCK_512 + n],
                want_dual_r[n]
            );
        }
    }

    #[test]
    fn a_silent_ring_gives_silence() {
        let mut c = Convolver::new(&layout(&[1.0, 0.5])).unwrap();
        let mut out = vec![1f32; BLOCK_1024];
        for _ in 0..4 {
            c.process(&[0.0; BLOCK_1024], &mut out, 1.0);
        }
        assert!(out.iter().all(|&v| v == 0.0));
    }
}
