// cpp_devattr.cpp — D3D11 设备创建耗时的 C++ 对照。
//
// 目的：验证「硬件设备创建 265 ms」是驱动/系统层面的事，还是 Rust 栈导致的。
//
// 设计原则：与 Rust 版 q4_devattr 保持**逐参数一致**
//   - 同一个 D3D11CreateDevice（10 参数）
//   - 同一组 feature level：11_0, 10_0, 10_1（0xb100, 0xb000, 0xa000）
//   - 同一个 flags：D3D11_CREATE_DEVICE_BGRA_SUPPORT
//   - 同样测三次：首次 / 并发第二次 / 释放后重建
//   - 同样再测一次 WARP 作对照
//
// 计时用 QueryPerformanceCounter，与 Rust 版一致。
//
// 编译（见 build_cpp.ps1）：
//   cl /O2 /MT /GL /DNDEBUG cpp_devattr.cpp /link d3d11.lib dxgi.lib user32.lib kernel32.lib

#include <windows.h>
#include <d3d11.h>
#include <cstdio>
#include <vector>
#include <algorithm>

#pragma comment(lib, "d3d11.lib")
#pragma comment(lib, "dxgi.lib")

static LARGE_INTEGER g_freq;

static double ms_between(LARGE_INTEGER a, LARGE_INTEGER b) {
    return (double)(b.QuadPart - a.QuadPart) * 1000.0 / (double)g_freq.QuadPart;
}

static LARGE_INTEGER qpc() {
    LARGE_INTEGER t;
    QueryPerformanceCounter(&t);
    return t;
}

// 一次「建设备」的完整尝试。返回耗时（ms），失败返回负数。
static double create_device_once(D3D_DRIVER_TYPE type, ID3D11Device** out_dev, ID3D11DeviceContext** out_ctx, HRESULT* out_hr) {
    static const D3D_FEATURE_LEVEL levels[] = {
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_0,
        D3D_FEATURE_LEVEL_10_1,
    };
    D3D_FEATURE_LEVEL got = (D3D_FEATURE_LEVEL)0;
    ID3D11Device* dev = nullptr;
    ID3D11DeviceContext* ctx = nullptr;

    LARGE_INTEGER t0 = qpc();
    HRESULT hr = D3D11CreateDevice(
        nullptr,                 // default adapter
        type,
        nullptr,                 // no software rasterizer module
        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        levels,
        _countof(levels),
        D3D11_SDK_VERSION,
        &dev,
        &got,
        &ctx);
    LARGE_INTEGER t1 = qpc();

    if (out_hr) *out_hr = hr;
    if (SUCCEEDED(hr) && dev && ctx) {
        if (out_dev) *out_dev = dev; else dev->Release();
        if (out_ctx) *out_ctx = ctx; else ctx->Release();
        return ms_between(t0, t1);
    }
    if (dev) dev->Release();
    if (ctx) ctx->Release();
    if (out_dev) *out_dev = nullptr;
    if (out_ctx) *out_ctx = nullptr;
    return -1.0;
}

struct Stats { double min, p50, max, mean; };

static Stats summarize(std::vector<double> v) {
    std::sort(v.begin(), v.end());
    size_t n = v.size();
    double sum = 0;
    for (double x : v) sum += x;
    Stats s;
    s.min = v.empty() ? 0 : v.front();
    s.max = v.empty() ? 0 : v.back();
    s.mean = n ? sum / (double)n : 0;
    if (n == 0) { s.p50 = 0; }
    else if (n % 2 == 1) { s.p50 = v[(n - 1) / 2]; }
    else { s.p50 = (v[n / 2 - 1] + v[n / 2]) / 2.0; }
    return s;
}

int main(int argc, char** argv) {
    int runs = 30;
    if (argc > 1) {
        int r = atoi(argv[1]);
        if (r > 0) runs = r;
    }

    QueryPerformanceFrequency(&g_freq);

    printf("=== D3D11 设备创建耗时对照（C++ / MSVC）===\n");
    printf("样本数：%d\n", runs);

    // ---- 机器信息 ----
    OSVERSIONINFOEXW osvi = {};
    osvi.dwOSVersionInfoSize = sizeof(osvi);
    printf("\n[环境]\n");
    printf("  进程架构：%s\n", sizeof(void*) == 8 ? "x64" : "x86");

    IDXGIFactory1* factory = nullptr;
    HRESULT hrf = CreateDXGIFactory1(__uuidof(IDXGIFactory1), (void**)&factory);
    if (SUCCEEDED(hrf) && factory) {
        IDXGIAdapter1* ad = nullptr;
        for (UINT i = 0; factory->EnumAdapters1(i, &ad) == S_OK; ++i) {
            DXGI_ADAPTER_DESC1 d = {};
            if (SUCCEEDED(ad->GetDesc1(&d))) {
                printf("  适配器 %u：%ls\n", i, d.Description);
                printf("          专用显存 %.0f MB  Flags=0x%X%s\n",
                       (double)d.DedicatedVideoMemory / (1024.0 * 1024.0),
                       d.Flags,
                       (d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) ? " (SOFTWARE)" : "");
            }
            ad->Release();
            ad = nullptr;
        }
        factory->Release();
    } else {
        printf("  [警告] CreateDXGIFactory1 失败，无法枚举适配器\n");
    }

    // ---- 硬件设备：首次 / 并发 / 释放后 ----
    printf("\n[硬件驱动 D3D_DRIVER_TYPE_HARDWARE]\n");

    std::vector<double> first, concurrent, after_release;
    int fail_first = 0, fail_conc = 0, fail_rel = 0;
    HRESULT first_hr = S_OK;

    for (int i = 0; i < runs; ++i) {
        ID3D11Device* dev = nullptr;
        ID3D11DeviceContext* ctx = nullptr;
        HRESULT hr = S_OK;

        double t1 = create_device_once(D3D_DRIVER_TYPE_HARDWARE, &dev, &ctx, &hr);
        if (t1 < 0) { fail_first++; if (i == 0) first_hr = hr; }
        else { first.push_back(t1); }

        // 并发：第一个设备仍存活时再建
        ID3D11Device* dev2 = nullptr;
        ID3D11DeviceContext* ctx2 = nullptr;
        HRESULT hr2 = S_OK;
        double t2 = create_device_once(D3D_DRIVER_TYPE_HARDWARE, &dev2, &ctx2, &hr2);
        if (t2 < 0) fail_conc++; else concurrent.push_back(t2);

        // 释放前两个，再建第三个
        if (ctx2) ctx2->Release();
        if (dev2) dev2->Release();
        if (ctx) ctx->Release();
        if (dev) dev->Release();

        ID3D11Device* dev3 = nullptr;
        ID3D11DeviceContext* ctx3 = nullptr;
        HRESULT hr3 = S_OK;
        double t3 = create_device_once(D3D_DRIVER_TYPE_HARDWARE, &dev3, &ctx3, &hr3);
        if (t3 < 0) fail_rel++; else after_release.push_back(t3);
        if (ctx3) ctx3->Release();
        if (dev3) dev3->Release();
    }

    Stats s1 = summarize(first);
    Stats s2 = summarize(concurrent);
    Stats s3 = summarize(after_release);
    if (!first.empty())
        printf("  首次创建     : min=%.2f  p50=%.2f  mean=%.2f  max=%.2f  (n=%zu, 失败 %d)\n",
               s1.min, s1.p50, s1.mean, s1.max, first.size(), fail_first);
    else
        printf("  首次创建     : 全部失败 (HRESULT=0x%08X)\n", (unsigned)first_hr);

    if (!concurrent.empty())
        printf("  并发第二次   : min=%.2f  p50=%.2f  mean=%.2f  max=%.2f  (n=%zu, 失败 %d)\n",
               s2.min, s2.p50, s2.mean, s2.max, concurrent.size(), fail_conc);
    if (!after_release.empty())
        printf("  释放后重建   : min=%.2f  p50=%.2f  mean=%.2f  max=%.2f  (n=%zu, 失败 %d)\n",
               s3.min, s3.p50, s3.mean, s3.max, after_release.size(), fail_rel);

    // ---- WARP 对照 ----
    printf("\n[软件光栅化 D3D_DRIVER_TYPE_WARP]\n");
    std::vector<double> warp;
    int fail_warp = 0;
    for (int i = 0; i < runs; ++i) {
        ID3D11Device* dev = nullptr;
        ID3D11DeviceContext* ctx = nullptr;
        HRESULT hr = S_OK;
        double t = create_device_once(D3D_DRIVER_TYPE_WARP, &dev, &ctx, &hr);
        if (t < 0) fail_warp++; else warp.push_back(t);
        if (ctx) ctx->Release();
        if (dev) dev->Release();
    }
    Stats sw = summarize(warp);
    if (!warp.empty())
        printf("  首次创建     : min=%.2f  p50=%.2f  mean=%.2f  max=%.2f  (n=%zu, 失败 %d)\n",
               sw.min, sw.p50, sw.mean, sw.max, warp.size(), fail_warp);

    // ---- 对照结论 ----
    printf("\n[对照]\n");
    if (!first.empty() && !warp.empty()) {
        printf("  硬件 / WARP 倍数 = %.1f 倍\n", s1.p50 / sw.p50);
    }
    printf("\n提示：若硬件首次创建也在 200ms 以上，说明这是驱动层成本，与编程语言无关。\n");

    return 0;
}

