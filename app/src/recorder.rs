//! Запись исходного MJPEG-потока камеры без перекодирования.
//!
//! Контейнеры MOV/AVI/MKV собирает ffmpeg с `-c:v copy` (байты кадров не меняются),
//! «JPEG-секвенция» пишет каждый кадр в отдельный .jpg ровно как он пришёл с камеры.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    Mov,
    Avi,
    Mkv,
    JpegSeq,
}

impl Container {
    pub const ALL: [Container; 4] = [Container::Mov, Container::Avi, Container::Mkv, Container::JpegSeq];
    pub fn label(self) -> &'static str {
        match self {
            Container::Mov => "MOV (MJPEG, без перекодирования)",
            Container::Avi => "AVI (MJPEG, без перекодирования)",
            Container::Mkv => "MKV (MJPEG, без перекодирования)",
            Container::JpegSeq => "JPEG-секвенция (кадр = файл)",
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Container::Mov => "mov",
            Container::Avi => "avi",
            Container::Mkv => "mkv",
            Container::JpegSeq => "jpg",
        }
    }
    pub fn from_key(k: &str) -> Self {
        Self::ALL.into_iter().find(|c| c.key() == k).unwrap_or(Container::Mov)
    }
}

pub struct Recorder {
    tx: Option<SyncSender<Arc<Vec<u8>>>>,
    handle: Option<JoinHandle<()>>,
    pub path: PathBuf,
    pub frames: Arc<AtomicU64>,
    pub dropped: Arc<AtomicU64>,
    pub bytes: Arc<AtomicU64>,
    pub error: Arc<Mutex<Option<String>>>,
}

/// Локальное время для имён файлов: 2026-12-18_14-05-33.
pub fn timestamp() -> String {
    #[cfg(windows)]
    unsafe {
        let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        return format!(
            "{:04}-{:02}-{:02}_{:02}-{:02}-{:02}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
        );
    }
    #[allow(unreachable_code)]
    {
        let s = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format!("{s}")
    }
}

impl Recorder {
    pub fn start(folder: &Path, container: Container, fps: f32) -> Result<Self, String> {
        std::fs::create_dir_all(folder).map_err(|e| format!("папка {}: {e}", folder.display()))?;
        let base = format!("GoPro_{}", timestamp());
        let path = match container {
            Container::JpegSeq => folder.join(&base),
            c => folder.join(format!("{base}.{}", c.key())),
        };
        let (tx, rx) = sync_channel::<Arc<Vec<u8>>>(240);
        let frames = Arc::new(AtomicU64::new(0));
        let dropped = Arc::new(AtomicU64::new(0));
        let bytes = Arc::new(AtomicU64::new(0));
        let error = Arc::new(Mutex::new(None));

        let (f2, b2, e2, p2) = (frames.clone(), bytes.clone(), error.clone(), path.clone());
        let handle = match container {
            Container::JpegSeq => {
                std::fs::create_dir_all(&path).map_err(|e| e.to_string())?;
                std::thread::spawn(move || {
                    for jpg in rx {
                        let n = f2.load(Ordering::Relaxed);
                        let file = p2.join(format!("frame_{n:07}.jpg"));
                        if let Err(e) = std::fs::write(&file, &*jpg) {
                            *e2.lock().unwrap() = Some(format!("запись {}: {e}", file.display()));
                            break;
                        }
                        f2.fetch_add(1, Ordering::Relaxed);
                        b2.fetch_add(jpg.len() as u64, Ordering::Relaxed);
                    }
                })
            }
            c => {
                let fmt = match c {
                    Container::Mov => "mov",
                    Container::Avi => "avi",
                    _ => "matroska",
                };
                let mut child: Child = crate::ffmpeg::command(&[])
                    .args(["-y", "-loglevel", "error", "-f", "mjpeg", "-framerate"])
                    .arg(format!("{fps}"))
                    .args(["-i", "-", "-c:v", "copy", "-f", fmt])
                    .arg(&path)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .spawn()
                    .map_err(|e| format!("ffmpeg для записи: {e}"))?;
                let mut stdin = child.stdin.take().unwrap();
                std::thread::spawn(move || {
                    for jpg in rx {
                        if let Err(e) = stdin.write_all(&jpg) {
                            *e2.lock().unwrap() = Some(format!("ffmpeg запись: {e}"));
                            break;
                        }
                        f2.fetch_add(1, Ordering::Relaxed);
                        b2.fetch_add(jpg.len() as u64, Ordering::Relaxed);
                    }
                    drop(stdin); // EOF → ffmpeg корректно закрывает контейнер
                    match child.wait_with_output() {
                        Ok(o) if !o.status.success() => {
                            let msg = String::from_utf8_lossy(&o.stderr).trim().to_string();
                            *e2.lock().unwrap() = Some(format!("ffmpeg: {msg}"));
                        }
                        Err(e) => *e2.lock().unwrap() = Some(format!("ffmpeg: {e}")),
                        _ => {}
                    }
                })
            }
        };
        Ok(Self { tx: Some(tx), handle: Some(handle), path, frames, dropped, bytes, error })
    }

    /// Неблокирующая отправка: если диск не успевает, кадр считается пропущенным.
    pub fn push(&self, jpg: &Arc<Vec<u8>>) {
        if let Some(tx) = &self.tx {
            if let Err(TrySendError::Full(_)) = tx.try_send(jpg.clone()) {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub fn finish(&mut self) {
        self.tx.take();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.finish();
    }
}
