//! Поток захвата: ffmpeg (dshow, `-c:v copy`) → MJPEG-кадры камеры как есть →
//! предпросмотр, виртуальная камера и запись исходных байтов на диск.

use std::io::Read;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::mjpeg::{decode_rgb, Splitter};
use crate::recorder::Recorder;
use crate::vcam::VirtualCam;

#[derive(Clone, Debug)]
pub struct CaptureConfig {
    pub device: String,
    /// Желаемое разрешение энкодера камеры (например, 1920x1080, 1280x720, 848x480).
    pub w: u32,
    pub h: u32,
    /// Разрешение, объявленное в UVC-дескрипторе для DirectShow (обычно 848x480).
    pub dshow_w: u32,
    pub dshow_h: u32,
    pub fps: f32,
    pub vcam: bool,
    /// Попытка 0: размер и fps задаём явно; 1: без fps; 2: формат камеры по умолчанию.
    pub attempt: u32,
}

#[derive(Default)]
pub struct Shared {
    /// Последний декодированный кадр (RGB24) и его размеры.
    pub frame: Option<(Arc<Vec<u8>>, u32, u32)>,
    pub frame_seq: u64,
    pub fps: f32,
    /// Частота кадров, которую реально отдаёт камера.
    pub cam_fps: f32,
    pub kbps: f32,
    pub error: Option<String>,
    pub vcam_status: String,
    pub running: bool,
}

pub struct Capture {
    pub cfg: CaptureConfig,
    pub shared: Arc<Mutex<Shared>>,
    pub recorder: Arc<Mutex<Option<Recorder>>>,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    handle: Option<JoinHandle<()>>,
}

impl Capture {
    pub fn start(cfg: CaptureConfig, repaint: impl Fn() + Send + 'static) -> Self {
        let shared = Arc::new(Mutex::new(Shared { running: true, ..Default::default() }));
        let recorder: Arc<Mutex<Option<Recorder>>> = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
        let (s2, r2, st2, ch2, cfg2) =
            (shared.clone(), recorder.clone(), stop.clone(), child.clone(), cfg.clone());
        let handle = std::thread::spawn(move || {
            run(cfg2, s2.clone(), r2, st2, ch2, repaint);
            s2.lock().unwrap().running = false;
        });
        Self { cfg, shared, recorder, stop, child, handle: Some(handle) }
    }

    pub fn is_recording(&self) -> bool {
        self.recorder.lock().unwrap().is_some()
    }

    pub fn start_recording(&self, rec: Recorder) {
        *self.recorder.lock().unwrap() = Some(rec);
    }

    pub fn stop_recording(&self) -> Option<Recorder> {
        let mut r = self.recorder.lock().unwrap().take()?;
        r.finish();
        Some(r)
    }

    pub fn stop(&mut self) {
        self.stop_recording();
        self.stop.store(true, Ordering::SeqCst);
        if let Some(c) = self.child.lock().unwrap().as_mut() {
            let _ = c.kill();
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run(
    cfg: CaptureConfig,
    shared: Arc<Mutex<Shared>>,
    recorder: Arc<Mutex<Option<Recorder>>>,
    stop: Arc<AtomicBool>,
    child_slot: Arc<Mutex<Option<Child>>>,
    repaint: impl Fn(),
) {
    let set_err = |m: String| {
        shared.lock().unwrap().error = Some(m);
        repaint();
    };
    let dshow_w = cfg.dshow_w.max(16);
    let dshow_h = cfg.dshow_h.max(16);
    let spawned = crate::ffmpeg::command(&[])
        .args(["-loglevel", "error", "-f", "dshow", "-rtbufsize", "128M", "-vcodec", "mjpeg"])
        .args(if cfg.attempt < 2 {
            vec!["-video_size".to_string(), format!("{dshow_w}x{dshow_h}")]
        } else {
            vec![]
        })
        .args(if cfg.attempt < 1 {
            vec!["-framerate".to_string(), "30".to_string()]
        } else {
            vec![]
        })
        .arg("-i")
        .arg(format!("video={}", cfg.device))
        .args(["-c:v", "copy", "-f", "mjpeg", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    crate::logln!(
        "ffmpeg: попытка {} (dshow {}x{}, цель {}x{} @ {} fps, заданы размер/fps: {}/{})",
        cfg.attempt,
        dshow_w,
        dshow_h,
        cfg.w,
        cfg.h,
        cfg.fps,
        cfg.attempt < 2,
        cfg.attempt < 1
    );
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => {
            return set_err(format!("Не удалось запустить ffmpeg ({}): {e}", crate::ffmpeg::FFMPEG))
        }
    };
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let err_buf = Arc::new(Mutex::new(String::new()));
    let eb = err_buf.clone();
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        *eb.lock().unwrap() = s;
    });
    *child_slot.lock().unwrap() = Some(child);

    let mut vcam: Option<VirtualCam> = None;
    let mut vcam_tried = false;
    let mut vcam_size = (0u32, 0u32);
    let t_start = Instant::now();
    let mut splitter = Splitter::default();
    let mut chunk = vec![0u8; 256 * 1024];
    let (mut n, mut bytes, mut t0) = (0u32, 0usize, Instant::now());
    let mut cam_n = 0u32;
    let mut last_emit: Option<Instant> = None;
    let thin_interval = if cfg.fps > 0.5 && cfg.fps < 29.0 {
        let period = Duration::from_secs_f32(1.0 / cfg.fps);
        Some(period.saturating_sub(Duration::from_millis(11)))
    } else {
        None
    };

    'outer: loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let got = match stdout.read(&mut chunk) {
            Ok(0) | Err(_) => {
                if !stop.load(Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    let e = err_buf.lock().unwrap().trim().to_string();
                    crate::logln!("ffmpeg stderr: {e}");
                    let tail: String =
                        e.chars().rev().take(800).collect::<Vec<_>>().into_iter().rev().collect();
                    set_err(if tail.is_empty() {
                        "Поток с камеры прервался (кабель отключён?).".into()
                    } else {
                        format!("Поток с камеры прервался.\n\nffmpeg: {tail}")
                    });
                }
                break;
            }
            Ok(k) => k,
        };
        splitter.push(&chunk[..got]);
        while let Some(jpg) = splitter.next_frame() {
            if stop.load(Ordering::SeqCst) {
                break 'outer;
            }
            cam_n += 1;
            bytes += jpg.len();

            if let Some(min_dt) = thin_interval {
                if let Some(prev) = last_emit {
                    if prev.elapsed() < min_dt {
                        let dt = t0.elapsed().as_secs_f32();
                        if dt >= 1.0 {
                            let mut s = shared.lock().unwrap();
                            s.fps = n as f32 / dt;
                            s.kbps = bytes as f32 * 8.0 / 1000.0 / dt;
                            s.cam_fps = cam_n as f32 / dt;
                            n = 0;
                            bytes = 0;
                            cam_n = 0;
                            t0 = Instant::now();
                        }
                        continue;
                    }
                }
                last_emit = Some(Instant::now());
            }

            let jpg = Arc::new(jpg);
            // 1) запись — исходные байты кадра
            if let Some(r) = recorder.lock().unwrap().as_ref() {
                r.push(&jpg);
            }
            // 2) декодирование для предпросмотра и виртуальной камеры
            let mut rgb = match decode_rgb(&jpg) {
                Ok(r) => r,
                Err(_) => continue, // битый кадр — пропускаем
            };
            // Обрезка выравнивания макроблоков Ambarella 1920x1088 -> 1920x1080
            if rgb.w == 1920 && rgb.h == 1088 && rgb.data.len() >= 1920 * 1080 * 3 {
                rgb.data.truncate(1920 * 1080 * 3);
                rgb.h = 1080;
            }
            if cfg.vcam && (!vcam_tried || vcam_size != (rgb.w, rgb.h)) {
                vcam_tried = true;
                vcam_size = (rgb.w, rgb.h);
                vcam = None;
                let st = match VirtualCam::open(rgb.w, rgb.h, cfg.fps) {
                    Ok(v) => {
                        vcam = Some(v);
                        "Виртуальная камера: OBS Virtual Camera".to_string()
                    }
                    Err(e) => format!("Виртуальная камера не запущена: {e}"),
                };
                shared.lock().unwrap().vcam_status = st;
            }
            if let Some(v) = vcam.as_mut() {
                v.send_rgb(&rgb.data, t_start.elapsed().as_nanos() as u64);
            }
            n += 1;
            let dt = t0.elapsed().as_secs_f32();
            {
                let mut s = shared.lock().unwrap();
                s.frame = Some((Arc::new(rgb.data), rgb.w, rgb.h));
                s.frame_seq += 1;
                if dt >= 1.0 {
                    s.fps = n as f32 / dt;
                    s.kbps = bytes as f32 * 8.0 / 1000.0 / dt;
                    s.cam_fps = cam_n as f32 / dt;
                }
            }
            if dt >= 1.0 {
                n = 0;
                bytes = 0;
                cam_n = 0;
                t0 = Instant::now();
            }
            repaint();
        }
    }
    if let Some(mut c) = child_slot.lock().unwrap().take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}
