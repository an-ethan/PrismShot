//! Build script that embeds our multi-resolution Scanout Capture app icon (`RT_ICON` +
//! `RT_GROUP_ICON` ID 1) directly into the Windows executable via a pure-Rust Win64 COFF `.rsrc`
//! object file—requiring no external `windres.exe` or `rc.exe`.

#[path = "src/icon_art.rs"]
mod icon_art;

use std::env;
use std::fs;
use std::path::PathBuf;

const RT_ICON: u32 = 3;
const RT_GROUP_ICON: u32 = 14;
const LANG_EN_US: u32 = 0x0409;

fn push_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn align4(buf: &mut Vec<u8>) {
    while buf.len() % 4 != 0 {
        buf.push(0);
    }
}

fn write_dir_header(buf: &mut Vec<u8>, id_entries: u16) {
    push_u32(buf, 0); // Characteristics
    push_u32(buf, 0); // TimeDateStamp
    push_u16(buf, 0); // MajorVersion
    push_u16(buf, 0); // MinorVersion
    push_u16(buf, 0); // NumberOfNamedEntries
    push_u16(buf, id_entries); // NumberOfIdEntries
}

fn write_dir_entry(buf: &mut Vec<u8>, id: u32, offset: u32, is_subdir: bool) {
    push_u32(buf, id);
    push_u32(buf, if is_subdir { offset | 0x8000_0000 } else { offset });
}

/// Builds a valid `.rsrc` section + relocation offsets (one per `IMAGE_RESOURCE_DATA_ENTRY.OffsetToData`).
fn build_rsrc_section(icon_sizes: &[u32]) -> (Vec<u8>, Vec<u32>) {
    let mut icon_blobs: Vec<(u32, Vec<u8>)> = Vec::with_capacity(icon_sizes.len());
    for &dim in icon_sizes {
        let rgba = icon_art::render_icon_rgba(dim);
        let dib = icon_art::encode_icon_dib(dim, &rgba);
        icon_blobs.push((dim, dib));
    }

    // Build GRPICONDIR + GRPICONDIRENTRY[]
    let mut group_blob = Vec::new();
    push_u16(&mut group_blob, 0); // idReserved
    push_u16(&mut group_blob, 1); // idType = 1 (ICON)
    push_u16(&mut group_blob, icon_blobs.len() as u16); // idCount
    for (idx, (dim, dib)) in icon_blobs.iter().enumerate() {
        let b_dim = if *dim >= 256 { 0u8 } else { *dim as u8 };
        group_blob.push(b_dim); // bWidth
        group_blob.push(b_dim); // bHeight
        group_blob.push(0); // bColorCount
        group_blob.push(0); // bReserved
        push_u16(&mut group_blob, 1); // wPlanes
        push_u16(&mut group_blob, 32); // wBitCount
        push_u32(&mut group_blob, dib.len() as u32); // dwBytesInRes
        push_u16(&mut group_blob, (idx + 1) as u16); // nId (RT_ICON resource ID)
    }

    let n = icon_blobs.len();
    // Directory layout offsets inside `.rsrc`:
    // Level 1 (Root): 16 + 2*8 = 32 bytes (RT_ICON, RT_GROUP_ICON)
    let off_l2_icons: u32 = 32;
    let size_l2_icons: u32 = 16 + (n as u32) * 8;
    let off_l2_group: u32 = off_l2_icons + size_l2_icons;
    let size_l2_group: u32 = 16 + 8;

    // Level 3 (Language dirs): (n + 1) directories, each 16 + 8 = 24 bytes
    let off_l3_base: u32 = off_l2_group + size_l2_group;
    let off_l3_group: u32 = off_l3_base + (n as u32) * 24;

    // Data entries: (n + 1) entries, each 16 bytes
    let off_data_entries_base: u32 = off_l3_group + 24;
    let off_data_entry_group: u32 = off_data_entries_base + (n as u32) * 16;

    // Raw payloads start after data entries (4-byte aligned)
    let mut payload_cursor: u32 = off_data_entry_group + 16;
    let mut icon_payload_offsets = Vec::with_capacity(n);
    for (_, dib) in &icon_blobs {
        icon_payload_offsets.push(payload_cursor);
        payload_cursor += dib.len() as u32;
        payload_cursor = (payload_cursor + 3) & !3;
    }
    let group_payload_offset = payload_cursor;

    let mut rsrc = Vec::new();
    let mut reloc_offsets = Vec::with_capacity(n + 1);

    // Level 1: Root Directory (must be sorted by ID ascending: RT_ICON=3 < RT_GROUP_ICON=14)
    write_dir_header(&mut rsrc, 2);
    write_dir_entry(&mut rsrc, RT_ICON, off_l2_icons, true);
    write_dir_entry(&mut rsrc, RT_GROUP_ICON, off_l2_group, true);

    // Level 2: RT_ICON IDs 1..=n
    assert_eq!(rsrc.len() as u32, off_l2_icons);
    write_dir_header(&mut rsrc, n as u16);
    for i in 0..n {
        write_dir_entry(&mut rsrc, (i + 1) as u32, off_l3_base + (i as u32) * 24, true);
    }

    // Level 2: RT_GROUP_ICON ID 1
    assert_eq!(rsrc.len() as u32, off_l2_group);
    write_dir_header(&mut rsrc, 1);
    write_dir_entry(&mut rsrc, 1, off_l3_group, true);

    // Level 3: Language dirs for each RT_ICON
    assert_eq!(rsrc.len() as u32, off_l3_base);
    for i in 0..n {
        write_dir_header(&mut rsrc, 1);
        write_dir_entry(
            &mut rsrc,
            LANG_EN_US,
            off_data_entries_base + (i as u32) * 16,
            false,
        );
    }

    // Level 3: Language dir for RT_GROUP_ICON
    assert_eq!(rsrc.len() as u32, off_l3_group);
    write_dir_header(&mut rsrc, 1);
    write_dir_entry(&mut rsrc, LANG_EN_US, off_data_entry_group, false);

    // Data Entries for each RT_ICON
    assert_eq!(rsrc.len() as u32, off_data_entries_base);
    for (i, (_, dib)) in icon_blobs.iter().enumerate() {
        reloc_offsets.push(rsrc.len() as u32);
        push_u32(&mut rsrc, icon_payload_offsets[i]); // OffsetToData (relocated via ADDR32NB)
        push_u32(&mut rsrc, dib.len() as u32); // Size
        push_u32(&mut rsrc, 0); // CodePage
        push_u32(&mut rsrc, 0); // Reserved
    }

    // Data Entry for RT_GROUP_ICON
    assert_eq!(rsrc.len() as u32, off_data_entry_group);
    reloc_offsets.push(rsrc.len() as u32);
    push_u32(&mut rsrc, group_payload_offset);
    push_u32(&mut rsrc, group_blob.len() as u32);
    push_u32(&mut rsrc, 0);
    push_u32(&mut rsrc, 0);

    // Payloads
    for (i, (_, dib)) in icon_blobs.iter().enumerate() {
        assert_eq!(rsrc.len() as u32, icon_payload_offsets[i]);
        rsrc.extend_from_slice(dib);
        align4(&mut rsrc);
    }
    assert_eq!(rsrc.len() as u32, group_payload_offset);
    rsrc.extend_from_slice(&group_blob);
    align4(&mut rsrc);

    (rsrc, reloc_offsets)
}

/// Wraps a `.rsrc` section into a minimal, standard Win64 COFF `.o` object file.
fn build_coff_object(rsrc: &[u8], reloc_offsets: &[u32]) -> Vec<u8> {
    const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
    const IMAGE_SCN_CNT_INITIALIZED_DATA: u32 = 0x0000_0040;
    const IMAGE_SCN_MEM_READ: u32 = 0x4000_0000;
    const IMAGE_REL_AMD64_ADDR32NB: u16 = 0x0003;

    let raw_data_ptr: u32 = 20 + 40; // COFF header (20) + 1 section header (40)
    let reloc_ptr: u32 = raw_data_ptr + rsrc.len() as u32;
    let symtab_ptr: u32 = reloc_ptr + (reloc_offsets.len() as u32) * 10;

    let mut obj = Vec::with_capacity(symtab_ptr as usize + 18 + 4);

    // 1. COFF File Header (20 bytes)
    push_u16(&mut obj, IMAGE_FILE_MACHINE_AMD64);
    push_u16(&mut obj, 1); // NumberOfSections
    push_u32(&mut obj, 0); // TimeDateStamp
    push_u32(&mut obj, symtab_ptr); // PointerToSymbolTable
    push_u32(&mut obj, 1); // NumberOfSymbols
    push_u16(&mut obj, 0); // SizeOfOptionalHeader
    push_u16(&mut obj, 0); // Characteristics

    // 2. Section Header `.rsrc` (40 bytes)
    obj.extend_from_slice(b".rsrc\0\0\0");
    push_u32(&mut obj, 0); // VirtualSize
    push_u32(&mut obj, 0); // VirtualAddress
    push_u32(&mut obj, rsrc.len() as u32); // SizeOfRawData
    push_u32(&mut obj, raw_data_ptr); // PointerToRawData
    push_u32(&mut obj, reloc_ptr); // PointerToRelocations
    push_u32(&mut obj, 0); // PointerToLinenumbers
    push_u16(&mut obj, reloc_offsets.len() as u16); // NumberOfRelocations
    push_u16(&mut obj, 0); // NumberOfLinenumbers
    push_u32(
        &mut obj,
        IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ,
    );

    // 3. Raw `.rsrc` data
    obj.extend_from_slice(rsrc);

    // 4. Relocations (10 bytes each): patch OffsetToData to image-relative RVA
    for &va in reloc_offsets {
        push_u32(&mut obj, va); // VirtualAddress inside `.rsrc`
        push_u32(&mut obj, 0); // SymbolTableIndex = 0 (`.rsrc`)
        push_u16(&mut obj, IMAGE_REL_AMD64_ADDR32NB);
    }

    // 5. Symbol Table (1 section symbol `.rsrc`, 18 bytes)
    obj.extend_from_slice(b".rsrc\0\0\0");
    push_u32(&mut obj, 0); // Value
    push_u16(&mut obj, 1); // SectionNumber = 1 (1-based)
    push_u16(&mut obj, 0); // Type
    obj.push(3); // StorageClass = IMAGE_SYM_CLASS_STATIC
    obj.push(0); // NumberOfAuxSymbols

    // 6. Empty String Table (4-byte size field = 4)
    push_u32(&mut obj, 4);

    obj
}

fn main() {
    println!("cargo:rerun-if-changed=assets/prismshot_icon.png");
    println!("cargo:rerun-if-changed=src/icon_art.rs");
    println!("cargo:rerun-if-changed=build.rs");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let sizes = [16u32, 24, 32, 48, 64, 128, 256];
    let (rsrc, relocs) = build_rsrc_section(&sizes);
    let coff = build_coff_object(&rsrc, &relocs);

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let obj_path = out_dir.join("prismshot_icon.o");
    fs::write(&obj_path, &coff).expect("Failed to write icon resource object");

    println!("cargo:rustc-link-arg={}", obj_path.display());
}
