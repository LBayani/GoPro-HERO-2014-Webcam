//! Журнал диагностики: app\gopro_webcam.log (перезаписывается при каждом запуске).

use std::io::Write;
use std::sync::Mutex;
use std::time::Instant;

static LOG: Mutex<Option<(std::fs::File, Instant)>> = Mutex::new(None);

pub fn init(path: &std::path::Path) {
    if let Ok(f) = std::fs::File::create(path) {
        *LOG.lock().unwrap() = Some((f, Instant::now()));
    }
}

pub fn write(msg: &str) {
    if let Some((f, t0)) = LOG.lock().unwrap().as_mut() {
        let _ = writeln!(f, "[{:9.3}] {msg}", t0.elapsed().as_secs_f64());
        let _ = f.flush();
    }
}

#[macro_export]
macro_rules! logln {
    ($($a:tt)*) => { $crate::log::write(&format!($($a)*)) };
}
