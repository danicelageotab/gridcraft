//! VBA projects ([MS-OVBA]) read to be shown, never run: the modules of a workbook's
//! `vbaProject.bin`, their source code and the macros Excel's Macros dialog lists for them. The
//! project itself is carried through a save unchanged (`Workbook::vba_project`); nothing here
//! changes it.
//!
//! Reading is lenient and bounded. The project needs its `VBA/dir` stream; a module whose own
//! stream is missing or damaged keeps its name and gets an error instead of code. Decompressed
//! source is capped per module and for the whole project.
//!
//! Source text is in the project's code page (`PROJECTCODEPAGE`): the single-byte Windows, DOS
//! and Mac code pages and UTF-8 decode exactly. The East Asian multibyte ones (932, 936, 949,
//! 950) have no decoder here: their ASCII reads as is and each other character as U+FFFD.

use std::collections::HashSet;

use craft_cfb::CompoundFile;

/// Most decompressed source one module holds.
const MAX_MODULE_SOURCE: usize = 16 << 20;
/// Most decompressed source the whole project holds.
const MAX_PROJECT_SOURCE: usize = 64 << 20;
/// Largest stream read (`dir`, `PROJECT` or a module's).
const MAX_STREAM: u64 = 64 << 20;
/// Most modules read from the `dir` stream.
const MAX_MODULES: usize = 10_000;
/// Bytes a compressed chunk decompresses to at most ([MS-OVBA] 2.4.1.1.4).
const CHUNK: usize = 4096;

/// What a module is, as the VBA editor's Project window groups them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VbaModuleKind {
    /// A standard module (`Module1`).
    Standard,
    /// A sheet's or the workbook's module (`Sheet1`, `ThisWorkbook`).
    Document,
    /// A class module.
    Class,
    /// A UserForm's code.
    Form,
}

impl VbaModuleKind {
    /// Its name in JSON: `standard`, `document`, `class` or `form`.
    pub fn key(self) -> &'static str {
        match self {
            VbaModuleKind::Standard => "standard",
            VbaModuleKind::Document => "document",
            VbaModuleKind::Class => "class",
            VbaModuleKind::Form => "form",
        }
    }
}

/// A macro Excel lists in its Macros dialog: a `Sub` that is not `Private` and takes no
/// parameters, in a standard or document module without `Option Private Module`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VbaMacro {
    pub name: String,
    /// The line of [`VbaModule::code`] it starts on (0-based).
    pub line: usize,
}

/// A module of a VBA project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VbaModule {
    pub name: String,
    pub kind: VbaModuleKind,
    /// Its source as the VBA editor shows it: lines end in `\n`, and the `Attribute` lines the
    /// editor hides are left out. Empty when [`VbaModule::error`] says why.
    pub code: String,
    pub macros: Vec<VbaMacro>,
    /// Why its code could not be read.
    pub error: Option<String>,
}

/// The modules of the VBA project `bin` (a `vbaProject.bin` compound file), in the project's
/// order. Fails only when the file or its `dir` stream can't be read.
pub fn read_vba_project(bin: &[u8]) -> Result<Vec<VbaModule>, String> {
    let cf = CompoundFile::open(bin).map_err(|e| format!("the VBA project is not a compound file: {e}"))?;
    let vba = cf.child(0, "VBA").ok_or("the VBA project has no VBA storage")?;
    let dir_id = cf.child(vba, "dir").ok_or("the VBA project has no dir stream")?;
    let dir = cf.read_capped(dir_id, MAX_STREAM).map_err(|e| format!("the VBA project's dir stream can't be read: {e}"))?;
    let mut dir_budget = MAX_MODULE_SOURCE;
    let dir = decompress(&dir, MAX_MODULE_SOURCE, &mut dir_budget).map_err(|e| format!("the VBA project's dir stream is damaged: {e}"))?;
    let dir = parse_dir(&dir);
    let listed = cf
        .child(0, "PROJECT")
        .and_then(|id| cf.read_capped(id, MAX_STREAM).ok())
        .map(|b| ProjectKinds::parse(&decode(&b, dir.code_page)))
        .unwrap_or_default();
    let mut budget = ProjectBudget { source: MAX_PROJECT_SOURCE, streams: MAX_STREAM, seen_streams: HashSet::from([dir_id]) };
    Ok(dir
        .modules
        .iter()
        .map(|m| {
            let name = text(&m.name_unicode, &m.name, dir.code_page);
            let kind = match m.procedural {
                Some(false) => listed.kind_of(&name),
                _ => VbaModuleKind::Standard,
            };
            match module_source(&cf, vba, m, &name, dir.code_page, &mut budget) {
                Ok(source) => {
                    let code = shown_code(&source);
                    let macros =
                        if !m.private && matches!(kind, VbaModuleKind::Standard | VbaModuleKind::Document) { macros(&code) } else { Vec::new() };
                    VbaModule { name, kind, code, macros, error: None }
                }
                Err(e) => VbaModule { name, kind, code: String::new(), macros: Vec::new(), error: Some(e) },
            }
        })
        .collect())
}

/// Project-wide caps shared across every module read.
struct ProjectBudget {
    /// Remaining decompressed source bytes across all modules.
    source: usize,
    /// Remaining compressed stream bytes read across all modules.
    streams: u64,
    /// CFB directory ids already read, so duplicate `dir` entries can't re-read one stream.
    seen_streams: HashSet<usize>,
}

/// A module as the `dir` stream describes it ([MS-OVBA] 2.3.4.2.3.2).
#[derive(Default)]
struct DirModule {
    name: Vec<u8>,
    name_unicode: Vec<u8>,
    stream: Vec<u8>,
    stream_unicode: Vec<u8>,
    /// Where the compressed source starts in the module's stream.
    offset: u32,
    /// `MODULETYPE`: procedural (a standard module) or not (document, class or form).
    procedural: Option<bool>,
    /// `MODULEPRIVATE` (`0x0028`): module macros stay hidden from the Macros dialog.
    private: bool,
}

struct Dir {
    code_page: u16,
    modules: Vec<DirModule>,
}

/// The records of a decompressed `dir` stream that matter here: the code page and the modules.
/// Every record is an id, a size and that many bytes, except `PROJECTVERSION`, whose size field
/// is a reserved 4 with 6 bytes after it. A record cut off by the end of the stream ends it.
fn parse_dir(dir: &[u8]) -> Dir {
    let mut code_page = 1252;
    let mut modules = Vec::new();
    let mut cur: Option<DirModule> = None;
    let mut pos = 0;
    while let Some(&[a, b, s0, s1, s2, s3]) = dir.get(pos..pos + 6) {
        let id = u16::from_le_bytes([a, b]);
        let size = if id == 0x0009 { 6 } else { u32::from_le_bytes([s0, s1, s2, s3]) as usize };
        let start = pos + 6;
        let Some(data) = dir.get(start..start.saturating_add(size)) else { break };
        pos = start + size;
        match id {
            0x0003 => {
                if let Some(&[l, h]) = data.get(..2) {
                    code_page = u16::from_le_bytes([l, h]);
                }
            }
            // MODULENAME starts a module.
            0x0019 => {
                modules.extend(cur.take());
                if modules.len() >= MAX_MODULES {
                    break;
                }
                cur = Some(DirModule { name: data.to_vec(), ..DirModule::default() });
            }
            // MODULETERMINATOR ends one.
            0x002B => modules.extend(cur.take()),
            // The dir stream's terminator.
            0x0010 => break,
            _ => {
                let Some(m) = cur.as_mut() else { continue };
                match id {
                    0x0047 => m.name_unicode = data.to_vec(),
                    0x001A => m.stream = data.to_vec(),
                    0x0032 => m.stream_unicode = data.to_vec(),
                    0x0031 => {
                        if let Some(&[o0, o1, o2, o3]) = data.get(..4) {
                            m.offset = u32::from_le_bytes([o0, o1, o2, o3]);
                        }
                    }
                    0x0021 => m.procedural = Some(true),
                    0x0022 => m.procedural = Some(false),
                    0x0028 => m.private = true,
                    _ => {}
                }
            }
        }
    }
    modules.extend(cur);
    Dir { code_page, modules }
}

/// Which non-procedural modules the `PROJECT` stream ([MS-OVBA] 2.3.1) lists as documents and
/// which as forms; the rest are classes.
#[derive(Default)]
struct ProjectKinds {
    documents: Vec<String>,
    forms: Vec<String>,
}

impl ProjectKinds {
    fn parse(text: &str) -> ProjectKinds {
        let mut out = ProjectKinds::default();
        for line in text.lines() {
            // The module lists come before the first `[section]`.
            if line.starts_with('[') {
                break;
            }
            let Some((key, value)) = line.split_once('=') else { continue };
            if key.eq_ignore_ascii_case("Document") {
                // `Document=Sheet1/&H00000000`
                out.documents.push(value.split('/').next().unwrap_or(value).to_string());
            } else if key.eq_ignore_ascii_case("BaseClass") {
                out.forms.push(value.to_string());
            }
        }
        out
    }

    fn kind_of(&self, module: &str) -> VbaModuleKind {
        if self.documents.iter().any(|d| d.eq_ignore_ascii_case(module)) {
            VbaModuleKind::Document
        } else if self.forms.iter().any(|f| f.eq_ignore_ascii_case(module)) {
            VbaModuleKind::Form
        } else {
            VbaModuleKind::Class
        }
    }
}

/// A module's source, decompressed from its stream at its offset and decoded, within what is left
/// of the project's `budget`.
fn module_source(cf: &CompoundFile<'_>, vba: usize, m: &DirModule, name: &str, code_page: u16, budget: &mut ProjectBudget) -> Result<String, String> {
    let stream = text(&m.stream_unicode, &m.stream, code_page);
    let stream = if stream.is_empty() { name } else { stream.as_str() };
    let id = cf.child(vba, stream).ok_or_else(|| format!("its stream “{stream}” is missing"))?;
    if !budget.seen_streams.insert(id) {
        return Err(format!("its stream “{stream}” is already used by another module"));
    }
    let cap = budget.streams;
    let declared = cf.entry(id).map_or(0, |e| e.size);
    let data = cf.read_capped(id, cap).map_err(|e| {
        if declared <= cap {
            budget.streams = budget.streams.saturating_sub(declared);
        }
        format!("its stream can't be read: {e}")
    })?;
    budget.streams = budget.streams.saturating_sub(data.len() as u64);
    let compressed = data.get(m.offset as usize..).ok_or("its source offset is past the end of its stream")?;
    let raw = decompress(compressed, MAX_MODULE_SOURCE, &mut budget.source).map_err(|e| format!("its source is damaged: {e}"))?;
    Ok(decode(&raw, code_page))
}

/// A name the `dir` stream gives in UTF-16LE (preferred, when present) and in the code page.
fn text(unicode: &[u8], bytes: &[u8], code_page: u16) -> String {
    if unicode.len() >= 2 {
        let units: Vec<u16> = unicode.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        return String::from_utf16_lossy(&units);
    }
    decode(bytes, code_page)
}

/// `bytes` in `code_page` (see the module docs for what decodes exactly).
fn decode(bytes: &[u8], code_page: u16) -> String {
    if code_page == 65001 {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    if craft_codepage::is_multibyte_code_page(code_page) {
        // A byte from 0x80 leads a two-byte character here.
        let mut out = String::with_capacity(bytes.len());
        let mut it = bytes.iter();
        while let Some(&b) = it.next() {
            if b < 0x80 {
                out.push(char::from(b));
            } else {
                it.next();
                out.push('\u{FFFD}');
            }
        }
        return out;
    }
    bytes.iter().map(|&b| craft_codepage::code_page_byte(code_page, b)).collect()
}

/// Source as the VBA editor shows it: `\n` line ends, without the `Attribute` lines.
fn shown_code(source: &str) -> String {
    let shown: Vec<&str> = source
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .filter(|line| !line.get(..10).is_some_and(|h| h.eq_ignore_ascii_case("Attribute ")))
        .collect();
    shown.join("\n")
}

/// The macros of a module's shown code (see [`VbaMacro`]).
fn macros(code: &str) -> Vec<VbaMacro> {
    let lines: Vec<&str> = code.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(&first) = lines.get(i) {
        let start = i;
        let mut logical = first.to_string();
        // A line ending in ` _` goes on on the next.
        while logical.trim_end().ends_with(" _")
            && let Some(next) = lines.get(i + 1)
        {
            let keep = logical.trim_end().len() - 1;
            logical.truncate(keep);
            logical.push_str(next);
            i += 1;
        }
        i += 1;
        let before_comment = logical.split('\'').next().unwrap_or(&logical);
        let words: Vec<&str> = before_comment.split_whitespace().take(4).collect();
        if words.len() == 3 && words.iter().zip(["option", "private", "module"]).all(|(w, k)| w.eq_ignore_ascii_case(k)) {
            return Vec::new();
        }
        if let Some(name) = listed_sub(&logical) {
            out.push(VbaMacro { name, line: start });
        }
    }
    out
}

/// The rest of `s` after the keyword `kw` (any case) and the blanks after it.
fn keyword<'a>(s: &'a str, kw: &str) -> Option<&'a str> {
    let rest = s.get(kw.len()..)?;
    (s.get(..kw.len())?.eq_ignore_ascii_case(kw) && rest.starts_with([' ', '\t'])).then(|| rest.trim_start())
}

/// The name of the `Sub` a logical line declares, when it is one the Macros dialog lists: not
/// `Private`, and no parameters.
fn listed_sub(line: &str) -> Option<String> {
    let mut s = line.trim_start();
    if keyword(s, "Private").is_some() {
        return None;
    }
    s = keyword(s, "Public").unwrap_or(s);
    s = keyword(s, "Static").unwrap_or(s);
    let s = keyword(s, "Sub")?;
    let end = s.find(|c: char| c == '(' || c == '\'' || c.is_whitespace()).unwrap_or(s.len());
    let (name, rest) = s.split_at(end);
    if name.is_empty() {
        return None;
    }
    let rest = rest.trim_start();
    let parameterless = match rest.strip_prefix('(') {
        Some(params) => params.split_once(')').is_some_and(|(inside, _)| inside.trim().is_empty()),
        None => rest.is_empty() || rest.starts_with('\''),
    };
    parameterless.then(|| name.to_string())
}

/// Decompresses a compressed container ([MS-OVBA] 2.4.1), refusing to produce more than `cap`
/// bytes or exceed `budget`. Every produced byte (and any chunk or token that would exceed the
/// limit) is charged to `budget` before pushing or returning `Err`.
fn decompress(data: &[u8], cap: usize, budget: &mut usize) -> Result<Vec<u8>, String> {
    let Some((&sig, mut rest)) = data.split_first() else { return Err("it is empty".into()) };
    if sig != 1 {
        return Err(format!("it starts with {sig:#04x}, not 0x01"));
    }
    let limit = cap.min(*budget);
    let too_large = || format!("it decompresses to more than {limit} bytes");
    let mut out: Vec<u8> = Vec::new();
    while let Some(&[l, h]) = rest.get(..2) {
        let header = u16::from_le_bytes([l, h]);
        if (header >> 12) & 0b111 != 0b011 {
            return Err(format!("a chunk header ({header:#06x}) has the wrong signature"));
        }
        let size = usize::from(header & 0x0FFF) + 3;
        // The last chunk may be cut short: decompress what is there.
        let chunk = rest.get(2..size.min(rest.len())).unwrap_or_default();
        rest = rest.get(size..).unwrap_or_default();
        let start = out.len();
        if header & 0x8000 == 0 {
            // An uncompressed chunk: its 4096 bytes as they are.
            let n = chunk.len();
            if out.len().saturating_add(n) > cap || n > *budget {
                *budget = budget.saturating_sub(n);
                return Err(too_large());
            }
            *budget -= n;
            out.extend_from_slice(chunk);
            continue;
        }
        decompress_chunk(chunk, start, cap, budget, &mut out, &too_large)?;
    }
    Ok(out)
}

fn decompress_chunk(
    chunk: &[u8],
    start: usize,
    cap: usize,
    budget: &mut usize,
    out: &mut Vec<u8>,
    too_large: &dyn Fn() -> String,
) -> Result<(), String> {
    let mut i = 0;
    while let Some(&flags) = chunk.get(i) {
        i += 1;
        for bit in 0..8 {
            let Some(&first) = chunk.get(i) else { break };
            let done = out.len() - start;
            if flags & (1 << bit) == 0 {
                if done >= CHUNK {
                    return Err(format!("a chunk decompresses to more than {CHUNK} bytes"));
                }
                if out.len() >= cap || *budget == 0 {
                    *budget = budget.saturating_sub(1);
                    return Err(too_large());
                }
                *budget -= 1;
                out.push(first);
                i += 1;
                continue;
            }
            let Some(&[t0, t1]) = chunk.get(i..i + 2) else { return Err("a copy token is cut off".into()) };
            i += 2;
            let token = u16::from_le_bytes([t0, t1]);
            // The more of the chunk is done, the more bits the offset takes (2.4.1.3.19.1).
            let mut bits = 4;
            while (1usize << bits) < done {
                bits += 1;
            }
            let length = usize::from(token & (0xFFFF >> bits)) + 3;
            let offset = usize::from(token >> (16 - bits)) + 1;
            if offset > done {
                return Err("a copy token reaches back before its chunk".into());
            }
            if done + length > CHUNK {
                return Err(format!("a chunk decompresses to more than {CHUNK} bytes"));
            }
            if out.len().saturating_add(length) > cap || length > *budget {
                *budget = budget.saturating_sub(length);
                return Err(too_large());
            }
            *budget -= length;
            // Byte by byte: the copy may overlap what it writes.
            for _ in 0..length {
                out.push(out[out.len() - offset]);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
