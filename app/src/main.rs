#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! GoPro Webcam — родительское приложение для GoPro HERO (2014) в режиме UVC:
//! автоподключение, управление разрешением и ISP по USB (XU GPW1), запись исходного MJPEG, OBS Virtual Camera.

mod capture;
mod controls;
mod ffmpeg;
mod flasher;
#[macro_use]
mod log;
mod mjpeg;
mod recorder;
mod settings;
mod vcam;
mod xu;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use capture::{Capture, CaptureConfig};
use eframe::egui;
use ffmpeg::Mode;
use recorder::{Container, Recorder};
use settings::Settings;

const FPS_CHOICES: [f32; 8] = [60.0, 50.0, 30.0, 25.0, 20.0, 15.0, 10.0, 5.0];
const HW_RESOLUTIONS: [(u32, u32, &str); 3] = [
    (1920, 1080, "1920×1080 (Full HD)"),
    (1280, 720, "1280×720 (HD)"),
    (848, 480, "848×480 (WVGA)"),
];
const GOPRO_HINT: &str = "UVC 1.0 Device";

fn project_dir() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    exe.ancestors()
        .find(|p| p.join("app").join("Cargo.toml").exists())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| exe.parent().map(|p| p.to_path_buf()).unwrap_or_default())
}

/// Фоновый опрос списка камер (ffmpeg отвечает ~0.5 с — в UI-потоке это заметно).
struct DevicePoller {
    devices: Arc<Mutex<Vec<String>>>,
    active: Arc<AtomicBool>,
    refresh_now: Arc<AtomicBool>,
}

impl DevicePoller {
    fn start(ctx: egui::Context) -> Self {
        let devices = Arc::new(Mutex::new(Vec::new()));
        let active = Arc::new(AtomicBool::new(true));
        let refresh_now = Arc::new(AtomicBool::new(true));
        let (d, a, r) = (devices.clone(), active.clone(), refresh_now.clone());
        std::thread::spawn(move || {
            let mut last = Instant::now() - Duration::from_secs(10);
            loop {
                let due = a.load(Ordering::Relaxed) && last.elapsed() >= Duration::from_secs(2);
                if due || r.swap(false, Ordering::Relaxed) {
                    let list = ffmpeg::list_video_devices();
                    let changed = *d.lock().unwrap() != list;
                    *d.lock().unwrap() = list;
                    last = Instant::now();
                    if changed {
                        ctx.request_repaint();
                    }
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        });
        Self { devices, active, refresh_now }
    }
}

struct App {
    settings: Settings,
    settings_path: PathBuf,
    poller: DevicePoller,
    devices: Vec<String>,
    modes: Vec<Mode>,
    modes_for: String,
    capture: Option<Capture>,
    cam_ctl: Option<controls::Device>,
    controls: Vec<controls::Control>,
    controls_note: String,
    controls_pending: Option<Instant>,
    xu_bridge: Option<xu::XuBridge>,
    xu_status: String,
    xu_note: String,
    auto_res_applied: bool,
    texture: Option<egui::TextureHandle>,
    shown_seq: u64,
    last_frame: Option<(Arc<Vec<u8>>, u32, u32)>,
    status: String,
    rec_status: String,
    rec_started: Option<Instant>,
    error_popup: Option<String>,
    user_stopped: bool,
    attempt: u32,
    appeared_at: Option<Instant>,
    retry_at: Option<Instant>,
    live: Option<(u32, u32, f32, f32, f32)>,
    fl_drives: Vec<String>,
    fl_drive: String,
    fl_profile: usize,
    fl_status: String,
    last_logged_size: (u32, u32),
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let dir = project_dir();
        let settings_path = dir.join("app").join("settings.ini");
        let settings = Settings::load(&settings_path);
        log::init(&dir.join("app").join("gopro_webcam.log"));
        logln!("GoPro Webcam {} запущен", env!("CARGO_PKG_VERSION"));
        let mut app = Self {
            settings,
            settings_path,
            poller: DevicePoller::start(cc.egui_ctx.clone()),
            devices: vec![],
            modes: vec![],
            modes_for: String::new(),
            capture: None,
            cam_ctl: None,
            controls: vec![],
            controls_note: String::new(),
            controls_pending: None,
            xu_bridge: None,
            xu_status: String::new(),
            xu_note: String::new(),
            auto_res_applied: false,
            texture: None,
            shown_seq: 0,
            last_frame: None,
            status: "Поиск камеры…".into(),
            rec_status: String::new(),
            rec_started: None,
            error_popup: None,
            user_stopped: false,
            attempt: 0,
            appeared_at: None,
            retry_at: None,
            live: None,
            fl_drives: vec![],
            fl_drive: String::new(),
            fl_profile: 0,
            fl_status: String::new(),
            last_logged_size: (0, 0),
        };
        if !std::path::Path::new(ffmpeg::FFMPEG).exists() {
            app.error_popup = Some(format!("Не найден ffmpeg:\n{}", ffmpeg::FFMPEG));
        }
        app
    }

    // ------------------------------------------------------------------ устройства и режимы
    fn sync_devices(&mut self) {
        let list = self.poller.devices.lock().unwrap().clone();
        if list == self.devices {
            return;
        }
        self.devices = list;
        if self.devices.contains(&self.settings.device) {
            if self.appeared_at.is_none() {
                self.appeared_at = Some(Instant::now());
            }
        } else {
            self.appeared_at = None;
            self.attempt = 0;
            self.auto_res_applied = false;
            self.xu_bridge = None;
            self.xu_status.clear();
        }
        if !self.devices.contains(&self.settings.device) {
            if let Some(g) = self.devices.iter().find(|d| d.as_str() == GOPRO_HINT) {
                self.settings.device = g.clone();
            }
        }
        if self.capture.is_none() {
            self.status = if self.devices.contains(&self.settings.device) {
                format!("Камера найдена: {}", self.settings.device)
            } else {
                "Камера не подключена — подключите GoPro к ПК".into()
            };
        }
    }

    fn ensure_modes(&mut self) {
        let dev = self.settings.device.clone();
        if dev.is_empty() || self.modes_for == dev || !self.devices.contains(&dev) {
            return;
        }
        self.modes = ffmpeg::list_mjpeg_modes(&dev);
        logln!("Режимы MJPEG (дескриптор) у «{dev}»: {:?}", self.modes);
        if self.modes.is_empty() {
            self.modes.push(Mode { w: 848, h: 480, max_fps: 30.0 });
        }
        self.modes_for = dev;
        if !HW_RESOLUTIONS.iter().any(|&(w, h, _)| (w, h) == (self.settings.w, self.settings.h)) {
            self.settings.w = 1920;
            self.settings.h = 1080;
        }
        self.clamp_fps();
    }

    fn dshow_size(&self) -> (u32, u32) {
        self.modes.first().map(|m| (m.w, m.h)).unwrap_or((848, 480))
    }

    fn max_fps(&self) -> f32 {
        self.modes.first().map(|m| m.max_fps).unwrap_or(30.0)
    }

    fn clamp_fps(&mut self) {
        let max = self.max_fps();
        if self.settings.fps > max + 0.01 {
            self.settings.fps =
                FPS_CHOICES.iter().copied().find(|f| *f <= max + 0.01).unwrap_or(5.0);
        }
    }

    // ------------------------------------------------------------------ старт/стоп
    fn start(&mut self, ctx: &egui::Context) {
        self.ensure_modes();
        if self.settings.device.is_empty() || !self.devices.contains(&self.settings.device) {
            self.status = "Камера не подключена".into();
            return;
        }
        let (dshow_w, dshow_h) = self.dshow_size();
        let cfg = CaptureConfig {
            device: self.settings.device.clone(),
            w: self.settings.w,
            h: self.settings.h,
            dshow_w,
            dshow_h,
            fps: self.settings.fps,
            vcam: self.settings.vcam,
            attempt: self.attempt,
        };
        self.settings.save(&self.settings_path);
        logln!("Старт: {:?}", cfg);
        let c = ctx.clone();
        self.capture = Some(Capture::start(cfg, move || c.request_repaint()));
        self.poller.active.store(false, Ordering::Relaxed);
        self.shown_seq = 0;
        self.controls_pending = Some(Instant::now());
        self.user_stopped = false;
        self.retry_at = None;
        self.status = if self.attempt == 0 {
            "Запуск…".into()
        } else {
            format!("Повторная попытка {}/2…", self.attempt)
        };
    }

    fn stop(&mut self, by_user: bool) {
        self.stop_recording();
        if let Some(mut c) = self.capture.take() {
            c.stop();
        }
        self.cam_ctl = None;
        self.xu_bridge = None;
        self.controls.clear();
        self.controls_pending = None;
        self.live = None;
        self.last_logged_size = (0, 0);
        self.poller.active.store(true, Ordering::Relaxed);
        self.poller.refresh_now.store(true, Ordering::Relaxed);
        if by_user {
            self.user_stopped = true;
            self.status = "Остановлено".into();
        }
    }

    fn attempt_ok(&mut self) {
        self.attempt = 0;
    }

    // ------------------------------------------------------------------ USB XU мост + ISP
    fn open_controls(&mut self, ctx: &egui::Context) {
        // 1) Стандартные DirectShow UVC-контролы
        match controls::Device::open(&self.settings.device) {
            Ok(dev) => {
                logln!("DirectShow: устройство открыто для настроек");
                if self.settings.apply_controls_on_connect {
                    for (key, &(v, auto)) in &self.settings.controls {
                        if let Some(&(kind, _, _)) = controls::CANDIDATES.iter().find(|c| c.1 == key) {
                            let _ = dev.set(kind, v, auto);
                        }
                    }
                }
                self.controls = dev.controls();
                for c in &self.controls {
                    logln!(
                        "  контрол {:<14} {:?}: min {} max {} шаг {} умолч {} авто {} | сейчас {} авто={}",
                        c.key, c.kind, c.min, c.max, c.step, c.default, c.can_auto, c.value, c.auto
                    );
                }
                self.controls_note = if self.controls.is_empty() {
                    "Стандартные UVC-контролы не объявлены.".into()
                } else {
                    String::new()
                };
                self.cam_ctl = Some(dev);
            }
            Err(e) => {
                logln!("DirectShow: не удалось открыть устройство для настроек: {e}");
                self.controls.clear();
                self.controls_note = format!("Настройки недоступны: {e}");
            }
        }

        // 2) Прямой USB-мост GoPro XU GPW1 (ID 10, CS=6)
        match xu::XuBridge::open(&self.settings.device) {
            Ok(bridge) => {
                logln!("USB-мост GPW1 активен");
                self.xu_status = "USB-мост GPW1 активен".into();
                self.xu_bridge = Some(bridge);
                if self.settings.apply_controls_on_connect {
                    self.apply_saved_isp();
                    let want = (self.settings.w, self.settings.h);
                    if !self.auto_res_applied && self.last_logged_size != (0, 0) && self.last_logged_size != want {
                        self.auto_res_applied = true;
                        logln!(
                            "Автопереключение разрешения камеры {:?} -> {:?}",
                            self.last_logged_size,
                            want
                        );
                        self.switch_resolution_live(ctx, want.0, want.1);
                        return;
                    }
                } else {
                    self.read_isp_from_camera();
                }
            }
            Err(e) => {
                logln!("USB-мост GPW1 недоступен: {e}");
                self.xu_bridge = None;
                self.xu_status = format!("USB-мост не обнаружен — обновите скрипт камеры ({e})");
            }
        }
    }

    fn read_isp_from_camera(&mut self) {
        let Some(bridge) = &self.xu_bridge else { return };
        match bridge.get_3a() {
            Ok((ae, awb)) => {
                self.settings.isp_ae_auto = ae;
                self.settings.isp_awb_auto = awb;
                logln!("XU GPW1 get_3a -> AE={ae}, AWB={awb}");
            }
            Err(e) => {
                self.xu_note = format!("Ошибка чтения 3A: {e}");
                return;
            }
        }
        match bridge.get_exposure() {
            Ok(exp) => {
                self.settings.isp_shutter = exp.shutter;
                self.settings.isp_agc = exp.agc;
                self.xu_note = format!(
                    "Считано: AE={}, AWB={}, shutter={}, ISO/AGC={}",
                    self.settings.isp_ae_auto, self.settings.isp_awb_auto, exp.shutter, exp.agc
                );
                logln!("XU GPW1 get_exposure -> {:?}", exp);
            }
            Err(e) => {
                self.xu_note = format!("Ошибка чтения экспозиции: {e}");
            }
        }
    }

    fn apply_saved_isp(&mut self) {
        let Some(bridge) = &self.xu_bridge else { return };
        let ae = self.settings.isp_ae_auto;
        let awb = self.settings.isp_awb_auto;
        if let Err(e) = bridge.set_3a(ae, awb) {
            self.xu_note = format!("Ошибка 3A: {e}");
            logln!("XU GPW1 set_3a error: {e}");
            return;
        }
        if !ae {
            let exp = xu::ExpInfo {
                shutter: self.settings.isp_shutter,
                agc: self.settings.isp_agc,
                iris: 0,
                dgain: 4096,
            };
            if let Err(e) = bridge.set_exposure(exp) {
                self.xu_note = format!("Ошибка экспозиции: {e}");
                return;
            }
        }
        if !awb {
            if let Err(e) = bridge.set_wb_gains(self.settings.isp_wb_r, self.settings.isp_wb_b) {
                self.xu_note = format!("Ошибка ББ: {e}");
                return;
            }
        }
        if let Err(e) = bridge.set_mjpeg_quality(self.settings.isp_mjpeg_q) {
            self.xu_note = format!("Ошибка качества MJPEG: {e}");
            return;
        }
        self.xu_note = "Настройки ISP применены к камере".into();
        logln!(
            "XU GPW1 ISP применён: AE={ae} shutter={} agc={}, AWB={awb} wb=({}, {}), MJPEG_Q={}",
            self.settings.isp_shutter,
            self.settings.isp_agc,
            self.settings.isp_wb_r,
            self.settings.isp_wb_b,
            self.settings.isp_mjpeg_q
        );
    }

    fn switch_resolution_live(&mut self, ctx: &egui::Context, w: u32, h: u32) {
        self.settings.w = w;
        self.settings.h = h;
        self.settings.save(&self.settings_path);

        let bridge = match self.xu_bridge.take() {
            Some(b) => Some(b),
            None => xu::XuBridge::open(&self.settings.device).ok(),
        };
        let Some(bridge) = bridge else {
            self.xu_note = "Для смены разрешения без флешки нужен USB-мост GPW1".into();
            return;
        };

        let was_running = self.capture.is_some();
        if was_running {
            self.stop(false);
        }
        self.status = format!("Переключение камеры на {w}×{h}…");
        logln!("XU GPW1 set_resolution({w}, {h})…");
        let res = bridge.set_resolution(w as u16, h as u16);
        drop(bridge);

        match res {
            Ok(()) => {
                self.xu_note = format!("Разрешение камеры переключено на {w}×{h}");
                logln!("XU GPW1 set_resolution({w}, {h}) -> OK");
                self.auto_res_applied = true;
                if was_running {
                    self.attempt = 0;
                    self.start(ctx);
                }
            }
            Err(e) => {
                self.xu_note = format!("Ошибка смены разрешения: {e}");
                logln!("XU GPW1 set_resolution({w}, {h}) -> ERR: {e}");
                if was_running {
                    self.attempt = 0;
                    self.start(ctx);
                }
            }
        }
    }

    fn set_control(&mut self, idx: usize) {
        let Some(dev) = &self.cam_ctl else { return };
        let (kind, key, label, want, want_auto) = {
            let c = &self.controls[idx];
            (c.kind, c.key, c.label, c.value, c.auto)
        };
        let res = dev.set(kind, want, want_auto);
        let back = dev.get(kind);
        logln!("SET {key} = {want} авто={want_auto} → {:?}; камера вернула {:?}", res, back);
        match res {
            Ok(()) => {
                self.settings.controls.insert(key.to_string(), (want, want_auto));
                self.controls_note = match back {
                    Some((v, a)) if v == want || want_auto => {
                        let _ = a;
                        format!("{label}: камера приняла {v}")
                    }
                    Some((v, _)) => format!("{label}: запрошено {want}, камера вернула {v}"),
                    None => format!("{label}: отправлено, но прочитать обратно нельзя"),
                };
                if let Some((v, a)) = back {
                    let c = &mut self.controls[idx];
                    c.value = v.clamp(c.min, c.max);
                    c.auto = a;
                }
            }
            Err(e) => self.controls_note = format!("{label}: камера отклонила значение ({e})"),
        }
    }

    fn reset_controls(&mut self) {
        let Some(dev) = &self.cam_ctl else { return };
        for c in self.controls.iter_mut() {
            c.value = c.default;
            c.auto = c.can_auto;
            let _ = dev.set(c.kind, c.value, c.auto);
        }
        self.settings.controls.clear();
    }

    // ------------------------------------------------------------------ запись
    fn start_recording(&mut self) {
        let Some(cap) = &self.capture else { return };
        let cont = Container::from_key(&self.settings.container);
        match Recorder::start(&self.settings.rec_folder, cont, cap.cfg.fps) {
            Ok(r) => {
                self.rec_status = format!("Запись: {}", r.path.display());
                cap.start_recording(r);
                self.rec_started = Some(Instant::now());
                self.settings.save(&self.settings_path);
            }
            Err(e) => self.error_popup = Some(format!("Не удалось начать запись: {e}")),
        }
    }

    fn stop_recording(&mut self) {
        let Some(cap) = &self.capture else { return };
        if let Some(r) = cap.stop_recording() {
            let frames = r.frames.load(Ordering::Relaxed);
            let dropped = r.dropped.load(Ordering::Relaxed);
            let mb = r.bytes.load(Ordering::Relaxed) as f64 / 1e6;
            self.rec_status = format!(
                "Сохранено: {}  ({frames} кадров, {mb:.1} МБ, пропущено {dropped})",
                r.path.display()
            );
            if let Some(e) = r.error.lock().unwrap().clone() {
                self.error_popup = Some(format!("Ошибка записи: {e}"));
            }
        }
        self.rec_started = None;
    }

    fn snapshot(&mut self) {
        let Some((data, w, h)) = self.last_frame.clone() else { return };
        let dir = self.settings.rec_folder.clone();
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(format!("GoPro_{}.png", recorder::timestamp()));
        let res = (|| -> Result<(), String> {
            let f = std::fs::File::create(&path).map_err(|e| e.to_string())?;
            let mut enc = png::Encoder::new(std::io::BufWriter::new(f), w, h);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header()
                .map_err(|e| e.to_string())?
                .write_image_data(&data)
                .map_err(|e| e.to_string())
        })();
        self.rec_status = match res {
            Ok(()) => format!("Снимок: {}", path.display()),
            Err(e) => format!("Снимок не сохранён: {e}"),
        };
    }

    // ------------------------------------------------------------------ кадры из потока
    fn pull_frame(&mut self, ctx: &egui::Context) {
        let Some(cap) = &self.capture else { return };
        let (rw, rh, rfps) = (cap.cfg.w, cap.cfg.h, cap.cfg.fps);
        let (frame, seq, fps, kbps, err, running, vstat, cam_fps) = {
            let s = cap.shared.lock().unwrap();
            (
                s.frame.clone(),
                s.frame_seq,
                s.fps,
                s.kbps,
                s.error.clone(),
                s.running,
                s.vcam_status.clone(),
                s.cam_fps,
            )
        };
        if seq != self.shown_seq {
            if let Some((f, w, h)) = frame {
                let img = egui::ColorImage::from_rgb([w as usize, h as usize], &f);
                match &mut self.texture {
                    Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                    None => {
                        self.texture =
                            Some(ctx.load_texture("preview", img, egui::TextureOptions::LINEAR))
                    }
                }
                self.last_frame = Some((f, w, h));
                self.shown_seq = seq;
                self.attempt_ok();
                self.live = Some((w, h, fps, kbps, cam_fps));
                if (w, h) != self.last_logged_size {
                    logln!("Кадры с камеры: {w}x{h} (запрошено {rw}x{rh} @ {rfps} fps)");
                    self.last_logged_size = (w, h);
                }
                self.status = format!("{w}x{h}  {fps:.1} fps  {:.1} Мбит/с   {vstat}", kbps / 1000.0);
            }
        }
        // аппаратные настройки и USB-мост открываем, когда поток уже пошёл
        if let Some(t) = self.controls_pending {
            if seq > 0 || t.elapsed() > Duration::from_secs(4) {
                self.controls_pending = None;
                self.open_controls(ctx);
            }
        }
        if let Some(e) = err {
            logln!("Ошибка потока: {e}");
            let unplugged = !ffmpeg::list_video_devices().contains(&self.settings.device);
            self.stop(false);
            if unplugged {
                self.status = "Камера отключена — жду повторного подключения".into();
                self.attempt = 0;
                self.auto_res_applied = false;
            } else if self.attempt < 2 {
                self.attempt += 1;
                self.retry_at = Some(Instant::now() + Duration::from_millis(1500));
                self.status = format!("Камера не отдала поток, повтор {}/2…", self.attempt);
                if !self.settings.autostart {
                    self.retry_at = None;
                    self.start(ctx);
                }
            } else {
                self.attempt = 0;
                self.error_popup = Some(format!(
                    "{e}\n\nКамера видна в системе, но не отдаёт видео. Проверьте:\n\
                     • во внутренней памяти камеры установлен рабочий скрипт (a:\\autoexec.ash);\n\
                     • камера не в режиме записи (красный диод не горит);\n\
                     • камеру не заняло другое приложение (OBS, Zoom, «Камера»).\n\
                     Затем отключите кабель на 3 секунды и подключите снова."
                ));
                self.status = "Ошибка потока".into();
            }
        } else if !running {
            self.stop(false);
        }
    }
}

fn pick_folder(current: &std::path::Path) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        return rfd::FileDialog::new().set_directory(current).pick_folder();
    }
    #[allow(unreachable_code)]
    {
        let _ = current;
        None
    }
}

fn open_in_explorer(p: &std::path::Path) {
    let _ = std::fs::create_dir_all(p);
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer").arg(p).spawn();
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = &ui.ctx().clone();
        self.sync_devices();
        self.pull_frame(ctx);

        // автоподключение: камера появилась → сразу стрим
        if self.capture.is_none()
            && self.settings.autostart
            && !self.user_stopped
            && self.error_popup.is_none()
            && self.devices.contains(&self.settings.device)
        {
            let settled =
                self.appeared_at.map(|t| t.elapsed() >= Duration::from_secs(2)).unwrap_or(false);
            let retry_ok = self.retry_at.map(|t| Instant::now() >= t).unwrap_or(true);
            if settled && retry_ok {
                self.start(ctx);
            } else {
                ctx.request_repaint_after(Duration::from_millis(200));
            }
        }

        let running = self.capture.is_some();
        let recording = self.capture.as_ref().map(|c| c.is_recording()).unwrap_or(false);
        if recording {
            ctx.request_repaint_after(Duration::from_millis(250));
        }

        egui::Panel::right("side").min_size(350.0).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                // ---------------- камера
                ui.heading("Камера");
                ui.add_enabled_ui(!running, |ui| {
                    ui.horizontal(|ui| {
                        let mut changed = false;
                        egui::ComboBox::from_id_salt("dev")
                            .width(235.0)
                            .selected_text(if self.settings.device.is_empty() {
                                "—"
                            } else {
                                &self.settings.device
                            })
                            .show_ui(ui, |ui| {
                                for d in self.devices.clone() {
                                    changed |= ui
                                        .selectable_value(&mut self.settings.device, d.clone(), d)
                                        .changed();
                                }
                            });
                        if changed {
                            self.modes_for.clear();
                            self.user_stopped = false;
                        }
                        if ui.button("Обновить").clicked() {
                            self.poller.refresh_now.store(true, Ordering::Relaxed);
                            self.modes_for.clear();
                        }
                    });
                });
                self.ensure_modes();

                let can_change_mode = !recording && (!running || self.xu_bridge.is_some());
                let mut want_res: Option<(u32, u32)> = None;
                ui.add_enabled_ui(can_change_mode, |ui| {
                    egui::Grid::new("mode").num_columns(2).show(ui, |ui| {
                        ui.label("Разрешение:");
                        let cur = format!("{}×{}", self.settings.w, self.settings.h);
                        egui::ComboBox::from_id_salt("res").selected_text(cur).show_ui(ui, |ui| {
                            for &(w, h, lbl) in &HW_RESOLUTIONS {
                                let sel = (w, h) == (self.settings.w, self.settings.h);
                                if ui.selectable_label(sel, lbl).clicked() && !sel {
                                    want_res = Some((w, h));
                                }
                            }
                        });
                        ui.end_row();
                        ui.label("Частота кадров:");
                        let max = self.max_fps();
                        ui.add_enabled_ui(!running, |ui| {
                            egui::ComboBox::from_id_salt("fps")
                                .selected_text(format!("{} fps", self.settings.fps))
                                .show_ui(ui, |ui| {
                                    for f in FPS_CHOICES.iter().copied().filter(|f| *f <= max + 0.01) {
                                        ui.selectable_value(
                                            &mut self.settings.fps,
                                            f,
                                            format!("{f} fps"),
                                        );
                                    }
                                });
                        });
                        ui.end_row();
                    });
                });
                self.clamp_fps();
                if let Some((w, h)) = want_res {
                    if running {
                        self.switch_resolution_live(ctx, w, h);
                    } else {
                        self.settings.w = w;
                        self.settings.h = h;
                        self.settings.save(&self.settings_path);
                    }
                }

                ui.add_enabled_ui(!running, |ui| {
                    ui.checkbox(&mut self.settings.autostart, "Автоматически запускать при подключении");
                    ui.checkbox(
                        &mut self.settings.vcam,
                        "Транслировать в виртуальную камеру (OBS Virtual Camera)",
                    )
                    .on_hover_text(
                        "Другие программы выбирают «OBS Virtual Camera» и получают эту же картинку.\n\
                         Нужна установленная OBS Studio; в самой OBS виртуальную камеру не включать.",
                    );
                });

                ui.horizontal(|ui| {
                    if ui
                        .add_sized(
                            [110.0, 28.0],
                            egui::Button::new(if running { "Стоп" } else { "Старт" }),
                        )
                        .clicked()
                    {
                        if running {
                            self.stop(true);
                        } else {
                            self.user_stopped = false;
                            self.attempt = 0;
                            self.start(ctx);
                        }
                    }
                    if ui
                        .add_enabled(self.last_frame.is_some(), egui::Button::new("Снимок"))
                        .clicked()
                    {
                        self.snapshot();
                    }
                });
                ui.label(egui::RichText::new(&self.status).small());
                if ui.small_button("Открыть журнал диагностики").clicked() {
                    let p = project_dir().join("app").join("gopro_webcam.log");
                    #[cfg(windows)]
                    {
                        let _ = std::process::Command::new("notepad").arg(&p).spawn();
                    }
                    let _ = p;
                }
                ui.separator();

                // ---------------- Аппаратный ISP GoPro (по USB без флешки)
                ui.heading("Аппаратный ISP GoPro (по USB)");
                ui.checkbox(
                    &mut self.settings.apply_controls_on_connect,
                    "Применять сохранённые настройки при подключении",
                );
                if self.xu_bridge.is_some() {
                    ui.label(
                        egui::RichText::new("● USB-мост GPW1 активен")
                            .small()
                            .color(egui::Color32::from_rgb(90, 210, 110)),
                    );
                } else {
                    let msg = if self.xu_status.is_empty() {
                        "○ USB-мост GPW1 (доступен во время трансляции)".to_string()
                    } else {
                        format!("○ {}", self.xu_status)
                    };
                    ui.label(
                        egui::RichText::new(msg)
                            .small()
                            .color(egui::Color32::from_rgb(230, 160, 60)),
                    );
                }

                let has_xu = self.xu_bridge.is_some();
                let mut res_btn: Option<(u32, u32)> = None;
                ui.add_enabled_ui(has_xu && !recording, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("На лету:");
                        for &(w, h, _) in &HW_RESOLUTIONS {
                            let active = (w, h) == (self.settings.w, self.settings.h);
                            if ui.selectable_label(active, format!("{w}×{h}")).clicked() {
                                res_btn = Some((w, h));
                            }
                        }
                    });
                });
                if let Some((w, h)) = res_btn {
                    self.switch_resolution_live(ctx, w, h);
                }

                let mut apply_3a = false;
                let mut apply_exp = false;
                let mut apply_wb = false;
                let mut apply_q = false;
                let mut read_now = false;

                ui.add_enabled_ui(has_xu, |ui| {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.checkbox(&mut self.settings.isp_ae_auto, "Автоэкспозиция (AE)").changed() {
                            apply_3a = true;
                            if !self.settings.isp_ae_auto {
                                apply_exp = true;
                            }
                        }
                        if ui.small_button("Считать текущие").clicked() {
                            read_now = true;
                        }
                    });
                    ui.add_enabled_ui(!self.settings.isp_ae_auto, |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Выдержка:");
                            let r = ui.add(
                                egui::Slider::new(&mut self.settings.isp_shutter, 1..=2500)
                                    .step_by(10.0),
                            );
                            if r.drag_stopped() || (r.changed() && !r.dragged()) {
                                apply_exp = true;
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label("ISO / AGC:");
                            let r = ui.add(
                                egui::Slider::new(&mut self.settings.isp_agc, 0..=1024).step_by(8.0),
                            );
                            if r.drag_stopped() || (r.changed() && !r.dragged()) {
                                apply_exp = true;
                            }
                        });
                    });

                    ui.add_space(4.0);
                    if ui.checkbox(&mut self.settings.isp_awb_auto, "Авто баланс белого (AWB)").changed() {
                        apply_3a = true;
                        if !self.settings.isp_awb_auto {
                            apply_wb = true;
                        }
                    }
                    ui.add_enabled_ui(!self.settings.isp_awb_auto, |ui| {
                        ui.horizontal(|ui| {
                            ui.label("WB R-gain:");
                            let r = ui.add(
                                egui::Slider::new(&mut self.settings.isp_wb_r, 500..=4000)
                                    .step_by(20.0),
                            );
                            if r.drag_stopped() || (r.changed() && !r.dragged()) {
                                apply_wb = true;
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label("WB B-gain:");
                            let r = ui.add(
                                egui::Slider::new(&mut self.settings.isp_wb_b, 500..=4000)
                                    .step_by(20.0),
                            );
                            if r.drag_stopped() || (r.changed() && !r.dragged()) {
                                apply_wb = true;
                            }
                        });
                    });

                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label("Качество MJPEG:");
                        let r = ui.add(egui::Slider::new(&mut self.settings.isp_mjpeg_q, 10..=100));
                        if r.drag_stopped() || (r.changed() && !r.dragged()) {
                            apply_q = true;
                        }
                    });
                });

                if read_now {
                    self.read_isp_from_camera();
                }
                if apply_3a {
                    if let Some(b) = &self.xu_bridge {
                        match b.set_3a(self.settings.isp_ae_auto, self.settings.isp_awb_auto) {
                            Ok(()) => {
                                self.xu_note = format!(
                                    "3A: AE={}, AWB={}",
                                    self.settings.isp_ae_auto, self.settings.isp_awb_auto
                                );
                                self.settings.save(&self.settings_path);
                            }
                            Err(e) => self.xu_note = format!("Ошибка 3A: {e}"),
                        }
                    }
                }
                if apply_exp {
                    if let Some(b) = &self.xu_bridge {
                        let exp = xu::ExpInfo {
                            shutter: self.settings.isp_shutter,
                            agc: self.settings.isp_agc,
                            iris: 0,
                            dgain: 4096,
                        };
                        match b.set_exposure(exp) {
                            Ok(()) => {
                                self.xu_note = format!(
                                    "Экспозиция: shutter={}, AGC={}",
                                    exp.shutter, exp.agc
                                );
                                self.settings.save(&self.settings_path);
                            }
                            Err(e) => self.xu_note = format!("Ошибка экспозиции: {e}"),
                        }
                    }
                }
                if apply_wb {
                    if let Some(b) = &self.xu_bridge {
                        match b.set_wb_gains(self.settings.isp_wb_r, self.settings.isp_wb_b) {
                            Ok(()) => {
                                self.xu_note = format!(
                                    "ББ: R={}, B={}",
                                    self.settings.isp_wb_r, self.settings.isp_wb_b
                                );
                                self.settings.save(&self.settings_path);
                            }
                            Err(e) => self.xu_note = format!("Ошибка ББ: {e}"),
                        }
                    }
                }
                if apply_q {
                    if let Some(b) = &self.xu_bridge {
                        match b.set_mjpeg_quality(self.settings.isp_mjpeg_q) {
                            Ok(()) => {
                                self.xu_note =
                                    format!("Качество MJPEG: {}", self.settings.isp_mjpeg_q);
                                self.settings.save(&self.settings_path);
                            }
                            Err(e) => self.xu_note = format!("Ошибка качества: {e}"),
                        }
                    }
                }
                if !self.xu_note.is_empty() {
                    ui.label(egui::RichText::new(&self.xu_note).small());
                }

                // ---------------- Стандартные UVC-контролы (свёрнуты)
                ui.add_space(4.0);
                egui::CollapsingHeader::new("Стандартные UVC-контролы")
                    .default_open(false)
                    .show(ui, |ui| {
                        if self.controls.is_empty() {
                            ui.label(if running {
                                "Ожидание камеры…"
                            } else {
                                "Доступны во время трансляции."
                            });
                        }
                        let mut changed: Vec<usize> = vec![];
                        for (i, c) in self.controls.iter_mut().enumerate() {
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.label(c.label);
                                if c.can_auto && ui.checkbox(&mut c.auto, "авто").changed() {
                                    changed.push(i);
                                }
                            });
                            let enabled = !c.auto || !c.can_auto;
                            ui.add_enabled_ui(enabled, |ui| {
                                let r = ui.add(
                                    egui::Slider::new(&mut c.value, c.min..=c.max)
                                        .step_by(c.step as f64)
                                        .clamping(egui::SliderClamping::Always),
                                );
                                if r.drag_stopped() || (r.changed() && !r.dragged()) {
                                    changed.push(i);
                                }
                            });
                            if c.key == "exposure" {
                                ui.label(
                                    egui::RichText::new(controls::exposure_hint(c.value))
                                        .small()
                                        .weak(),
                                );
                            }
                        }
                        for i in changed {
                            self.set_control(i);
                        }
                        if !self.controls.is_empty() && ui.button("Сбросить к заводским").clicked()
                        {
                            self.reset_controls();
                        }
                        if !self.controls_note.is_empty() {
                            ui.label(
                                egui::RichText::new(&self.controls_note)
                                    .small()
                                    .color(egui::Color32::from_rgb(230, 160, 60)),
                            );
                        }
                    });
                ui.separator();

                // ---------------- запись
                ui.heading("Запись");
                ui.add_enabled_ui(!recording, |ui| {
                    ui.horizontal(|ui| {
                        let mut s = self.settings.rec_folder.display().to_string();
                        if ui.add(egui::TextEdit::singleline(&mut s).desired_width(210.0)).changed()
                        {
                            self.settings.rec_folder = PathBuf::from(s);
                        }
                        if ui.button("Папка…").clicked() {
                            if let Some(p) = pick_folder(&self.settings.rec_folder) {
                                self.settings.rec_folder = p;
                            }
                        }
                    });
                    let cur = Container::from_key(&self.settings.container);
                    egui::ComboBox::from_id_salt("cont")
                        .width(310.0)
                        .selected_text(cur.label())
                        .show_ui(ui, |ui| {
                            for c in Container::ALL {
                                ui.selectable_value(
                                    &mut self.settings.container,
                                    c.key().to_string(),
                                    c.label(),
                                );
                            }
                        });
                });
                ui.label(
                    egui::RichText::new("Пишутся исходные кадры камеры без перекодирования (бит-в-бит).")
                        .small()
                        .weak(),
                );
                ui.horizontal(|ui| {
                    let label = if recording { "Остановить запись" } else { "Записать" };
                    let btn = egui::Button::new(egui::RichText::new(label).color(if recording {
                        egui::Color32::WHITE
                    } else {
                        egui::Color32::from_rgb(230, 70, 70)
                    }))
                    .fill(if recording {
                        egui::Color32::from_rgb(180, 40, 40)
                    } else {
                        ui.visuals().widgets.inactive.bg_fill
                    });
                    if ui.add_enabled(running, btn).clicked() {
                        if recording {
                            self.stop_recording();
                        } else {
                            self.start_recording();
                        }
                    }
                    if ui.button("Открыть папку").clicked() {
                        open_in_explorer(&self.settings.rec_folder);
                    }
                });
                if let (Some(t0), Some(cap)) = (self.rec_started, &self.capture) {
                    if let Some(r) = cap.recorder.lock().unwrap().as_ref() {
                        let s = t0.elapsed().as_secs();
                        ui.label(format!(
                            "REC {:02}:{:02}:{:02}  кадров {}  {:.1} МБ  пропущено {}",
                            s / 3600,
                            s / 60 % 60,
                            s % 60,
                            r.frames.load(Ordering::Relaxed),
                            r.bytes.load(Ordering::Relaxed) as f64 / 1e6,
                            r.dropped.load(Ordering::Relaxed)
                        ));
                    }
                }
                if !self.rec_status.is_empty() {
                    ui.label(egui::RichText::new(&self.rec_status).small());
                }
                ui.separator();

                // ---------------- прошивка камеры
                egui::CollapsingHeader::new(egui::RichText::new("Прошивка камеры").heading())
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(
                                "Однократное обновление внутреннего скрипта камеры через карту памяти в кардридере ПК. Сама прошивка не меняется.",
                            )
                            .small()
                            .weak(),
                        );
                        ui.horizontal(|ui| {
                            if ui.button("Найти карты").clicked() || self.fl_drives.is_empty() {
                                self.fl_drives = flasher::removable_drives();
                                if !self.fl_drives.contains(&self.fl_drive) {
                                    self.fl_drive =
                                        self.fl_drives.first().cloned().unwrap_or_default();
                                }
                            }
                            egui::ComboBox::from_id_salt("fl_drive")
                                .selected_text(if self.fl_drive.is_empty() {
                                    "нет съёмных дисков"
                                } else {
                                    &self.fl_drive
                                })
                                .show_ui(ui, |ui| {
                                    for d in self.fl_drives.clone() {
                                        ui.selectable_value(&mut self.fl_drive, d.clone(), d);
                                    }
                                });
                        });
                        egui::ComboBox::from_id_salt("fl_prof")
                            .width(310.0)
                            .selected_text(flasher::PROFILES[self.fl_profile].name)
                            .show_ui(ui, |ui| {
                                for (i, p) in flasher::PROFILES.iter().enumerate() {
                                    ui.selectable_value(&mut self.fl_profile, i, p.name);
                                }
                            });
                        ui.label(egui::RichText::new(flasher::PROFILES[self.fl_profile].note).small());
                        let ok_drive = !self.fl_drive.is_empty();
                        ui.horizontal(|ui| {
                            if ui.add_enabled(ok_drive, egui::Button::new("1. Записать на карту")).clicked()
                            {
                                self.fl_status = match flasher::write(&self.fl_drive, self.fl_profile) {
                                    Ok(p) => {
                                        logln!(
                                            "Прошивка: записан {p} ({})",
                                            flasher::PROFILES[self.fl_profile].name
                                        );
                                        format!(
                                            "Записано: {p}\nДальше: вставьте карту в камеру, включите её на 10 секунд, выключите и выньте карту."
                                        )
                                    }
                                    Err(e) => format!("Ошибка: {e}"),
                                };
                            }
                            if ui.add_enabled(ok_drive, egui::Button::new("2. Завершить")).clicked() {
                                self.fl_status = match flasher::clear(&self.fl_drive) {
                                    Ok(()) => "Готово: служебный файл удалён. Можно работать без карты.".into(),
                                    Err(e) => format!("Ошибка: {e}"),
                                };
                            }
                        });
                        if ok_drive && flasher::has_pending(&self.fl_drive) {
                            ui.label(
                                egui::RichText::new(
                                    "На карте лежит gpw_override.ash — после одного включения камеры выньте карту и нажмите «2. Завершить».",
                                )
                                .small()
                                .color(egui::Color32::from_rgb(230, 160, 60)),
                            );
                        }
                        if !self.fl_status.is_empty() {
                            ui.label(egui::RichText::new(&self.fl_status).small());
                        }
                    });
            });
        });

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(egui::Color32::from_gray(17)))
            .show(ui, |ui| {
                let avail = ui.available_size();
                match (&self.texture, running) {
                    (Some(tex), true) => {
                        let ts = tex.resolution_vec2();
                        let k = (avail.x / ts.x).min(avail.y / ts.y);
                        let full = ui.max_rect();
                        ui.centered_and_justified(|ui| {
                            ui.add(egui::Image::new((tex.id(), ts * k)));
                        });
                        if let (Some((w, h, fps, kbps, cam_fps)), Some(cap)) = (self.live, &self.capture)
                        {
                            let mismatch = (w, h) != (cap.cfg.w, cap.cfg.h);
                            let txt = format!(
                                "Камера: {w}×{h} @ {cam_fps:.1} fps (выход {fps:.1} fps)   {:.1} Мбит/с\nЦель: {}×{} @ {} fps{}{}",
                                kbps / 1000.0,
                                cap.cfg.w,
                                cap.cfg.h,
                                cap.cfg.fps,
                                if mismatch {
                                    "\n(разрешение камеры отличается — нажмите кнопку в разделе ISP)"
                                } else {
                                    ""
                                },
                                if (cam_fps - cap.cfg.fps).abs() > 1.5 && cam_fps > 0.0 {
                                    "\n(выходная частота прорежена программно)"
                                } else {
                                    ""
                                }
                            );
                            let painter = ui.painter_at(full);
                            let pos = full.left_top() + egui::vec2(12.0, 10.0);
                            let galley = painter.layout_no_wrap(
                                txt,
                                egui::FontId::proportional(17.0),
                                egui::Color32::WHITE,
                            );
                            let r = egui::Rect::from_min_size(pos, galley.size()).expand(6.0);
                            painter.rect_filled(r, 4.0, egui::Color32::from_black_alpha(170));
                            painter.galley(pos, galley, egui::Color32::WHITE);
                        }
                    }
                    _ => {
                        ui.centered_and_justified(|ui| {
                            ui.label(
                                egui::RichText::new(&self.status)
                                    .color(egui::Color32::GRAY)
                                    .size(18.0),
                            );
                        });
                    }
                }
            });

        if let Some(msg) = self.error_popup.clone() {
            egui::Window::new("GoPro Webcam")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(&msg);
                    if ui.button("OK").clicked() {
                        self.error_popup = None;
                        self.user_stopped = true; // не перезапускать сразу после ошибки
                    }
                });
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.settings.save(&self.settings_path);
        self.stop(true);
    }
}

fn main() -> eframe::Result {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("GoPro Webcam")
            .with_inner_size([1240.0, 720.0])
            .with_min_inner_size([900.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native("GoPro Webcam", opts, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
