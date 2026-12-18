//! Аппаратные UVC-настройки камеры через DirectShow (IAMCameraControl / IAMVideoProcAmp).
//!
//! Значения применяются на самой камере, поэтому их видят все приложения, которые потом
//! открывают устройство, пока камера включена. Чтобы настройки переживали перезапуск камеры,
//! приложение сохраняет их и применяет заново при подключении.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Camera(i32),
    ProcAmp(i32),
}

#[derive(Clone, Debug)]
pub struct Control {
    pub kind: Kind,
    pub key: &'static str,
    pub label: &'static str,
    pub min: i32,
    pub max: i32,
    pub step: i32,
    pub default: i32,
    pub can_auto: bool,
    pub value: i32,
    pub auto: bool,
}

/// Все свойства, которые пробуем опросить (лишние камера просто не отдаст).
pub const CANDIDATES: &[(Kind, &str, &str)] = &[
    (Kind::Camera(4), "exposure", "Экспозиция (log2 с)"),
    (Kind::ProcAmp(9), "gain", "Усиление / ISO"),
    (Kind::ProcAmp(0), "brightness", "Яркость"),
    (Kind::ProcAmp(1), "contrast", "Контраст"),
    (Kind::ProcAmp(3), "saturation", "Насыщенность"),
    (Kind::ProcAmp(2), "hue", "Оттенок"),
    (Kind::ProcAmp(4), "sharpness", "Резкость"),
    (Kind::ProcAmp(5), "gamma", "Гамма"),
    (Kind::ProcAmp(7), "white_balance", "Баланс белого (K)"),
    (Kind::ProcAmp(8), "backlight", "Компенсация засветки"),
    (Kind::ProcAmp(10), "powerline", "Антимерцание (0 выкл, 1 50 Гц, 2 60 Гц)"),
    (Kind::Camera(5), "iris", "Диафрагма"),
    (Kind::Camera(3), "zoom", "Зум"),
];

#[cfg_attr(not(any(windows, check_windows)), allow(dead_code))]
const FLAG_AUTO: i32 = 1;
#[cfg_attr(not(any(windows, check_windows)), allow(dead_code))]
const FLAG_MANUAL: i32 = 2;

/// Экспозиция в DirectShow — степень двойки в секундах: -5 → 1/32 с.
pub fn exposure_hint(v: i32) -> String {
    if v <= 0 {
        format!("1/{} с", 1u64 << (-v).min(30))
    } else {
        format!("{} с", 1u64 << v.min(30))
    }
}

#[cfg(any(windows, check_windows))]
mod imp {
    //! COM вручную через windows-sys: ICreateDevEnum → IEnumMoniker → IMoniker → IBaseFilter,
    //! затем QueryInterface на IAMCameraControl / IAMVideoProcAmp.
    use super::*;
    use std::ffi::c_void;
    use windows_sys::core::{GUID, HRESULT};
    use windows_sys::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
    use windows_sys::Win32::System::Variant::{VariantClear, VARIANT, VT_BSTR};

    const CLSID_SYSTEM_DEVICE_ENUM: GUID = GUID::from_u128(0x62be5d10_60eb_11d0_bd3b_00a0c911ce86);
    const CLSID_VIDEO_INPUT_DEVICE_CATEGORY: GUID = GUID::from_u128(0x860bb310_5d01_11d0_bd3b_00a0c911ce86);
    const IID_ICREATEDEVENUM: GUID = GUID::from_u128(0x29840822_5b84_11d0_bd3b_00a0c911ce86);
    const IID_IBASEFILTER: GUID = GUID::from_u128(0x56a86895_0ad4_11ce_b03a_0020af0ba770);
    const IID_IPROPERTYBAG: GUID = GUID::from_u128(0x55272a00_42cb_11ce_8135_00aa004bb851);
    const IID_IAMCAMERACONTROL: GUID = GUID::from_u128(0xc6e13370_30ac_11d0_a18c_00a0c9118956);
    const IID_IAMVIDEOPROCAMP: GUID = GUID::from_u128(0xc6e13360_30ac_11d0_a18c_00a0c9118956);

    type Ptr = *mut c_void;

    /// Указатель на COM-объект: первая ячейка — таблица функций.
    #[derive(Debug)]
    struct Com(Ptr);

    impl Com {
        unsafe fn vtbl(&self) -> *const usize {
            *(self.0 as *const *const usize)
        }
        unsafe fn func<F: Copy>(&self, idx: usize) -> F {
            let f = *self.vtbl().add(idx);
            std::mem::transmute_copy::<usize, F>(&f)
        }
        unsafe fn query(&self, iid: &GUID) -> Option<Com> {
            let qi: unsafe extern "system" fn(Ptr, *const GUID, *mut Ptr) -> HRESULT = self.func(0);
            let mut out: Ptr = std::ptr::null_mut();
            (qi(self.0, iid, &mut out) >= 0 && !out.is_null()).then(|| Com(out))
        }
    }

    impl Drop for Com {
        fn drop(&mut self) {
            unsafe {
                let release: unsafe extern "system" fn(Ptr) -> u32 = self.func(2);
                release(self.0);
            }
        }
    }

    // Индексы в таблицах функций (IUnknown занимает 0..2)
    const ICREATEDEVENUM_CREATECLASSENUMERATOR: usize = 3;
    const IENUMMONIKER_NEXT: usize = 3;
    const IMONIKER_BINDTOOBJECT: usize = 8; // IPersist(3), IPersistStream(4..7), IMoniker(8..)
    const IMONIKER_BINDTOSTORAGE: usize = 9;
    const IPROPERTYBAG_READ: usize = 3;
    const IAM_GETRANGE: usize = 3;
    const IAM_SET: usize = 4;
    const IAM_GET: usize = 5;

    type FnCreateClassEnum = unsafe extern "system" fn(Ptr, *const GUID, *mut Ptr, u32) -> HRESULT;
    type FnNext = unsafe extern "system" fn(Ptr, u32, *mut Ptr, *mut u32) -> HRESULT;
    type FnBind = unsafe extern "system" fn(Ptr, Ptr, Ptr, *const GUID, *mut Ptr) -> HRESULT;
    type FnBagRead = unsafe extern "system" fn(Ptr, *const u16, *mut VARIANT, Ptr) -> HRESULT;
    type FnGetRange = unsafe extern "system" fn(Ptr, i32, *mut i32, *mut i32, *mut i32, *mut i32, *mut i32) -> HRESULT;
    type FnSet = unsafe extern "system" fn(Ptr, i32, i32, i32) -> HRESULT;
    type FnGet = unsafe extern "system" fn(Ptr, i32, *mut i32, *mut i32) -> HRESULT;

    unsafe fn bstr_to_string(b: *const u16) -> String {
        if b.is_null() {
            return String::new();
        }
        let bytes = *(b as *const u32).sub(1) as usize; // длина BSTR в байтах хранится перед строкой
        String::from_utf16_lossy(std::slice::from_raw_parts(b, bytes / 2))
    }

    unsafe fn friendly_name(m: &Com) -> Option<String> {
        let bind: FnBind = m.func(IMONIKER_BINDTOSTORAGE);
        let mut bag: Ptr = std::ptr::null_mut();
        if bind(m.0, std::ptr::null_mut(), std::ptr::null_mut(), &IID_IPROPERTYBAG, &mut bag) < 0 || bag.is_null() {
            return None;
        }
        let bag = Com(bag);
        let read: FnBagRead = bag.func(IPROPERTYBAG_READ);
        let key: Vec<u16> = "FriendlyName\0".encode_utf16().collect();
        let mut var: VARIANT = std::mem::zeroed();
        if read(bag.0, key.as_ptr(), &mut var, std::ptr::null_mut()) < 0 {
            return None;
        }
        let out = if var.Anonymous.Anonymous.vt == VT_BSTR {
            Some(bstr_to_string(var.Anonymous.Anonymous.Anonymous.bstrVal))
        } else {
            None
        };
        VariantClear(&mut var);
        out
    }

    pub struct Device {
        cam: Option<Com>,
        amp: Option<Com>,
        _filter: Com,
    }

    impl Device {
        /// Открывает устройство DirectShow по имени (как его показывает ffmpeg).
        pub fn open(name: &str) -> Result<Self, String> {
            unsafe {
                CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
                let mut de: Ptr = std::ptr::null_mut();
                let hr = CoCreateInstance(
                    &CLSID_SYSTEM_DEVICE_ENUM,
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &IID_ICREATEDEVENUM,
                    &mut de,
                );
                if hr < 0 || de.is_null() {
                    return Err(format!("SystemDeviceEnum: HRESULT {hr:#x}"));
                }
                let de = Com(de);
                let create: FnCreateClassEnum = de.func(ICREATEDEVENUM_CREATECLASSENUMERATOR);
                let mut en: Ptr = std::ptr::null_mut();
                let hr = create(de.0, &CLSID_VIDEO_INPUT_DEVICE_CATEGORY, &mut en, 0);
                if hr != 0 || en.is_null() {
                    return Err("видеоустройства не найдены".into());
                }
                let en = Com(en);
                let next: FnNext = en.func(IENUMMONIKER_NEXT);
                loop {
                    let mut m: Ptr = std::ptr::null_mut();
                    let mut fetched = 0u32;
                    if next(en.0, 1, &mut m, &mut fetched) != 0 || fetched == 0 || m.is_null() {
                        break;
                    }
                    let m = Com(m);
                    if friendly_name(&m).as_deref() != Some(name) {
                        continue;
                    }
                    let bind: FnBind = m.func(IMONIKER_BINDTOOBJECT);
                    let mut f: Ptr = std::ptr::null_mut();
                    let hr = bind(m.0, std::ptr::null_mut(), std::ptr::null_mut(), &IID_IBASEFILTER, &mut f);
                    if hr < 0 || f.is_null() {
                        return Err(format!("BindToObject: HRESULT {hr:#x}"));
                    }
                    let filter = Com(f);
                    return Ok(Self {
                        cam: filter.query(&IID_IAMCAMERACONTROL),
                        amp: filter.query(&IID_IAMVIDEOPROCAMP),
                        _filter: filter,
                    });
                }
                Err(format!("устройство «{name}» не найдено в DirectShow"))
            }
        }

        fn iface(&self, k: Kind) -> Option<(&Com, i32)> {
            match k {
                Kind::Camera(p) => self.cam.as_ref().map(|c| (c, p)),
                Kind::ProcAmp(p) => self.amp.as_ref().map(|c| (c, p)),
            }
        }

        fn range(&self, k: Kind) -> Option<(i32, i32, i32, i32, i32)> {
            let (c, p) = self.iface(k)?;
            let (mut a, mut b, mut s, mut d, mut f) = (0, 0, 0, 0, 0);
            unsafe {
                let gr: FnGetRange = c.func(IAM_GETRANGE);
                (gr(c.0, p, &mut a, &mut b, &mut s, &mut d, &mut f) >= 0).then_some((a, b, s, d, f))
            }
        }

        pub fn get(&self, k: Kind) -> Option<(i32, bool)> {
            let (c, p) = self.iface(k)?;
            let (mut v, mut f) = (0, 0);
            unsafe {
                let g: FnGet = c.func(IAM_GET);
                (g(c.0, p, &mut v, &mut f) >= 0).then_some((v, f & FLAG_AUTO != 0))
            }
        }

        pub fn set(&self, k: Kind, value: i32, auto: bool) -> Result<(), String> {
            let (c, p) = self.iface(k).ok_or("интерфейс недоступен")?;
            let flags = if auto { FLAG_AUTO } else { FLAG_MANUAL };
            unsafe {
                let s: FnSet = c.func(IAM_SET);
                let hr = s(c.0, p, value, flags);
                if hr < 0 {
                    Err(format!("HRESULT {hr:#x}"))
                } else {
                    Ok(())
                }
            }
        }

        /// Список поддерживаемых камерой свойств с текущими значениями.
        pub fn controls(&self) -> Vec<Control> {
            let mut out = Vec::new();
            for &(kind, key, label) in CANDIDATES {
                let Some((min, max, step, default, caps)) = self.range(kind) else { continue };
                if max < min {
                    continue;
                }
                let (value, auto) = self.get(kind).unwrap_or((default, false));
                out.push(Control {
                    kind,
                    key,
                    label,
                    min,
                    max,
                    step: step.max(1),
                    default,
                    can_auto: caps & FLAG_AUTO != 0,
                    value: value.clamp(min, max),
                    auto,
                });
            }
            out
        }
    }
}

#[cfg(not(any(windows, check_windows)))]
mod imp {
    use super::*;
    pub struct Device;
    impl Device {
        pub fn open(_name: &str) -> Result<Self, String> {
            Err("управление камерой доступно только в Windows".into())
        }
        pub fn set(&self, _k: Kind, _v: i32, _a: bool) -> Result<(), String> {
            Ok(())
        }
        pub fn get(&self, _k: Kind) -> Option<(i32, bool)> {
            None
        }
        pub fn controls(&self) -> Vec<Control> {
            vec![]
        }
    }
}

pub use imp::Device;
