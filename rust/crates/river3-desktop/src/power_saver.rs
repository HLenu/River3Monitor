use std::os::windows::fs::OpenOptionsExt;
use std::{
    fs,
    io::{ErrorKind, Write},
    path::PathBuf,
};
use windows_sys::{
    core::GUID,
    Win32::{
        Foundation::LocalFree,
        System::Power::{
            PowerDeleteScheme, PowerDuplicateScheme, PowerGetActiveScheme, PowerReadACValueIndex,
            PowerReadDCValueIndex, PowerSetActiveScheme, PowerWriteACValueIndex,
            PowerWriteDCValueIndex, PowerWriteFriendlyName,
        },
    },
};

const SAVER: u128 = 0xa1841308_3541_4fab_bc81_f71556f20b4a;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Off,
    Managed,
    External,
}

pub struct Saver {
    marker: PathBuf,
}

impl Saver {
    pub fn new() -> Result<Self, String> {
        let root = std::env::var_os("LOCALAPPDATA").ok_or("无法定位 Windows 本地应用数据目录")?;
        Ok(Self {
            marker: PathBuf::from(root)
                .join("River3Monitor")
                .join("manual-saver.restore"),
        })
    }

    pub fn state(&self) -> Result<State, String> {
        let current = active()?;
        if self.saved()?.is_some_and(|(_, plan)| plan == current) {
            Ok(State::Managed)
        } else if current == SAVER {
            Ok(State::External)
        } else {
            Ok(State::Off)
        }
    }

    pub fn toggle(&self) -> Result<State, String> {
        let parent = self.marker.parent().ok_or("无效的节电恢复路径")?;
        fs::create_dir_all(parent).map_err(|e| format!("无法创建恢复目录：{e}"))?;
        // No sharing: two app instances must not replace each other's restore point.
        let _lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .share_mode(0)
            .open(self.marker.with_extension("lock"))
            .map_err(|e| format!("另一个窗口正在更改电源计划，或锁不可用：{e}"))?;
        let current = active()?;
        if let Some((original, plan)) = self.saved()? {
            if current == plan {
                set_checked(original)?;
                clear_inactive_plan(plan);
                self.clear()?;
                return Ok(State::Off);
            }
            // The user picked another scheme outside the app; keep their choice.
            clear_inactive_plan(plan);
            self.clear()?;
        }
        if current == SAVER {
            return Ok(State::External);
        }
        let plan = prepare_saver(current)?;
        if let Err(e) = self.save(current, plan) {
            clear_inactive_plan(plan);
            return Err(e);
        }
        if let Err(e) = set_checked(plan) {
            if active().is_ok_and(|current| current != plan) {
                clear_inactive_plan(plan);
                let _ = self.clear();
            }
            return Err(e);
        }
        Ok(State::Managed)
    }

    fn save(&self, original: u128, plan: u128) -> Result<(), String> {
        fs::create_dir_all(self.marker.parent().ok_or("无效的节电恢复路径")?)
            .map_err(|e| format!("无法创建恢复目录：{e}"))?;
        let mut handle = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&self.marker)
            .map_err(|e| format!("无法保存原电源计划：{e}"))?;
        let result = write!(handle, "{original:032x} {plan:032x}").and_then(|_| handle.sync_all());
        drop(handle);
        if let Err(e) = result {
            let _ = self.clear();
            return Err(format!("保存原电源计划失败：{e}"));
        }
        Ok(())
    }

    fn saved(&self) -> Result<Option<(u128, u128)>, String> {
        match fs::read_to_string(&self.marker) {
            Ok(value) => {
                let mut fields = value.split_whitespace();
                let a = fields.next().and_then(|s| u128::from_str_radix(s, 16).ok());
                let b = fields.next().and_then(|s| u128::from_str_radix(s, 16).ok());
                match (a, b, fields.next()) {
                    (Some(a), Some(b), None) if a != b && a != 0 && b != 0 && b != SAVER => {
                        Ok(Some((a, b)))
                    }
                    _ => Err("恢复记录无效；没有更改电源计划".into()),
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("无法读取原电源计划：{e}")),
        }
    }

    fn clear(&self) -> Result<(), String> {
        match fs::remove_file(&self.marker) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("无法清理节电恢复记录：{e}")),
        }
    }
}

fn active() -> Result<u128, String> {
    let mut ptr: *mut GUID = std::ptr::null_mut();
    let rc = unsafe { PowerGetActiveScheme(std::ptr::null_mut(), &mut ptr) };
    if rc != 0 || ptr.is_null() {
        return Err(format!("无法读取 Windows 电源计划 ({rc})"));
    }
    let guid = unsafe { *ptr };
    unsafe {
        LocalFree(ptr.cast());
    }
    Ok((u128::from(guid.data1) << 96)
        | (u128::from(guid.data2) << 80)
        | (u128::from(guid.data3) << 64)
        | u128::from(u64::from_be_bytes(guid.data4)))
}

fn guid(id: u128) -> GUID {
    GUID {
        data1: (id >> 96) as u32,
        data2: (id >> 80) as u16,
        data3: (id >> 64) as u16,
        data4: (id as u64).to_be_bytes(),
    }
}

fn guid_id(g: GUID) -> u128 {
    (u128::from(g.data1) << 96)
        | (u128::from(g.data2) << 80)
        | (u128::from(g.data3) << 64)
        | u128::from(u64::from_be_bytes(g.data4))
}

fn clear_inactive_plan(id: u128) {
    if active().is_ok_and(|a| a != id) {
        unsafe {
            PowerDeleteScheme(std::ptr::null_mut(), &guid(id));
        }
    }
}

fn prepare_saver(base: u128) -> Result<u128, String> {
    let mut ptr = std::ptr::null_mut();
    let rc = unsafe { PowerDuplicateScheme(std::ptr::null_mut(), &guid(SAVER), &mut ptr) };
    if rc != 0 || ptr.is_null() {
        return Err(format!("无法复制节能计划 ({rc})"));
    }
    let dst = unsafe { *ptr };
    unsafe {
        LocalFree(ptr.cast());
    }
    let id = guid_id(dst);
    let result = (|| {
        let name: Vec<u16> = "River3 · 节能（保留睡眠设置）\0".encode_utf16().collect();
        let rc = unsafe {
            PowerWriteFriendlyName(
                std::ptr::null_mut(),
                &dst,
                std::ptr::null(),
                std::ptr::null(),
                name.as_ptr().cast(),
                (2 * name.len()) as u32,
            )
        };
        if rc != 0 {
            return Err(format!("无法命名节能计划 ({rc})"));
        }
        let subgroup = guid(0x238c9fa8_0aad_41ed_83f4_97be242c8f20);
        let from = guid(base);
        // Preserve the user's classic sleep, unattended sleep and hibernate timeouts.
        for setting in [
            0x29f6c1db_86da_48c5_9fdb_f2b67b1f44da,
            0x7bc4a2f9_d8fc_4469_b07b_33eb785aaca0,
            0x9d7815a6_7ee4_497e_8888_515a05f02364,
        ] {
            let setting = guid(setting);
            for (read, write) in [
                (
                    PowerReadACValueIndex as unsafe extern "system" fn(_, _, _, _, _) -> _,
                    PowerWriteACValueIndex as unsafe extern "system" fn(_, _, _, _, _) -> _,
                ),
                (PowerReadDCValueIndex, PowerWriteDCValueIndex),
            ] {
                let mut timeout = 0;
                let rc = unsafe {
                    read(
                        std::ptr::null_mut(),
                        &from,
                        &subgroup,
                        &setting,
                        &mut timeout,
                    )
                };
                if rc != 0 {
                    return Err(format!("无法读取原睡眠设置 ({rc})"));
                }
                let rc = unsafe { write(std::ptr::null_mut(), &dst, &subgroup, &setting, timeout) };
                if rc != 0 {
                    return Err(format!("无法保留原睡眠设置 ({rc})"));
                }
                let mut check = 0;
                let rc =
                    unsafe { read(std::ptr::null_mut(), &dst, &subgroup, &setting, &mut check) };
                if rc != 0 || check != timeout {
                    return Err("克隆计划的睡眠设置核对失败".into());
                }
            }
        }
        Ok(id)
    })();
    if result.is_err() {
        clear_inactive_plan(id);
    }
    result
}

fn set_checked(id: u128) -> Result<(), String> {
    let guid = guid(id);
    let rc = unsafe { PowerSetActiveScheme(std::ptr::null_mut(), &guid) };
    if rc != 0 {
        return Err(format!("Windows 未切换电源计划 ({rc})"));
    }
    if active()? != id {
        return Err("Windows 未确认切换成功".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_record_roundtrips_without_overwriting() {
        let root = std::env::temp_dir().join(format!("river3-saver-marker-{}", std::process::id()));
        let saver = Saver {
            marker: root.join("restore"),
        };
        let orig = 0x8c5e7fda_e8bf_4a96_9a85_a6e23a8c635c;
        assert_eq!(saver.saved().unwrap(), None);
        saver.save(orig, 1).unwrap();
        assert!(saver.save(1, 2).is_err());
        assert_eq!(saver.saved().unwrap(), Some((orig, 1)));
        saver.clear().unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    #[ignore = "requires explicitly authorized Windows power-plan roundtrip"]
    fn real_windows_scheme_roundtrip() {
        let baseline = active().unwrap();
        assert_ne!(baseline, SAVER, "start with a non-saver plan");
        struct Rollback(u128);
        impl Drop for Rollback {
            fn drop(&mut self) {
                let _ = set_checked(self.0);
            }
        }
        let rollback = Rollback(baseline);
        let root = std::env::temp_dir().join(format!("river3-saver-live-{}", std::process::id()));
        let saver = Saver {
            marker: root.join("restore"),
        };
        assert_eq!(saver.state().unwrap(), State::Off);
        assert_eq!(saver.toggle().unwrap(), State::Managed);
        let (previous, trial) = saver.saved().unwrap().unwrap();
        assert_eq!(previous, baseline);
        assert_eq!(active().unwrap(), trial);
        let reopened = Saver {
            marker: saver.marker.clone(),
        };
        assert_eq!(reopened.state().unwrap(), State::Managed);
        assert_eq!(reopened.toggle().unwrap(), State::Off);
        assert_eq!(active().unwrap(), baseline);
        assert!(!saver.marker.exists());
        fs::remove_file(saver.marker.with_extension("lock")).unwrap();
        fs::remove_dir(root).unwrap();
        drop(rollback);
    }
}
