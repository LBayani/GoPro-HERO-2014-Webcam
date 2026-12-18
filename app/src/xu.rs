//! Прямой USB-мост управления камерой GoPro HERO (2014) через UVC Extension Unit (ID 10, CS=6).
//!
//! Работает поверх стандартного Windows-драйвера `usbvideo.sys` через COM (`IKsTopologyInfo` + `IKsControl`)
//! без смены драйвера (Zadig не нужен), без MTP и без перезаписи карты памяти.

use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExpInfo {
    pub shutter: i32,
    pub agc: i32,
    pub iris: i32,
    pub dgain: i32,
}

const GPW1_MAGIC: u32 = 0x3157_5047; // "GPW1"
const SCRATCH_ADDR: u32 = 0xc070_b080;

const OP_READ32: u32 = 1;
const OP_WRITE: u32 = 2;
const OP_CALL4: u32 = 3;

#[cfg(any(windows, check_windows))]
mod imp {
    use super::*;
    use std::ffi::c_void;
    use windows_sys::core::{GUID, HRESULT};
    use windows_sys::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
    };
    use windows_sys::Win32::System::Variant::{VariantClear, VARIANT, VT_BSTR};

    const CLSID_SYSTEM_DEVICE_ENUM: GUID = GUID::from_u128(0x62be5d10_60eb_11d0_bd3b_00a0c911ce86);
    const CLSID_VIDEO_INPUT_DEVICE_CATEGORY: GUID =
        GUID::from_u128(0x860bb310_5d01_11d0_bd3b_00a0c911ce86);
    const IID_ICREATEDEVENUM: GUID = GUID::from_u128(0x29840822_5b84_11d0_bd3b_00a0c911ce86);
    const IID_IBASEFILTER: GUID = GUID::from_u128(0x56a86895_0ad4_11ce_b03a_0020af0ba770);
    const IID_IPROPERTYBAG: GUID = GUID::from_u128(0x55272a00_42cb_11ce_8135_00aa004bb851);
    const IID_IKS_TOPOLOGY_INFO: GUID = GUID::from_u128(0x720d4ac0_7533_11d0_a5d6_28db04c10000);
    const IID_IKS_CONTROL: GUID = GUID::from_u128(0x28f54685_06fd_11d2_b27a_00a0c9223196);
    const KSNODETYPE_DEV_SPECIFIC: GUID = GUID::from_u128(0x941c7ac0_c559_11d0_8a2b_00a0c9255ac1);
    const XU_GUID: GUID = GUID::from_u128(0xe307e649_4618_a3ff_82fc_2d8b5f216773);

    const KSPROPERTY_TYPE_GET: u32 = 0x0000_0001;
    const KSPROPERTY_TYPE_SET: u32 = 0x0000_0002;
    const KSPROPERTY_TYPE_TOPOLOGY: u32 = 0x1000_0000;
    const XU_CS_BRIDGE: u32 = 6;

    type Ptr = *mut c_void;

    #[derive(Debug)]
    struct Com(Ptr);

    // SAFETY: COM указатель используется только из основного/синхронного потока при открытии
    // или под контролем владельца (обернуто по необходимости в Mutex/Send не требуется в UI,
    // но Send полезен для безопасного хранения).
    unsafe impl Send for Com {}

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

    #[repr(C)]
    struct KspNode {
        set: GUID,
        id: u32,
        flags: u32,
        node_id: u32,
        reserved: u32,
    }

    const ICREATEDEVENUM_CREATECLASSENUMERATOR: usize = 3;
    const IENUMMONIKER_NEXT: usize = 3;
    const IMONIKER_BINDTOOBJECT: usize = 8;
    const IMONIKER_BINDTOSTORAGE: usize = 9;
    const IPROPERTYBAG_READ: usize = 3;
    const IKSTOPOLOGYINFO_GET_NUM_NODES: usize = 8;
    const IKSTOPOLOGYINFO_GET_NODE_TYPE: usize = 9;
    const IKSCONTROL_KSPROPERTY: usize = 3;

    type FnCreateClassEnum = unsafe extern "system" fn(Ptr, *const GUID, *mut Ptr, u32) -> HRESULT;
    type FnNext = unsafe extern "system" fn(Ptr, u32, *mut Ptr, *mut u32) -> HRESULT;
    type FnBind = unsafe extern "system" fn(Ptr, Ptr, Ptr, *const GUID, *mut Ptr) -> HRESULT;
    type FnBagRead = unsafe extern "system" fn(Ptr, *const u16, *mut VARIANT, Ptr) -> HRESULT;
    type FnGetNumNodes = unsafe extern "system" fn(Ptr, *mut u32) -> HRESULT;
    type FnGetNodeType = unsafe extern "system" fn(Ptr, u32, *mut GUID) -> HRESULT;
    type FnKsProperty =
        unsafe extern "system" fn(Ptr, *mut KspNode, u32, *mut c_void, u32, *mut u32) -> HRESULT;

    unsafe fn bstr_to_string(b: *const u16) -> String {
        if b.is_null() {
            return String::new();
        }
        let bytes = *(b as *const u32).sub(1) as usize;
        String::from_utf16_lossy(std::slice::from_raw_parts(b, bytes / 2))
    }

    unsafe fn friendly_name(m: &Com) -> Option<String> {
        let bind: FnBind = m.func(IMONIKER_BINDTOSTORAGE);
        let mut bag: Ptr = std::ptr::null_mut();
        if bind(m.0, std::ptr::null_mut(), std::ptr::null_mut(), &IID_IPROPERTYBAG, &mut bag) < 0
            || bag.is_null()
        {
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

    fn guid_eq(a: &GUID, b: &GUID) -> bool {
        a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
    }

    unsafe fn find_xu_node(filter: &Com) -> u32 {
        let Some(topo) = filter.query(&IID_IKS_TOPOLOGY_INFO) else {
            return 1;
        };
        let get_num: FnGetNumNodes = topo.func(IKSTOPOLOGYINFO_GET_NUM_NODES);
        let get_type: FnGetNodeType = topo.func(IKSTOPOLOGYINFO_GET_NODE_TYPE);
        let mut n = 0u32;
        if get_num(topo.0, &mut n) < 0 {
            return 1;
        }
        for id in 0..n {
            let mut gt: GUID = std::mem::zeroed();
            if get_type(topo.0, id, &mut gt) >= 0 && guid_eq(&gt, &KSNODETYPE_DEV_SPECIFIC) {
                return id;
            }
        }
        1
    }

    pub struct XuBridge {
        ks: Com,
        _filter: Com,
        node_id: u32,
    }

    impl XuBridge {
        pub fn open(device_name: &str) -> Result<Self, String> {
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

                let mut filt_opt: Option<Com> = None;
                loop {
                    let mut m: Ptr = std::ptr::null_mut();
                    let mut fetched = 0u32;
                    if next(en.0, 1, &mut m, &mut fetched) != 0 || fetched == 0 || m.is_null() {
                        break;
                    }
                    let m = Com(m);
                    if friendly_name(&m).as_deref() != Some(device_name) {
                        continue;
                    }
                    let bind: FnBind = m.func(IMONIKER_BINDTOOBJECT);
                    let mut f: Ptr = std::ptr::null_mut();
                    let hr = bind(m.0, std::ptr::null_mut(), std::ptr::null_mut(), &IID_IBASEFILTER, &mut f);
                    if hr < 0 || f.is_null() {
                        return Err(format!("BindToObject: HRESULT {hr:#x}"));
                    }
                    filt_opt = Some(Com(f));
                    break;
                }

                let filter = filt_opt.ok_or_else(|| format!("устройство «{device_name}» не найдено"))?;
                let node_id = find_xu_node(&filter);
                let ks = filter
                    .query(&IID_IKS_CONTROL)
                    .ok_or_else(|| "интерфейс IKsControl недоступен".to_string())?;
                let bridge = Self {
                    ks,
                    _filter: filter,
                    node_id,
                };
                let reply = bridge.xu_get()?;
                if reply[0] != GPW1_MAGIC {
                    return Err(format!(
                        "мост GPW1 не установлен в камере (CS=6 вернул {:#010x})",
                        reply[0]
                    ));
                }
                Ok(bridge)
            }
        }

        fn xu_get(&self) -> Result<[u32; 6], String> {
            let mut ksp = KspNode {
                set: XU_GUID,
                id: XU_CS_BRIDGE,
                flags: KSPROPERTY_TYPE_GET | KSPROPERTY_TYPE_TOPOLOGY,
                node_id: self.node_id,
                reserved: 0,
            };
            let mut buf = [0u8; 24];
            let mut ret = 0u32;
            let hr = unsafe {
                let fn_prop: FnKsProperty = self.ks.func(IKSCONTROL_KSPROPERTY);
                fn_prop(
                    self.ks.0,
                    &mut ksp,
                    std::mem::size_of::<KspNode>() as u32,
                    buf.as_mut_ptr() as *mut c_void,
                    buf.len() as u32,
                    &mut ret,
                )
            };
            if hr < 0 {
                return Err(format!("XU GET_CUR HRESULT {:#010x}", hr as u32));
            }
            if ret < 24 {
                return Err(format!("XU GET_CUR вернул только {ret} Б из 24"));
            }
            let mut words = [0u32; 6];
            for (i, w) in words.iter_mut().enumerate() {
                *w = u32::from_le_bytes([buf[i * 4], buf[i * 4 + 1], buf[i * 4 + 2], buf[i * 4 + 3]]);
            }
            Ok(words)
        }

        fn xu_set(&self, words: [u32; 6]) -> Result<(), String> {
            let mut ksp = KspNode {
                set: XU_GUID,
                id: XU_CS_BRIDGE,
                flags: KSPROPERTY_TYPE_SET | KSPROPERTY_TYPE_TOPOLOGY,
                node_id: self.node_id,
                reserved: 0,
            };
            let mut buf = [0u8; 24];
            for (i, w) in words.iter().enumerate() {
                buf[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
            }
            let mut ret = 0u32;
            let hr = unsafe {
                let fn_prop: FnKsProperty = self.ks.func(IKSCONTROL_KSPROPERTY);
                fn_prop(
                    self.ks.0,
                    &mut ksp,
                    std::mem::size_of::<KspNode>() as u32,
                    buf.as_mut_ptr() as *mut c_void,
                    buf.len() as u32,
                    &mut ret,
                )
            };
            if hr < 0 {
                return Err(format!("XU SET_CUR HRESULT {:#010x}", hr as u32));
            }
            Ok(())
        }

        pub fn read32(&self, addr: u32) -> Result<(u32, u32), String> {
            self.xu_set([OP_READ32, addr, 0, 0, 0, 0])?;
            let r = self.xu_get()?;
            if r[0] != GPW1_MAGIC {
                return Err("ошибка сигнатуры GPW1 после READ32".into());
            }
            Ok((r[2], r[3]))
        }

        pub fn write(&self, addr: u32, width: u32, val: u32) -> Result<(), String> {
            self.xu_set([OP_WRITE, addr, width, val, 0, 0])?;
            let r = self.xu_get()?;
            if r[0] != GPW1_MAGIC {
                return Err("ошибка сигнатуры GPW1 после WRITE".into());
            }
            if r[2] != 0 {
                return Err(format!("запись по адресу {addr:#010x} отклонена (код {:#x})", r[2]));
            }
            Ok(())
        }

        pub fn call4(&self, fn_addr: u32, r0: u32, r1: u32, r2: u32, r3: u32) -> Result<u32, String> {
            self.xu_set([OP_CALL4, fn_addr, r0, r1, r2, r3])?;
            let r = self.xu_get()?;
            if r[0] != GPW1_MAGIC {
                return Err("ошибка сигнатуры GPW1 после CALL4".into());
            }
            Ok(r[2])
        }

        pub fn set_resolution(&self, w: u16, h: u16) -> Result<(), String> {
            self.call4(0xc032_6359, 1, 0, 0, 0)?;
            std::thread::sleep(Duration::from_millis(400));
            let packed = ((h as u32) << 16) | (w as u32);
            self.write(0xc052_d10c, 4, packed)?;
            self.write(0xc052_d558, 4, packed)?;
            self.call4(0xc032_6359, 0, 0, 0, 0)?;
            std::thread::sleep(Duration::from_millis(400));
            Ok(())
        }

        pub fn get_3a(&self) -> Result<(bool, bool), String> {
            let (w0, _) = self.read32(0xc084_77a8)?;
            let ae_on = (w0 & 0xff) != 0;
            let awb_on = ((w0 >> 8) & 0xff) != 0;
            Ok((ae_on, awb_on))
        }

        pub fn set_3a(&self, ae_on: bool, awb_on: bool) -> Result<(), String> {
            let (mut w0, w1) = self.read32(0xc084_77a8)?;
            w0 = (w0 & 0xffff_0000) | (ae_on as u32) | ((awb_on as u32) << 8);
            self.write(SCRATCH_ADDR, 4, w0)?;
            self.write(SCRATCH_ADDR + 4, 4, w1)?;
            self.call4(0xc03b_8031, SCRATCH_ADDR, 0, 0, 0)?;
            Ok(())
        }

        pub fn get_exposure(&self) -> Result<ExpInfo, String> {
            self.call4(0xc03b_d7fd, 0, SCRATCH_ADDR, 0, 0)?;
            let (shutter, agc) = self.read32(SCRATCH_ADDR)?;
            let (iris, dgain) = self.read32(SCRATCH_ADDR + 8)?;
            Ok(ExpInfo {
                shutter: shutter as i32,
                agc: agc as i32,
                iris: iris as i32,
                dgain: dgain as i32,
            })
        }

        pub fn set_exposure(&self, info: ExpInfo) -> Result<(), String> {
            self.write(SCRATCH_ADDR, 4, info.shutter as u32)?;
            self.write(SCRATCH_ADDR + 4, 4, info.agc as u32)?;
            self.write(SCRATCH_ADDR + 8, 4, info.iris as u32)?;
            self.write(SCRATCH_ADDR + 12, 4, info.dgain as u32)?;
            self.call4(0xc03b_e37d, 0x10, SCRATCH_ADDR, 0, 0)?;
            Ok(())
        }

        pub fn set_wb_gains(&self, r_gain: i32, b_gain: i32) -> Result<(), String> {
            self.call4(0xc040_7925, r_gain as u32, b_gain as u32, 0, 0)?;
            self.write(0xc084_d8ae, 2, 0x0400)?;
            self.call4(0xc040_a479, 0, 0, 0, 0)?;
            Ok(())
        }

        pub fn set_mjpeg_quality(&self, q: u32) -> Result<(), String> {
            let q = q.clamp(10, 100);
            self.call4(0xc02c_3b49, 0xba00_107b, 0, q, 0)?;
            Ok(())
        }
    }
}

#[cfg(not(any(windows, check_windows)))]
mod imp {
    use super::*;

    pub struct XuBridge;

    impl XuBridge {
        pub fn open(_device_name: &str) -> Result<Self, String> {
            Err("USB-мост XU доступен только в Windows".into())
        }
        pub fn read32(&self, _addr: u32) -> Result<(u32, u32), String> {
            Ok((0, 0))
        }
        pub fn write(&self, _addr: u32, _width: u32, _val: u32) -> Result<(), String> {
            Ok(())
        }
        pub fn call4(&self, _fn_addr: u32, _r0: u32, _r1: u32, _r2: u32, _r3: u32) -> Result<u32, String> {
            Ok(0)
        }
        pub fn set_resolution(&self, _w: u16, _h: u16) -> Result<(), String> {
            Ok(())
        }
        pub fn get_3a(&self) -> Result<(bool, bool), String> {
            Ok((true, true))
        }
        pub fn set_3a(&self, _ae_on: bool, _awb_on: bool) -> Result<(), String> {
            Ok(())
        }
        pub fn get_exposure(&self) -> Result<ExpInfo, String> {
            Ok(ExpInfo::default())
        }
        pub fn set_exposure(&self, _info: ExpInfo) -> Result<(), String> {
            Ok(())
        }
        pub fn set_wb_gains(&self, _r_gain: i32, _b_gain: i32) -> Result<(), String> {
            Ok(())
        }
        pub fn set_mjpeg_quality(&self, _q: u32) -> Result<(), String> {
            Ok(())
        }
    }
}

pub use imp::XuBridge;
