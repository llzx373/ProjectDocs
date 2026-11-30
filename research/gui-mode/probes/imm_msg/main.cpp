#include <windows.h>
#include <imm.h>
#include <cstdio>
#include <string>
#include <vector>

#pragma comment(lib, "imm32.lib")
#pragma comment(lib, "user32.lib")
#pragma comment(lib, "gdi32.lib")
#pragma comment(lib, "kernel32.lib")

static HWND g_hwnd = nullptr;
static std::wstring g_text;
static std::wstring g_composition;
static std::wstring g_pending;
static std::wstring g_out = L"imm-msg-probe.txt";
static HBITMAP g_bitmap = nullptr;
static unsigned g_position_queries = 0;

static bool variant(const wchar_t* name) {
    wchar_t value[8]{};
    return GetEnvironmentVariableW(name, value, 8) > 0;
}

static std::string utf8(const std::wstring& value) {
    if (value.empty()) return {};
    const int size = WideCharToMultiByte(CP_UTF8, 0, value.data(), static_cast<int>(value.size()), nullptr, 0, nullptr, nullptr);
    std::string out(size, '\0');
    WideCharToMultiByte(CP_UTF8, 0, value.data(), static_cast<int>(value.size()), &out[0], size, nullptr, nullptr);
    return out;
}

static void log(const char* event, const std::string& detail = {}) {
    static ULONGLONG started = GetTickCount64();
    std::fprintf(stderr, "%llu\t%s\t%s\n", static_cast<unsigned long long>(GetTickCount64() - started), event, detail.c_str());
    std::fflush(stderr);
}

static const char* message_name(UINT msg) {
    switch (msg) {
        case WM_ACTIVATE: return "WM_ACTIVATE";
        case WM_SETFOCUS: return "WM_SETFOCUS";
        case WM_KILLFOCUS: return "WM_KILLFOCUS";
        case WM_INPUTLANGCHANGEREQUEST: return "WM_INPUTLANGCHANGEREQUEST";
        case WM_INPUTLANGCHANGE: return "WM_INPUTLANGCHANGE";
        case WM_KEYDOWN: return "WM_KEYDOWN";
        case WM_KEYUP: return "WM_KEYUP";
        case WM_CHAR: return "WM_CHAR";
        case WM_SYSKEYDOWN: return "WM_SYSKEYDOWN";
        case WM_SYSKEYUP: return "WM_SYSKEYUP";
        case WM_SYSCHAR: return "WM_SYSCHAR";
        case WM_IME_STARTCOMPOSITION: return "WM_IME_STARTCOMPOSITION";
        case WM_IME_ENDCOMPOSITION: return "WM_IME_ENDCOMPOSITION";
        case WM_IME_COMPOSITION: return "WM_IME_COMPOSITION";
        case WM_IME_SETCONTEXT: return "WM_IME_SETCONTEXT";
        case WM_IME_NOTIFY: return "WM_IME_NOTIFY";
        case WM_IME_CONTROL: return "WM_IME_CONTROL";
        case WM_IME_COMPOSITIONFULL: return "WM_IME_COMPOSITIONFULL";
        case WM_IME_SELECT: return "WM_IME_SELECT";
        case WM_IME_CHAR: return "WM_IME_CHAR";
        case WM_IME_REQUEST: return "WM_IME_REQUEST";
        case WM_IME_KEYDOWN: return "WM_IME_KEYDOWN";
        case WM_IME_KEYUP: return "WM_IME_KEYUP";
        default: return nullptr;
    }
}

static bool interesting(UINT msg) {
    return message_name(msg) != nullptr;
}

static void log_message(UINT msg, WPARAM wp, LPARAM lp) {
    if (!interesting(msg)) return;
    char detail[256];
    std::snprintf(detail, sizeof(detail), "msg=0x%04x wparam=0x%llx lparam=0x%llx", msg,
                  static_cast<unsigned long long>(wp), static_cast<unsigned long long>(lp));
    log(message_name(msg), detail);
}

static std::wstring composition_string(HIMC himc, DWORD flag) {
    const LONG bytes = ImmGetCompositionStringW(himc, flag, nullptr, 0);
    if (bytes <= 0) return {};
    std::vector<wchar_t> buffer(bytes / sizeof(wchar_t));
    const LONG read = ImmGetCompositionStringW(himc, flag, buffer.data(), bytes);
    if (read <= 0) return {};
    return std::wstring(buffer.data(), read / sizeof(wchar_t));
}

static void log_imm_status() {
    HIMC himc = ImmGetContext(g_hwnd);
    if (!himc) {
        log("imm-status", "ctx_null=true");
        return;
    }
    const BOOL open = ImmGetOpenStatus(himc);
    DWORD conversion = 0, sentence = 0;
    const BOOL ok = ImmGetConversionStatus(himc, &conversion, &sentence);
    ImmReleaseContext(g_hwnd, himc);
    char detail[160];
    std::snprintf(detail, sizeof(detail), "open=%d conversion=0x%x sentence=0x%x ok=%d", open, conversion, sentence, ok);
    log("imm-status", detail);
}

static void place_caret() {
    HIMC himc = ImmGetContext(g_hwnd);
    if (!himc) return;
    const bool project_forms = variant(L"IMM_PROBE_PROJECT_FORMS");
    COMPOSITIONFORM form{};
    form.dwStyle = project_forms ? CFS_POINT : CFS_FORCE_POSITION;
    form.ptCurrentPos = POINT{40, 68};
    ImmSetCompositionWindow(himc, &form);
    CANDIDATEFORM candidate{};
    candidate.dwIndex = 0;
    candidate.dwStyle = project_forms ? CFS_CANDIDATEPOS : CFS_EXCLUDE;
    candidate.ptCurrentPos = POINT{40, 68};
    if (project_forms) {
        ClientToScreen(g_hwnd, &candidate.ptCurrentPos);
    } else {
        candidate.rcArea = RECT{40, 40, 42, 68};
    }
    ImmSetCandidateWindow(himc, &candidate);
    ImmReleaseContext(g_hwnd, himc);
    SetCaretPos(40, 40);
}

static void write_output() {
    const std::string bytes = utf8(g_text);
    FILE* file = nullptr;
    if (_wfopen_s(&file, g_out.c_str(), L"wb") == 0 && file) {
        std::fwrite(bytes.data(), 1, bytes.size(), file);
        std::fclose(file);
    }
}

static LRESULT answer_ime_request(WPARAM wp, LPARAM lp) {
    if (wp != IMR_QUERYCHARPOSITION || !lp) {
        return DefWindowProcW(g_hwnd, WM_IME_REQUEST, wp, lp);
    }
    auto* info = reinterpret_cast<IMECHARPOSITION*>(lp);
    ++g_position_queries;
    const bool bad = variant(L"IMM_PROBE_BAD_START") && g_position_queries <= 4;
    POINT pt = bad ? POINT{-31888, -31992} : POINT{40, 40};
    POINT origin = bad ? POINT{-32000, -32000} : POINT{};
    RECT client{};
    if (bad) {
        client = RECT{0, 0, 314, 50};
    } else {
        ClientToScreen(g_hwnd, &pt);
        ClientToScreen(g_hwnd, &origin);
        GetClientRect(g_hwnd, &client);
    }
    info->dwSize = sizeof(IMECHARPOSITION);
    info->dwCharPos = variant(L"IMM_PROBE_PREFILL") ? 0 : static_cast<DWORD>(g_text.size());
    info->pt = pt;
    info->cLineHeight = bad ? 40 : 28;
    info->rcDocument = RECT{origin.x, origin.y, origin.x + client.right, origin.y + client.bottom};
    char detail[160];
    std::snprintf(detail, sizeof(detail), "pt=(%ld,%ld) line_h=28 char_pos=%zu", pt.x, pt.y, g_text.size());
    log("ime-req", detail);
    return 1;
}

static LRESULT on_composition(LPARAM lp) {
    HIMC himc = ImmGetContext(g_hwnd);
    if (!himc) return 0;
    if (lp & GCS_COMPSTR) {
        g_composition = composition_string(himc, GCS_COMPSTR);
        log("ime-comp", "interim=[" + utf8(g_composition) + "]");
    }
    if (lp & GCS_RESULTSTR) {
        const std::wstring result = composition_string(himc, GCS_RESULTSTR);
        log("ime-result", "result=[" + utf8(result) + "]");
        g_text += result;
        g_pending = result;
        g_composition.clear();
    }
    ImmReleaseContext(g_hwnd, himc);
    place_caret();
    InvalidateRect(g_hwnd, nullptr, TRUE);
    return 0;
}

static LRESULT CALLBACK wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    log_message(msg, wp, lp);
    switch (msg) {
        case WM_SETFOCUS: {
            ImmAssociateContextEx(hwnd, nullptr, IACE_DEFAULT);
            log_imm_status();
            if (!g_bitmap) {
                const DWORD bits = 0;
                g_bitmap = CreateBitmap(2, 2, 1, 1, &bits);
                CreateCaret(hwnd, g_bitmap, 0, 0);
            }
            ShowCaret(hwnd);
            place_caret();
            return 0;
        }
        case WM_KILLFOCUS:
            HideCaret(hwnd);
            return 0;
        case WM_IME_REQUEST:
            return answer_ime_request(wp, lp);
        case WM_IME_STARTCOMPOSITION:
            g_composition.clear();
            place_caret();
            return 0;
        case WM_IME_COMPOSITION:
            return on_composition(lp);
        case WM_IME_ENDCOMPOSITION:
            g_composition.clear();
            return 0;
        case WM_CHAR: {
            const wchar_t unit = static_cast<wchar_t>(wp & 0xffff);
            if (!g_pending.empty() && g_pending.front() == unit) {
                g_pending.erase(g_pending.begin());
                return 0;
            }
            if (unit >= 0x20 || unit == L'\t' || unit == L'\r' || unit == L'\n') {
                g_text.push_back(unit);
                InvalidateRect(hwnd, nullptr, TRUE);
            }
            return 0;
        }
        case WM_KEYDOWN:
            if (wp == VK_PROCESSKEY) log_imm_status();
            if (wp == VK_PROCESSKEY && variant(L"IMM_PROBE_SWALLOW_PROCESSKEY")) return 0;
            if (wp == VK_ESCAPE) {
                DestroyWindow(hwnd);
                return 0;
            }
            if (wp == 'S' && (GetKeyState(VK_CONTROL) & 0x8000)) {
                write_output();
                return 0;
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        case WM_PAINT: {
            PAINTSTRUCT ps{};
            HDC hdc = BeginPaint(hwnd, &ps);
            RECT rect{40, 40, 850, 320};
            const std::wstring shown = g_text + g_composition;
            if (shown.empty()) {
                const wchar_t prompt[] = L"Native IMM probe: nihao + space";
                DrawTextW(hdc, prompt, -1, &rect, DT_LEFT | DT_TOP | DT_NOPREFIX | DT_SINGLELINE);
            } else {
                DrawTextW(hdc, shown.data(), static_cast<int>(shown.size()), &rect,
                          DT_LEFT | DT_TOP | DT_NOPREFIX | DT_SINGLELINE);
            }
            EndPaint(hwnd, &ps);
            return 0;
        }
        case WM_TIMER:
            if (wp == 2) {
                place_caret();
                InvalidateRect(hwnd, nullptr, TRUE);
                return 0;
            }
            DestroyWindow(hwnd);
            return 0;
        case WM_CLOSE:
            DestroyWindow(hwnd);
            return 0;
        case WM_DESTROY:
            write_output();
            if (g_bitmap) {
                DeleteObject(g_bitmap);
                g_bitmap = nullptr;
            }
            DestroyCaret();
            PostQuitMessage(0);
            return 0;
        default:
            return DefWindowProcW(hwnd, msg, wp, lp);
    }
}

static std::wstring argument(const wchar_t* name, const std::wstring& fallback) {
    const int count = __argc;
    for (int i = 1; i + 1 < count; ++i) {
        if (std::wstring(__wargv[i]) == name) return __wargv[i + 1];
    }
    return fallback;
}

int WINAPI wWinMain(HINSTANCE instance, HINSTANCE, PWSTR, int show) {
    wchar_t module_path[MAX_PATH]{}, working_dir[MAX_PATH]{};
    GetModuleFileNameW(nullptr, module_path, MAX_PATH);
    GetCurrentDirectoryW(MAX_PATH, working_dir);
    log("process", "exe=[" + utf8(module_path) + "] cwd=[" + utf8(working_dir) + "]");
    if (variant(L"IMM_PROBE_PREFILL")) g_text = L"原生 IMM 对照";
    if (variant(L"IMM_PROBE_DPI")) {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    const bool popup = variant(L"IMM_PROBE_POPUP");
    const bool subclass = variant(L"IMM_PROBE_SUBCLASS");
    g_out = argument(L"--out", g_out);
    const int seconds = _wtoi(argument(L"--seconds", L"30").c_str());
    const wchar_t* class_name = L"NativeImmMessageProbe";
    WNDCLASSW wc{};
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = subclass ? DefWindowProcW : wndproc;
    wc.hInstance = instance;
    wc.hbrBackground = reinterpret_cast<HBRUSH>(COLOR_WINDOW + 1);
    wc.lpszClassName = class_name;
    RegisterClassW(&wc);
    const DWORD style = popup ? WS_POPUP | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX : WS_OVERLAPPEDWINDOW;
    g_hwnd = CreateWindowExW(0, class_name, L"TsfMinProbe — Native IMM message probe",
                             style, CW_USEDEFAULT, CW_USEDEFAULT, 900, 400,
                             nullptr, nullptr, instance, nullptr);
    if (!g_hwnd) return 1;
    if (subclass) SetWindowLongPtrW(g_hwnd, GWLP_WNDPROC, reinterpret_cast<LONG_PTR>(wndproc));
    ShowWindow(g_hwnd, show);
    SetTimer(g_hwnd, 1, seconds * 1000, nullptr);
    if (variant(L"IMM_PROBE_REPAINT")) SetTimer(g_hwnd, 2, 16, nullptr);
    MSG msg{};
    while (GetMessageW(&msg, nullptr, 0, 0) > 0) {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    return 0;
}
