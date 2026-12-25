use crate::runtime::hardware::{BackendKind, CUDA_MIN_COMPUTE_CAPABILITY};
use libloading::{Library, Symbol};
use serde::{Deserialize, Serialize};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr::{null, null_mut};

/// 백엔드가 인식하는 GPU 한 개. `index`는 해당 백엔드의 표시 장치 환경 변수에 넣는 번호이다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendDevice {
    pub backend: BackendKind,
    pub name: String,
    pub index: u32,
    pub integrated: bool,
}

pub type GpuEnv = (&'static str, String);

/// 장치 번호는 백엔드마다 순서가 다르므로 각 백엔드의 드라이버에 직접 조회한다.
pub fn probe_backend_devices(backends: &[BackendKind]) -> Vec<BackendDevice> {
    backends
        .iter()
        .flat_map(|&backend| {
            let found = match backend {
                BackendKind::Vulkan => unsafe { vulkan_devices() },
                BackendKind::Cuda => unsafe { cuda_devices() },
                BackendKind::Rocm => unsafe { hip_devices() },
                BackendKind::Cpu => None,
            };
            label_devices(backend, found.unwrap_or_default())
        })
        .collect()
}

/// 이름이 같은 GPU를 구분할 수 있도록 두 번째부터 번호를 붙인다.
fn label_devices(backend: BackendKind, found: Vec<(u32, String, bool)>) -> Vec<BackendDevice> {
    let mut devices: Vec<BackendDevice> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    for (index, raw_name, integrated) in found {
        names.push(raw_name.clone());
        let nth = names.iter().filter(|name| **name == raw_name).count();
        devices.push(BackendDevice {
            backend,
            name: if nth > 1 {
                format!("{raw_name} #{nth}")
            } else {
                raw_name
            },
            index,
            integrated,
        });
    }
    devices
}

/// 사이드카가 지정한 GPU만 보도록 하는 환경 변수. 지정한 GPU가 없으면 자동 선택과 같다.
pub fn gpu_env(
    devices: &[BackendDevice],
    backend: BackendKind,
    selected: Option<&str>,
) -> Option<GpuEnv> {
    let key = match backend {
        BackendKind::Vulkan => "GGML_VK_VISIBLE_DEVICES",
        BackendKind::Cuda => "CUDA_VISIBLE_DEVICES",
        BackendKind::Rocm => "HIP_VISIBLE_DEVICES",
        BackendKind::Cpu => return None,
    };
    let candidates: Vec<&BackendDevice> = devices
        .iter()
        .filter(|device| device.backend == backend)
        .collect();
    let find = |wanted: &dyn Fn(&BackendDevice) -> bool| {
        candidates
            .iter()
            .find(|device| wanted(device))
            .map(|device| device.index.to_string())
    };
    find(&|device| Some(device.name.as_str()) == selected)
        .or_else(|| match backend {
            // whisper.cpp는 0번 장치를 사용하므로, 내장 GPU가 0번이어도 외장 GPU를 쓰게 한다.
            BackendKind::Vulkan => find(&|device| !device.integrated).or_else(|| find(&|_| true)),
            // 실행 파일이 지원하지 않아 목록에서 빠진 GPU는 엔진에도 보이지 않게 한다.
            _ => (!candidates.is_empty()).then(|| {
                let indexes: Vec<String> = candidates
                    .iter()
                    .map(|device| device.index.to_string())
                    .collect();
                indexes.join(",")
            }),
        })
        .map(|value| (key, value))
}

fn load_library(names: &[&str]) -> Option<&'static Library> {
    let library = names
        .iter()
        .find_map(|name| unsafe { Library::new(name) }.ok())?;
    // 초기화한 GPU 드라이버를 내리면 드라이버 스레드가 비정상 종료될 수 있어 앱이 끝날 때까지 유지한다.
    Some(Box::leak(Box::new(library)))
}

fn read_name(buffer: &[u8]) -> Option<String> {
    let name = CStr::from_bytes_until_nul(buffer)
        .ok()?
        .to_string_lossy()
        .trim()
        .to_string();
    (!name.is_empty()).then_some(name)
}

unsafe fn vulkan_devices() -> Option<Vec<(u32, String, bool)>> {
    #[repr(C)]
    struct InstanceCreateInfo {
        s_type: i32,
        next: *const c_void,
        flags: u32,
        application_info: *const c_void,
        layer_count: u32,
        layers: *const *const c_char,
        extension_count: u32,
        extensions: *const *const c_char,
    }
    type CreateInstance = unsafe extern "system" fn(
        *const InstanceCreateInfo,
        *const c_void,
        *mut *mut c_void,
    ) -> i32;
    type DestroyInstance = unsafe extern "system" fn(*mut c_void, *const c_void);
    type EnumerateDevices =
        unsafe extern "system" fn(*mut c_void, *mut u32, *mut *mut c_void) -> i32;
    type GetProperties = unsafe extern "system" fn(*mut c_void, *mut c_void);

    const VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO: i32 = 1;
    const DEVICE_TYPE_INTEGRATED: u32 = 1;
    const DEVICE_TYPE_DISCRETE: u32 = 2;
    // VkPhysicalDeviceProperties(824바이트)에서 읽는 항목의 위치
    const DEVICE_TYPE_OFFSET: usize = 16;
    const DEVICE_NAME_OFFSET: usize = 20;
    const DEVICE_NAME_LEN: usize = 256;

    let library = load_library(if cfg!(windows) {
        &["vulkan-1.dll"]
    } else {
        &["libvulkan.so.1", "libvulkan.so"]
    })?;
    let create: Symbol<CreateInstance> = library.get(b"vkCreateInstance\0").ok()?;
    let destroy: Symbol<DestroyInstance> = library.get(b"vkDestroyInstance\0").ok()?;
    let enumerate: Symbol<EnumerateDevices> = library.get(b"vkEnumeratePhysicalDevices\0").ok()?;
    let properties: Symbol<GetProperties> = library.get(b"vkGetPhysicalDeviceProperties\0").ok()?;

    let info = InstanceCreateInfo {
        s_type: VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        next: null(),
        flags: 0,
        application_info: null(),
        layer_count: 0,
        layers: null(),
        extension_count: 0,
        extensions: null(),
    };
    let mut instance = null_mut();
    if create(&info, null(), &mut instance) != 0 {
        return None;
    }

    let mut count = 0u32;
    let mut handles = Vec::new();
    if enumerate(instance, &mut count, null_mut()) == 0 && count > 0 {
        handles.resize(count as usize, null_mut());
        if enumerate(instance, &mut count, handles.as_mut_ptr()) < 0 {
            count = 0;
        }
        handles.truncate(count as usize);
    }

    let mut devices = Vec::new();
    for (index, handle) in handles.into_iter().enumerate() {
        let mut raw = [0u64; 256];
        properties(handle, raw.as_mut_ptr().cast());
        let bytes = std::slice::from_raw_parts(raw.as_ptr().cast::<u8>(), raw.len() * 8);
        let device_type = u32::from_ne_bytes(
            bytes[DEVICE_TYPE_OFFSET..DEVICE_TYPE_OFFSET + 4]
                .try_into()
                .ok()?,
        );
        // 엔진과 같이 내장·외장 GPU만 사용한다. 소프트웨어 장치도 번호는 차지한다.
        if device_type != DEVICE_TYPE_INTEGRATED && device_type != DEVICE_TYPE_DISCRETE {
            continue;
        }
        if let Some(name) =
            read_name(&bytes[DEVICE_NAME_OFFSET..DEVICE_NAME_OFFSET + DEVICE_NAME_LEN])
        {
            devices.push((index as u32, name, device_type == DEVICE_TYPE_INTEGRATED));
        }
    }
    destroy(instance, null());
    Some(devices)
}

unsafe fn load_cuda() -> Option<&'static Library> {
    let library = load_library(if cfg!(windows) {
        &["nvcuda.dll"]
    } else {
        &["libcuda.so.1", "libcuda.so"]
    })?;
    let init: Symbol<unsafe extern "system" fn(u32) -> c_int> = library.get(b"cuInit\0").ok()?;
    (init(0) == 0).then_some(library)
}

/// 드라이버가 지원하는 CUDA 버전과 GPU 중 가장 높은 compute capability
pub fn probe_cuda_versions() -> Option<(u32, u32)> {
    unsafe {
        let library = load_cuda()?;
        let driver_version: Symbol<unsafe extern "system" fn(*mut c_int) -> c_int> =
            library.get(b"cuDriverGetVersion\0").ok()?;
        let device_count: Symbol<unsafe extern "system" fn(*mut c_int) -> c_int> =
            library.get(b"cuDeviceGetCount\0").ok()?;
        let (mut version, mut count) = (0, 0);
        if driver_version(&mut version) != 0 || device_count(&mut count) != 0 {
            return None;
        }
        let capability = (0..count)
            .filter_map(|index| compute_capability(library, cuda_device(library, index)?))
            .max()?;
        Some((version as u32, capability))
    }
}

unsafe fn cuda_device(library: &Library, index: c_int) -> Option<c_int> {
    let device_get: Symbol<unsafe extern "system" fn(*mut c_int, c_int) -> c_int> =
        library.get(b"cuDeviceGet\0").ok()?;
    let mut device = 0;
    (device_get(&mut device, index) == 0).then_some(device)
}

/// compute capability의 주 번호 × 10 + 부 번호
unsafe fn compute_capability(library: &Library, device: c_int) -> Option<u32> {
    const COMPUTE_CAPABILITY_MAJOR: c_int = 75;
    const COMPUTE_CAPABILITY_MINOR: c_int = 76;
    let attribute: Symbol<unsafe extern "system" fn(*mut c_int, c_int, c_int) -> c_int> =
        library.get(b"cuDeviceGetAttribute\0").ok()?;
    let read = |kind| {
        let mut value = 0;
        (attribute(&mut value, kind, device) == 0).then_some(value as u32)
    };
    Some(read(COMPUTE_CAPABILITY_MAJOR)? * 10 + read(COMPUTE_CAPABILITY_MINOR)?)
}

unsafe fn cuda_devices() -> Option<Vec<(u32, String, bool)>> {
    let library = load_cuda()?;
    named_devices(
        library,
        b"cuDeviceGetCount\0",
        b"cuDeviceGetName\0",
        |index| {
            cuda_device(library, index).filter(|&device| {
                compute_capability(library, device) >= Some(CUDA_MIN_COMPUTE_CAPABILITY)
            })
        },
    )
}

unsafe fn hip_devices() -> Option<Vec<(u32, String, bool)>> {
    let library = load_library(if cfg!(windows) {
        &["amdhip64.dll", "amdhip64_6.dll"]
    } else {
        &["libamdhip64.so", "libamdhip64.so.6"]
    })?;
    named_devices(library, b"hipGetDeviceCount\0", b"hipDeviceGetName\0", Some)
}

/// CUDA와 HIP은 장치 수·이름 조회 함수의 형식이 같다.
unsafe fn named_devices(
    library: &Library,
    count_symbol: &[u8],
    name_symbol: &[u8],
    to_device: impl Fn(c_int) -> Option<c_int>,
) -> Option<Vec<(u32, String, bool)>> {
    let get_count: Symbol<unsafe extern "system" fn(*mut c_int) -> c_int> =
        library.get(count_symbol).ok()?;
    let get_name: Symbol<unsafe extern "system" fn(*mut c_char, c_int, c_int) -> c_int> =
        library.get(name_symbol).ok()?;

    let mut count = 0;
    if get_count(&mut count) != 0 {
        return None;
    }
    let mut devices = Vec::new();
    for index in 0..count {
        let mut buffer = [0u8; 256];
        let Some(device) = to_device(index) else {
            continue;
        };
        if get_name(buffer.as_mut_ptr().cast(), 255, device) != 0 {
            continue;
        }
        if let Some(name) = read_name(&buffer) {
            devices.push((index as u32, name, false));
        }
    }
    Some(devices)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hybrid_laptop() -> Vec<BackendDevice> {
        let mut devices = label_devices(
            BackendKind::Vulkan,
            vec![
                (0, "AMD Radeon 780M Graphics".to_string(), true),
                (1, "NVIDIA GeForce RTX 5060 Laptop GPU".to_string(), false),
            ],
        );
        devices.extend(label_devices(
            BackendKind::Cuda,
            vec![(0, "NVIDIA GeForce RTX 5060 Laptop GPU".to_string(), false)],
        ));
        devices
    }

    #[test]
    fn vulkan_uses_the_discrete_gpu_unless_another_one_is_selected() {
        let devices = hybrid_laptop();
        let env = |selected| gpu_env(&devices, BackendKind::Vulkan, selected);
        let vulkan = |index: &str| Some(("GGML_VK_VISIBLE_DEVICES", index.to_string()));

        assert_eq!(env(None), vulkan("1"));
        assert_eq!(env(Some("AMD Radeon 780M Graphics")), vulkan("0"));
        assert_eq!(env(Some("제거된 GPU")), vulkan("1"));

        let integrated_only = &devices[..1];
        assert_eq!(
            gpu_env(integrated_only, BackendKind::Vulkan, None),
            vulkan("0")
        );
    }

    #[test]
    fn cuda_uses_every_listed_gpu_unless_one_is_selected() {
        let devices = hybrid_laptop();
        // 1번 GPU는 실행 파일이 지원하지 않아 목록에서 빠진 경우
        let desktop = label_devices(
            BackendKind::Cuda,
            vec![
                (0, "RTX 4070".to_string(), false),
                (2, "RTX 3060".to_string(), false),
            ],
        );
        assert_eq!(
            gpu_env(&desktop, BackendKind::Cuda, None),
            Some(("CUDA_VISIBLE_DEVICES", "0,2".to_string()))
        );
        assert_eq!(gpu_env(&[], BackendKind::Cuda, None), None);
        assert_eq!(
            gpu_env(
                &devices,
                BackendKind::Cuda,
                Some("NVIDIA GeForce RTX 5060 Laptop GPU")
            ),
            Some(("CUDA_VISIBLE_DEVICES", "0".to_string()))
        );
        assert_eq!(gpu_env(&devices, BackendKind::Cpu, None), None);
    }

    #[test]
    fn gpus_with_the_same_name_can_be_told_apart() {
        let devices = label_devices(
            BackendKind::Cuda,
            vec![
                (0, "RTX 3090".to_string(), false),
                (1, "RTX 3090".to_string(), false),
            ],
        );
        assert_eq!(devices[1].name, "RTX 3090 #2");
        assert_eq!(
            gpu_env(&devices, BackendKind::Cuda, Some("RTX 3090 #2")),
            Some(("CUDA_VISIBLE_DEVICES", "1".to_string()))
        );
    }
}
