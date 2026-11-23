//! p1b_devsel — 验证「D3D11 设备创建 250 ms」是不是固定成本。
//!
//! 假设：D3D11CreateDevice 传 None 适配器 + HARDWARE 时，DXGI 会枚举所有适配器
//! （本机有 NVIDIA RTX 3090 与 GameViewer 虚拟显示器两个），每次枚举都可能触发
//! 驱动加载与探测；改成「预选高性能适配器 + Unknown 驱动类型」可能显著变快。
//!
//! 它同时回答第二个问题：**同一进程内重复创建设备是否仍然贵**——
//! 如果便宜，说明 250 ms 是一次性的加载/初始化成本，值得想办法躲开首帧；
//! 如果一样贵，说明是每次都要付的固定成本，只能异步加载。
//!
//! 用法：p1b_devsel [--variant default|highperf|warp|unknown]

use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_SDK_VERSION,
};
use windows::core::Interface;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIFactory6, DXGI_ADAPTER_FLAG_SOFTWARE,
    DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
};

mod clock {
    #[link(name = "kernel32")]
    extern "system" {
        pub fn QueryPerformanceCounter(lpcounter: *mut i64) -> i32;
        pub fn QueryPerformanceFrequency(lpfrequency: *mut i64) -> i32;
    }
    #[inline]
    pub fn qpc() -> i64 {
        let mut c: i64 = 0;
        unsafe { QueryPerformanceCounter(&mut c) };
        c
    }
    pub fn qpc_freq() -> i64 {
        let mut f: i64 = 0;
        unsafe { QueryPerformanceFrequency(&mut f) };
        f
    }
}

fn ms(freq: i64, a: i64, b: i64) -> f64 {
    (b - a) as f64 / freq as f64 * 1000.0
}

fn create_device(
    adapter: Option<&windows::Win32::Graphics::Dxgi::IDXGIAdapter>,
    driver: windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE,
) -> windows::core::Result<()> {
    let mut device: Option<ID3D11Device> = None;
    let mut ctx: Option<ID3D11DeviceContext> = None;
    // SAFETY: 适配器由调用方持有且存活到本调用结束；出参写栈上变量。
    unsafe {
        D3D11CreateDevice(
            adapter,
            driver,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )?;
    }
    let _ = (device, ctx);
    Ok(())
}

fn main() {
    let freq = clock::qpc_freq();
    let argv: Vec<String> = std::env::args().collect();
    let variant = argv
        .iter()
        .position(|a| a == "--variant")
        .and_then(|i| argv.get(i + 1))
        .map(|s| s.as_str())
        .unwrap_or("default");

    let t0 = clock::qpc();

    // ---- 1) 枚举适配器（DXGI 工厂创建 + 枚举本身也要计时）----------------
    let t_factory0 = clock::qpc();
    let factory: IDXGIFactory1 = match unsafe { CreateDXGIFactory1() } {
        Ok(f) => f,
        Err(e) => {
            eprintln!("CreateDXGIFactory1 失败: {e:?}");
            return;
        }
    };
    let t_factory1 = clock::qpc();

    let mut adapters: Vec<(String, IDXGIAdapter1, u32)> = Vec::new();
    let mut i: u32 = 0;
    loop {
        // SAFETY: 索引越界时返回 E_INVALIDARG 而非未定义行为。
        match unsafe { factory.EnumAdapters1(i) } {
            Ok(a) => {
                // SAFETY: GetDesc1 只写描述结构，窗口句柄不需要。
                let desc = unsafe { a.GetDesc1() }.unwrap_or_default();
                let name = String::from_utf16_lossy(
                    &desc.Description[..desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len())],
                );
                let flags = desc.Flags;
                adapters.push((name, a, flags));
                i += 1;
            }
            Err(_) => break,
        }
    }
    let t_enum = clock::qpc();

    // ---- 2) 选一个适配器 --------------------------------------------------
    // 选高性能适配器：先试 DXGI 1.6 的偏好接口，失败则退化为「第一个非软件适配器」。
    let mut chosen: Option<usize> = None;
    if variant == "highperf" || variant == "unknown" {
        if let Ok(f6) = factory.cast::<IDXGIFactory6>() {
            // SAFETY: 索引 0 的偏好查询，越界返回 Err。
            if let Ok(preferred) = unsafe { f6.EnumAdapterByGpuPreference::<windows::Win32::Graphics::Dxgi::IDXGIAdapter1>(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE) } {
                let pd = unsafe { preferred.GetDesc1() }.unwrap_or_default();
                let want = String::from_utf16_lossy(
                    &pd.Description[..pd.Description.iter().position(|&c| c == 0).unwrap_or(pd.Description.len())],
                );
                chosen = adapters.iter().position(|(n, _, _)| *n == want);
            }
        }
        if chosen.is_none() {
            chosen = adapters
                .iter()
                .position(|(_, _, f)| (*f & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) == 0);
        }
    }

    // ---- 3) 创建设备 ------------------------------------------------------
    let t_dev0 = clock::qpc();
    let (ok1, err1) = match variant {
        "default" => (create_device(None, D3D_DRIVER_TYPE_HARDWARE).is_ok(), ""),
        "warp" => (create_device(None, D3D_DRIVER_TYPE_WARP).is_ok(), ""),
        "highperf" => match chosen {
            Some(idx) => {
                let parent: windows::core::Result<windows::Win32::Graphics::Dxgi::IDXGIAdapter> = adapters[idx].1.cast();
                match parent {
                    Ok(pa) => (create_device(Some(&pa), D3D_DRIVER_TYPE_UNKNOWN).is_ok(), ""),
                    Err(_) => (false, "cast adapter failed"),
                }
            }
            None => (false, "no adapter chosen"),
        },
        "unknown" => (create_device(None, D3D_DRIVER_TYPE_UNKNOWN).is_ok(), "unknown+none"),
        _ => (false, "bad variant"),
    };
    let t_dev1 = clock::qpc();

    // ---- 4) 同进程内再建一次：区分「一次性加载」与「每次都要付」----------
    let t_dev2_0 = clock::qpc();
    let ok2 = create_device(None, D3D_DRIVER_TYPE_HARDWARE).is_ok();
    let t_dev2_1 = clock::qpc();

    println!(
        "{{\"probe\":\"p1b_devsel\",\"variant\":\"{}\",\"adapters\":[{}],\"factory_ms\":{:.3},\"enum_ms\":{:.3},\"device_create_ms\":{:.3},\"device_create_2nd_ms\":{:.3},\"total_ms\":{:.3},\"ok1\":{},\"ok2\":{},\"err\":\"{}\"}}",
        variant,
        adapters
            .iter()
            .map(|(n, _, f)| format!("{{\"name\":\"{}\",\"software\":{}}}", n.replace('"', "'"), (*f & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0))
            .collect::<Vec<_>>()
            .join(","),
        ms(freq, t_factory0, t_factory1),
        ms(freq, t_factory1, t_enum),
        ms(freq, t_dev0, t_dev1),
        ms(freq, t_dev2_0, t_dev2_1),
        ms(freq, t0, t_dev1),
        ok1,
        ok2,
        err1
    );
}



