use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{fence, AtomicU32, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::{
    Foundation::CloseHandle,
    System::{
        Memory::{MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ},
        SystemInformation::GetTickCount64,
    },
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_HIDE},
};

pub(crate) const NATIVE_CPU_AVAILABLE: bool =
    cfg!(daozai_bundled_cpu_probe) || option_env!("DAOZAI_TEST_BUILD").is_some();

#[repr(C)]
struct Sample {
    sequence: u32,
    version: u32,
    tick: u64,
    celsius: f32,
    watts: f32,
}

impl Sample {
    fn active(&self, now: u64) -> bool {
        self.version == 1 && self.tick != 0 && now.checked_sub(self.tick).is_some_and(|age| age <= 4_000)
    }

    fn values(&self, now: u64) -> (Option<f32>, Option<f32>) {
        if !self.active(now) {
            return (None, None);
        }
        let temperature = (self.celsius > 0. && self.celsius <= 150.).then_some(self.celsius);
        (temperature, super::cpu_temperature::valid_watts(self.watts))
    }
}

pub(super) fn read() -> (Option<f32>, Option<f32>, bool) {
    if !NATIVE_CPU_AVAILABLE {
        return (None, None, false);
    }
    let name: Vec<_> = format!(r"Local\Daozai.CpuSensor.{}", std::process::id())
        .encode_utf16()
        .chain([0])
        .collect();
    unsafe {
        let Ok(mapping) = OpenFileMappingW(FILE_MAP_READ.0, false, PCWSTR(name.as_ptr())) else {
            return (None, None, false);
        };
        let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, size_of::<Sample>());
        let _ = CloseHandle(mapping);
        let sample = view.Value.cast::<Sample>();
        if sample.is_null() {
            return (None, None, false);
        }
        // 采集器先写奇数序号，再写数据，最后发布偶数序号。
        let sequence = &*sample.cast::<AtomicU32>();
        let before = sequence.load(Ordering::Acquire);
        let values = sample.read_volatile();
        fence(Ordering::AcqRel);
        let after = sequence.load(Ordering::Acquire);
        let _ = UnmapViewOfFile(view);
        if before == after && before == values.sequence && before & 1 == 0 {
            let now = GetTickCount64();
            let (temperature, watts) = values.values(now);
            (temperature, watts, values.active(now))
        } else {
            (None, None, false)
        }
    }
}

#[cfg(any(daozai_bundled_cpu_probe, test))]
fn prepare_bundled_probe(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<std::fs::File> {
    use std::{fs, io::Read, os::windows::fs::OpenOptionsExt};
    use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

    let open_verified = || {
        let file = fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(path)?;
        let mut actual = Vec::new();
        (&file).take(bytes.len() as u64 + 1).read_to_end(&mut actual)?;
        if actual != bytes {
            return Err(std::io::Error::other("CPU 采集器校验失败"));
        }
        Ok(file)
    };
    if let Ok(verified) = open_verified() {
        return Ok(verified);
    }
    fs::create_dir_all(path.parent().unwrap())?;
    crate::model::atomic_write(path, bytes)?;
    open_verified()
}

fn pawnio_installed() -> bool {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};
    let mut size = std::mem::size_of::<u32>() as u32;
    unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, w!("SYSTEM\\CurrentControlSet\\Services\\PawnIO"),
            w!("Type"), RRF_RT_REG_DWORD, None, None, Some(&mut size)).is_ok()
    }
}

pub(crate) fn start_cpu_probe() -> Result<(), &'static str> {
    let failed = crate::tr!("无法启动 CPU 采集器", "Could not start the CPU sensor reader");
    if !NATIVE_CPU_AVAILABLE {
        return Err(failed);
    }
    // 模块重新开启后，首帧读数可能还没回到界面。
    if read().2 {
        return Ok(());
    }
    if !pawnio_installed() {
        return Err(crate::tr!("请先安装 PawnIO 驱动", "Install the PawnIO driver first"));
    }
    #[cfg(daozai_bundled_cpu_probe)]
    let (path, _verified) = {
        const BYTES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/CpuTemperatureProbe.exe"));
        let path = crate::model::config_dir().join("cpu-temperature-probe")
            .join(concat!("CpuTemperatureProbe-", env!("CARGO_PKG_VERSION"), ".exe"));
        // 保持只共享读取的句柄，防止已校验的文件在启动前被覆盖。
        let verified = prepare_bundled_probe(&path, BYTES).map_err(|_| failed)?;
        (path, verified)
    };
    #[cfg(not(daozai_bundled_cpu_probe))]
    let path = std::env::current_exe().map_err(|_| failed)?
        .with_file_name("cpu-temperature-probe").join("CpuTemperatureProbe.exe");
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let args: Vec<_> = format!("--serve {}", std::process::id())
        .encode_utf16()
        .chain([0])
        .collect();
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("runas"),
            PCWSTR(path.as_ptr()),
            PCWSTR(args.as_ptr()),
            PCWSTR::null(),
            SW_HIDE,
        )
    };
    if result.0 as isize > 32 { Ok(()) } else { Err(failed) }
}

pub(in crate::performance) fn pause_probe() -> Option<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows::Win32::System::Threading::CreateEventW;
    let name = windows::core::HSTRING::from(format!(r"Local\Daozai.SensorPaused.{}", std::process::id()));
    unsafe {
        let handle = CreateEventW(None, true, true, &name).ok()?;
        Some(OwnedHandle::from_raw_handle(handle.0))
    }
}

#[derive(Default)]
pub(super) struct GpuDemand(Option<windows::Win32::Foundation::HANDLE>);

impl GpuDemand {
    pub(super) fn set(&mut self, needed: bool) {
        use windows::Win32::System::Threading::{CreateEventW, ResetEvent, SetEvent};
        if option_env!("DAOZAI_TEST_BUILD").is_none() { return; }
        if needed && self.0.is_none() {
            let name: Vec<_> = format!(r"Local\Daozai.GpuDemand.{}", std::process::id())
                .encode_utf16().chain([0]).collect();
            self.0 = unsafe { CreateEventW(None, true, false, PCWSTR(name.as_ptr())).ok() };
        }
        if let Some(h) = self.0 {
            let _ = unsafe { if needed { SetEvent(h) } else { ResetEvent(h) } };
        }
    }
}
impl Drop for GpuDemand {
    fn drop(&mut self) {
        self.set(false);
        if let Some(h) = self.0.take() { let _ = unsafe { CloseHandle(h) }; }
    }
}

#[repr(C)]
struct GpuSample {
    sequence: u32,
    version: u32,
    tick: u64,
    amd_kind: u32,
    amd_watts: f32,
    amd_device: u32,
    intel_kind: u32,
    intel_watts: f32,
    intel_device: u32,
}

impl GpuSample {
    fn reading(&self, vendor: u32, device: u32, now: u64) -> Option<(f32, super::super::GpuPowerKind)> {
        use super::super::GpuPowerKind::*;
        if self.version != 1 || self.tick == 0 || now.checked_sub(self.tick)? > 5_000 { return None; }
        let (kind, watts, sampled_device) = match vendor {
            0x1002 => (self.amd_kind, self.amd_watts, self.amd_device),
            0x8086 => (self.intel_kind, self.intel_watts, self.intel_device),
            _ => return None,
        };
        if device == 0 || device != sampled_device { return None; }
        let kind = match kind { 1 => Board, 2 => Package, 3 => Core, _ => return None };
        Some((super::cpu_temperature::valid_watts(watts)?, kind))
    }
}

pub(super) fn read_gpu(vendor: u32, device: u32) -> Option<(f32, super::super::GpuPowerKind)> {
    option_env!("DAOZAI_TEST_BUILD")?;
    let name: Vec<_> = format!(r"Local\Daozai.GpuSensor.{}", std::process::id())
        .encode_utf16().chain([0]).collect();
    unsafe {
        let h = OpenFileMappingW(FILE_MAP_READ.0, false, PCWSTR(name.as_ptr())).ok()?;
        let view = MapViewOfFile(h, FILE_MAP_READ, 0, 0, size_of::<GpuSample>());
        let _ = CloseHandle(h);
        let sample = view.Value.cast::<GpuSample>();
        if sample.is_null() { return None; }
        let sequence = &*sample.cast::<AtomicU32>();
        let before = sequence.load(Ordering::Acquire);
        let values = sample.read_volatile();
        fence(Ordering::AcqRel);
        let after = sequence.load(Ordering::Acquire);
        let _ = UnmapViewOfFile(view);
        if before != after || before != values.sequence || before & 1 != 0 { return None; }
        values.reading(vendor, device, GetTickCount64())
    }
}

#[cfg(test)]
mod tests {
    use super::{GpuSample, Sample};

    #[test]
    fn bundled_cpu_probe_is_available_with_only_the_main_exe_and_repairs_invalid_cache() {
        let root = std::env::temp_dir().join(format!("daozai-cpu-probe-{}", std::process::id()));
        let path = root.join("probe.exe");
        let payload = b"verified helper";
        let prepared = super::prepare_bundled_probe(&path, payload).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), payload);
        assert!(std::fs::write(&path, b"invalid").is_err());
        drop(prepared);
        std::fs::write(&path, b"invalid").unwrap();
        drop(super::prepare_bundled_probe(&path, payload).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), payload);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn resident_gpu_power_requires_recent_matching_device_and_known_scope() {
        use crate::performance::GpuPowerKind::{Board, Package};
        let frame = GpuSample { sequence: 2, version: 1, tick: 100,
            amd_kind: 2, amd_watts: 17.5, amd_device: 0x7403,
            intel_kind: 1, intel_watts: 5.5, intel_device: 0x1234 };
        assert_eq!(frame.reading(0x1002, 0x7403, 200), Some((17.5, Package)));
        assert_eq!(frame.reading(0x8086, 0x1234, 200), Some((5.5, Board)));
        assert_eq!(frame.reading(0x8086, 0x7403, 200), None);
        assert_eq!(frame.reading(0x1002, 0x7403, 5101), None);
        assert_eq!(frame.reading(0x1002, 0x7403, 99), None);
    }

    #[test]
    fn cpu_native_samples_require_a_recent_supported_payload() {
        assert_eq!(size_of::<Sample>(), 24);
        let mut sample = Sample {
            sequence: 2,
            version: 1,
            tick: 10_000,
            celsius: 63.5,
            watts: 24.,
        };
        assert_eq!(sample.values(10_020), (Some(63.5), Some(24.)));
        assert_eq!(sample.values(14_001), (None, None));
        assert_eq!(sample.values(9_999), (None, None));
        sample.celsius = f32::NAN;
        assert_eq!(sample.values(10_020), (None, Some(24.)));
        sample.watts = f32::NAN;
        assert_eq!(sample.values(10_020), (None, None));
        assert!(sample.active(10_020));
        assert!(!sample.active(14_001));
        sample.version = 2;
        assert!(!sample.active(10_020));
        assert_eq!(sample.values(10_020), (None, None));
    }
}
