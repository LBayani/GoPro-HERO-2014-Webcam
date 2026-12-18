//! «Прошивка» камеры: запись управляющего скрипта gpw_override.ash на карту памяти.
//! Внутренний скрипт камеры (a:\autoexec.ash) первой строкой копирует d:\gpw_override.ash поверх себя,
//! поэтому достаточно положить файл на карту, один раз включить камеру и затем вынуть карту.

pub struct Profile {
    pub name: &'static str,
    pub note: &'static str,
    pub script: &'static str,
}

const RESCUE: &str = "cp d:\\gpw_override.ash a:\\autoexec.ash\n";

const STEP10_SCRIPT: &str = "\
sleep 3\n\
writeb 0xc09de9e8 7\n\
writeb 0xc09de9fb 4\n\
writel 0xc073d664 0\n\
writel 0xc052d10c 0x04380780\n\
writel 0xc052d558 0x04380780\n\
writeb 0xc070c955 0x00\n\
writeb 0xc070c956 0x00\n\
writeb 0xc070c957 0x10\n\
writeb 0xc070c958 0x00\n\
writel 0xc070afa0 0x1c05b5f8\n\
writel 0xc070afa4 0x4c241c0e\n\
writel 0xc070afa8 0x786a4f24\n\
writel 0xc070afac 0xd0122a01\n\
writel 0xc070afb0 0xd0052a85\n\
writel 0xc070afb4 0xd0072a86\n\
writel 0xc070afb8 0x60234b21\n\
writel 0xc070afbc 0xe0061c20\n\
writel 0xc070afc0 0x23184820\n\
writel 0xc070afc4 0xe0026003\n\
writel 0xc070afc8 0x2303481e\n\
writel 0xc070afcc 0x88e96003\n\
writel 0xc070afd0 0x47b8466a\n\
writel 0xc070afd4 0x4b1abdf8\n\
writel 0xc070afd8 0x68306023\n\
writel 0xc070afdc 0x68756060\n\
writel 0xc070afe0 0xd1042801\n\
writel 0xc070afe4 0x60a3682b\n\
writel 0xc070afe8 0x60e3686b\n\
writel 0xc070afec 0x2802e01e\n\
writel 0xc070aff0 0x4b15d114\n\
writel 0xc070aff4 0xd203429d\n\
writel 0xc070aff8 0x43db2300\n\
writel 0xc070affc 0xe01560a3\n\
writel 0xc070b000 0x68f368b2\n\
writel 0xc070b004 0xd1012a01\n\
writel 0xc070b008 0xe004702b\n\
writel 0xc070b00c 0xd1012a02\n\
writel 0xc070b010 0xe000802b\n\
writel 0xc070b014 0x2300602b\n\
writel 0xc070b018 0xe00760a3\n\
writel 0xc070b01c 0xd1052803\n\
writel 0xc070b020 0x68f168b0\n\
writel 0xc070b024 0x69736932\n\
writel 0xc070b028 0x60a047a8\n\
writel 0xc070b02c 0x21002000\n\
writel 0xc070b030 0x47b82200\n\
writel 0xc070b034 0x46c0bdf8\n\
writel 0xc070b038 0xc070b060\n\
writel 0xc070b03c 0xc03683bb\n\
writel 0xc070b040 0x31575047\n\
writel 0xc070b044 0xc0d447e0\n\
writel 0xc070b048 0xc0520000\n\
writel 0xc070b060 0x31575047\n\
writel 0xc070b064 0\n\
writel 0xc070b068 0\n\
writel 0xc070b06c 0\n\
writel 0xc070b070 0\n\
writel 0xc070b074 0\n\
cpu dcache off\n\
cpu dcache on\n\
cpu icache off\n\
cpu icache on\n\
writel 0xc070b3dc 0xc070afa1\n\
sleep 2\n\
writeb 0xc09de9e8 7\n\
writeb 0xc09de9fb 4\n\
writel 0xc073d664 0\n\
writel 0xc052d10c 0x04380780\n\
writel 0xc052d558 0x04380780\n\
writel 0xc070b3dc 0xc070afa1\n\
t app msg 0xf0010335 0 0\n";

pub const PROFILES: &[Profile] = &[
    Profile {
        name: "Веб-камера 1080p + USB-управление (рекомендуется)",
        note: "1920×1080 @ 30 fps + USB-мост GPW1 для переключения разрешения и управления ISP из программы без флешки.",
        script: STEP10_SCRIPT,
    },
    Profile {
        name: "Веб-камера 848×480 (резервный)",
        note: "Базовый проверенный режим 848×480 @ 30 fps, запись на карту отключена.",
        script: "sleep 3\nwriteb 0xc09de9e8 7\nwriteb 0xc09de9fb 4\nwritel 0xc073d664 0\nsleep 2\nwriteb 0xc09de9e8 7\nwriteb 0xc09de9fb 4\nwritel 0xc073d664 0\nt app msg 0xf0010335 0 0\n",
    },
    Profile {
        name: "Заводской режим (удалить скрипт)",
        note: "Камера снова обычная. После этого любые скрипты снова читаются только с карты (d:\\autoexec.ash).",
        script: "",
    },
];

const UNINSTALL: &str = "rm a:\\gpw_p1.bin\nrm a:\\gpw_p2.bin\nrm a:\\gpw_p3.bin\nrm a:\\gpw_status.bin\nrm a:\\gpw_payload.ash\nrm a:\\gpw_dispatch.ash\nrm a:\\gpw_run_next.ash\nrm a:\\autoexec.ash\n";

pub fn script_text(idx: usize) -> String {
    let p = &PROFILES[idx];
    if p.script.is_empty() {
        UNINSTALL.to_string()
    } else {
        format!("{RESCUE}{}", p.script)
    }
}

/// Съёмные диски (кардридеры), например "K:\\".
pub fn removable_drives() -> Vec<String> {
    #[cfg(any(windows, check_windows))]
    unsafe {
        use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
        let mask = GetLogicalDrives();
        let mut out = vec![];
        for i in 0..26u32 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let root = format!("{}:\\", (b'A' + i as u8) as char);
            let w: Vec<u16> = root.encode_utf16().chain(Some(0)).collect();
            if GetDriveTypeW(w.as_ptr()) == 2 {
                out.push(root); // DRIVE_REMOVABLE
            }
        }
        return out;
    }
    #[allow(unreachable_code)]
    {
        vec![]
    }
}

pub fn write(drive: &str, idx: usize) -> Result<String, String> {
    let path = std::path::Path::new(drive).join("gpw_override.ash");
    std::fs::write(&path, script_text(idx).as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
    // проверка: читаем обратно
    let back = std::fs::read(&path).map_err(|e| e.to_string())?;
    if back != script_text(idx).as_bytes() {
        return Err("файл на карте не совпал с записанным".into());
    }
    Ok(path.display().to_string())
}

pub fn has_pending(drive: &str) -> bool {
    std::path::Path::new(drive).join("gpw_override.ash").exists()
}

pub fn clear(drive: &str) -> Result<(), String> {
    let p = std::path::Path::new(drive).join("gpw_override.ash");
    if p.exists() {
        std::fs::remove_file(&p).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn scripts_are_lf_and_start_with_rescue() {
        for i in 0..super::PROFILES.len() {
            let s = super::script_text(i);
            assert!(!s.contains('\r'));
            assert!(s.ends_with('\n'));
            if !super::PROFILES[i].script.is_empty() {
                assert!(s.starts_with(super::RESCUE));
            }
        }
    }
}
