//! Reproducible web archive: sort paths, stream contents, and ignore filesystem metadata.

use std::fs::{self, File};
use std::io::{self, BufWriter, Seek, Write};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

pub fn run(args: &[&str]) -> Result<(), String> {
    let [site, output] = args else {
        return Err("usage: cargo xtask web-zip <site-directory> <out.zip>".into());
    };
    let (site, output) = (Path::new(site), Path::new(output));
    let mut entries = list_entries(site)?;
    let file = File::create_new(output).map_err(|e| format!("{}: {e}", output.display()))?;
    if let Err(e) = write_archive(BufWriter::new(file), &mut entries).and_then(|mut out| Ok(out.flush()?)) {
        let _ = fs::remove_file(output);
        return Err(format!("{}: {e}", output.display()));
    }
    Ok(())
}

struct Entry {
    name: String,
    path: PathBuf,
    directory: bool,
}

fn list_entries(site: &Path) -> Result<Vec<Entry>, String> {
    if !site.symlink_metadata().map_err(|e| format!("{}: {e}", site.display()))?.is_dir() {
        return Err(format!("{}: expected a real directory", site.display()));
    }
    let mut entries = Vec::new();
    visit(site, "", &mut entries)?;
    Ok(entries)
}

fn visit(path: &Path, prefix: &str, entries: &mut Vec<Entry>) -> Result<(), String> {
    let metadata = path.symlink_metadata().map_err(|e| format!("{}: {e}", path.display()))?;
    let directory = metadata.is_dir();
    if !directory && !metadata.is_file() {
        return Err(format!("{}: not a regular file or directory", path.display()));
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.contains(['\\', ':']))
        .ok_or_else(|| format!("{}: invalid ZIP path component", path.display()))?;
    let name = format!("{prefix}{name}{}", if directory { "/" } else { "" });
    if directory {
        let children = fs::read_dir(path).map_err(|e| format!("{}: {e}", path.display()))?;
        for child in children {
            let child = child.map_err(|e| format!("{}: {e}", path.display()))?;
            visit(&child.path(), &name, entries)?;
        }
    }
    entries.push(Entry { name, path: path.to_path_buf(), directory });
    Ok(())
}

fn write_archive<W: Write + Seek>(out: W, entries: &mut [Entry]) -> zip::result::ZipResult<W> {
    entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    let mut archive = ZipWriter::new(out);
    let opts = SimpleFileOptions::default().last_modified_time(DateTime::DEFAULT);
    let dirs = opts.unix_permissions(0o755);
    let files = opts.unix_permissions(0o644).compression_method(CompressionMethod::Deflated).compression_level(Some(9));
    for entry in entries {
        if entry.directory {
            archive.add_directory(&entry.name, dirs)?;
        } else {
            archive.start_file(&entry.name, files)?;
            io::copy(&mut File::open(&entry.path)?, &mut archive)?;
        }
    }
    archive.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::time::{Duration, SystemTime};

    #[test]
    fn archive_bytes_ignore_listing_order_and_mtimes() {
        let fixture = tempfile::tempdir().unwrap();
        let site = fixture.path().join("site");
        fs::create_dir_all(site.join("assets")).unwrap();
        let path = site.join("index.html");
        fs::write(&path, "editor").unwrap();
        fs::write(site.join("assets/main.js"), "export {};").unwrap();
        let file = File::options().write(true).open(path).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_577_836_800)).unwrap();
        let mut entries = list_entries(&site).unwrap();
        let first = write_archive(Cursor::new(Vec::new()), &mut entries).unwrap().into_inner();

        entries.reverse();
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_609_459_200)).unwrap();
        let second = write_archive(Cursor::new(Vec::new()), &mut entries).unwrap().into_inner();
        assert_eq!(first, second);
    }

    #[test]
    fn archive_has_one_root_sorted_entries_and_fixed_metadata() {
        let fixture = tempfile::tempdir().unwrap();
        let site = fixture.path().join("gridcraft-web-0.0.0");
        fs::create_dir_all(site.join("snippets/eframe")).unwrap();
        fs::write(site.join("index.html"), "editor").unwrap();
        fs::write(site.join("snippets/eframe/inline0.js"), "export {};").unwrap();
        let mut entries = list_entries(&site).unwrap();
        let bytes = write_archive(Cursor::new(Vec::new()), &mut entries).unwrap().into_inner();

        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let names: Vec<_> = (0..archive.len()).map(|i| archive.by_index(i).unwrap().name().unwrap().into_owned()).collect();
        let expected = [
            "gridcraft-web-0.0.0/",
            "gridcraft-web-0.0.0/index.html",
            "gridcraft-web-0.0.0/snippets/",
            "gridcraft-web-0.0.0/snippets/eframe/",
            "gridcraft-web-0.0.0/snippets/eframe/inline0.js",
        ];
        assert_eq!(names, expected);
        for (i, name) in names.iter().enumerate() {
            let entry = archive.by_index(i).unwrap();
            assert_eq!(entry.last_modified(), Some(DateTime::DEFAULT), "{name}");
            let (mode, method) = if entry.is_dir() { (0o40755, CompressionMethod::Stored) } else { (0o100644, CompressionMethod::Deflated) };
            assert_eq!(entry.unix_mode(), Some(mode), "{name}");
            assert_eq!(entry.compression(), method, "{name}");
        }
        let mut index = String::new();
        io::Read::read_to_string(&mut archive.by_name("gridcraft-web-0.0.0/index.html").unwrap(), &mut index).unwrap();
        assert_eq!(index, "editor");
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_refused_inside_and_as_the_root() {
        let fixture = tempfile::tempdir().unwrap();
        let site = fixture.path().join("site");
        fs::create_dir(&site).unwrap();
        fs::write(site.join("index.html"), "editor").unwrap();
        std::os::unix::fs::symlink("index.html", site.join("alias.html")).unwrap();
        let err = list_entries(&site).err().unwrap();
        assert!(err.contains("not a regular file or directory"), "{err}");

        let root_link = fixture.path().join("linked-site");
        std::os::unix::fs::symlink(&site, &root_link).unwrap();
        let err = list_entries(&root_link).err().unwrap();
        assert!(err.contains("expected a real directory"), "{err}");
    }
}
