use super::*;
use crate::testing::{compound_file, vba_compress, vba_project, vba_project_without};

fn decomp(data: &[u8], cap: usize) -> Result<Vec<u8>, String> {
    let mut budget = cap;
    decompress(data, cap, &mut budget)
}

#[test]
fn the_spec_example_without_copy_tokens_decompresses() {
    // [MS-OVBA] 3.2.1: "abcdefghijklmnopqrstuv." as three token sequences of literals.
    let compressed = [
        0x01, 0x19, 0xB0, 0x00, 0x61, 0x62, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x00, 0x69, 0x6A, 0x6B, 0x6C, 0x6D, 0x6E, 0x6F, 0x70, 0x00, 0x71,
        0x72, 0x73, 0x74, 0x75, 0x76, 0x2E,
    ];
    assert_eq!(decomp(&compressed, 1 << 20).unwrap(), b"abcdefghijklmnopqrstuv.");
}

#[test]
fn a_copy_token_repeats_earlier_bytes_even_when_it_overlaps_its_output() {
    // "abc", then offset 3 and length 6 (token 0x2003 with 4 offset bits): "abcabcabc".
    let compressed = [0x01, 0x05, 0xB0, 0x08, b'a', b'b', b'c', 0x03, 0x20];
    assert_eq!(decomp(&compressed, 1 << 20).unwrap(), b"abcabcabc");
    // Past 16 bytes into a chunk the offset takes 5 bits: offset 17, length 3 is 0x8000.
    let mut c = vec![0x01, 0, 0];
    for group in b"abcdefghijklmnop".chunks(8) {
        c.push(0);
        c.extend_from_slice(group);
    }
    c.extend_from_slice(&[0x02, b'q', 0x00, 0x80]);
    let size = (c.len() - 1 - 3) as u16;
    c[1..3].copy_from_slice(&(0xB000 | size).to_le_bytes());
    assert_eq!(decomp(&c, 1 << 20).unwrap(), b"abcdefghijklmnopqabc");
}

#[test]
fn damaged_or_oversized_containers_are_refused() {
    assert!(decomp(&[], 100).is_err());
    assert!(decomp(&[0x02, 0x00, 0xB0], 100).is_err(), "wrong signature byte");
    assert!(decomp(&[0x01, 0x01, 0x00, 0x00, b'a'], 100).is_err(), "wrong chunk signature");
    assert!(decomp(&[0x01, 0x03, 0xB0, 0x01, 0x00, 0x00], 100).is_err(), "a copy token before any byte of its chunk");
    assert!(decomp(&[0x01, 0x04, 0xB0, 0x02, b'a', 0x00], 100).is_err(), "a copy token cut off");
    assert!(decomp(&[0x01, 0x05, 0xB0, 0x08, b'a', b'b', b'c', 0x03, 0x20], 8).is_err(), "more than the cap");
    assert_eq!(decomp(&vba_compress(&[7; 9000]), 9000).unwrap(), [7; 9000]);
    assert!(decomp(&vba_compress(&[7; 9000]), 8999).is_err());
}

const MODULE1: &[u8] = b"Attribute VB_Name = \"Module1\"\r\n\
Option Explicit\r\n\
\r\n\
' R\xE9sum\xE9 of idle time\r\n\
Sub Idle_Trend()\r\n\
Attribute Idle_Trend.VB_ProcData.VB_Invoke_Func = \" \\n14\"\r\n\
\x20   Range(\"A1\").Value = \"Idle\"\r\n\
End Sub\r\n\
\r\n\
Private Sub Helper()\r\n\
End Sub\r\n\
\r\n\
Sub WithArgs(x As Long)\r\n\
End Sub\r\n\
\r\n\
Public Static Sub _\r\n\
\x20   Split_Line ( ) ' kept\r\n\
End Sub\r\n\
Function NotAMacro()\r\n\
End Function\r\n";

const SHEET1: &[u8] = b"Attribute VB_Name = \"Sheet1\"\r\n\
Attribute VB_Base = \"0{00020820-0000-0000-C000-000000000046}\"\r\n\
Private Sub Worksheet_Change(ByVal Target As Range)\r\n\
End Sub\r\n\
Sub OnSheet()\r\n\
End Sub\r\n";

#[test]
fn a_project_reads_as_modules_with_their_code_and_macros() {
    let bin = vba_project(
        1252,
        &[
            ("Module1", "Module", MODULE1),
            ("Sheet1", "Document", SHEET1),
            ("Class1", "Class", b"Attribute VB_Name = \"Class1\"\r\nSub InClass()\r\nEnd Sub\r\n"),
            ("UserForm1", "BaseClass", b"Sub InForm()\r\nEnd Sub\r\n"),
            ("Hidden", "Module", b"Option Private Module\r\nSub Secret()\r\nEnd Sub\r\n"),
        ],
    );
    let modules = read_vba_project(&bin).unwrap();
    let kinds: Vec<(&str, VbaModuleKind)> = modules.iter().map(|m| (m.name.as_str(), m.kind)).collect();
    assert_eq!(
        kinds,
        [
            ("Module1", VbaModuleKind::Standard),
            ("Sheet1", VbaModuleKind::Document),
            ("Class1", VbaModuleKind::Class),
            ("UserForm1", VbaModuleKind::Form),
            ("Hidden", VbaModuleKind::Standard),
        ]
    );
    let m = &modules[0];
    assert_eq!(m.error, None);
    // The Attribute lines the VBA editor hides are left out, the code page is decoded.
    assert!(
        m.code.starts_with("Option Explicit\n\n' Résumé of idle time\nSub Idle_Trend()\n    Range(\"A1\").Value = \"Idle\"\nEnd Sub\n"),
        "{}",
        m.code
    );
    assert!(!m.code.contains("Attribute") && !m.code.contains('\r'));
    let lines: Vec<&str> = m.code.lines().collect();
    let macros: Vec<(&str, &str)> = m.macros.iter().map(|x| (x.name.as_str(), lines[x.line])).collect();
    assert_eq!(macros, [("Idle_Trend", "Sub Idle_Trend()"), ("Split_Line", "Public Static Sub _")]);
    assert_eq!(modules[1].macros.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["OnSheet"]);
    assert!(modules[2].macros.is_empty() && modules[3].macros.is_empty(), "classes and forms list no macros");
    assert!(modules[4].macros.is_empty(), "Option Private Module hides its macros");
    assert_eq!(modules[4].code, "Option Private Module\nSub Secret()\nEnd Sub\n");
}

#[test]
fn a_module_without_its_stream_keeps_its_name_and_says_why() {
    let bin = vba_project_without(
        1252,
        &[("Module1", "Module", b"Sub A()\r\nEnd Sub\r\n"), ("Module2", "Module", b"Sub B()\r\nEnd Sub\r\n")],
        &["Module1"],
    );
    let modules = read_vba_project(&bin).unwrap();
    assert_eq!(modules[0].name, "Module1");
    assert!(modules[0].error.as_deref().is_some_and(|e| e.contains("missing")), "{:?}", modules[0].error);
    assert_eq!(modules[0].code, "");
    assert_eq!(modules[1].error, None);
    assert_eq!(modules[1].macros[0].name, "B");
}

#[test]
fn long_sources_and_other_code_pages_decode() {
    let mut source = b"Sub Long_One()\r\n".to_vec();
    while source.len() < 10_000 {
        source.extend_from_slice(b"    x = x + 1 ' \xC4\xE5\xEB\xFC\xF2\xE0\r\n");
    }
    source.extend_from_slice(b"End Sub\r\n");
    let modules = read_vba_project(&vba_project(1251, &[("Module1", "Module", &source)])).unwrap();
    assert_eq!(modules[0].macros[0].name, "Long_One");
    assert!(modules[0].code.contains("x = x + 1 ' Дельта"), "Windows-1251");
    assert!(modules[0].code.ends_with("End Sub\n"));
    let utf8 = read_vba_project(&vba_project(65001, &[("Module1", "Module", "' Zoë\r\n".as_bytes())])).unwrap();
    assert_eq!(utf8[0].code, "' Zoë\n");
    let sjis = read_vba_project(&vba_project(932, &[("Module1", "Module", b"' \x82\xA0x\r\n")])).unwrap();
    assert_eq!(sjis[0].code, "' \u{FFFD}x\n", "a two-byte character the reader can't decode is one replacement");
}

#[test]
fn a_file_that_is_not_a_vba_project_is_refused() {
    assert!(read_vba_project(b"not a compound file").is_err());
    assert!(read_vba_project(&compound_file(&[("PROJECT", b"Module=Module1")])).unwrap_err().contains("VBA storage"));
    assert!(read_vba_project(&compound_file(&[("VBA/_VBA_PROJECT", b"x")])).unwrap_err().contains("dir stream"));
    assert!(read_vba_project(&compound_file(&[("VBA/dir", b"\x02junk")])).unwrap_err().contains("damaged"));
}

/// Builds one MS-OVBA compressed chunk that expands to 4096 copies of `b'A'` in 6 bytes:
/// literal `b'A'` + copy token (offset 1, length 4095 with 4 offset bits -> `0x0FFC`).
fn repeated_4k_chunk() -> [u8; 6] {
    // Chunk body: flags = 0x02 (bit 0 literal, bit 1 copy), literal b'A', copy token (0x0FFC).
    // Body len = 4 -> header size field = 4 + 2 - 3 = 3 -> 0xB003.
    [0x03, 0xB0, 0x02, b'A', 0xFC, 0x0F]
}

fn dir_rec(out: &mut Vec<u8>, id: u16, data: &[u8]) {
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
}

#[test]
fn option_private_module_with_comment_and_dir_moduleprivate_hide_macros() {
    assert!(macros("Option Private Module ' keep hidden\nSub A()\nEnd Sub\n").is_empty());
    assert!(macros("Option Private Module'tight comment\nSub A()\nEnd Sub\n").is_empty());
    assert_eq!(macros("' Option Private Module\nSub Visible()\nEnd Sub\n").len(), 1);

    // A dir stream with MS-OVBA MODULEPRIVATE (0x0028) hides the module's macros even without
    // an `Option Private Module` line in the source text.
    let mut dir = Vec::new();
    dir_rec(&mut dir, 0x0003, &1252u16.to_le_bytes());
    dir_rec(&mut dir, 0x0019, b"PrivateMod");
    dir_rec(&mut dir, 0x001A, b"PrivateMod");
    dir_rec(&mut dir, 0x0031, &0u32.to_le_bytes());
    dir_rec(&mut dir, 0x0021, b"");
    dir_rec(&mut dir, 0x0028, b"");
    dir_rec(&mut dir, 0x002B, b"");
    dir_rec(&mut dir, 0x0010, b"");
    let dir_bin = vba_compress(&dir);
    let mod_bin = vba_compress(b"Sub HiddenByDir()\r\nEnd Sub\r\n");
    let bin = compound_file(&[("VBA/dir", &dir_bin), ("VBA/PrivateMod", &mod_bin)]);
    let modules = read_vba_project(&bin).unwrap();
    assert_eq!(modules.len(), 1);
    assert_eq!(modules[0].error, None);
    assert!(modules[0].macros.is_empty(), "MODULEPRIVATE (0x0028) hides macros");
    assert_eq!(modules[0].code, "Sub HiddenByDir()\nEnd Sub\n");
}

#[test]
fn failed_decompression_charges_budget_and_duplicate_streams_are_rejected() {
    // A ~25 KiB compressed bomb that tries to decompress to 16 MiB + 4 KiB (> MAX_MODULE_SOURCE).
    let chunk = repeated_4k_chunk();
    let mut bomb = Vec::with_capacity(1 + 4097 * chunk.len());
    bomb.push(0x01);
    for _ in 0..4097 {
        bomb.extend_from_slice(&chunk);
    }

    // Case 1: decompress charges *budget before returning Err so repeated failures exhaust it.
    let mut budget = MAX_PROJECT_SOURCE;
    for _ in 0..4 {
        assert!(decompress(&bomb, MAX_MODULE_SOURCE, &mut budget).is_err());
    }
    assert_eq!(budget, 0, "4 failing 16 MiB+ streams must exhaust the 64 MiB project budget");
    // Once budget is 0, another call fails immediately without decompressing.
    assert!(decompress(&bomb, MAX_MODULE_SOURCE, &mut budget).is_err());
    assert_eq!(budget, 0);

    // Case 2: 2,500 dir records targeting ONE failing oversized stream must reject duplicates in
    // O(1) after the first attempt rather than re-reading and re-decompressing 2,500 times.
    let mut dir = Vec::new();
    dir_rec(&mut dir, 0x0003, &1252u16.to_le_bytes());
    for idx in 0..2_500 {
        let name = format!("M{idx}");
        dir_rec(&mut dir, 0x0019, name.as_bytes());
        dir_rec(&mut dir, 0x001A, b"Bomb");
        dir_rec(&mut dir, 0x0031, &0u32.to_le_bytes());
        dir_rec(&mut dir, 0x0021, b"");
        dir_rec(&mut dir, 0x002B, b"");
    }
    dir_rec(&mut dir, 0x0010, b"");
    let dir_bin = vba_compress(&dir);
    let bin = compound_file(&[("VBA/dir", &dir_bin), ("VBA/Bomb", &bomb)]);
    let modules = read_vba_project(&bin).unwrap();
    assert_eq!(modules.len(), 2_500);
    assert!(modules[0].error.as_deref().is_some_and(|e| e.contains("more than")), "{:?}", modules[0].error);
    assert!(modules[1..].iter().all(|m| m.error.as_deref().is_some_and(|e| e.contains("already used"))));

    // Case 3: distinct oversized streams exhaust the 64 MiB project decompression budget so the
    // 5th and later streams fail immediately at 0 bytes instead of decompressing 16 MiB each.
    let mut dir2 = Vec::new();
    dir_rec(&mut dir2, 0x0003, &1252u16.to_le_bytes());
    let mut streams: Vec<(String, Vec<u8>)> = Vec::new();
    for idx in 0..8 {
        let name = format!("B{idx}");
        dir_rec(&mut dir2, 0x0019, name.as_bytes());
        dir_rec(&mut dir2, 0x001A, name.as_bytes());
        dir_rec(&mut dir2, 0x0031, &0u32.to_le_bytes());
        dir_rec(&mut dir2, 0x0021, b"");
        dir_rec(&mut dir2, 0x002B, b"");
        streams.push((format!("VBA/{name}"), bomb.clone()));
    }
    dir_rec(&mut dir2, 0x0010, b"");
    let dir2_bin = vba_compress(&dir2);
    let mut entries: Vec<(&str, &[u8])> = vec![("VBA/dir", &dir2_bin)];
    entries.extend(streams.iter().map(|(n, d)| (n.as_str(), d.as_slice())));
    let bin2 = compound_file(&entries);
    let modules2 = read_vba_project(&bin2).unwrap();
    assert_eq!(modules2.len(), 8);
    assert!(modules2.iter().all(|m| m.error.as_deref().is_some_and(|e| e.contains("more than"))));
    assert!(
        modules2[4].error.as_deref().is_some_and(|e| e.contains("more than 0 bytes")),
        "5th stream should see 0 remaining project budget: {:?}",
        modules2[4].error
    );
}

#[test]
fn project_stream_budget_caps_total_bytes_read_across_distinct_streams() {
    let s1 = vba_compress(&[b'a'; 300]);
    let s2 = vba_compress(&[b'b'; 300]);
    let s3 = vba_compress(&[b'c'; 80]);
    let bin = compound_file(&[("VBA/S1", &s1), ("VBA/S2", &s2), ("VBA/S3", &s3)]);
    let cf = CompoundFile::open(&bin).unwrap();
    let vba = cf.child(0, "VBA").unwrap();
    let mut budget = ProjectBudget { source: MAX_PROJECT_SOURCE, streams: (s1.len() + s3.len() + 10) as u64, seen_streams: HashSet::new() };
    let mk = |name: &str| DirModule { name: name.as_bytes().to_vec(), stream: name.as_bytes().to_vec(), ..DirModule::default() };
    assert!(module_source(&cf, vba, &mk("S1"), "S1", 1252, &mut budget).is_ok());
    let err = module_source(&cf, vba, &mk("S2"), "S2", 1252, &mut budget).unwrap_err();
    assert!(err.contains("limit exceeded"), "S2 should exceed remaining stream budget: {err}");
    // Oversized rejection did not wipe out the remaining budget for a smaller stream.
    assert!(module_source(&cf, vba, &mk("S3"), "S3", 1252, &mut budget).is_ok());
    // Re-reading an already-seen stream id is rejected even when budget remains.
    let dup = module_source(&cf, vba, &mk("S1"), "S1", 1252, &mut budget).unwrap_err();
    assert!(dup.contains("already used"), "{dup}");
}
