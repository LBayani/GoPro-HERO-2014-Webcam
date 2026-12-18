//! ffmpeg: список устройств DirectShow и их MJPEG-режимов.

use std::process::{Command, Stdio};

pub const FFMPEG: &str = r"C:\Program Files\ffmpeg\bin\ffmpeg.exe";

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn command(args: &[&str]) -> Command {
    let mut c = Command::new(FFMPEG);
    c.arg("-hide_banner").args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

/// dshow печатает списки в stderr.
fn probe(args: &[&str]) -> String {
    match command(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).output() {
        Ok(o) => String::from_utf8_lossy(&o.stderr).into_owned(),
        Err(e) => format!("ERROR: {e}"),
    }
}

/// Текст в первых кавычках строки.
fn quoted(line: &str) -> Option<&str> {
    let a = line.find('"')?;
    let rest = &line[a + 1..];
    let b = rest.find('"')?;
    Some(&rest[..b])
}

pub fn list_video_devices() -> Vec<String> {
    let out = probe(&["-list_devices", "true", "-f", "dshow", "-i", "dummy"]);
    let mut devs: Vec<String> = Vec::new();
    let mut in_video = false;
    for line in out.lines() {
        if line.contains("DirectShow video devices") {
            in_video = true;
            continue;
        }
        if line.contains("DirectShow audio devices") {
            in_video = false;
            continue;
        }
        if line.contains("Alternative name") {
            continue;
        }
        let Some(name) = quoted(line) else { continue };
        let tail = line.trim_end();
        // новый формат: "Имя" (video) / (audio) / (none); старый — по секциям
        let is_video = if tail.ends_with("(video)") {
            true
        } else if tail.ends_with("(audio)") || tail.ends_with("(none)") {
            false
        } else {
            in_video
        };
        if is_video && !devs.iter().any(|d| d == name) {
            devs.push(name.to_string());
        }
    }
    devs
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mode {
    pub w: u32,
    pub h: u32,
    pub max_fps: f32,
}

fn parse_wh(s: &str) -> Option<(u32, u32)> {
    let (a, b) = s.split_once('x')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

/// Строки вида: `vcodec=mjpeg  min s=848x480 fps=5 max s=848x480 fps=30`
pub fn list_mjpeg_modes(device: &str) -> Vec<Mode> {
    let out = probe(&["-list_options", "true", "-f", "dshow", "-i", &format!("video={device}")]);
    let mut modes = Vec::new();
    for line in out.lines() {
        let Some(p) = line.find("vcodec=mjpeg") else { continue };
        let Some(mx) = line[p..].find("max s=") else { continue };
        let rest = &line[p + mx + 6..];
        let mut it = rest.split_whitespace();
        let (Some(size), Some(fps)) = (it.next(), it.next()) else { continue };
        let Some((w, h)) = parse_wh(size) else { continue };
        let Some(f) = fps.strip_prefix("fps=").and_then(|f| f.parse::<f32>().ok()) else { continue };
        let m = Mode { w, h, max_fps: f };
        if !modes.contains(&m) {
            modes.push(m);
        }
    }
    modes
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_mode_line() {
        let line = r#"[dshow @ 000001] vcodec=mjpeg  min s=848x480 fps=5 max s=848x480 fps=30"#;
        let p = line.find("vcodec=mjpeg").unwrap();
        let mx = line[p..].find("max s=").unwrap();
        let mut it = line[p + mx + 6..].split_whitespace();
        assert_eq!(parse_wh(it.next().unwrap()), Some((848, 480)));
        assert_eq!(it.next(), Some("fps=30"));
    }
    #[test]
    fn quoted_name() {
        assert_eq!(quoted(r#"[dshow @ 0] "UVC 1.0 Device" (video)"#), Some("UVC 1.0 Device"));
    }
}
