// verify_claims.mjs — 把两份报告里引用的每一个数字对回数据文件。
//
// 为什么要它：报告是人写的，数据是机器产出的。第一轮就靠它抓出过 10 处失配。
// 第二轮把它扩成支持多数据源 + 多文档，因为现在有 gui-baseline（第一阶段）、
// q（第二阶段）两份数据集，以及 GUI-DEV-MODE.md / Q-INVESTIGATION.md 两份报告。
//
// 校验三件事：
//   1. 报告中确实出现了这个数字
//   2. 它等于数据里的对应统计量
//   3. 派生量（差值、占比、倍数）重算后一致
//
// 用法：node verify_claims.mjs
// 退出码：0 全部通过；1 有失配。

import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const here = dirname(fileURLToPath(import.meta.url));

const BASE = JSON.parse(readFileSync(join(here, 'data/gui-baseline-20261123_215823.json'), 'utf8'));
const Q = JSON.parse(readFileSync(join(here, 'data/q-20261123_221705.json'), 'utf8'));
const L = JSON.parse(readFileSync(join(here, 'data/q-20261123_223137.json'), 'utf8'));

const report1 = readFileSync(join(here, 'GUI-DEV-MODE.md'), 'utf8');
const report2 = readFileSync(join(here, 'Q-INVESTIGATION.md'), 'utf8');
const report3 = readFileSync(join(here, 'LEFTOVERS.md'), 'utf8');

function getter(summary, label) {
  return (probe, field, kind) => {
    const p = summary[probe];
    if (!p) throw new Error(`[${label}] 数据里没有组 ${probe}`);
    const f = p[field];
    if (!f) throw new Error(`[${label}] 组 ${probe} 没有字段 ${field}`);
    return f[kind];
  };
}
const B = getter(BASE.summary, 'baseline');
const Qq = getter(Q.summary, 'q');
const Ll = getter(L.summary, 'latest');

const r2 = (x) => Math.round(x * 100) / 100;

/** 一条检查项。docs 指定在哪些报告里必须出现。 */
const checks = [];

// ======================= 第一阶段报告（GUI-DEV-MODE.md）=======================
const d1 = 'GUI-DEV-MODE.md';

checks.push(
  { docs: [d1], label: 'GDI 到首帧 p50', text: '54.37', data: B('p1c_scanout', 'internal_ms', 'p50') },
  { docs: [d1], label: 'GDI 创建窗口 p50', text: '20.20', data: B('p1c_scanout', 'create_window_ms', 'p50') },
  { docs: [d1], label: 'GDI 可见 p50', text: '11.44', data: B('p1c_scanout', 'show_ms', 'p50') },
  { docs: [d1], label: 'GDI 画帧 p50', text: '7.92', data: B('p1c_scanout', 'gdi_draw_ms', 'p50') },
  { docs: [d1], label: 'GDI DwmFlush p50', text: '9.41', data: B('p1c_scanout', 'dwm_flush_ms', 'p50') },
  { docs: [d1], label: '分层到首帧 p50', text: '47.98', data: B('p1d_lazy', 'first_gdi_commit_ms', 'p50') },
  { docs: [d1], label: 'winit 到 Present p50', text: '327.49', data: B('p1_d3d11', 'internal_ms', 'p50') },
  { docs: [d1], label: 'winit 设备创建 p50', text: '241.49', data: B('p1_d3d11', 'device_create_ms', 'p50') },
  { docs: [d1], label: 'winit 建窗 p50', text: '45.68', data: B('p1_d3d11', 'window_create_ms', 'p50') },
  { docs: [d1], label: 'winit set_visible p50', text: '90.76', data: B('p1_d3d11', 'show_ms', 'p50') },
  { docs: [d1], label: 'winit 事件循环 p50', text: '34.65', data: B('p1_d3d11', 'event_loop_ms', 'p50') },
  { docs: [d1], label: '分层到 GPU p50', text: '342.91', data: B('p1d_lazy', 'first_gpu_present_ms', 'p50') },
  { docs: [d1], label: 'p0 进程内部 us', text: '0.2 µs', data: `${B('p0_baseline','internal_us','p50')} µs` },
  // 派生
  { docs: [d1], label: 'GDI 建窗+可见+绘制', text: '39.56', data: r2(B('p1c_scanout','create_window_ms','p50') + B('p1c_scanout','show_ms','p50') + B('p1c_scanout','gdi_draw_ms','p50')) },
  { docs: [d1], label: '设备+交换链', text: '246.07', data: r2(B('p1_d3d11','device_create_ms','p50') + B('p1_d3d11','swapchain_create_ms','p50')) },
  // 第二阶段修正后必须出现的新数字
  { docs: [d1], label: '修正：并发创建', text: '29.70', data: Qq('q4_hardware', 'device_create_2nd_ms', 'p50') },
  { docs: [d1], label: '修正：释放后重建', text: '184.88', data: Qq('q4_hardware', 'device_create_after_release_ms', 'p50') },
  { docs: [d1], label: '修正：WARP 首次', text: '5.39', data: Qq('q4_warp', 'device_create_ms', 'p50') },
  { docs: [d1], label: 'Q3 归因：winit set_visible', text: '97.50', data: Qq('q3_plain', 'set_visible_call_ms', 'p50') },
  { docs: [d1], label: 'Q3 归因：原生 ShowWindow', text: '10.12', data: Qq('n_show', 'show_ms', 'p50') },
  { docs: [d1], label: 'Q3 归因：第二次窗口', text: '38.88', data: Qq('q3_second', 'second_window_set_visible_ms', 'p50') },
  { docs: [d1], label: 'Q3 归因：显式 Dark 主题', text: '100.54', data: Qq('q3_dark', 'set_visible_call_ms', 'p50') },
  { docs: [d1], label: 'T3 WARP 到设备就绪', text: '25.58', data: Qq('q4_warp', 'to_device_ready_ms', 'p50') },
  { docs: [d1], label: 'T3 硬件到设备就绪', text: '286.60', data: Qq('q4_hardware', 'to_device_ready_ms', 'p50') },
  { docs: [d1], label: '原生 T1 = 20.20+11.44', text: '31.64', data: r2(B('p1c_scanout','create_window_ms','p50') + B('p1c_scanout','show_ms','p50')) },
  { docs: [d1], label: 'winit T1 = 92.00+97.50', text: '189.50', data: r2(Qq('q3_plain','window_create_ms','p50') + Qq('q3_plain','set_visible_call_ms','p50')) },
);

// ======================= 第二阶段报告（Q-INVESTIGATION.md）=======================
const d2 = 'Q-INVESTIGATION.md';

checks.push(
  // Q2
  { docs: [d2], label: 'Q2 static 首帧', text: '44.20', data: Qq('q2_static', 'gdi_to_commit_ms', 'p50') },
  { docs: [d2], label: 'Q2 dynamic 首帧', text: '46.63', data: Qq('q2_dynamic', 'gdi_to_commit_ms', 'p50') },
  { docs: [d2], label: 'Q2 none 首帧', text: '50.42', data: Qq('q2_none', 'gdi_to_commit_ms', 'p50') },
  { docs: [d2], label: 'Q2 static 设备创建', text: '30.83', data: Qq('q2_static', 'device_create_ms', 'p50') },
  { docs: [d2], label: 'Q2 dynamic 设备创建', text: '282.14', data: Qq('q2_dynamic', 'device_create_ms', 'p50') },
  { docs: [d2], label: 'Q2 static 到设备就绪', text: '361.48', data: Qq('q2_static', 'to_device_ready_ms', 'p50') },
  { docs: [d2], label: 'Q2 dynamic 到设备就绪', text: '328.68', data: Qq('q2_dynamic', 'to_device_ready_ms', 'p50') },
  { docs: [d2], label: 'Q2 dynamic dll load', text: '2.07', data: Qq('q2_dynamic', 'dll_load_ms', 'p50') },
  { docs: [d2], label: 'Q2 static dll load', text: '0.02', data: Qq('q2_static', 'dll_load_ms', 'p50') },

  // Q3
  { docs: [d2], label: 'Q3 plain 建窗', text: '92.00', data: Qq('q3_plain', 'window_create_ms', 'p50') },
  { docs: [d2], label: 'Q3 plain set_visible', text: '97.50', data: Qq('q3_plain', 'set_visible_call_ms', 'p50') },
  { docs: [d2], label: 'Q3 plain 到可见', text: '190.71', data: Qq('q3_plain', 'to_visible_ms', 'p50') },
  { docs: [d2], label: 'Q3 gap 建窗', text: '96.10', data: Qq('q3_gap', 'window_create_ms', 'p50') },
  { docs: [d2], label: 'Q3 gap set_visible', text: '103.08', data: Qq('q3_gap', 'set_visible_call_ms', 'p50') },
  { docs: [d2], label: 'Q3 visible 建窗', text: '200.89', data: Qq('q3_visible', 'window_create_ms', 'p50') },
  { docs: [d2], label: 'Q3 dark 建窗', text: '97.19', data: Qq('q3_dark', 'window_create_ms', 'p50') },
  { docs: [d2], label: 'Q3 dark set_visible', text: '100.54', data: Qq('q3_dark', 'set_visible_call_ms', 'p50') },
  { docs: [d2], label: 'Q3 second set_visible', text: '103.10', data: Qq('q3_second', 'set_visible_call_ms', 'p50') },
  { docs: [d2], label: 'Q3 second 第二窗口', text: '38.88', data: Qq('q3_second', 'second_window_set_visible_ms', 'p50') },
  { docs: [d2], label: 'Q3 原生 ShowWindow', text: '10.12', data: Qq('n_show', 'show_ms', 'p50') },
  { docs: [d2], label: 'Q3 原生 SetWindowPos', text: '9.52', data: Qq('n_setpos', 'show_ms', 'p50') },
  { docs: [d2], label: 'Q3 原生主题调用', text: '6.26', data: Qq('n_theme', 'theme_ms', 'p50') },

  // Q4
  { docs: [d2], label: 'Q4 hardware 首次', text: '265.52', data: Qq('q4_hardware', 'device_create_ms', 'p50') },
  { docs: [d2], label: 'Q4 hardware 并发', text: '29.70', data: Qq('q4_hardware', 'device_create_2nd_ms', 'p50') },
  { docs: [d2], label: 'Q4 hardware 释放后', text: '184.88', data: Qq('q4_hardware', 'device_create_after_release_ms', 'p50') },
  { docs: [d2], label: 'Q4 unknown_gpu 首次', text: '266.76', data: Qq('q4_unknown_gpu', 'device_create_ms', 'p50') },
  { docs: [d2], label: 'Q4 no_bgra 首次', text: '257.82', data: Qq('q4_no_bgra', 'device_create_ms', 'p50') },
  { docs: [d2], label: 'Q4 warp 首次', text: '5.39', data: Qq('q4_warp', 'device_create_ms', 'p50') },
  { docs: [d2], label: 'Q4 warp 并发', text: '2.02', data: Qq('q4_warp', 'device_create_2nd_ms', 'p50') },
  { docs: [d2], label: 'Q4 warp 释放后', text: '3.22', data: Qq('q4_warp', 'device_create_after_release_ms', 'p50') },
  // 派生
  { docs: [d2], label: 'Q4 硬件/WARP = 49 倍', text: '49 倍', data: `${Math.round(Qq('q4_hardware','device_create_ms','p50') / Qq('q4_warp','device_create_ms','p50'))} 倍` },
  { docs: [d2], label: 'Q4 no_bgra 差额 7.7', text: '7.7', data: r2(Qq('q4_hardware','device_create_ms','p50') - Qq('q4_no_bgra','device_create_ms','p50')) },
  { docs: [d2], label: 'Q4 适配器选择差', text: '1.24', data: r2(Qq('q4_unknown_gpu','device_create_ms','p50') - Qq('q4_hardware','device_create_ms','p50')) },
  { docs: [d2], label: 'Q3 第二个窗口快 N 倍', text: '2.7 倍', data: `${(Qq('q3_second','set_visible_call_ms','p50') / Qq('q3_second','second_window_set_visible_ms','p50')).toFixed(1)} 倍` },
);

// ======================= 第三阶段报告（LEFTOVERS.md）=======================
const d3 = 'LEFTOVERS.md';
checks.push(
  { docs: [d3], label: 'Q5 Collection 枚举', text: '2.18', data: Ll('q5_fonts', 'collection_ms', 'p50') },
  { docs: [d3], label: 'Q5 逐字符回退', text: '6.44', data: Ll('q5_fonts', 'query_ms', 'p50') },
  { docs: [d3], label: 'Q5 skrifa 解析', text: '0.13', data: Ll('q5_fonts', 'parse_ms', 'p50') },
  { docs: [d3], label: 'Q5 纯 Rust 合计', text: '8.75', data: Ll('q5_fonts', 'total_ms', 'p50') },
  { docs: [d3], label: 'Q5 DirectWrite', text: '0.01', data: Ll('q5_fonts_dw', 'directwrite_ms', 'p50') },
  { docs: [d3], label: 'Q6 WARP 设备', text: '4.69', data: Ll('q6_warp_swap', 'warp_device_ms', 'p50') },
  { docs: [d3], label: 'Q6 WARP 交换链', text: '4.66', data: Ll('q6_warp_swap', 'warp_swapchain_ms', 'p50') },
  { docs: [d3], label: 'Q6 到 WARP 首帧', text: '53.23', data: Ll('q6_warp_swap', 'to_warp_first_frame_ms', 'p50') },
  { docs: [d3], label: 'Q6 硬件设备', text: '260.96', data: Ll('q6_warp_swap', 'hw_device_ms', 'p50') },
  { docs: [d3], label: 'Q6 硬件交换链', text: '2.84', data: Ll('q6_warp_swap', 'hw_swapchain_ms', 'p50') },
  { docs: [d3], label: 'Q6 到硬件首帧', text: '342.47', data: Ll('q6_warp_swap', 'to_hw_first_frame_ms', 'p50') },
);
// ---- 执行 ----
const docs = { 'GUI-DEV-MODE.md': report1, 'Q-INVESTIGATION.md': report2, 'LEFTOVERS.md': report3 };

const nums = (s) => (String(s).match(/\d+(?:\.\d+)?/g) ?? []).map(Number);

let failed = 0;
for (const c of checks) {
  const tol = c.tol ?? 0.02;
  for (const doc of c.docs) {
    const body = docs[doc];
    const inReport = body.includes(c.text);
    const a = nums(c.text);
    const b = nums(c.data);
    const suffixReport = String(c.text).match(/(ms|%|µs|倍)$/)?.[0] ?? '';
    const suffixData = String(c.data).match(/(ms|%|µs|倍)$/)?.[0] ?? '';
    const valueOk =
      a.length > 0 && a.length === b.length &&
      a.every((x, i) => Math.abs(x - b[i]) <= tol) &&
      suffixReport === suffixData;
    if (!inReport || !valueOk) {
      failed++;
      console.log(`FAIL  [${doc}] ${c.label}`);
      if (!inReport) console.log(`      找不到文本 "${c.text}"`);
      if (!valueOk) console.log(`      报告 "${c.text}"  ≠  数据 "${c.data}"`);
    }
  }
}

console.log('');
console.log(`数据源：gui-baseline-20261123_215823.json + q-20261123_221705.json + q-20261123_223137.json`);
console.log(`共检查 ${checks.length} 条 × ${Object.keys(docs).length} 份文档，失败 ${failed} 项。`);
process.exit(failed === 0 ? 0 : 1);





