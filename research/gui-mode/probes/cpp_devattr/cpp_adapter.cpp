// cpp_adapter.cpp — 适配器选择方式对 D3D11 设备创建耗时的影响（补测）
//
// 背景：Avalonia PR #16035 报告「手动选择显式适配器」能省 40–50 ms，
// 因为他们原来用 D3D_DRIVER_TYPE_UNKNOWN 且不指定适配器，运行时要去猜驱动类型。
// 我们之前的 C++ 探针只测了 pAdapter = nullptr 的情形，没有测显式适配器路径。
//
// 本探针补齐 4 个组合（外加 WARP 对照）：
//
//   A  无适配器 + HARDWARE      DXGI 枚举第一个适配器后自己判断
//   B  无适配器 + UNKNOWN       ← Avalonia 说这条最慢（运行时要去猜驱动类型）
//   C  显式适配器 + UNKNOWN     ← 文档规定的正确组合（pAdapter 非空时必须 UNKNOWN）
//   D  显式适配器 + HARDWARE    ← 文档说这是错误组合，应返回 E_INVALIDARG，用来验证
//
// 每个组合跑 N 轮，报 min/p50/max，并报告成功/失败与首个 HRESULT。
//
// 编译见 build_cpp_adapter.ps1

#include <windows.h>
#include <d3d11.h>
#include <dxgi1_6.h>
#include <cstdio>
#include <vector>
#include <algorithm>

#pragma comment(lib, "d3d11.lib")
#pragma comment(lib, "dxgi.lib")

static LARGE_INTEGER g_freq;

static double ms_between(LARGE_INTEGER a, LARGE_INTEGER b) {
    return (double)(b.QuadPart - a.QuadPart) * 1000.0 / (double)g_freq.QuadPart;
}
static LARGE_INTEGER qpc() { LARGE_INTEGER t; QueryPerformanceCounter(&t); return t; }

struct Stats { double min, p50, max, mean; int n; };

static Stats summarize(const std::vector<double>& in) {
    std::vector<double> v = in;
    std::sort(v.begin(), v.end());
    Stats s{0, 0, 0, 0, (int)v.size()};
    if (v.empty()) return s;
    double sum = 0; for (double x : v) sum += x;
    s.min = v.front(); s.max = v.back(); s.mean = sum / (double)v.size();
    size_t n = v.size();
    s.p50 = (n % 2 == 1) ? v[(n - 1) / 2] : (v[n / 2 - 1] + v[n / 2]) / 2.0;
    return s;
}

// 一次设备创建。返回耗时 ms（失败返回 -1），并通过 out_hr 返回 HRESULT。
static double create_once(IDXGIAdapter* adapter, D3D_DRIVER_TYPE type, HRESULT* out_hr) {
    static const D3D_FEATURE_LEVEL levels[] = {
        D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    };
    D3D_FEATURE_LEVEL got = (D3D_FEATURE_LEVEL)0;
    ID3D11Device* dev = nullptr;
    ID3D11DeviceContext* ctx = nullptr;

    LARGE_INTEGER t0 = qpc();
    HRESULT hr = D3D11CreateDevice(
        adapter, type, nullptr, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
        levels, _countof(levels), D3D11_SDK_VERSION, &dev, &got, &ctx);
    LARGE_INTEGER t1 = qpc();

    if (out_hr) *out_hr = hr;
    if (ctx) ctx->Release();
    if (dev) dev->Release();

    return SUCCEEDED(hr) ? ms_between(t0, t1) : -1.0;
}

static void run_case(const char* label, IDXGIAdapter* adapter, D3D_DRIVER_TYPE type, int runs,
                     IDXGIAdapter* adapter_per_iter) {
    std::vector<double> ds;
    int fail = 0;
    HRESULT first_hr = S_OK;

    for (int i = 0; i < runs; ++i) {
        // 每次都释放上一个设备（不保持并存），符合「冷到热」的真实场景
        HRESULT hr = S_OK;
        double t = create_once(adapter, type, &hr);
        if (t < 0) { fail++; if (fail == 1) first_hr = hr; }
        else ds.push_back(t);
    }

    Stats s = summarize(ds);
    if (!ds.empty()) {
        printf("  %-28s n=%2d  min=%8.2f  p50=%8.2f  mean=%8.2f  max=%8.2f  失败=%d\n",
               label, s.n, s.min, s.p50, s.mean, s.max, fail);
    } else {
        printf("  %-28s 全部失败  HRESULT=0x%08X\n", label, (unsigned)first_hr);
    }
}

int main(int argc, char** argv) {
    int runs = 30;
    if (argc > 1) { int r = atoi(argv[1]); if (r > 0) runs = r; }

    QueryPerformanceFrequency(&g_freq);

    printf("=== 适配器选择方式对 D3D11 设备创建的影响（C++ / MSVC）===\n");
    printf("样本数：%d（每轮独立创建并释放，不复用）\n\n", runs);

    // 拿工厂 + 第一个非软件适配器
    IDXGIFactory6* f6 = nullptr;
    IDXGIAdapter1* chosen = nullptr;
    int chosenIndex = -1;
    if (FAILED(CreateDXGIFactory1(__uuidof(IDXGIFactory6), (void**)&f6)) || !f6) {
        printf("[错误] CreateDXGIFactory1 失败\n");
        return 1;
    }

    printf("[适配器列表]\n");
    {
        IDXGIAdapter1* ad = nullptr;
        for (UINT i = 0; f6->EnumAdapters1(i, &ad) == S_OK; ++i) {
            DXGI_ADAPTER_DESC1 d = {};
            if (SUCCEEDED(ad->GetDesc1(&d))) {
                bool isSoft = (d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0;
                printf("  #%u  %-40ls  VendorId=0x%04X  显存=%.0fMB%s\n",
                       i, d.Description, d.VendorId,
                       (double)d.DedicatedVideoMemory / (1024.0 * 1024.0),
                       isSoft ? "  [SOFTWARE]" : "");
                // 选第一个非软件适配器
                if (!isSoft && !chosen) {
                    chosen = ad;
                    ad->AddRef();   // 我们自己持有一份
                    chosenIndex = (int)i;
                }
            }
            ad->Release();
            ad = nullptr;
        }
    }
    printf("\n选定适配器：#%d\n\n", chosenIndex);

    printf("[四个组合]\n");
    // A：无适配器 + HARDWARE
    run_case("A null+HARDWARE", nullptr, D3D_DRIVER_TYPE_HARDWARE, runs, nullptr);
    // B：无适配器 + UNKNOWN（Avalonia 说这条慢）
    run_case("B null+UNKNOWN", nullptr, D3D_DRIVER_TYPE_UNKNOWN, runs, nullptr);
    // C：显式适配器 + UNKNOWN（文档规定的正确组合）
    if (chosen) run_case("C adapter+UNKNOWN", chosen, D3D_DRIVER_TYPE_UNKNOWN, runs, nullptr);
    // D：显式适配器 + HARDWARE（文档说应失败，用来验证）
    if (chosen) run_case("D adapter+HARDWARE", chosen, D3D_DRIVER_TYPE_HARDWARE, runs, nullptr);

    printf("\n[WARP 对照]\n");
    run_case("E null+WARP", nullptr, D3D_DRIVER_TYPE_WARP, runs, nullptr);

    if (chosen) chosen->Release();
    if (f6) f6->Release();

    printf("\n说明：\n");
    printf("  - 组合 D 预期返回 E_INVALIDARG(0x80070057)：pAdapter 非空时 DriverType 必须是 UNKNOWN。\n");
    printf("  - 组合 B 若明显慢于 A/C，说明运行时在猜驱动类型 —— 与 Avalonia PR #16035 一致。\n");
    return 0;
}
