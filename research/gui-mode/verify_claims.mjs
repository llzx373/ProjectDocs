// verify_claims.mjs — 把报告里引用的每一个数字对回数据文件。
//
// 为什么需要它：报告是人写的，数据是机器产出的。没有自动校验，
// 「报告说 47.72，数据说 54.37」这种漂移会在几个月后才被发现。
//
// 校验三件事：
//   1. 报告中确实出现了这个数字（说明我在写，不是在编）
//   2. 这个数字等于数据里的对应统计量（说明没写错）
//   3. 派生量（差值、占比）重算后一致（说明算术没错）
//
// 用法：node verify_claims.mjs
// 退出码：0 全部通过；1 有失配。

import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const here = dirname(fileURLToPath(import.meta.url));
const DATA = process.env.GDVM_DATA ?? 'data/gui-baseline-20261123_215823.json';
const dataFile = join(here, DATA);
const reportFile = join(here, 'GUI-DEV-MODE.md');

const data = JSON.parse(readFileSync(dataFile, 'utf8'));
const report = readFileSync(reportFile, 'utf8');
const S = data.summary;

const g = stat('p1c_scanout');
const w = stat('p1_d3d11');
const l = stat('p1d_lazy');
const b = stat('p1b_devsel');

function stat(probe) {
  const p = S[probe];
  if (!p) throw new Error(`数据里没有探针 ${probe}`);
  return (field, kind) => {
    const f = p[field];
    if (!f) throw new Error(`探针 ${probe} 没有字段 ${field}`);
    return f[kind];
  };
}

const r1 = (x) => Math.round(x * 10) / 10;
const r2 = (x) => Math.round(x * 100) / 100;

// 派生量：报告里写出来的数字，必须等于用它标注的算式算出来的值
const deviceChain = r2(w('device_create_ms', 'p50') + w('swapchain_create_ms', 'p50'));
const unrelated = r2(w('internal_ms', 'p50') - deviceChain);
const chainShare = Math.round((deviceChain / w('internal_ms', 'p50')) * 100);
const unrelatedShare = Math.round((unrelated / w('internal_ms', 'p50')) * 100);
const gdiNoDwm = r2(g('internal_ms', 'p50') - g('dwm_flush_ms', 'p50'));
const gdiChrome = r2(g('create_window_ms', 'p50') + g('show_ms', 'p50') + g('gdi_draw_ms', 'p50'));
const lazyToGpuDelta = r2(l('first_gpu_present_ms', 'p50') - l('first_gdi_commit_ms', 'p50'));
const budgetLeft = r2(60 - l('first_gdi_commit_ms', 'p50'));

// 每条：label / 报告里应当出现的文本 / 数据算出的值 / 容差
const checks = [
  // ---- §0 摘要 ----
  { label: '摘要：GDI 到首帧区间', text: '40.9–77.8 ms', data: g('internal_ms','min') + "–" + g('internal_ms','max') + " ms", tol: 0.05 },
  { label: '摘要：设备创建设计值区间', text: '231–251 ms', data: `${Math.floor(w('device_create_ms','min'))}–${Math.ceil(w('device_create_ms','max'))} ms` },

  // ---- §3.1 主表 ----
  { label: '3.1 GDI 注册窗口类', text: '0.20', data: g('register_ms', 'p50') },
  { label: '3.1 GDI 创建窗口', text: '20.20', data: g('create_window_ms', 'p50') },
  { label: '3.1 GDI 使其可见', text: '11.44', data: g('show_ms', 'p50') },
  { label: '3.1 GDI 画第一帧', text: '7.92', data: g('gdi_draw_ms', 'p50') },
  { label: '3.1 GDI DwmFlush', text: '9.41', data: g('dwm_flush_ms', 'p50') },
  { label: '3.1 GDI 到首帧合计', text: '54.37', data: g('internal_ms', 'p50') },
  { label: '3.1 分层 注册窗口类', text: '0.07', data: l('register_ms', 'p50') },
  { label: '3.1 分层 创建窗口', text: '18.46', data: l('create_window_ms', 'p50') },
  { label: '3.1 分层 使其可见', text: '9.80', data: l('show_ms', 'p50') },
  { label: '3.1 分层 画第一帧', text: '18.56', data: l('gdi_frame_ms', 'p50') },
  { label: '3.1 分层 到首帧合计', text: '47.98', data: l('first_gdi_commit_ms', 'p50') },
  { label: '3.1 winit 事件循环', text: '34.65', data: w('event_loop_ms', 'p50') },
  { label: '3.1 winit 创建窗口', text: '45.68', data: w('window_create_ms', 'p50') },
  { label: '3.1 winit 首次 Present', text: '1.34', data: w('first_present_ms', 'p50') },
  { label: '3.1 winit 到首帧合计', text: '327.49', data: w('internal_ms', 'p50') },
  { label: '3.1 winit set_visible', text: '90.76', data: w('show_ms', 'p50') },

  // ---- §3.1 派生 ----
  { label: '3.1 设备+交换链 = 241.49+4.58', text: '246.07', data: deviceChain },
  { label: '3.1 设备链占比', text: '75%', data: `${chainShare}%` },
  { label: '3.1 与图形栈无关', text: '81.42', data: unrelated },
  { label: '3.1 无关占比', text: '25%', data: `${unrelatedShare}%` },
  { label: '3.1 首帧后才付的设备成本', text: '291.98', data: r2(l('device_create_ms','p50') + l('swapchain_create_ms','p50')) },
  { label: '3.1 两条 GDI 合计差 6.4', text: '6.4 ms', data: `${r1(g('internal_ms','p50') - l('first_gdi_commit_ms','p50'))} ms` },
  { label: '3.1 建窗+可见+绘制 = 39.56', text: '39.56', data: gdiChrome },

  // ---- §3.2 分布 ----
  { label: '3.2 GDI 创建窗口 min', text: '14.70', data: g('create_window_ms', 'min') },
  { label: '3.2 GDI 创建窗口 max', text: '33.87', data: g('create_window_ms', 'max') },
  { label: '3.2 GDI 可见 min', text: '7.96', data: g('show_ms', 'min') },
  { label: '3.2 GDI 可见 max', text: '34.72', data: g('show_ms', 'max') },
  { label: '3.2 GDI 画一帧 min', text: '6.66', data: g('gdi_draw_ms', 'min') },
  { label: '3.2 GDI 画一帧 max', text: '10.15', data: g('gdi_draw_ms', 'max') },
  { label: '3.2 GDI DWM min', text: '3.02', data: g('dwm_flush_ms', 'min') },
  { label: '3.2 GDI DWM max', text: '21.73', data: g('dwm_flush_ms', 'max') },
  { label: '3.2 GDI 到首帧 min', text: '40.92', data: g('internal_ms', 'min') },
  { label: '3.2 GDI 到首帧 max', text: '77.81', data: g('internal_ms', 'max') },
  { label: '3.2 winit 事件循环 min', text: '17.12', data: w('event_loop_ms', 'min') },
  { label: '3.2 winit 事件循环 max', text: '42.58', data: w('event_loop_ms', 'max') },
  { label: '3.2 winit 建窗 min', text: '25.87', data: w('window_create_ms', 'min') },
  { label: '3.2 winit 建窗 max', text: '55.58', data: w('window_create_ms', 'max') },
  { label: '3.2 设备创建 min', text: '231.52', data: w('device_create_ms', 'min') },
  { label: '3.2 设备创建 max', text: '250.57', data: w('device_create_ms', 'max') },
  { label: '3.2 交换链 min', text: '4.23', data: w('swapchain_create_ms', 'min') },
  { label: '3.2 交换链 max', text: '5.39', data: w('swapchain_create_ms', 'max') },
  { label: '3.2 首次 Present min', text: '0.94', data: w('first_present_ms', 'min') },
  { label: '3.2 首次 Present max', text: '2.06', data: w('first_present_ms', 'max') },
  { label: '3.2 set_visible min', text: '78.82', data: w('show_ms', 'min') },
  { label: '3.2 set_visible max', text: '103.19', data: w('show_ms', 'max') },
  { label: '3.2 winit 到首帧 min', text: '283.38', data: w('internal_ms', 'min') },
  { label: '3.2 winit 到首帧 max', text: '342.59', data: w('internal_ms', 'max') },
  { label: '3.2 分层到 GDI min', text: '37.84', data: l('first_gdi_commit_ms', 'min') },
  { label: '3.2 分层到 GDI max', text: '63.11', data: l('first_gdi_commit_ms', 'max') },
  { label: '3.2 分层到 GPU min', text: '325.77', data: l('first_gpu_present_ms', 'min') },
  { label: '3.2 分层到 GPU max', text: '376.71', data: l('first_gpu_present_ms', 'max') },
  { label: '3.2 分层 GDI→GPU 增量 = 294.93', text: '294.93', data: lazyToGpuDelta },

  // ---- §3.3 归因 ----
  { label: '3.3 首次创建', text: '284.89', data: b('device_create_ms', 'p50') },
  { label: '3.3 第二次创建', text: '204.61', data: b('device_create_2nd_ms', 'p50') },
  { label: '3.3 第二次/首次 = 72%', text: '72%', data: `${Math.round((b('device_create_2nd_ms','p50') / b('device_create_ms','p50')) * 100)}%` },
  { label: '3.3 DXGI 工厂', text: '15.19', data: b('factory_ms', 'p50') },
  { label: '3.3 枚举适配器', text: '0.58', data: b('enum_ms', 'p50') },

  // ---- 摘要 / 其他章节 ----
  { label: '4.1 系统侧建窗+合成 54.37', text: '54.37 ms', data: `${g('internal_ms','p50')} ms` },
  { label: '4.1 留给业务', text: '≈25.63 ms', data: "≈" + r2(80 - g('internal_ms','p50')) + " ms" },
  { label: '6.1 T1 目标剩余', text: '≈12 ms', data: "≈" + budgetLeft + " ms", tol: 0.05 },
  { label: '6.1 DWM 单列 9.41', text: '9.41 ms（p50）', data: `${g('dwm_flush_ms','p50')} ms（p50）` },
  { label: '§8 建窗地板 48 ms', text: '48 ms 的建窗与合成地板', data: `${Math.round(l('first_gdi_commit_ms','p50'))} ms 的建窗与合成地板` },
  { label: '§8 设备创建税 241 ms', text: '241 ms 的设备创建税', data: `${Math.round(w('device_create_ms','p50'))} ms 的设备创建税` },
];

let failed = 0;
for (const c of checks) {
  const inReport = report.includes(c.text);
  const suffixReport = String(c.text).match(/(ms|%|µs)$/)?.[0] ?? '';
  const suffixData = String(c.data).match(/(ms|%|µs)$/)?.[0] ?? '';
  const tol = c.tol ?? 0.005;
  // 逐段比数值：既支持单个数字，也支持「40.9–77.8 ms」这种区间文本。
  const nums = (s) => (String(s).match(/\d+(?:\.\d+)?/g) ?? []).map(Number);
  const a = nums(c.text);
  const b = nums(c.data);
  const valueOk =
    a.length > 0 &&
    a.length === b.length &&
    a.every((x, i) => Math.abs(x - b[i]) <= tol) &&
    suffixReport === suffixData;
  if (!inReport || !valueOk) {
    failed++;
    console.log(`FAIL  ${c.label}`);
    if (!inReport) console.log(`      报告中找不到文本 "${c.text}"`);
    if (!valueOk) console.log(`      报告值 "${c.text}"  ≠  数据值 "${c.data}"`);
  }
}

console.log('');
console.log(`数据源：${DATA}`);
console.log(`共检查 ${checks.length} 条声明，失败 ${failed} 条。`);
process.exit(failed === 0 ? 0 : 1);




