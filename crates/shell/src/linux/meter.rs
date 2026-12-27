//! Optional output-only visualizer. Turn the recorder off whenever the music
//! pill isn't visible. Only five smoothed levels leave the analysis thread.
use super::bridge::Event;
use smooth_platform::audio::BANDS;
use std::{
    io::Read,
    process::{Child, Command, Stdio},
    sync::mpsc::Sender,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const N: usize = 2048;
const RATE: usize = 24000;

pub struct Meter {
    tx: Sender<Event>,
    reader: Option<(Child, JoinHandle<()>)>,
    retry: Instant,
}
impl Meter {
    pub fn new(tx: Sender<Event>) -> Self {
        Self { tx, reader: None, retry: Instant::now() }
    }
    pub fn set_active(&mut self, active: bool) {
        if !active {
            self.stop();
            return;
        }
        if let Some((_, thread)) = &self.reader {
            if !thread.is_finished() {
                return;
            }
            self.stop();
            self.retry = Instant::now() + Duration::from_secs(10);
        }
        if Instant::now() < self.retry || std::env::var_os("SMOOTH_TEST").is_some() {
            return;
        }
        // @DEFAULT_MONITOR@ is a dedicated PulseAudio selector for the
        // playback sink. Never fall back to the machine's default input.
        let child = Command::new("setpriv")
            .args([
                "--pdeathsig",
                "TERM",
                "parec",
                "--raw",
                "--device=@DEFAULT_MONITOR@",
                "--property=node.dont-fallback=true",
                "--property=node.dont-reconnect=true",
                "--client-name=Smooth",
                "--stream-name=Smooth output levels",
                "--format=s16le",
                "--channels=1",
                "--rate=24000",
                "--latency-msec=100",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = child else {
            self.retry = Instant::now() + Duration::from_secs(30);
            return;
        };
        let pipe = child.stdout.take().expect("piped stdout");
        let tx = self.tx.clone();
        self.reader = Some((child, thread::spawn(move || listen(pipe, &tx))));
    }
    fn stop(&mut self) {
        if let Some((mut child, thread)) = self.reader.take() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = thread.join();
        }
    }
}
impl Drop for Meter {
    fn drop(&mut self) {
        self.stop();
    }
}

fn listen(mut pipe: impl Read, tx: &Sender<Event>) {
    let mut buf = [0u8; 2 * RATE / 10];
    let mut out = [0f32; BANDS];
    let mut last = None::<Instant>;
    let mut quiet = true;
    while pipe.read_exact(&mut buf).is_ok() {
        // The server can deliver several packets together after suspension.
        if last.is_some_and(|at| at.elapsed() < Duration::from_millis(75)) {
            continue;
        }
        last = Some(Instant::now());
        let pcm = buf.as_chunks::<2>().0;
        let samples: [f32; N] = std::array::from_fn(|i| i16::from_le_bytes(pcm[pcm.len() - N + i]) as f32 / 32768.);
        for (level, new) in out.iter_mut().zip(bands(&samples)) {
            *level += (new - *level) * if new > *level { 0.85 } else { 0.5 };
        }
        let silent = out.iter().all(|n| *n < 0.01);
        if silent && quiet {
            continue;
        }
        quiet = silent;
        if silent {
            out.fill(0.)
        }
        if tx.send(Event::Levels(out)).is_err() {
            return;
        }
    }
    if !quiet {
        let _ = tx.send(Event::Levels([0.; BANDS]));
    }
}

/// Same window, frequency boundaries and levels as the Windows renderer
/// in platform/src/audio.rs. Loudness of five bands, 0–1, from the last `N` samples.
fn bands(ring: &[f32; N]) -> [f32; BANDS] {
    let mut re: Vec<f32> = (0..N).map(|i| ring[i] * (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos())).collect();
    let mut im = vec![0f32; N];
    fft(&mut re, &mut im);
    const EDGES: [f32; BANDS + 1] = [50.0, 160.0, 400.0, 1000.0, 3000.0, 10000.0];
    std::array::from_fn(|b| {
        let i = |hz: f32| ((hz * N as f32 / RATE as f32) as usize).clamp(1, N / 2 - 1);
        let (lo, hi) = (i(EDGES[b]), i(EDGES[b + 1]).max(i(EDGES[b]) + 1));
        let peak = (lo..hi).map(|k| re[k].hypot(im[k])).fold(0.0, f32::max) / (N as f32 / 4.0);
        // Music gets quieter towards the treble; lift it so that all bars dance.
        let db = 20.0 * (peak * (1.0 + b as f32 * 0.9)).max(1e-6).log10();
        ((db + 52.0) / 46.0).clamp(0.0, 1.0)
    })
}
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let (ws, wc) = (-std::f32::consts::TAU / len as f32).sin_cos();
        for s in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0f32, 0.0f32);
            for k in s..s + len / 2 {
                let m = k + len / 2;
                let (tr, ti) = (re[m] * cr - im[m] * ci, re[m] * ci + im[m] * cr);
                (re[m], im[m]) = (re[k] - tr, im[k] - ti);
                re[k] += tr;
                im[k] += ti;
                (cr, ci) = (cr * wc - ci * ws, cr * ws + ci * wc);
            }
        }
        len <<= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_tone_lights_up_its_band() {
        for (hz, band) in [(90.0, 0), (250.0, 1), (700.0, 2), (2000.0, 3), (6000.0, 4)] {
            let ring = std::array::from_fn(|i| (std::f32::consts::TAU * hz * i as f32 / RATE as f32).sin() * 0.3);
            let b = bands(&ring);
            let top = (0..BANDS).max_by(|x, y| b[*x].total_cmp(&b[*y])).unwrap();
            assert_eq!(top, band, "{hz} Hz: {b:?}");
        }
        assert_eq!(bands(&[0.0; N]), [0.0; BANDS]);
    }

    #[test]
    fn packet_stream_emits_only_levels() {
        let (tx, rx) = std::sync::mpsc::channel();
        let pcm: Vec<_> = (0..RATE / 10).flat_map(|i| (((std::f32::consts::TAU * 250. * i as f32 / RATE as f32).sin() * 8000.) as i16).to_le_bytes()).collect();
        listen(&pcm[..], &tx);
        let Event::Levels(v) = rx.try_recv().unwrap() else { panic!("not levels") };
        assert!(v[1] > 0.4 && v.iter().all(|v| (0.0..=1.0).contains(v)));
        assert!(matches!(rx.try_recv(),Ok(Event::Levels(v)) if v==[0.;BANDS]));
        listen(&[0; 2 * RATE / 10][..], &tx);
        assert!(rx.try_recv().is_err());
    }
}
