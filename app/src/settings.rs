//! Настройки приложения в формате key=value (app\settings.ini).
//! Значения аппаратных контролов хранятся как `ctl.<ключ>=<значение>,<auto 0|1>`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub struct Settings {
    pub device: String,
    pub w: u32,
    pub h: u32,
    pub fps: f32,
    pub vcam: bool,
    pub autostart: bool,
    pub apply_controls_on_connect: bool,
    pub rec_folder: PathBuf,
    pub container: String,
    pub controls: BTreeMap<String, (i32, bool)>,
    pub isp_ae_auto: bool,
    pub isp_shutter: i32,
    pub isp_agc: i32,
    pub isp_awb_auto: bool,
    pub isp_wb_r: i32,
    pub isp_wb_b: i32,
    pub isp_mjpeg_q: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            device: "UVC 1.0 Device".into(),
            w: 1920,
            h: 1080,
            fps: 30.0,
            vcam: true,
            autostart: true,
            apply_controls_on_connect: true,
            rec_folder: default_rec_folder(),
            container: "mov".into(),
            controls: BTreeMap::new(),
            isp_ae_auto: true,
            isp_shutter: 1000,
            isp_agc: 128,
            isp_awb_auto: true,
            isp_wb_r: 1800,
            isp_wb_b: 1800,
            isp_mjpeg_q: 50,
        }
    }
}

fn default_rec_folder() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(|p| PathBuf::from(p).join("Videos").join("GoProWebcam"))
        .unwrap_or_else(|| PathBuf::from("recordings"))
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        let mut s = Self::default();
        let Ok(text) = std::fs::read_to_string(path) else { return s };
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            if let Some(key) = k.strip_prefix("ctl.") {
                if let Some((val, auto)) = v.split_once(',') {
                    if let Ok(val) = val.parse() {
                        s.controls.insert(key.to_string(), (val, auto == "1"));
                    }
                }
                continue;
            }
            match k {
                "device" => s.device = v.to_string(),
                "w" | "in_w" => s.w = v.parse().unwrap_or(s.w),
                "h" | "in_h" => s.h = v.parse().unwrap_or(s.h),
                "fps" => s.fps = v.parse().unwrap_or(s.fps),
                "vcam" => s.vcam = v == "1",
                "autostart" => s.autostart = v == "1",
                "apply_controls" => s.apply_controls_on_connect = v == "1",
                "rec_folder" if !v.is_empty() => s.rec_folder = PathBuf::from(v),
                "container" => s.container = v.to_string(),
                "isp_ae_auto" => s.isp_ae_auto = v == "1",
                "isp_shutter" => s.isp_shutter = v.parse().unwrap_or(s.isp_shutter),
                "isp_agc" => s.isp_agc = v.parse().unwrap_or(s.isp_agc),
                "isp_awb_auto" => s.isp_awb_auto = v == "1",
                "isp_wb_r" => s.isp_wb_r = v.parse().unwrap_or(s.isp_wb_r),
                "isp_wb_b" => s.isp_wb_b = v.parse().unwrap_or(s.isp_wb_b),
                "isp_mjpeg_q" => s.isp_mjpeg_q = v.parse::<u32>().unwrap_or(s.isp_mjpeg_q).clamp(10, 100),
                _ => {}
            }
        }
        s
    }

    pub fn save(&self, path: &Path) {
        let mut t = String::new();
        let mut kv = |k: &str, v: String| {
            t.push_str(k);
            t.push('=');
            t.push_str(&v);
            t.push_str("\r\n");
        };
        kv("device", self.device.clone());
        kv("w", self.w.to_string());
        kv("h", self.h.to_string());
        kv("fps", self.fps.to_string());
        kv("vcam", (self.vcam as u8).to_string());
        kv("autostart", (self.autostart as u8).to_string());
        kv("apply_controls", (self.apply_controls_on_connect as u8).to_string());
        kv("rec_folder", self.rec_folder.display().to_string());
        kv("container", self.container.clone());
        kv("isp_ae_auto", (self.isp_ae_auto as u8).to_string());
        kv("isp_shutter", self.isp_shutter.to_string());
        kv("isp_agc", self.isp_agc.to_string());
        kv("isp_awb_auto", (self.isp_awb_auto as u8).to_string());
        kv("isp_wb_r", self.isp_wb_r.to_string());
        kv("isp_wb_b", self.isp_wb_b.to_string());
        kv("isp_mjpeg_q", self.isp_mjpeg_q.to_string());
        for (k, (v, a)) in &self.controls {
            kv(&format!("ctl.{k}"), format!("{v},{}", *a as u8));
        }
        let _ = std::fs::write(path, t);
    }
}
