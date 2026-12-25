use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const DOWNSAMPLE: usize = 4;
const BLOCK: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Layout {
    pub width: usize,
    pub height: usize,
    pub stride: usize,
}

impl Layout {
    pub fn valid(self, len: usize) -> bool {
        self.width >= 64
            && self.height >= 64
            && self.width <= 4096
            && self.height <= 2304
            && self.stride >= self.width * 4
            && self.stride <= self.width * 4 + 256
            && self.stride.checked_mul(self.height) == Some(len)
    }
}

#[derive(Debug)]
pub(crate) enum Midpoint {
    Generated,
    Unchanged,
    Discontinuity,
    BudgetExceeded,
    Unsupported,
}

#[derive(Clone, Copy, Default)]
struct Motion {
    dx: i32,
    dy: i32,
}

struct Luma {
    pixels: Vec<u8>,
    width: usize,
    height: usize,
}

fn blend_row(previous: &[u8], current: &[u8], output: &mut [u8]) -> bool {
    assert_eq!(previous.len(), current.len());
    assert_eq!(previous.len(), output.len());
    let mut changed = false;
    let mut begin = 0;
    // x86-64 guarantees SSE2; aarch64 guarantees NEON. Each unaligned load/store
    // is bounded by a complete 16-byte chunk, including at image edges.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        use std::arch::x86_64::*;
        let byte = _mm_set1_epi32(255);
        let rgb = _mm_set1_epi32(0x00ff_ffff);
        for i in (0..output.len() / 16 * 16).step_by(16) {
            let p = _mm_loadu_si128(previous.as_ptr().add(i).cast());
            let c = _mm_loadu_si128(current.as_ptr().add(i).cast());
            let old = _mm_loadu_si128(output.as_ptr().add(i).cast());
            let diff = _mm_or_si128(_mm_subs_epu8(p, c), _mm_subs_epu8(c, p));
            let sum = _mm_add_epi32(
                _mm_and_si128(diff, byte),
                _mm_add_epi32(
                    _mm_and_si128(_mm_srli_epi32::<8>(diff), byte),
                    _mm_and_si128(_mm_srli_epi32::<16>(diff), byte),
                ),
            );
            let mask = _mm_and_si128(_mm_cmplt_epi32(sum, _mm_set1_epi32(49)), rgb);
            let avg = _mm_sub_epi8(
                _mm_avg_epu8(p, c),
                _mm_and_si128(_mm_xor_si128(p, c), _mm_set1_epi8(1)),
            );
            let value = _mm_or_si128(_mm_and_si128(mask, avg), _mm_andnot_si128(mask, old));
            changed |= _mm_movemask_epi8(_mm_cmpeq_epi8(value, old)) != 0xffff;
            _mm_storeu_si128(output.as_mut_ptr().add(i).cast(), value);
            begin = i + 16;
        }
    }
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    unsafe {
        use std::arch::aarch64::*;
        let byte = vdupq_n_u32(255);
        for i in (0..output.len() / 16 * 16).step_by(16) {
            let p = vld1q_u8(previous.as_ptr().add(i));
            let c = vld1q_u8(current.as_ptr().add(i));
            let old = vld1q_u8(output.as_ptr().add(i));
            let diff = vreinterpretq_u32_u8(vabdq_u8(p, c));
            let sum = vaddq_u32(
                vandq_u32(diff, byte),
                vaddq_u32(
                    vandq_u32(vshrq_n_u32::<8>(diff), byte),
                    vandq_u32(vshrq_n_u32::<16>(diff), byte),
                ),
            );
            let mask = vreinterpretq_u8_u32(vandq_u32(
                vcltq_u32(sum, vdupq_n_u32(49)),
                vdupq_n_u32(0x00ff_ffff),
            ));
            let value = vbslq_u8(mask, vhaddq_u8(p, c), old);
            changed |= vmaxvq_u8(veorq_u8(value, old)) != 0;
            vst1q_u8(output.as_mut_ptr().add(i), value);
            begin = i + 16;
        }
    }
    for ((p, c), out) in previous[begin..]
        .chunks_exact(4)
        .zip(current[begin..].chunks_exact(4))
        .zip(output[begin..].chunks_exact_mut(4))
    {
        let mismatch =
            p[0].abs_diff(c[0]) as u16 + p[1].abs_diff(c[1]) as u16 + p[2].abs_diff(c[2]) as u16;
        if mismatch > 48 {
            continue;
        }
        for channel in 0..3 {
            let value = ((p[channel] as u16 + c[channel] as u16) / 2) as u8;
            changed |= value != out[channel];
            out[channel] = value;
        }
    }
    changed
}

impl Luma {
    fn new(pixels: &[u8], layout: Layout) -> Self {
        let width = layout.width / DOWNSAMPLE;
        let height = layout.height / DOWNSAMPLE;
        let mut small = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                let i = y * DOWNSAMPLE * layout.stride + x * DOWNSAMPLE * 4;
                small.push(
                    ((pixels[i] as u16 + 2 * pixels[i + 1] as u16 + pixels[i + 2] as u16) / 4)
                        as u8,
                );
            }
        }
        Self {
            pixels: small,
            width,
            height,
        }
    }

    fn cost(&self, other: &Self, x: i32, y: i32, dx: i32, dy: i32) -> u32 {
        if x + dx < 2
            || y + dy < 2
            || x + dx + 2 >= self.width as i32
            || y + dy + 2 >= self.height as i32
        {
            return u32::MAX;
        }
        let mut sum = 0;
        for oy in [-2, 0, 2] {
            for ox in [-2, 0, 2] {
                let a = self.pixels[((y + oy) as usize) * self.width + (x + ox) as usize];
                let b =
                    other.pixels[((y + dy + oy) as usize) * self.width + (x + dx + ox) as usize];
                sum += a.abs_diff(b) as u32;
            }
        }
        sum
    }

    fn motion(&self, other: &Self, x: i32, y: i32, hint: Motion) -> Option<Motion> {
        let still = self.cost(other, x, y, 0, 0);
        if still < 9 {
            return None;
        }
        let (hx, hy) = (hint.dx / DOWNSAMPLE as i32, hint.dy / DOWNSAMPLE as i32);
        let cost = self.cost(other, x, y, hx, hy);
        let mut best = if cost < still {
            (cost, hx, hy)
        } else {
            (still, 0, 0)
        };
        'search: for dy in -8_i32..=8 {
            for dx in -8_i32..=8 {
                if best.0 == 0 {
                    break 'search;
                }
                let cost = self.cost(other, x, y, dx, dy);
                if cost < best.0 {
                    best = (cost, dx, dy);
                }
            }
        }
        let (cost, dx, dy) = best;
        if cost > 9 * 12 || cost.saturating_mul(2) >= still || (dx == 0 && dy == 0) {
            return None;
        }
        let (px, py) = (x + dx, y + dy);
        if px < 2 || py < 2 || px + 2 >= self.width as i32 || py + 2 >= self.height as i32 {
            return None;
        }
        // Reject a match when moving back does not improve on a stationary patch.
        let reverse = other.cost(self, px, py, -dx, -dy);
        let no_motion = other.cost(self, px, py, 0, 0);
        if reverse > 9 * 12 || reverse.saturating_mul(2) >= no_motion {
            return None;
        }
        Some(Motion {
            dx: dx * DOWNSAMPLE as i32,
            dy: dy * DOWNSAMPLE as i32,
        })
    }
}

/// Two real decoded frames produce one motion-compensated midpoint. No repeated
/// frame is counted as generated. Callers retain original frames on every fallback.
pub(crate) fn midpoint(
    previous: &[u8],
    current: &[u8],
    layout: Layout,
    deadline: Instant,
    output: &mut Vec<u8>,
) -> Midpoint {
    if !layout.valid(previous.len()) || !layout.valid(current.len()) {
        return Midpoint::Unsupported;
    }
    let old = Luma::new(previous, layout);
    let new = Luma::new(current, layout);
    let cols = new.width.div_ceil(BLOCK);
    let rows = new.height.div_ceil(BLOCK);
    let mut flow = vec![Motion::default(); cols * rows];
    let mut moving = 0;
    let mut changed = 0;
    let mut tested = 0;
    let mut hint = Motion::default();
    for by in 0..rows {
        if Instant::now() >= deadline {
            return Midpoint::BudgetExceeded;
        }
        for bx in 0..cols {
            let (x, y) = (
                (bx * BLOCK + BLOCK / 2) as i32,
                (by * BLOCK + BLOCK / 2) as i32,
            );
            if x < 2 || y < 2 || x + 2 >= new.width as i32 || y + 2 >= new.height as i32 {
                continue;
            }
            tested += 1;
            if new.cost(&old, x, y, 0, 0) >= 9 {
                changed += 1;
            }
            if let Some(motion) = new.motion(&old, x, y, hint) {
                flow[by * cols + bx] = motion;
                hint = motion;
                moving += 1;
            }
        }
    }
    if moving == 0 {
        return if changed * 3 > tested {
            Midpoint::Discontinuity
        } else {
            Midpoint::Unchanged
        };
    }
    if changed > tested * 3 / 4 && moving * 2 < changed {
        return Midpoint::Discontinuity;
    }
    output.resize(current.len(), 0);
    output.copy_from_slice(current);
    let mut generated_pixels = 0;
    for y in 0..layout.height {
        if y % 8 == 0 && Instant::now() >= deadline {
            return Midpoint::BudgetExceeded;
        }
        let by = y / (BLOCK * DOWNSAMPLE);
        for bx in 0..cols {
            let m = flow[by * cols + bx];
            if m.dx == 0 && m.dy == 0 {
                continue;
            }
            let (half_x, half_y) = (m.dx / 2, m.dy / 2);
            if y < half_y.unsigned_abs() as usize
                || y >= layout.height - half_y.unsigned_abs() as usize
            {
                continue;
            }
            let xmin = (bx * BLOCK * DOWNSAMPLE).max(half_x.unsigned_abs() as usize);
            let xmax =
                ((bx + 1) * BLOCK * DOWNSAMPLE).min(layout.width - half_x.unsigned_abs() as usize);
            if xmin >= xmax {
                continue;
            }
            let bytes = (xmax - xmin) * 4;
            let a =
                (y as i32 + half_y) as usize * layout.stride + (xmin as i32 + half_x) as usize * 4;
            let b =
                (y as i32 - half_y) as usize * layout.stride + (xmin as i32 - half_x) as usize * 4;
            let dst = y * layout.stride + xmin * 4;
            generated_pixels |= usize::from(blend_row(
                &previous[a..a + bytes],
                &current[b..b + bytes],
                &mut output[dst..dst + bytes],
            ));
        }
    }
    if Instant::now() >= deadline {
        return Midpoint::BudgetExceeded;
    }
    if generated_pixels == 0 {
        Midpoint::Unchanged
    } else {
        Midpoint::Generated
    }
}

pub(crate) struct Frame {
    pub pixels: Vec<u8>,
    pub layout: Layout,
    pub align: usize,
    pub display: usize,
    pub received: Instant,
}

#[derive(Clone, Copy)]
pub(crate) struct Statistics {
    pub real: f64,
    pub generated: f64,
    pub work_ms: f64,
    pub state: &'static str,
}

struct Counters {
    at: Instant,
    real: u32,
    generated: u32,
    sample: Statistics,
}

impl Default for Counters {
    fn default() -> Self {
        Self {
            at: Instant::now(),
            real: 0,
            generated: 0,
            sample: Statistics {
                real: 0.0,
                generated: 0.0,
                work_ms: 0.0,
                state: "Interpolation off",
            },
        }
    }
}

struct Worker {
    sender: Option<mpsc::SyncSender<()>>,
    pending: Arc<Mutex<Option<Frame>>>,
    stopped: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        self.sender.take();
        if let Some(thread) = self.thread.take() {
            if thread.join().is_err() {
                eprintln!("Frame interpolation worker failed");
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Controller {
    enabled: Arc<AtomicBool>,
    worker: Mutex<Option<Worker>>,
    counters: Arc<Mutex<Counters>>,
}

impl Controller {
    pub fn enabled_flag(&self) -> Arc<AtomicBool> {
        self.enabled.clone()
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn disable(&self) {
        let mut worker = self.worker.lock().unwrap();
        worker.take();
        self.enabled.store(false, Ordering::Release);
        let mut c = self.counters.lock().unwrap();
        c.sample.state = "Interpolation off";
        c.real = 0;
        c.generated = 0;
        c.sample.real = 0.0;
        c.sample.generated = 0.0;
        c.sample.work_ms = 0.0;
    }

    pub fn enable<F>(&self, mut render: F) -> std::io::Result<()>
    where
        F: FnMut(&mut Frame) -> bool + Send + 'static,
    {
        let mut worker = self.worker.lock().unwrap();
        worker.take();
        let (sender, receiver) = mpsc::sync_channel(1);
        let enabled = self.enabled.clone();
        let pending = Arc::new(Mutex::new(None::<Frame>));
        let pending_worker = pending.clone();
        let stopped = Arc::new(AtomicBool::new(false));
        let stopped_worker = stopped.clone();
        let counters = self.counters.clone();
        *counters.lock().unwrap() = Counters::default();
        counters.lock().unwrap().sample.state = "Waiting for real frames";
        enabled.store(true, Ordering::Release);
        let spawn = thread::Builder::new()
            .name("frame-interpolation".into())
            .spawn(move || {
                let mut previous: Option<Frame> = None;
                let mut scratch = Vec::new();
                while receiver.recv().is_ok() {
                    let Some(mut current) = pending_worker.lock().unwrap().take() else {
                        continue;
                    };
                    if stopped_worker.load(Ordering::Acquire) {
                        break;
                    }
                    let old = previous.take();
                    let interval = old
                        .as_ref()
                        .map(|p| current.received.saturating_duration_since(p.received));
                    let bypass = match (old.as_ref(), interval) {
                        (Some(p), Some(_))
                            if p.layout != current.layout || p.display != current.display =>
                        {
                            Some("Interpolation bypass: display or size changed")
                        }
                        (_, Some(t)) if t < Duration::from_millis(24) => {
                            Some("Interpolation bypass: source frame interval too short")
                        }
                        (_, Some(t)) if t > Duration::from_millis(83) => {
                            Some("Interpolation bypass: source frame interval too long")
                        }
                        (_, Some(_)) if current.received.elapsed() >= Duration::from_millis(12) => {
                            Some("Interpolation bypass: frame queue delay")
                        }
                        _ => None,
                    };
                    if let Some(old) = old.filter(|_| bypass.is_none()) {
                        let start = Instant::now();
                        let result = midpoint(
                            &old.pixels,
                            &current.pixels,
                            current.layout,
                            start
                                + interval.map_or(Duration::from_millis(8), |t| {
                                    (t / 3).min(Duration::from_millis(12))
                                }),
                            &mut scratch,
                        );
                        let mut c = counters.lock().unwrap();
                        c.sample.work_ms = start.elapsed().as_secs_f64() * 1000.0;
                        c.sample.state = match &result {
                            Midpoint::Generated => "Motion-compensated interpolation",
                            Midpoint::Unchanged => "Interpolation bypass: static image",
                            Midpoint::Discontinuity => "Interpolation bypass: scene change",
                            Midpoint::BudgetExceeded => "Interpolation stopped: processing budget",
                            Midpoint::Unsupported => "Interpolation stopped: unsupported image",
                        };
                        drop(c);
                        match result {
                            Midpoint::Generated => {
                                let mut generated = Frame {
                                    pixels: std::mem::take(&mut scratch),
                                    layout: current.layout,
                                    align: current.align,
                                    display: current.display,
                                    received: current.received,
                                };
                                if !stopped_worker.load(Ordering::Acquire) && render(&mut generated)
                                {
                                    counters.lock().unwrap().generated += 1;
                                }
                                scratch = generated.pixels;
                                // Do not overwrite a late midpoint immediately with its real frame.
                                if let Some(interval) = interval {
                                    let due = Instant::now() + interval / 2;
                                    if let Some(wait) = due.checked_duration_since(Instant::now()) {
                                        thread::sleep(wait);
                                    }
                                }
                            }
                            Midpoint::BudgetExceeded | Midpoint::Unsupported => {
                                if !stopped_worker.load(Ordering::Acquire) && render(&mut current) {
                                    counters.lock().unwrap().real += 1;
                                }
                                // Serialize the last waiting real frame with submit so direct
                                // rendering cannot overtake it, even under a continuous source.
                                let mut pending = pending_worker.lock().unwrap();
                                if let Some(mut latest) = pending.take() {
                                    if !stopped_worker.load(Ordering::Acquire)
                                        && render(&mut latest)
                                    {
                                        counters.lock().unwrap().real += 1;
                                    }
                                }
                                enabled.store(false, Ordering::Release);
                                break;
                            }
                            _ => {}
                        }
                    } else if let Some(reason) = bypass {
                        // Timing jitter and idle desktops are temporary. Forward the real
                        // frame below and retain it so the next eligible pair can recover.
                        let mut c = counters.lock().unwrap();
                        c.sample.state = reason;
                        c.sample.work_ms = 0.0;
                    }
                    if !stopped_worker.load(Ordering::Acquire) && render(&mut current) {
                        counters.lock().unwrap().real += 1;
                    }
                    if scratch.len() != current.pixels.len() {
                        scratch.resize(current.pixels.len(), 0);
                        scratch.copy_from_slice(&current.pixels);
                    }
                    previous = Some(current);
                }
            });
        match spawn {
            Ok(thread) => {
                *worker = Some(Worker {
                    sender: Some(sender),
                    pending,
                    stopped,
                    thread: Some(thread),
                });
                Ok(())
            }
            Err(error) => {
                self.enabled.store(false, Ordering::Release);
                self.counters.lock().unwrap().sample.state = "Interpolation off";
                Err(error)
            }
        }
    }

    pub fn submit(&self, pixels: &[u8], layout: Layout, align: usize, display: usize) -> bool {
        if !self.enabled() {
            return false;
        }
        if !layout.valid(pixels.len()) {
            self.disable();
            self.counters.lock().unwrap().sample.state = "Interpolation stopped: unsupported image";
            return false;
        }
        let worker = self.worker.lock().unwrap();
        let Some(worker) = worker.as_ref() else {
            return false;
        };
        let mut pending = worker.pending.lock().unwrap();
        // The worker can finish its fallback while submit waits for this lock.
        if !self.enabled() {
            return false;
        }
        // Keep one waiting real frame, replacing stale pixels rather than the latest input.
        *pending = Some(Frame {
            pixels: pixels.to_vec(),
            layout,
            align,
            display,
            received: Instant::now(),
        });
        match worker.sender.as_ref().map(|sender| sender.try_send(())) {
            Some(Ok(()) | Err(mpsc::TrySendError::Full(()))) => true,
            _ => {
                pending.take();
                false
            }
        }
    }

    pub fn statistics(&self) -> Statistics {
        let mut c = self.counters.lock().unwrap();
        let elapsed = c.at.elapsed().as_secs_f64();
        if elapsed >= 0.5 {
            c.sample.real = c.real as f64 / elapsed;
            c.sample.generated = c.generated as f64 / elapsed;
            c.real = 0;
            c.generated = 0;
            c.at = Instant::now();
        }
        c.sample
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        self.disable();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn motion_blending_preserves_alpha_rejects_occlusions_and_handles_unaligned_tails() {
        let previous: Vec<u8> = (0..67).map(|x| (x * 7) as u8).collect();
        let mut current = previous[1..61].to_vec();
        current.iter_mut().for_each(|x| *x = x.saturating_add(7));
        current[20..23].fill(255);
        let mut output = vec![19; 62];
        let mut expected = output[1..61].to_vec();
        for ((p, c), out) in previous[1..61]
            .chunks_exact(4)
            .zip(current.chunks_exact(4))
            .zip(expected.chunks_exact_mut(4))
        {
            let error: u32 = (0..3).map(|i| p[i].abs_diff(c[i]) as u32).sum();
            if error <= 48 {
                for i in 0..3 {
                    out[i] = ((p[i] as u16 + c[i] as u16) / 2) as u8;
                }
            }
        }
        assert!(blend_row(&previous[1..61], &current, &mut output[1..61]));
        assert_eq!(&output[1..61], &expected);
        assert_eq!(output[0], 19);
        assert_eq!(output[61], 19);
    }

    #[test]
    fn disabled_path_is_untouched_and_only_the_latest_frame_can_wait() {
        let controller = Controller::default();
        let layout = Layout {
            width: 256,
            height: 128,
            stride: 1024,
        };
        let mut pixels = scene(0);
        assert!(!controller.submit(&pixels, layout, 4, 0));
        let (rendered, receive) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let mut first = true;
        controller
            .enable(move |frame| {
                rendered.send(frame.pixels[0]).unwrap();
                if first {
                    first = false;
                    wait.recv_timeout(Duration::from_secs(2)).unwrap();
                }
                true
            })
            .unwrap();
        assert!(controller.enabled_flag().load(Ordering::Relaxed));
        assert!(controller.submit(&pixels, layout, 4, 0));
        assert_eq!(receive.recv_timeout(Duration::from_secs(2)).unwrap(), 0);
        pixels[0] = 42;
        assert!(controller.submit(&pixels, layout, 4, 0));
        pixels[0] = 99;
        assert!(controller.submit(&pixels, layout, 4, 0));
        release.send(()).unwrap();
        assert_eq!(receive.recv_timeout(Duration::from_secs(2)).unwrap(), 99);
        controller.disable();
        assert!(!controller.enabled());
        assert!(!controller.submit(&pixels, layout, 4, 0));
        let stats = controller.statistics();
        assert_eq!(stats.real, 0.0);
        assert_eq!(stats.generated, 0.0);
        assert_eq!(stats.state, "Interpolation off");
        assert!(receive.try_recv().is_err());
    }

    #[test]
    fn stopped_interpolation_hands_off_only_after_the_latest_real_frame() {
        let controller = Controller::default();
        let layout = Layout {
            width: 64,
            height: 64,
            stride: 256,
        };
        let base = Instant::now() + Duration::from_secs(60);
        let (rendered, receive) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        controller
            .enable(move |frame| {
                let value = frame.pixels[0];
                if value == 0 {
                    // Make the next pair unsupported without a wall-clock budget race.
                    frame.pixels.clear();
                    frame.received = base;
                }
                rendered.send(value).unwrap();
                if value == 42 || value == 99 {
                    wait.recv_timeout(Duration::from_secs(2)).unwrap();
                }
                true
            })
            .unwrap();
        assert!(controller.submit(&vec![0; layout.stride * layout.height], layout, 4, 0));
        assert_eq!(receive.recv_timeout(Duration::from_secs(2)).unwrap(), 0);
        {
            let worker = controller.worker.lock().unwrap();
            let worker = worker.as_ref().unwrap();
            *worker.pending.lock().unwrap() = Some(Frame {
                pixels: vec![42; layout.stride * layout.height],
                layout,
                align: 4,
                display: 0,
                received: base + Duration::from_millis(33),
            });
            worker.sender.as_ref().unwrap().try_send(()).unwrap();
        }
        assert_eq!(receive.recv_timeout(Duration::from_secs(2)).unwrap(), 42);
        assert_eq!(
            controller.statistics().state,
            "Interpolation stopped: unsupported image"
        );
        assert!(controller.enabled());
        assert!(controller.submit(&vec![99; layout.stride * layout.height], layout, 4, 0));
        release.send(()).unwrap();
        assert_eq!(receive.recv_timeout(Duration::from_secs(2)).unwrap(), 99);
        assert!(controller.enabled());
        thread::scope(|scope| {
            let handoff = scope.spawn(|| {
                controller.submit(&vec![100; layout.stride * layout.height], layout, 4, 0)
            });
            release.send(()).unwrap();
            assert!(!handoff.join().unwrap());
        });
        controller
            .worker
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .thread
            .take()
            .unwrap()
            .join()
            .unwrap();
        assert!(!controller.enabled());
        assert!(!controller.submit(&vec![100; layout.stride * layout.height], layout, 4, 0));
        assert!(receive.try_recv().is_err());
    }

    #[test]
    fn disable_joins_old_generation_before_reenable() {
        let controller = Controller::default();
        let layout = Layout {
            width: 64,
            height: 64,
            stride: 256,
        };
        let (rendered, receive) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        controller
            .enable(move |frame| {
                rendered.send(frame.pixels[0]).unwrap();
                if frame.pixels[0] == 0 {
                    wait.recv_timeout(Duration::from_secs(2)).unwrap();
                }
                true
            })
            .unwrap();
        assert!(controller.submit(&vec![0; layout.stride * layout.height], layout, 4, 0));
        assert_eq!(receive.recv_timeout(Duration::from_secs(2)).unwrap(), 0);
        assert!(controller.submit(&vec![99; layout.stride * layout.height], layout, 4, 0));
        thread::scope(|scope| {
            let stop = scope.spawn(|| controller.disable());
            release.send(()).unwrap();
            stop.join().unwrap();
        });
        assert!(!controller.enabled());
        // A pre-cancellation render may finish, but the old callback must be gone.
        while receive.try_recv().is_ok() {}
        assert_eq!(receive.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        let (rendered, receive) = mpsc::channel();
        controller
            .enable(move |frame| {
                rendered.send(frame.pixels[0]).unwrap();
                true
            })
            .unwrap();
        assert!(controller.submit(&vec![100; layout.stride * layout.height], layout, 4, 0));
        assert_eq!(receive.recv_timeout(Duration::from_secs(2)).unwrap(), 100);
        controller.disable();
        assert_eq!(receive.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }

    fn scene(offset: usize) -> Vec<u8> {
        let mut pixels = vec![0; 256 * 128 * 4];
        for y in 16..112 {
            for x in 32..160 {
                let i = (y * 256 + x + offset) * 4;
                let value = ((x * 17 + y * 29 + (x * y) % 71) % 180 + 60) as u8;
                pixels[i..i + 3].fill(value);
                pixels[i + 3] = 255;
            }
        }
        pixels
    }

    #[test]
    fn moving_texture_generates_a_distinct_midpoint_not_a_repeated_or_blended_frame() {
        let old = scene(0);
        let new = scene(8);
        let expected = scene(4);
        let layout = Layout {
            width: 256,
            height: 128,
            stride: 1024,
        };
        let mut out = Vec::new();
        assert!(matches!(
            midpoint(
                &old,
                &new,
                layout,
                Instant::now() + Duration::from_secs(1),
                &mut out
            ),
            Midpoint::Generated
        ));
        assert_ne!(out, old);
        assert_ne!(out, new);
        let region = |image: &[u8]| -> u64 {
            (36..92)
                .flat_map(|y| (72..124).map(move |x| (y * 256 + x) * 4))
                .map(|i| image[i].abs_diff(expected[i]) as u64)
                .sum()
        };
        assert!(region(&out) < region(&old) / 2);
        assert!(region(&out) < region(&new) / 2);
        assert_eq!(&out[..16 * 1024], &new[..16 * 1024]);
    }

    #[test]
    fn unchanged_cut_and_expired_budget_preserve_real_frame_fallbacks() {
        let old = scene(0);
        let layout = Layout {
            width: 256,
            height: 128,
            stride: 1024,
        };
        let deadline = Instant::now() + Duration::from_secs(1);
        assert!(matches!(
            midpoint(&old, &old, layout, deadline, &mut Vec::new()),
            Midpoint::Unchanged
        ));
        assert!(matches!(
            midpoint(
                &old,
                &vec![255; old.len()],
                layout,
                deadline,
                &mut Vec::new()
            ),
            Midpoint::Discontinuity
        ));
        assert!(matches!(
            midpoint(&old, &old, layout, Instant::now(), &mut Vec::new()),
            Midpoint::BudgetExceeded
        ));
        assert!(matches!(
            midpoint(&old[..4], &old, layout, deadline, &mut Vec::new()),
            Midpoint::Unsupported
        ));
    }

    #[test]
    fn source_jitter_idle_and_display_changes_preserve_real_frame_delivery() {
        let controller = Controller::default();
        let (sent, received) = mpsc::channel();
        controller
            .enable(move |frame| {
                sent.send(frame.pixels[0]).unwrap();
                true
            })
            .unwrap();
        let layout = Layout {
            width: 64,
            height: 64,
            stride: 256,
        };
        // Already-aged timestamps make the queue-delay case deterministic;
        // this test never waits for a frame-rate clock or processing budget.
        let base = Instant::now() - Duration::from_secs(10);
        let cases = [
            (0, 0, "Waiting for real frames"),
            (
                2,
                0,
                "Interpolation bypass: source frame interval too short",
            ),
            (
                200,
                0,
                "Interpolation bypass: source frame interval too long",
            ),
            (233, 0, "Interpolation bypass: frame queue delay"),
            (266, 1, "Interpolation bypass: display or size changed"),
        ];
        for (index, (offset, display, state)) in cases.into_iter().enumerate() {
            {
                let worker = controller.worker.lock().unwrap();
                let worker = worker.as_ref().unwrap();
                *worker.pending.lock().unwrap() = Some(Frame {
                    pixels: vec![index as u8; layout.stride * layout.height],
                    layout,
                    align: 4,
                    display,
                    received: base + Duration::from_millis(offset),
                });
                worker.sender.as_ref().unwrap().try_send(()).unwrap();
            }
            assert_eq!(
                received.recv_timeout(Duration::from_secs(2)).unwrap(),
                index as u8
            );
            assert_eq!(controller.statistics().state, state);
            assert!(
                controller.enabled(),
                "a transient timing condition must not end interpolation"
            );
        }
        controller.disable();
        assert!(!controller.enabled());
    }
}
