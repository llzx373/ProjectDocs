// pe_imports.mjs — 读 PE 文件的导入表，列出依赖的 DLL 与导入函数数。
//
// 为什么要这个：Go 的 Richard Firth 提出「Windows 页面尺寸越大启动越慢���，
// 而分页尺寸本身不可配，能通过工程手段改的只有 **import 数量**（以及页数量、代码局部性）。
// ProjectDocs 要验证的是：削减依赖能否把启动再往下压。
//
// 用法：node pe_imports.mjs <exe> [<exe> ...]

import { readFileSync } from 'node:fs';
import { basename } from 'node:path';

/** @param {Buffer} b */
function parsePE(b) {
  const eLfanew = b.readUInt32LE(0x3c);
  const sig = b.subarray(eLfanew, eLfanew + 4).toString('hex');
  if (sig !== '50450000') throw new Error('不是 PE32/PE32+ 文件');

  const coff = eLfanew + 4;
  const numSections = b.readUInt16LE(coff + 2);
  const sizeOfOptHeader = b.readUInt16LE(coff + 16);
  const opt = coff + 20;
  const magic = b.readUInt16LE(opt);
  const pe32plus = magic === 0x20b;
  // 数据目录起始偏移：PE32 为 opt+96，PE32+ 为 opt+112
  const ddBase = opt + (pe32plus ? 112 : 96);
  const importRva = b.readUInt32LE(ddBase + 8); // directory[1] = Import Table
  const importSize = b.readUInt32LE(ddBase + 12);
  const sizeOfImage = b.readUInt32LE(opt + 56);

  // section headers 用于 RVA -> 文件偏移
  const sectBase = opt + sizeOfOptHeader;
  const sections = [];
  for (let i = 0; i < numSections; i++) {
    const s = sectBase + i * 40;
    sections.push({
      name: b.subarray(s, s + 8).toString('ascii').replace(/\0+$/, ''),
      virtualSize: b.readUInt32LE(s + 8),
      virtualAddress: b.readUInt32LE(s + 12),
      sizeOfRawData: b.readUInt32LE(s + 16),
      pointerToRawData: b.readUInt32LE(s + 20),
    });
  }
  const rvaToOffset = (rva) => {
    for (const s of sections) {
      if (rva >= s.virtualAddress && rva < s.virtualAddress + Math.max(s.virtualSize, s.sizeOfRawData)) {
        return s.pointerToRawData + (rva - s.virtualAddress);
      }
    }
    return -1;
  };

  // 遍历 IMAGE_IMPORT_DESCRIPTOR（20 字节一个，全零结尾）
  const imports = [];
  let totalFuncs = 0;
  if (importRva !== 0) {
    let off = rvaToOffset(importRva);
    while (off > 0 && off + 20 <= b.length) {
      const originalFirstThunk = b.readUInt32LE(off);
      const nameRva = b.readUInt32LE(off + 12);
      const firstThunk = b.readUInt32LE(off + 16);
      if (originalFirstThunk === 0 && nameRva === 0 && firstThunk === 0) break;
      const nameOff = rvaToOffset(nameRva);
      const dll = nameOff > 0 ? b.subarray(nameOff, b.indexOf(0, nameOff)).toString('ascii') : '?';
      // 数一下这个 DLL 导入多少个函数（走 OriginalFirstThunk 或 FirstThunk）
      const thunkRva = originalFirstThunk || firstThunk;
      let funcs = 0;
      const tOff = rvaToOffset(thunkRva);
      if (tOff > 0) {
        const step = pe32plus ? 8 : 4;
        let p = tOff;
        while (p + step <= b.length) {
          const v = pe32plus ? b.readBigUInt64LE(p) : BigInt(b.readUInt32LE(p));
          if (v === 0n) break;
          funcs++;
          p += step;
        }
      }
      imports.push({ dll, funcs });
      totalFuncs += funcs;
      off += 20;
    }
  }
  return { pe32plus, numSections, sizeOfImage, importSize, imports, totalFuncs };
}

const files = process.argv.slice(2);
if (files.length === 0) {
  console.error('用法：node pe_imports.mjs <exe> [<exe> ...]');
  process.exit(2);
}

const rows = files.map((f) => {
  const b = readFileSync(f);
  const r = parsePE(b);
  return {
    exe: basename(f),
    fileBytes: b.length,
    imageBytes: r.sizeOfImage,
    sections: r.numSections,
    dllCount: r.imports.length,
    funcCount: r.totalFuncs,
    dlls: r.imports.map((i) => `${i.dll}(${i.funcs})`).join(', '),
  };
});

console.log(JSON.stringify(rows, null, 2));
