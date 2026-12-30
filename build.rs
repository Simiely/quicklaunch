//! 构建期把 assets/app.ico 编成 COFF 资源对象并交给链接器，
//! 让 quicklaunch.exe 自带软件图标（资源管理器 / 快捷方式 / 任务栏 / 属性页都能显示）。
//! 本机只有 GNU Rust 工具链、没有 windres/rc.exe，因此这里直接手写 `.rsrc` 段与
//! COFF 重定位（IMAGE_REL_AMD64_ADDR32NB），不依赖任何外部工具或额外 crate。

use std::env;
use std::fs;
use std::path::PathBuf;

fn rd_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}
fn rd_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

struct IcoEntry {
    w: u8,
    h: u8,
    colors: u8,
    planes: u16,
    bits: u16,
    data: Vec<u8>,
}

fn parse_ico(bytes: &[u8]) -> Vec<IcoEntry> {
    assert!(bytes.len() >= 6, "app.ico 过短");
    let count = rd_u16(bytes, 4) as usize;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let e = 6 + i * 16;
        assert!(e + 16 <= bytes.len(), "app.ico 目录项越界");
        let size = rd_u32(bytes, e + 8) as usize;
        let off = rd_u32(bytes, e + 12) as usize;
        assert!(off + size <= bytes.len(), "app.ico 图像数据越界");
        out.push(IcoEntry {
            w: bytes[e],
            h: bytes[e + 1],
            colors: bytes[e + 2],
            planes: rd_u16(bytes, e + 4),
            bits: rd_u16(bytes, e + 6),
            data: bytes[off..off + size].to_vec(),
        });
    }
    assert!(!out.is_empty(), "app.ico 没有图像条目");
    out
}

fn align4(v: usize) -> usize {
    (v + 3) & !3
}

/// 生成资源段：根目录 → RT_ICON(3) / RT_GROUP_ICON(14) → 语言层 → 数据入口 → 原始数据。
/// 返回 (段内容, 需要 ADDR32NB 重定位的字段偏移列表)。
fn build_rsrc_section(entries: &[IcoEntry]) -> (Vec<u8>, Vec<usize>) {
    let n = entries.len();
    // 目录布局（标准三层：类型 → 资源 ID → 语言 → 数据入口）：
    // root 目录、RT_ICON 类型目录、RT_GROUP_ICON 类型目录、N+1 个语言目录、N+1 个数据入口，最后是原始数据。
    let root_off = 0usize;
    let root_size = 16 + 2 * 8;
    let icon_dir_off = root_off + root_size;
    let icon_dir_size = 16 + n * 8;
    let group_dir_off = icon_dir_off + icon_dir_size;
    let group_dir_size = 16 + 1 * 8;
    let lang_size = 16 + 1 * 8; // 每个资源一个语言目录（1 个语言项）
    let lang_base = group_dir_off + group_dir_size;
    let data_entries_off = lang_base + (n + 1) * lang_size;
    let data_entries_size = (n + 1) * 16; // N 个图标 + 1 个组图标
    let mut cursor = align4(data_entries_off + data_entries_size);

    // 先确定各图标数据块偏移
    let mut icon_blob_offs = Vec::with_capacity(n);
    for e in entries {
        icon_blob_offs.push(cursor);
        cursor = align4(cursor + e.data.len());
    }

    // 组图标数据（GRPICONDIR + GRPICONDIRENTRY[14]）
    let group_blob_off = cursor;
    let mut group = Vec::with_capacity(6 + n * 14);
    group.extend_from_slice(&0u16.to_le_bytes()); // reserved
    group.extend_from_slice(&1u16.to_le_bytes()); // type = icon
    group.extend_from_slice(&(n as u16).to_le_bytes());
    for (i, e) in entries.iter().enumerate() {
        group.push(e.w);
        group.push(e.h);
        group.push(e.colors);
        group.push(0);
        group.extend_from_slice(&(if e.planes == 0 { 1 } else { e.planes }).to_le_bytes());
        group.extend_from_slice(&(if e.bits == 0 { 32 } else { e.bits }).to_le_bytes());
        group.extend_from_slice(&(e.data.len() as u32).to_le_bytes());
        group.extend_from_slice(&((i + 1) as u16).to_le_bytes());
    }
    let total_len = align4(group_blob_off + group.len());

    let mut buf = vec![0u8; total_len];
    let mut relocs: Vec<usize> = Vec::new();

    let put_dir = |buf: &mut Vec<u8>, off: usize, ids: &[(u32, u32)]| {
        // Characteristics/TimeDateStamp/Major/Minor 全 0
        buf[off + 12..off + 14].copy_from_slice(&0u16.to_le_bytes());
        buf[off + 14..off + 16].copy_from_slice(&(ids.len() as u16).to_le_bytes());
        for (i, (id, child_off)) in ids.iter().enumerate() {
            let e = off + 16 + i * 8;
            buf[e..e + 4].copy_from_slice(&id.to_le_bytes());
            // 子目录：最高位 1，低位为相对段首偏移
            buf[e + 4..e + 8].copy_from_slice(&(0x8000_0000 | *child_off).to_le_bytes());
        }
    };

    // 根目录：按 ID 升序 3, 14
    put_dir(
        &mut buf,
        root_off,
        &[(3, icon_dir_off as u32), (14, group_dir_off as u32)],
    );

    // 类型目录 → 指向各自的「资源 ID → 语言」目录
    let mut icon_ids: Vec<(u32, u32)> = Vec::with_capacity(n);
    for i in 0..n {
        let lang_dir_off = lang_base + i * lang_size;
        icon_ids.push(((i + 1) as u32, lang_dir_off as u32));
    }
    put_dir(&mut buf, icon_dir_off, &icon_ids);

    let group_lang_off = lang_base + n * lang_size;
    put_dir(&mut buf, group_dir_off, &[(1, group_lang_off as u32)]);

    // 语言目录：只有 1 个语言项（0x0409），直接指向数据入口（最高位不置 1）
    let set_lang = |buf: &mut Vec<u8>, lang_off: usize, data_entry_off: usize| {
        buf[lang_off + 12..lang_off + 14].copy_from_slice(&0u16.to_le_bytes());
        buf[lang_off + 14..lang_off + 16].copy_from_slice(&1u16.to_le_bytes());
        let e = lang_off + 16;
        buf[e..e + 4].copy_from_slice(&0x0409u32.to_le_bytes());
        buf[e + 4..e + 8].copy_from_slice(&(data_entry_off as u32).to_le_bytes());
    };
    for i in 0..n {
        let lang_dir_off = lang_base + i * lang_size;
        let entry_off = data_entries_off + i * 16;
        set_lang(&mut buf, lang_dir_off, entry_off);
    }
    let group_entry_off = data_entries_off + n * 16;
    set_lang(&mut buf, group_lang_off, group_entry_off);

    // 数据入口 + 重定位字段
    for (i, e) in entries.iter().enumerate() {
        let de = data_entries_off + i * 16;
        buf[de..de + 4].copy_from_slice(&(icon_blob_offs[i] as u32).to_le_bytes());
        buf[de + 4..de + 8].copy_from_slice(&(e.data.len() as u32).to_le_bytes());
        relocs.push(de);
        let b = icon_blob_offs[i];
        buf[b..b + e.data.len()].copy_from_slice(&e.data);
    }
    let de = group_entry_off;
    buf[de..de + 4].copy_from_slice(&(group_blob_off as u32).to_le_bytes());
    buf[de + 4..de + 8].copy_from_slice(&(group.len() as u32).to_le_bytes());
    relocs.push(de);
    buf[group_blob_off..group_blob_off + group.len()].copy_from_slice(&group);

    (buf, relocs)
}

/// 把 .rsrc 段打包成 x86-64 COFF 目标文件。
fn build_coff(rsrc: &[u8], relocs: &[usize]) -> Vec<u8> {
    const FILE_HEADER: usize = 20;
    const SECTION_HEADER: usize = 40;
    const RELOC_SIZE: usize = 10;
    const SYM_SIZE: usize = 18;

    let raw_ptr = align4(FILE_HEADER + SECTION_HEADER);
    let raw_len = rsrc.len();
    let reloc_ptr = align4(raw_ptr + raw_len);
    let reloc_count = relocs.len();
    // 1 个段符号 + 1 个辅助段定义符号
    let sym_ptr = align4(reloc_ptr + reloc_count * RELOC_SIZE);
    let sym_count = 2usize;
    let strtab_ptr = sym_ptr + sym_count * SYM_SIZE;
    let total = strtab_ptr + 4;

    let mut out = vec![0u8; total];

    // IMAGE_FILE_HEADER
    out[0..2].copy_from_slice(&0x8664u16.to_le_bytes()); // Machine = AMD64
    out[2..4].copy_from_slice(&1u16.to_le_bytes()); // NumberOfSections
    out[8..12].copy_from_slice(&(sym_ptr as u32).to_le_bytes());
    out[12..16].copy_from_slice(&(sym_count as u32).to_le_bytes());
    out[16..18].copy_from_slice(&0u16.to_le_bytes()); // SizeOfOptionalHeader

    // IMAGE_SECTION_HEADER
    let sh = FILE_HEADER;
    out[sh..sh + 8].copy_from_slice(b".rsrc\0\0\0");
    out[sh + 16..sh + 20].copy_from_slice(&(raw_len as u32).to_le_bytes()); // SizeOfRawData
    out[sh + 20..sh + 24].copy_from_slice(&(raw_ptr as u32).to_le_bytes()); // PointerToRawData
    out[sh + 24..sh + 28].copy_from_slice(&(reloc_ptr as u32).to_le_bytes()); // PointerToRelocations
    out[sh + 32..sh + 34].copy_from_slice(&(reloc_count as u16).to_le_bytes());
    out[sh + 36..sh + 40].copy_from_slice(&0x4030_0040u32.to_le_bytes()); // DATA | MEM_READ | ALIGN_4BYTES

    // 段数据
    out[raw_ptr..raw_ptr + raw_len].copy_from_slice(rsrc);

    // 重定位：IMAGE_REL_AMD64_ADDR32NB = 0x0003，目标符号 0（.rsrc 段符号）
    for (i, &field_off) in relocs.iter().enumerate() {
        let r = reloc_ptr + i * RELOC_SIZE;
        out[r..r + 4].copy_from_slice(&(field_off as u32).to_le_bytes());
        out[r + 4..r + 8].copy_from_slice(&0u32.to_le_bytes());
        out[r + 8..r + 10].copy_from_slice(&3u16.to_le_bytes());
    }

    // 符号 0：.rsrc 段符号（STATIC, Section 1, 1 个辅助符号）
    let s0 = sym_ptr;
    out[s0..s0 + 8].copy_from_slice(b".rsrc\0\0\0");
    out[s0 + 12..s0 + 14].copy_from_slice(&1i16.to_le_bytes());
    out[s0 + 16] = 3; // IMAGE_SYM_CLASS_STATIC
    out[s0 + 17] = 1; // NumberOfAuxSymbols
    // 辅助段定义符号（18 字节）
    let s1 = s0 + SYM_SIZE;
    out[s1..s1 + 4].copy_from_slice(&(raw_len as u32).to_le_bytes()); // Length
    out[s1 + 4..s1 + 6].copy_from_slice(&(reloc_count as u16).to_le_bytes());
    out[s1 + 12..s1 + 14].copy_from_slice(&0u16.to_le_bytes()); // Number
    out[s1 + 14] = 0; // Selection

    // 字符串表（长度 0）
    out[strtab_ptr..strtab_ptr + 4].copy_from_slice(&0u32.to_le_bytes());

    out
}

fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico_path = manifest.join("assets").join("app.ico");
    let ico = fs::read(&ico_path).expect("读取 assets/app.ico 失败");
    let entries = parse_ico(&ico);
    let (rsrc, relocs) = build_rsrc_section(&entries);
    let coff = build_coff(&rsrc, &relocs);

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let obj = out_dir.join("quicklaunch_icon_res.o");
    fs::write(&obj, &coff).expect("写入资源目标文件失败");
    println!("cargo:rustc-link-arg={}", obj.display());
}