#![cfg_attr(not(any(windows, check_windows)), allow(dead_code))]
//! Вывод в OBS Virtual Camera через общую память "OBSVirtualCamVideo".
//!
//! Формат — как в obs-studio `shared/obs-shared-memory-queue` (его же использует pyvirtualcam):
//! заголовок очереди + 3 слота кадров NV12, каждый слот = 32 байта заголовка (timestamp) + кадр.
//! Нужна установленная OBS Studio (драйвер виртуальной камеры регистрируется установщиком OBS).
//! Сам OBS запускать не нужно; если в OBS включена его собственная виртуальная камера — будет конфликт.

#[repr(C)]
#[derive(Clone, Copy)]
struct QueueHeader {
    write_idx: u32,
    read_idx: u32,
    state: u32,
    offsets: [u32; 3],
    kind: u32,
    cx: u32,
    cy: u32,
    interval: u64,
    reserved: [u32; 8],
}

const STATE_STARTING: u32 = 1;
const STATE_READY: u32 = 2;
const STATE_STOPPING: u32 = 3;
const FRAME_HEADER_SIZE: usize = 32;

fn align32(v: usize) -> usize {
    (v + 31) & !31
}

/// Раскладка общей памяти: (offsets слотов, полный размер).
fn layout(cx: u32, cy: u32) -> ([u32; 3], usize) {
    let frame = (cx * cy * 3 / 2) as usize;
    let mut size = align32(std::mem::size_of::<QueueHeader>());
    let mut off = [0u32; 3];
    for o in off.iter_mut() {
        *o = size as u32;
        size = align32(size + frame + FRAME_HEADER_SIZE);
    }
    (off, size)
}

/// RGB24 → NV12 (BT.601, limited range), целочисленно. cx, cy — чётные.
pub fn rgb_to_nv12(rgb: &[u8], cx: usize, cy: usize, dst: &mut [u8]) {
    let (y_plane, uv_plane) = dst.split_at_mut(cx * cy);
    for (row, yrow) in y_plane.chunks_exact_mut(cx).enumerate() {
        let src = &rgb[row * cx * 3..(row + 1) * cx * 3];
        for (x, yv) in yrow.iter_mut().enumerate() {
            let (r, g, b) = (src[x * 3] as i32, src[x * 3 + 1] as i32, src[x * 3 + 2] as i32);
            *yv = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16).clamp(0, 255) as u8;
        }
    }
    for (row2, uvrow) in uv_plane.chunks_exact_mut(cx).enumerate().take(cy / 2) {
        let r0 = &rgb[(row2 * 2) * cx * 3..(row2 * 2 + 1) * cx * 3];
        let r1 = &rgb[(row2 * 2 + 1) * cx * 3..(row2 * 2 + 2) * cx * 3];
        for x2 in 0..cx / 2 {
            let mut s = [0i32; 3];
            for p in [&r0[x2 * 6..x2 * 6 + 6], &r1[x2 * 6..x2 * 6 + 6]] {
                for c in 0..3 {
                    s[c] += p[c] as i32 + p[c + 3] as i32;
                }
            }
            let (r, g, b) = ((s[0] + 2) >> 2, (s[1] + 2) >> 2, (s[2] + 2) >> 2);
            uvrow[x2 * 2] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
            uvrow[x2 * 2 + 1] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
        }
    }
}

#[cfg(any(windows, check_windows))]
mod imp {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS,
        PAGE_READWRITE,
    };

    pub struct VirtualCam {
        handle: HANDLE,
        base: *mut u8,
        cx: u32,
        cy: u32,
        offsets: [u32; 3],
        nv12: Vec<u8>,
    }

    unsafe impl Send for VirtualCam {}

    impl VirtualCam {
        pub fn open(cx: u32, cy: u32, fps: f32) -> Result<Self, String> {
            if cx % 2 != 0 || cy % 2 != 0 {
                return Err(format!("размер {cx}x{cy} должен быть чётным"));
            }
            let (offsets, size) = layout(cx, cy);
            let name: Vec<u16> = "OBSVirtualCamVideo\0".encode_utf16().collect();
            unsafe {
                let handle = CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    std::ptr::null(),
                    PAGE_READWRITE,
                    0,
                    size as u32,
                    name.as_ptr(),
                );
                if handle.is_null() {
                    return Err(format!("CreateFileMappingW: ошибка {}", GetLastError()));
                }
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    CloseHandle(handle);
                    return Err("виртуальная камера уже занята (запущена в OBS или другой программе)".into());
                }
                let view: MEMORY_MAPPED_VIEW_ADDRESS = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, 0);
                if view.Value.is_null() {
                    CloseHandle(handle);
                    return Err(format!("MapViewOfFile: ошибка {}", GetLastError()));
                }
                let base = view.Value as *mut u8;
                let header = QueueHeader {
                    write_idx: 0,
                    read_idx: 0,
                    state: STATE_STARTING,
                    offsets,
                    kind: 0,
                    cx,
                    cy,
                    interval: (10_000_000.0 / fps.max(1.0) as f64) as u64,
                    reserved: [0; 8],
                };
                std::ptr::write_unaligned(base as *mut QueueHeader, header);
                Ok(Self { handle, base, cx, cy, offsets, nv12: vec![0; (cx * cy * 3 / 2) as usize] })
            }
        }

        fn hdr(&self) -> *mut QueueHeader {
            self.base as *mut QueueHeader
        }

        pub fn send_rgb(&mut self, rgb: &[u8], timestamp_ns: u64) {
            let (cx, cy) = (self.cx as usize, self.cy as usize);
            rgb_to_nv12(rgb, cx, cy, &mut self.nv12);
            unsafe {
                let h = self.hdr();
                let write_idx = &*(std::ptr::addr_of_mut!((*h).write_idx) as *const AtomicU32);
                let inc = write_idx.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
                let slot = self.base.add(self.offsets[(inc % 3) as usize] as usize);
                std::ptr::write_unaligned(slot as *mut u64, timestamp_ns);
                std::ptr::copy_nonoverlapping(self.nv12.as_ptr(), slot.add(FRAME_HEADER_SIZE), self.nv12.len());
                let read_idx = &*(std::ptr::addr_of_mut!((*h).read_idx) as *const AtomicU32);
                read_idx.store(inc, Ordering::SeqCst);
                let state = &*(std::ptr::addr_of_mut!((*h).state) as *const AtomicU32);
                state.store(STATE_READY, Ordering::SeqCst);
            }
        }
    }

    impl Drop for VirtualCam {
        fn drop(&mut self) {
            unsafe {
                let state = &*(std::ptr::addr_of_mut!((*self.hdr()).state) as *const AtomicU32);
                state.store(STATE_STOPPING, Ordering::SeqCst);
                UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.base as *mut _ });
                CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(not(any(windows, check_windows)))]
mod imp {
    pub struct VirtualCam;
    impl VirtualCam {
        pub fn open(_cx: u32, _cy: u32, _fps: f32) -> Result<Self, String> {
            Err("виртуальная камера доступна только в Windows".into())
        }
        pub fn send_rgb(&mut self, _rgb: &[u8], _ts: u64) {}
    }
}

pub use imp::VirtualCam;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn header_and_layout() {
        assert_eq!(std::mem::size_of::<QueueHeader>(), 80);
        let (off, size) = layout(1280, 720);
        assert_eq!(off[0], 96);
        assert_eq!(off[1] as usize, align32(96 + 1280 * 720 * 3 / 2 + 32));
        assert!(size > off[2] as usize);
    }
    #[test]
    fn nv12_white_black() {
        let (w, h) = (4, 2);
        let mut rgb = vec![255u8; w * h * 3];
        rgb[..w * 3].fill(0);
        let mut out = vec![0u8; w * h * 3 / 2];
        rgb_to_nv12(&rgb, w, h, &mut out);
        assert_eq!(out[0], 16);
        assert_eq!(out[w], 235);
        assert_eq!(out[w * h], 128);
    }
}
