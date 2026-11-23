// q4_devattr — D3D11 设备创建 240–280 ms 到底花在哪。
//
// 上一轮报告把它列为「三个候选假设待验」。本探针一次跑完全部可做的 A/B：
//
//   variant        说明                                                  预期
//   warp           D3D_DRIVER_TYPE_WARP（软件光栅化，Microsoft Basic Render）  最便宜
//   hardware       HARDWARE + 适配器 = NULL（DXGI 自己挑）                    最贵（现状）
//   hardware_gpu   HARDWARE + 显式指定第一个非软件适配器                        ? 
//   unknown_gpu    UNKNOWN  + 显式指定适配器（驱动类型由适配器决定）            ?
//   ref            UNKNOWN  + 显式 D3D_DRIVER_TYPE_REFERENCE                 скорее 便宜
//   null_type      HARDWARE + 但 flags=0（去掉 BGRA_SUPPORT）                  看 flag 是否有影响
//
// 每个 variant 都做两次创建，用来区分「一次性初始化」与「每次都要付」。
//
// 调用面刻意用裸 FFI（10 参数的正确签名），避免 windows crate 的抽象层影响计时。
//
// 用法：q4_devattr --variant <name>

#![allow(non_snake_case, non_camel_case_types, dead_code, unused_imports, unused_variables, unused_unsafe)]

use std::ffi::c_void;

mod w {
    use std::ffi::c_void;

    pub type HRESULT = i32;
    pub type HMODULE = isize;
    pub type HANDLE = isize;
    pub type FARPROC = *mut c_void;

    #[repr(C)]
    pub struct GUID { pub d1: u32, pub d2: u16, pub d3: u16, pub d4: [u8; 8] }

    // DXGI_ADAPTER_DESC1 的前 4 个字段就够我们判断是不是软件适配器
    #[repr(C)]
    pub struct DXGI_ADAPTER_DESC1 {
        pub Description: [u16; 128],
        pub VendorId: u32,
        pub DeviceId: u32,
        pub SubSysId: u32,
        pub Revision: u32,
        pub DedicatedVideoMemory: usize,
        pub DedicatedSystemMemory: usize,
        pub SharedSystemMemory: usize,
        pub AdapterLuid: [u8; 8],
        pub Flags: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn LoadLibraryW(n: *const u16) -> HMODULE;
        pub fn GetProcAddress(m: HMODULE, n: *const u8) -> FARPROC;
        pub fn QueryPerformanceCounter(c: *mut i64) -> i32;
        pub fn QueryPerformanceFrequency(f: *mut i64) -> i32;
    }

    // COM 对象我们只用裸指针 + vtable。
    // IDXGIFactory1: 0=QI 1=AddRef 2=Release 3=SetPrivateData 4=SetPrivateDataInterface
    //                5=GetPrivateData 6=GetParent 7=EnumAdapters 8=MakeWindowAssociation
    //                9=GetWindowAssociation 10=CreateSwapChain 11=CreateSoftwareAdapter
    //                12=EnumAdapters1 13=IsCurrent
    // IDXGIAdapter1:  12=GetDesc1
    pub const VT_RELEASE: usize = 2;
    pub const VT_FACTORY_ENUM_ADAPTERS1: usize = 12;
    // IDXGIAdapter1::GetDesc1 在 vtable 中是 slot 10（不是 12）—— 12 是 IDXGIFactory1::EnumAdapters1 的号。
    pub const VT_ADAPTER_GETDESC1: usize = 10;

    pub type CreateDXGIFactory1Fn = unsafe extern "system" fn(*const GUID, *mut *mut c_void) -> HRESULT;
    pub type D3D11CreateDeviceFn = unsafe extern "system" fn(
        *mut c_void, u32, *mut c_void, u32, *const i32, u32, u32,
        *mut *mut c_void, *mut u32, *mut *mut c_void,
    ) -> HRESULT;

    pub const D3D_DRIVER_TYPE_UNKNOWN: u32 = 0;
    pub const D3D_DRIVER_TYPE_HARDWARE: u32 = 1;
    pub const D3D_DRIVER_TYPE_REFERENCE: u32 = 2;
    pub const D3D_DRIVER_TYPE_WARP: u32 = 5;
    pub const D3D11_CREATE_DEVICE_BGRA_SUPPORT: u32 = 0x20;
    pub const D3D11_SDK_VERSION: u32 = 7;
    pub const DXGI_ADAPTER_FLAG_SOFTWARE: u32 = 0x2;

    // IID_IDXGIFactory1 = {770aae78-f26f-4dba-a829-253c83d1b387}
    pub const IID_IDXGIFACTORY1: GUID = GUID {
        d1: 0x770aae78, d2: 0xf26f, d3: 0x4dba,
        d4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
    };

    #[inline]
    pub fn qpc() -> i64 { let mut c = 0i64; unsafe { QueryPerformanceCounter(&mut c) }; c }
    pub fn freq() -> i64 { let mut f = 0i64; unsafe { QueryPerformanceFrequency(&mut f) }; f }
    pub fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() }
    pub fn bytes(s: &str) -> Vec<u8> { s.bytes().chain(std::iter::once(0)).collect() }

    pub unsafe fn vtbl_call<T>(obj: *mut c_void, slot: usize) -> T {
        let vt = *(obj as *mut *mut *mut c_void);
        std::mem::transmute_copy::<*mut c_void, T>(&*vt.add(slot))
    }
    pub unsafe fn release(obj: *mut c_void) {
        if obj.is_null() { return; }
        let f: unsafe extern "system" fn(*mut c_void) -> u32 = vtbl_call(obj, VT_RELEASE);
        let _ = f(obj);
    }
}

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    let variant = argv.iter().position(|a| a == "--variant")
        .and_then(|i| argv.get(i + 1)).cloned().unwrap_or_else(|| "hardware".into());
    let freq = w::freq();
    let ms = |a: i64, b: i64| (b - a) as f64 / freq as f64 * 1000.0;

    unsafe {
        let t0 = w::qpc();

        // 1) 抓 dxgi!CreateDXGIFactory1
        let dxgi = w::LoadLibraryW(w::wide("dxgi.dll").as_ptr());
        let mk_factory: w::CreateDXGIFactory1Fn =
            std::mem::transmute(w::GetProcAddress(dxgi, w::bytes("CreateDXGIFactory1").as_ptr()));

        let t_f0 = w::qpc();
        let mut factory: *mut c_void = std::ptr::null_mut();
        let hr = mk_factory(&w::IID_IDXGIFACTORY1, &mut factory);
        let t_f1 = w::qpc();
        if hr < 0 || factory.is_null() {
            println!("{{\"probe\":\"q4_devattr\",\"variant\":\"{}\",\"error\":\"CreateDXGIFactory1 failed 0x{:X}\"}}", variant, hr);
            return;
        }

        // 2) 枚举适配器
        let t_e0 = w::qpc();
        let mut adapters: Vec<*mut c_void> = Vec::new();
        let mut names: Vec<String> = Vec::new();
        let mut flags: Vec<u32> = Vec::new();
        for i in 0..8u32 {
            let enum_fn: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> w::HRESULT =
                w::vtbl_call(factory, w::VT_FACTORY_ENUM_ADAPTERS1);
            let mut a: *mut c_void = std::ptr::null_mut();
            if enum_fn(factory, i, &mut a) < 0 || a.is_null() { break; }
            let getdesc: unsafe extern "system" fn(*mut c_void, *mut w::DXGI_ADAPTER_DESC1) -> w::HRESULT =
                w::vtbl_call(a, w::VT_ADAPTER_GETDESC1);
            let mut d: w::DXGI_ADAPTER_DESC1 = std::mem::zeroed();
            if getdesc(a, &mut d) >= 0 {
                let n = d.Description.iter().position(|&c| c == 0).unwrap_or(0);
                names.push(String::from_utf16_lossy(&d.Description[..n]));
                flags.push(d.Flags);
            } else {
                names.push(String::from("?"));
                flags.push(0);
            }
            adapters.push(a);
        }
        let t_e1 = w::qpc();

        // 3) 选适配器：优先第一个「非软件」的；本机已知 SOFTWARE flag 不可靠，
        //    所以再补一条规则：名字里含 "NVIDIA"/"AMD"/"Intel" 的优先。
        let pick = names.iter().position(|n| {
            n.contains("NVIDIA") || n.contains("AMD") || n.contains("Intel")
        }).or_else(|| flags.iter().position(|f| (*f & w::DXGI_ADAPTER_FLAG_SOFTWARE) == 0));

        // 4) 建设备
        let d3d = w::LoadLibraryW(w::wide("d3d11.dll").as_ptr());
        let create: w::D3D11CreateDeviceFn =
            std::mem::transmute(w::GetProcAddress(d3d, w::bytes("D3D11CreateDevice").as_ptr()));

        let adapter_ptr: *mut c_void = pick.map(|i| adapters[i]).unwrap_or(std::ptr::null_mut());
        let (driver_type, adapter_ptr, dev_flags): (u32, *mut c_void, u32) = match variant.as_str() {
            "warp"        => (w::D3D_DRIVER_TYPE_WARP, std::ptr::null_mut(), w::D3D11_CREATE_DEVICE_BGRA_SUPPORT),
            "reference"   => (w::D3D_DRIVER_TYPE_REFERENCE, std::ptr::null_mut(), w::D3D11_CREATE_DEVICE_BGRA_SUPPORT),
            "hardware_gpu" => (w::D3D_DRIVER_TYPE_HARDWARE, adapter_ptr, w::D3D11_CREATE_DEVICE_BGRA_SUPPORT),
            "unknown_gpu" => (w::D3D_DRIVER_TYPE_UNKNOWN, adapter_ptr, w::D3D11_CREATE_DEVICE_BGRA_SUPPORT),
            "no_bgra"     => (w::D3D_DRIVER_TYPE_HARDWARE, std::ptr::null_mut(), 0),
            _             => (w::D3D_DRIVER_TYPE_HARDWARE, std::ptr::null_mut(), w::D3D11_CREATE_DEVICE_BGRA_SUPPORT),
        };

        let levels: [i32; 3] = [0xb100, 0xb000, 0xa000];
        let t_d0 = w::qpc();
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        let mut got: u32 = 0;
        let hr1 = create(
            adapter_ptr, driver_type, std::ptr::null_mut(), dev_flags,
            levels.as_ptr(), levels.len() as u32, w::D3D11_SDK_VERSION,
            &mut dev, &mut got, &mut ctx,
        );
        let t_d1 = w::qpc();
        let ok1 = hr1 >= 0 && !dev.is_null();

        // 5) 同进程第二次创建（同一组参数）
        let t_d2 = w::qpc();
        let mut dev2: *mut c_void = std::ptr::null_mut();
        let mut ctx2: *mut c_void = std::ptr::null_mut();
        let mut got2: u32 = 0;
        let hr2 = create(
            adapter_ptr, driver_type, std::ptr::null_mut(), dev_flags,
            levels.as_ptr(), levels.len() as u32, w::D3D11_SDK_VERSION,
            &mut dev2, &mut got2, &mut ctx2,
        );
        let t_d3 = w::qpc();
        let ok2 = hr2 >= 0 && !dev2.is_null();

        // 6) 第三种：先释放第一个设备，再建第三个。
        //    用来区分「并发建设备（便宜）」与「释放后重建（贵）」——
        //    后者才是真实场景：用户关掉一个文档窗口后重开。
        w::release(ctx2); w::release(dev2);
        w::release(ctx);  w::release(dev);
        let t_d4 = w::qpc();
        let mut dev3: *mut c_void = std::ptr::null_mut();
        let mut ctx3: *mut c_void = std::ptr::null_mut();
        let mut got3: u32 = 0;
        let hr3 = create(
            adapter_ptr, driver_type, std::ptr::null_mut(), dev_flags,
            levels.as_ptr(), levels.len() as u32, w::D3D11_SDK_VERSION,
            &mut dev3, &mut got3, &mut ctx3,
        );
        let t_d5 = w::qpc();
        let ok3 = hr3 >= 0 && !dev3.is_null();
        w::release(ctx3); w::release(dev3);
        for a in &adapters { w::release(*a); }
        w::release(factory);

        println!(
            "{{\"probe\":\"q4_devattr\",\"variant\":\"{}\",\
             \"factory_ms\":{:.2},\"enum_ms\":{:.2},\
             \"device_create_ms\":{:.2},\"device_create_2nd_ms\":{:.2},\
             \"to_device_ready_ms\":{:.2},\"device_create_after_release_ms\":{:.2},\"ok3\":{},\
             \"ok1\":{},\"ok2\":{},\"feature_level\":{},\
             \"adapters\":[{}]}}",
            variant,
            ms(t_f0, t_f1), ms(t_e0, t_e1),
            ms(t_d0, t_d1), ms(t_d2, t_d3),
            ms(t0, t_d1),
            ms(t_d4, t_d5), ok3,
            ok1, ok2, got,
            names.iter().zip(flags.iter())
                 .map(|(n, f)| format!("{{\"name\":\"{}\",\"software\":{}}}", n.replace('"', "'"), (*f & w::DXGI_ADAPTER_FLAG_SOFTWARE) != 0))
                 .collect::<Vec<_>>().join(",")
        );
    }
}





