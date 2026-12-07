use super::*;
use crate::testing::{compound_file, vba_compress, vba_project, vba_project_without};

#[test]
fn the_spec_example_without_copy_tokens_decompresses() {
    // [MS-OVBA] 3.2.1: "abcdefghijklmnopqrstuv." as three token sequences of literals.
    let compressed = [
        0x01, 0x19, 0xB0, 0x00, 0x61, 0x62, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x00, 0x69, 0x6A, 0x6B, 0x6C, 0x6D, 0x6E, 0x6F, 0x70, 0x00, 0x71,
        0x72, 0x73, 0x74, 0x75, 0x76, 0x2E,
    ];
    assert_eq!(decompress(&compressed, 1 << 20).unwrap(), b"abcdefghijklmnopqrstuv.");
}

#[test]
fn a_copy_token_repeats_earlier_bytes_even_when_it_overlaps_its_output() {
    // "abc", then offset 3 and length 6 (token 0x2003 with 4 offset bits): "abcabcabc".
    let compressed = [0x01, 0x05, 0xB0, 0x08, b'a', b'b', b'c', 0x03, 0x20];
    assert_eq!(decompress(&compressed, 1 << 20).unwrap(), b"abcabcabc");
    // Past 16 bytes into a chunk the offset takes 5 bits: offset 17, length 3 is 0x8000.
    let mut c = vec![0x01, 0, 0];
    for group in b"abcdefghijklmnop".chunks(8) {
        c.push(0);
        c.extend_from_slice(group);
    }
    c.extend_from_slice(&[0x02, b'q', 0x00, 0x80]);
    let size = (c.len() - 1 - 3) as u16;
    c[1..3].copy_from_slice(&(0xB000 | size).to_le_bytes());
    assert_eq!(decompress(&c, 1 << 20).unwrap(), b"abcdefghijklmnopqabc");
}

#[test]
fn damaged_or_oversized_containers_are_refused() {
    assert!(decompress(&[], 100).is_err());
    assert!(decompress(&[0x02, 0x00, 0xB0], 100).is_err(), "wrong signature byte");
    assert!(decompress(&[0x01, 0x01, 0x00, 0x00, b'a'], 100).is_err(), "wrong chunk signature");
    assert!(decompress(&[0x01, 0x03, 0xB0, 0x01, 0x00, 0x00], 100).is_err(), "a copy token before any byte of its chunk");
    assert!(decompress(&[0x01, 0x04, 0xB0, 0x02, b'a', 0x00], 100).is_err(), "a copy token cut off");
    assert!(decompress(&[0x01, 0x05, 0xB0, 0x08, b'a', b'b', b'c', 0x03, 0x20], 8).is_err(), "more than the cap");
    assert_eq!(decompress(&vba_compress(&[7; 9000]), 9000).unwrap(), [7; 9000]);
    assert!(decompress(&vba_compress(&[7; 9000]), 8999).is_err());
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
