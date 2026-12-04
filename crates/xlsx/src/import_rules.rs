//! Rules the non-XLSX readers (`.xls`, XLSB, ODS) apply the way the XLSX reader does: what a file
//! says about its sheets never fails the import. A workbook with nothing to show still opens, and
//! names Excel forbids are repaired, each with a warning.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gridcraft_core::{CellRef, is_r1c1_name, valid_defined_name};
use gridcraft_model::{Sheet, Workbook};

use crate::ReadReport;

/// Said once when any sheet was renamed.
pub(crate) const RENAMED: &str = "Some sheet names were shortened or renamed to valid, unique sheet names.";

/// The characters a sheet name cannot hold.
fn forbidden(c: char) -> bool {
    matches!(c, ':' | '\\' | '/' | '?' | '*' | '[' | ']')
}

/// The name for the sheet a file calls `original`, as its `index`-th sheet, with previous names
/// already recorded: the characters Excel forbids are dropped, as are apostrophes at
/// either end, the rest is cut to 31 characters, an empty name becomes `Sheet<n>` (a name of spaces
/// only is one Excel takes and is kept), and a name
/// another sheet already has (or the reserved `History`) gets a ` (2)`, ` (3)`… suffix.
///
/// Excel refuses all of these when a person types a name, but files written by other programs
/// (or by Excel itself, long ago) carry them, and a reader that refuses the file for that is
/// refusing data it could show. An XLSX written from the result is one Excel opens.
pub(crate) fn readable_sheet_name(names: &mut crate::read::SheetNames, original: &str, index: usize) -> String {
    if index == 0 {
        names.insert("History");
    }
    let kept: String = original.chars().filter(|c| !forbidden(*c)).collect();
    let cut: String = kept.trim_matches('\'').chars().take(31).collect();
    // Cutting can leave the apostrophe that sat at the 31st character at the end.
    names.unique(cut.trim_end_matches('\''), index)
}

/// Whether a defined name reads as a cell reference (`MU1`, `TAX2012`) or as an R1C1 one (`R`,
/// `C`, `RC`, `R2C3`), which Excel doesn't accept as a name. Files written when the grid ended at
/// column IV carry names such as `MU1`; in today's 16,384-column grid they are cells.
pub(crate) fn reads_as_reference(name: &str) -> bool {
    CellRef::parse(name).is_some() || is_r1c1_name(name)
}

/// Said once when a reader renamed defined names Excel can't hold.
pub(crate) const NAMES_RENAMED: &str = "Some defined names Excel doesn't allow (a cell reference such as TAX2020, or a name with spaces, hyphens or a leading digit) were renamed to valid, unique names with a leading underscore or underscores for the characters Excel forbids; formulas that use them follow.";

/// The longest defined name Excel holds, in characters.
const MAX_NAME_CHARS: usize = 255;

/// The name for the defined name `original` when Excel can't hold it: each character Excel
/// forbids (a space, `-`, `/`…) becomes `_`, and a `_` goes in front of a name that doesn't start
/// with a letter, `_` or `\` (`1st`) or that reads as a reference ([`reads_as_reference`]: `MU1`
/// becomes `_MU1`), and a name
/// that is too long is cut. The result passes [`valid_defined_name`]; making it unique is the
/// caller's, by putting more underscores in front.
pub(crate) fn excel_name(original: &str) -> String {
    let mut name: String = original.chars().map(|c| if c.is_alphanumeric() || matches!(c, '_' | '.' | '\\' | '?') { c } else { '_' }).collect();
    while !valid_defined_name(&name) {
        if name.chars().count() > MAX_NAME_CHARS {
            name = name.chars().take(MAX_NAME_CHARS).collect();
        } else {
            name.insert(0, '_');
        }
    }
    name
}

/// The names Excel holds for the defined names (`written`) that `needs_rename` says it can't hold
/// as they are, by the written name in lower case (names compare without regard to case): each
/// gets [`excel_name`], made different from every name the document keeps (the `written` ones
/// `needs_rename` passes) and from every other new one by more underscores in front. One map
/// serves a name's definition and every formula that uses it, so a sheet's name that hides the
/// workbook's of its spelling still does. An empty name is left out. The ODS reader renames
/// whatever [`valid_defined_name`] refuses and reserves existing valid names before assigning
/// the replacements.
pub(crate) fn excel_names<'a>(written: impl Iterator<Item = &'a str> + Clone, needs_rename: impl Fn(&str) -> bool) -> HashMap<String, String> {
    let mut taken: HashSet<String> = written.clone().filter(|n| !n.is_empty() && !needs_rename(n)).map(str::to_lowercase).collect();
    // How many underscores each base has tried, so a crowd of names meeting at one base stays linear.
    let mut tried: HashMap<String, usize> = HashMap::new();
    let mut renamed = HashMap::new();
    for name in written.filter(|n| !n.is_empty() && needs_rename(n)) {
        let key = name.to_lowercase();
        if renamed.contains_key(&key) {
            continue;
        }
        let base = excel_name(name);
        let k = tried.entry(base.to_lowercase()).or_default();
        let new = loop {
            let digits = k.to_string();
            let candidate = if base.chars().count() + *k <= MAX_NAME_CHARS {
                format!("{}{base}", "_".repeat(*k))
            } else {
                // Past the length limit: the counter replaces the end of the name.
                format!("{}{digits}", base.chars().take(MAX_NAME_CHARS - digits.len()).collect::<String>())
            };
            *k += 1;
            if taken.insert(candidate.to_lowercase()) {
                break candidate;
            }
        };
        renamed.insert(key, new);
    }
    renamed
}

/// The names the `.xls` and XLSB readers give the worksheets a file stores as `stored` (each with
/// its index among the file's sheets), in order. A name the file formats allow
/// ([`Workbook::check_read_sheet_name`]) is kept as stored, `History` included. A name they forbid
/// (a character of `: \ / ? * [ ]`, an apostrophe at either end, blank, over 31 characters) is
/// repaired by [`readable_sheet_name`], apart from every kept name, and [`RENAMED`] is said once.
/// Two kept names that are the same are refused. `wb` holds no sheet yet.
pub(crate) fn stored_sheet_names(wb: &Workbook, stored: &[(usize, &str)], report: &mut ReadReport) -> Result<Vec<String>, String> {
    let allowed: Vec<bool> = stored.iter().map(|&(_, name)| wb.check_read_sheet_name(name, None).is_ok()).collect();
    let mut names = crate::read::SheetNames::default();
    let mut kept = HashSet::new();
    for (&(_, name), _) in stored.iter().zip(&allowed).filter(|(_, ok)| **ok) {
        if !kept.insert(name.to_ascii_lowercase()) {
            return Err("That name is already taken. Try a different one.".into());
        }
        names.insert(name);
    }
    if allowed.contains(&false) {
        report.warn(RENAMED);
    }
    Ok(stored.iter().zip(&allowed).map(|(&(i, name), &ok)| if ok { name.to_owned() } else { readable_sheet_name(&mut names, name, i) }).collect())
}

/// Points every reference the workbook holds (cells, defined names, conditional formats, data
/// validations) at the sheets [`stored_sheet_names`] renamed: `renames` pairs each stored name
/// with its new one. No new name is any stored one, so the renames don't chain.
pub(crate) fn follow_sheet_renames(wb: &mut Workbook, renames: &[(&str, &str)]) {
    if renames.is_empty() {
        return;
    }
    wb.rewrite_references(&|_, e| renames.iter().fold(e, |e, &(old, new)| gridcraft_formula::adjust::rename_sheet(e, old, new)));
}

/// A workbook whose file holds no worksheet to show (a chart-only workbook, which Excel opens)
/// gets one empty sheet and a warning, as when an XLSX has none, instead of failing to open.
pub(crate) fn ensure_a_sheet(wb: &mut Workbook, report: &mut ReadReport) {
    if wb.sheets.is_empty() {
        report.warn("the workbook has no worksheets; added an empty sheet");
        wb.sheets.push(Arc::new(Sheet::new("Sheet1")));
    }
}
