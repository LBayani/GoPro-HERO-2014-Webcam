//! Разбор непрерывного MJPEG-потока на отдельные JPEG-кадры и их декодирование.
//!
//! Кадры не перекодируются: при записи на диск уходят ровно те байты, что прислала камера.
//! Разбор идёт по структуре JPEG (сегменты с длинами), поэтому EXIF-миниатюры внутри APP1
//! с собственными FFD8/FFD9 не ломают нарезку.

use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

/// Накопитель: принимает произвольные куски потока, отдаёт целые кадры.
#[derive(Default)]
pub struct Splitter {
    buf: Vec<u8>,
}

impl Splitter {
    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// Следующий целый кадр (SOI..EOI включительно), если он уже накоплен.
    pub fn next_frame(&mut self) -> Option<Vec<u8>> {
        loop {
            // ищем SOI
            let start = find_soi(&self.buf)?;
            if start > 0 {
                self.buf.drain(..start);
            }
            match frame_len(&self.buf) {
                Parse::Complete(n) => {
                    let frame: Vec<u8> = self.buf.drain(..n).collect();
                    return Some(frame);
                }
                Parse::NeedMore => {
                    if self.buf.len() > 16 * 1024 * 1024 {
                        // защита от мусора: что-то пошло не так, сбрасываем
                        self.buf.clear();
                    }
                    return None;
                }
                Parse::Corrupt => {
                    // пропускаем этот SOI и ищем следующий
                    self.buf.drain(..2);
                    continue;
                }
            }
        }
    }
}

fn find_soi(b: &[u8]) -> Option<usize> {
    b.windows(3).position(|w| w[0] == 0xFF && w[1] == 0xD8 && w[2] == 0xFF)
}

enum Parse {
    Complete(usize),
    NeedMore,
    Corrupt,
}

/// Длина JPEG, начинающегося с SOI в b[0..2].
fn frame_len(b: &[u8]) -> Parse {
    let mut i = 2usize;
    loop {
        // маркер
        if i + 2 > b.len() {
            return Parse::NeedMore;
        }
        if b[i] != 0xFF {
            return Parse::Corrupt;
        }
        let m = b[i + 1];
        if m == 0xFF {
            i += 1; // заполняющие FF
            continue;
        }
        match m {
            0xD9 => return Parse::Complete(i + 2),
            0x01 | 0xD0..=0xD7 => {
                i += 2;
                continue;
            }
            0xD8 => return Parse::Corrupt,
            _ => {}
        }
        if i + 4 > b.len() {
            return Parse::NeedMore;
        }
        let len = u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
        if len < 2 {
            return Parse::Corrupt;
        }
        let seg_end = i + 2 + len;
        if seg_end > b.len() {
            return Parse::NeedMore;
        }
        if m != 0xDA {
            i = seg_end;
            continue;
        }
        // SOS: дальше энтропийные данные до маркера, не являющегося FF00 / RSTn
        let mut j = seg_end;
        loop {
            if j + 1 >= b.len() {
                return Parse::NeedMore;
            }
            if b[j] == 0xFF {
                let n = b[j + 1];
                if n == 0x00 || (0xD0..=0xD7).contains(&n) || n == 0xFF {
                    j += if n == 0xFF { 1 } else { 2 };
                    continue;
                }
                break; // настоящий маркер (EOI или следующий SOS при progressive)
            }
            j += 1;
        }
        i = j;
    }
}

/// Декодированный кадр RGB24.
pub struct Rgb {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

pub fn decode_rgb(jpeg: &[u8]) -> Result<Rgb, String> {
    let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut dec = JpegDecoder::new_with_options(ZCursor::new(jpeg), opts);
    let data = dec.decode().map_err(|e| format!("{e:?}"))?;
    let info = dec.info().ok_or("нет info")?;
    let (w, h) = (info.width as u32, info.height as u32);
    if data.len() != (w * h * 3) as usize {
        return Err(format!("неожиданный размер буфера {} для {w}x{h}", data.len()));
    }
    Ok(Rgb { w, h, data })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Минимальный «JPEG»: SOI, APP1 с вложенными FFD8/FFD9 (как EXIF-миниатюра), SOS, данные с FF00, EOI.
    fn fake_frame(tag: u8) -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8];
        let app1_payload = [0x45, 0x78, 0xFF, 0xD8, 0xFF, 0xD9, tag];
        v.extend_from_slice(&[0xFF, 0xE1]);
        v.extend_from_slice(&((app1_payload.len() + 2) as u16).to_be_bytes());
        v.extend_from_slice(&app1_payload);
        v.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x04, 0x01, 0x02]);
        v.extend_from_slice(&[0x12, 0xFF, 0x00, 0x34, 0xFF, 0xD3, 0x56, tag]);
        v.extend_from_slice(&[0xFF, 0xD9]);
        v
    }

    #[test]
    fn splits_frames_across_chunks() {
        let a = fake_frame(1);
        let b = fake_frame(2);
        let mut stream = vec![0x00, 0x11]; // мусор в начале
        stream.extend_from_slice(&a);
        stream.extend_from_slice(&b);
        let mut s = Splitter::default();
        let mut out = vec![];
        for chunk in stream.chunks(5) {
            s.push(chunk);
            while let Some(f) = s.next_frame() {
                out.push(f);
            }
        }
        assert_eq!(out, vec![a, b]);
    }
}

#[cfg(test)]
mod real_frame {
    use super::*;
    /// Настоящий кадр с камеры (GOPRO_TEST_JPEG=путь), если доступен.
    #[test]
    fn camera_frame_roundtrip() {
        let Ok(p) = std::env::var("GOPRO_TEST_JPEG") else { return };
        let jpg = std::fs::read(p).unwrap();
        let mut stream = Vec::new();
        for _ in 0..3 {
            stream.extend_from_slice(&jpg);
        }
        let mut s = Splitter::default();
        let mut frames = vec![];
        for c in stream.chunks(4096) {
            s.push(c);
            while let Some(f) = s.next_frame() {
                frames.push(f);
            }
        }
        assert_eq!(frames.len(), 3, "нарезка");
        assert!(frames.iter().all(|f| f == &jpg), "кадры бит-в-бит");
        let rgb = decode_rgb(&frames[0]).unwrap();
        assert_eq!((rgb.w, rgb.h), (848, 480));
        let mean: f64 = rgb.data.iter().map(|&b| b as f64).sum::<f64>() / rgb.data.len() as f64;
        eprintln!("decoded {}x{}, mean={mean:.1}", rgb.w, rgb.h);
    }
}
