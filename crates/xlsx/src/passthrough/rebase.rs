use super::read::{apply_note_fills, first_free_block, merge_vml, relids_in};
use super::write::{NameMap, attach, part_rels_xml, reachable_in, remap, sheet_owned_parts, timeline_key, write_parts};
use super::*;

/// A sheet's kept content being written.
pub struct SheetKept<'a> {
    p: Option<&'a Preserved>,
    names: NameMap,
    ids: HashMap<String, String>,
    /// Lowercased `<timeline name="..."/>` values surviving in this sheet's written timeline parts.
    live_timeline_names: HashSet<String>,
}

impl<'a> SheetKept<'a> {
    /// Writes the sheet's kept parts and adds their relationships to the sheet's.
    pub fn write(sheet: &'a Sheet, rels: &mut Rels, out: &mut Out) -> SheetKept<'a> {
        let Some(p) = sheet.preserved.as_deref() else {
            return SheetKept { p: None, names: NameMap::new(), ids: HashMap::new(), live_timeline_names: HashSet::new() };
        };
        let mut owned = sheet_owned_parts(p);
        // A kept PivotTable whose cache wasn't kept with the workbook is left out.
        let (wb_names, cache_ids, live_timeline_caches) = (&out.kept.wb_names, &out.kept.cache_ids, &out.kept.live_timeline_caches);
        let mut orphan: HashSet<String> = owned
            .iter()
            .filter(|q| {
                let direct = q.rels.iter().filter(|r| !r.external && is_kind(r, &["pivotCacheDefinition"]));
                // A table with no relationship to its cache names it by `cacheId` instead.
                let by_id = || {
                    q.content_type == CT_PIVOT_TABLE
                        && crate::xml::parse(&q.data).ok().and_then(|x| x.attr_u32("cacheId")).is_some_and(|id| !cache_ids.contains(&id))
                };
                let direct_is_orphan = direct.into_iter().any(|r| !wb_names.contains_key(&normalize(&r.target)));
                direct_is_orphan || by_id()
            })
            .map(|q| normalize(&q.name))
            .collect();
        let mut live_timeline_names = HashSet::new();
        for q in &mut owned {
            if !q.content_type.eq_ignore_ascii_case(CT_TIMELINE) {
                continue;
            }
            match filter_timeline_part(&q.data, live_timeline_caches) {
                Some((patched, names)) => {
                    if let Some(bytes) = patched {
                        q.data = Arc::from(bytes);
                    }
                    live_timeline_names.extend(names);
                }
                None => {
                    orphan.insert(normalize(&q.name));
                }
            }
        }
        let (parts, sheet_rels): (Cow<'_, [PreservedPart]>, Cow<'_, [PreservedRel]>) = if orphan.is_empty() {
            (Cow::Borrowed(&owned), Cow::Borrowed(&p.rels))
        } else {
            (
                owned.into_iter().filter(|q| !orphan.contains(&normalize(&q.name))).collect(),
                p.rels.iter().filter(|r| r.external || !orphan.contains(&normalize(&r.target))).cloned().collect(),
            )
        };
        let names = write_parts(out, parts.iter());
        let ids = attach(rels, &sheet_rels, &names);
        SheetKept { p: Some(p), names, ids, live_timeline_names }
    }

    /// Drawing relationships have their own id space, separate from the worksheet's.
    pub fn control_proxies(&self, rels: &mut Rels) -> Vec<String> {
        let Some(proxies) = self.p.and_then(|p| p.control_proxies.as_ref()) else { return Vec::new() };
        let ids = attach(rels, &proxies.rels, &self.names);
        proxies.anchors.iter().filter_map(|a| remap(a, &ids)).collect()
    }

    /// The parts behind a table that still exists under the same model identity.
    pub fn table_binding(&self, model: &Table, cols: &[String]) -> Option<TableBinding<'a>> {
        let table = self.p?.tables.iter().find(|t| t.uid == model.uid.get())?;
        let editable = model.query_table.is_some();
        let original = match_columns(&table.columns, model, cols)?;
        // Opaque parts may name a column by its original ID. The editable case can renumber
        // originally positional IDs, since we can reconcile the query XML with the new order.
        let positional = editable && table.columns.iter().enumerate().all(|(i, c)| c.id == i as u32 + 1);
        let mut next = table.columns.iter().map(|c| c.id).max().unwrap_or(0);
        let ids = original
            .iter()
            .enumerate()
            .map(|(i, c)| {
                if positional {
                    i as u32 + 1
                } else if let Some(c) = c {
                    c.id
                } else {
                    next = next.saturating_add(1);
                    next
                }
            })
            .collect();
        Some(TableBinding { table, ids, original })
    }

    /// The sheet's kept content.
    pub(super) fn preserved(&self) -> Option<&'a Preserved> {
        self.p
    }

    fn vml(&self) -> Option<&'a PreservedPart> {
        self.p?.vml.as_ref()
    }

    fn write_vml_rels(&self, vml: &PreservedPart, name: &str, out: &mut Out) {
        if !vml.rels.is_empty() {
            out.part(&rels_part_name(name), None, part_rels_xml(&vml.rels, &self.names).into_bytes());
        }
    }

    /// The number GridCraft's own VML shapes start after when they join the kept drawing
    /// ([`SheetKept::notes_vml`] numbers them `base + 1`, `base + 2`…); `None` without one.
    pub fn shape_base(&self) -> Option<u64> {
        let vml = self.vml()?;
        Some(first_free_block(&String::from_utf8_lossy(&vml.data)).saturating_mul(1024))
    }

    /// GridCraft's notes and form controls VML for part `name`, merged with the kept control and
    /// object shapes, and with the pictures that fill the boxes of notes.
    pub fn notes_vml(&self, ours: String, name: &str, out: &mut Out) -> String {
        let text = match self.vml() {
            Some(vml) => {
                self.write_vml_rels(vml, name, out);
                merge_vml(&String::from_utf8_lossy(&vml.data), &ours)
            }
            None => ours,
        };
        self.fill_notes(text, name, out)
    }

    /// `vml` with the kept pictures in the boxes of the notes they filled. The images and the
    /// drawing's relationships to them are written with the fills that went in; when the drawing
    /// is a kept one with relationships of its own, those are already written.
    fn fill_notes(&self, vml: String, name: &str, out: &mut Out) -> String {
        let Some(nf) = self.p.and_then(|p| p.note_fills.as_ref()) else { return vml };
        let (text, used) = apply_note_fills(&vml, &nf.fills);
        if used.is_empty() {
            return vml;
        }
        if self.vml().is_none() {
            let ids: HashSet<String> = used.iter().flat_map(|f| relids_in(&f.xml)).collect();
            let rels: Vec<PreservedRel> = nf.rels.iter().filter(|r| ids.contains(&r.id)).cloned().collect();
            let needed = reachable_in(&nf.parts, rels.iter());
            let names = write_parts(out, nf.parts.iter().filter(|q| needed.contains(&normalize(&q.name))));
            out.part(&rels_part_name(name), None, part_rels_xml(&rels, &names).into_bytes());
        }
        text
    }

    /// The kept VML drawing of a sheet without notes; its new relationship id.
    pub fn lone_vml(&self, rels: &mut Rels, out: &mut Out) -> Option<String> {
        let vml = self.vml()?;
        let name = out.kept.claim(&vml.name);
        out.part(&name, Some(CT_VML), vml.data.to_vec());
        self.write_vml_rels(vml, &name, out);
        Some(rels.add("vmlDrawing", &format!("/{name}")))
    }

    /// The new relationship id for `<pageSetup r:id>` (printer settings).
    pub fn page_setup_id(&self) -> Option<&str> {
        let old = &self.p?.elements.iter().find(|e| e.slot == "pageSetup")?.xml;
        self.ids.get(old).map(String::as_str)
    }

    /// The kept sheet elements that go after `<legacyDrawing>`, in schema order, with GridCraft's
    /// own form control entries (`controls`, see `controls::write`) in the sheet's one
    /// `<controls>` element.
    pub fn elements(&self, controls: &str) -> String {
        let mut s = String::new();
        let mut placed = controls.is_empty();
        if let Some(p) = self.p {
            for slot in SHEET_SLOTS {
                for e in p.elements.iter().filter(|e| e.slot == *slot) {
                    if let Some(mut x) = remap(&e.xml, &self.ids) {
                        if *slot == "controls"
                            && !placed
                            && let Some(i) = controls_insert_at(&x)
                        {
                            x.insert_str(i, controls);
                            placed = true;
                        }
                        s.push_str(&x);
                    }
                }
            }
        }
        // `<controls>` comes last of the kept elements.
        if !placed {
            s.push_str(&crate::controls::controls_element(controls));
        }
        s
    }

    /// The kept `<customSheetViews>` (this sheet's part of each custom view, with the printer
    /// settings of each): they go after the sheet's filter and before `<mergeCells>`.
    pub fn custom_sheet_views(&self) -> String {
        self.slot(SLOT_CUSTOM_SHEET_VIEWS)
    }

    /// The kept `<customProperties>`: they go right after `<colBreaks>`.
    pub fn custom_properties(&self) -> String {
        self.slot(SLOT_CUSTOM_PROPERTIES)
    }

    /// The sheet's kept `<x15:timelineRefs>` extension, or empty when the sheet has no timelines.
    pub fn timeline_ext(&self) -> String {
        let Some(p) = self.p else { return String::new() };
        let mut refs = String::new();
        for e in p.elements.iter().filter(|e| e.slot == SLOT_TIMELINE_REF) {
            if let Some(id) = self.ids.get(&e.xml) {
                let _ = write!(refs, "<x15:timelineRef r:id=\"{}\"/>", esc_attr(id));
            }
        }
        if refs.is_empty() {
            return String::new();
        }
        format!("<ext uri=\"{EXT_SHEET_TIMELINES}\" xmlns:x15=\"{NS_X15}\"><x15:timelineRefs>{refs}</x15:timelineRefs></ext>")
    }

    /// Whether a kept timeline drawing frame (`<timeslicer>`) still has a live backing timeline
    /// part and `x15:timelineRef` on this sheet.
    pub fn keeps_timeline_drawing(&self, name: Option<&str>) -> bool {
        let Some(p) = self.p else { return false };
        if !p.elements.iter().any(|e| e.slot == SLOT_TIMELINE_REF && self.ids.contains_key(&e.xml)) {
            return false;
        }
        match name {
            Some(n) => self.live_timeline_names.contains(&n.to_lowercase()),
            None => !self.live_timeline_names.is_empty(),
        }
    }

    fn slot(&self, slot: &str) -> String {
        let Some(p) = self.p else { return String::new() };
        p.elements.iter().filter(|e| e.slot == slot).filter_map(|e| remap(&e.xml, &self.ids)).collect()
    }
}

/// Filters `<timeline>` elements in an `xl/timelines/timeline*.xml` part against surviving
/// workbook timeline caches. Returns `None` when no `<timeline>` survives (prune the part), or
/// `Some((optional_patched_xml, surviving_lowercased_names))`.
fn filter_timeline_part(data: &[u8], live_caches: &HashSet<String>) -> Option<(Option<Vec<u8>>, Vec<String>)> {
    if live_caches.is_empty() {
        return None;
    }
    let text = xml::to_utf8(data);
    let mut reader = Reader::from_reader(text.as_ref());
    let mut writer = Writer::new(Vec::with_capacity(data.len()));
    let mut buf = Vec::new();
    let mut live_names = Vec::new();
    let mut kept_any = false;
    let mut dropped_any = false;
    let mut skip_depth: usize = 0;
    let mut depth = 0usize;
    let timeline_keep = |e: &BytesStart<'_>| -> Option<Option<String>> {
        let mut cache = None;
        let mut name = None;
        for a in e.attributes().with_checks(false) {
            let a = a.ok()?;
            let local_k = a.key.local_name();
            if local_k.as_ref() == "cache" {
                cache = a.normalized_value(XmlVersion::Explicit1_0).ok().map(|v| timeline_key(&v));
            } else if local_k.as_ref() == "name" {
                name = a.normalized_value(XmlVersion::Explicit1_0).ok().map(|v| timeline_key(&v));
            }
        }
        Some(cache.filter(|c| live_caches.contains(c)).map(|_| name.unwrap_or_default()))
    };
    loop {
        let ev = reader.read_event_into(&mut buf).ok()?;
        if skip_depth > 0 {
            match ev {
                Event::Eof => break,
                Event::Start(_) => skip_depth += 1,
                Event::End(_) => skip_depth -= 1,
                _ => {}
            }
            buf.clear();
            continue;
        }
        match ev {
            Event::Eof => break,
            Event::Start(e) if depth == 1 && e.local_name().as_ref() == "timeline" => match timeline_keep(&e)? {
                Some(name) => {
                    kept_any = true;
                    if !name.is_empty() {
                        live_names.push(name);
                    }
                    depth += 1;
                    writer.write_event(Event::Start(e)).ok()?;
                }
                None => {
                    dropped_any = true;
                    skip_depth = 1;
                }
            },
            Event::Empty(e) if depth == 1 && e.local_name().as_ref() == "timeline" => match timeline_keep(&e)? {
                Some(name) => {
                    kept_any = true;
                    if !name.is_empty() {
                        live_names.push(name);
                    }
                    writer.write_event(Event::Empty(e)).ok()?;
                }
                None => dropped_any = true,
            },
            Event::Start(e) => {
                depth += 1;
                writer.write_event(Event::Start(e)).ok()?;
            }
            Event::End(e) => {
                depth -= 1;
                writer.write_event(Event::End(e)).ok()?;
            }
            Event::Decl(_) if matches!(text, Cow::Owned(_)) => writer.get_mut().extend_from_slice(XML_DECL.as_bytes()),
            ev => writer.write_event(ev).ok()?,
        }
        buf.clear();
    }
    if !kept_any {
        return None;
    }
    Some((dropped_any.then(|| writer.into_inner()), live_names))
}

/// The parts that hang off a table part, and the file's numbering of the table's columns, for a
/// table that is still the one the file had (see [`SheetKept::table_binding`]).
pub struct TableBinding<'a> {
    table: &'a PreservedTable,
    /// The `id` of each `<tableColumn>`, in column order.
    ids: Vec<u32>,
    /// The file columns these output columns came from.
    original: Vec<Option<&'a PreservedTableColumn>>,
}

impl TableBinding<'_> {
    pub fn attrs(&self) -> &[(String, String)] {
        &self.table.attrs
    }

    pub fn filter_attrs(&self) -> &[(String, String)] {
        &self.table.filter_attrs
    }

    pub fn columns_attrs(&self) -> &[(String, String)] {
        &self.table.columns_attrs
    }

    pub fn original_column(&self, i: usize) -> Option<&PreservedTableColumn> {
        self.original.get(i).copied().flatten()
    }

    /// The `id` of column `i`, when the file numbered it.
    pub fn column_id(&self, i: usize) -> Option<u32> {
        self.ids.get(i).copied()
    }

    pub fn original_query_fields(&self) -> impl Iterator<Item = u32> + '_ {
        self.table.columns.iter().filter_map(|c| c.query_field_id)
    }

    fn query_target(&self) -> Option<&str> {
        self.table.rels.iter().find(|r| !r.external && is_kind(r, &["queryTable"])).map(|r| r.target.as_str())
    }

    pub fn has_query(&self) -> bool {
        self.query_target().is_some()
    }

    /// Some fields have a `tableColumnId` in the query part but no field ID in the table.
    pub fn reverse_query_columns(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.original.iter().zip(&self.ids).filter_map(|(col, &new)| {
            let col = col.filter(|c| c.query_field_id.is_none())?;
            Some((col.id, new))
        })
    }
    /// Writes the kept graph, replacing the query XML when the model changed it.
    pub fn write(&self, table_part: &str, out: &mut Out, query: Option<Cow<'_, str>>, ordinal: u32) {
        let (query, replacement) = match (query, self.query_target()) {
            (Some(query), Some(target)) => (None, {
                let key = normalize(target);
                self.table
                    .parts
                    .iter()
                    .find(|p| normalize(&p.name) == key && crate::xml::to_utf8(&p.data).as_ref() != query.as_bytes())
                    .map(|original| (key, PreservedPart { data: Arc::from(query.into_owned().into_bytes()), ..original.clone() }))
            }),
            (query, _) => (query, None),
        };
        let parts = self.table.parts.iter().map(|p| match &replacement {
            Some((key, part)) if normalize(&p.name) == *key => part,
            _ => p,
        });
        let mut names = write_parts(out, parts);
        let mut rels = Cow::Borrowed(self.table.rels.as_slice());
        if let Some(query) = query {
            let name = out.kept.claim(&format!("xl/queryTables/queryTable{ordinal}.xml"));
            out.part(&name, Some(crate::write::CT_QUERY_TABLE), query.into_owned().into_bytes());
            let mut id = "rIdQueryTable".to_string();
            while rels.iter().any(|r| r.id == id) {
                id.push('_');
            }
            names.insert(normalize(&name), name.clone());
            rels.to_mut().push(PreservedRel { id, rel_type: format!("{NS_REL}/queryTable"), target: name, external: false });
        }
        out.part(&rels_part_name(table_part), None, part_rels_xml(&rels, &names).into_bytes());
    }
}

/// Match query columns by field ID before considering headings. Editable query columns that lost
/// their field must not hand their ID or Excel UID to a new unbound column in the same position.
fn match_columns<'a>(file: &'a [PreservedTableColumn], table: &Table, cols: &[String]) -> Option<Vec<Option<&'a PreservedTableColumn>>> {
    let editable = table.query_table.is_some();
    let by_field: HashMap<u32, usize> = file.iter().enumerate().filter_map(|(i, c)| Some((c.query_field_id?, i))).collect();
    let by_name: HashMap<String, usize> =
        file.iter().enumerate().filter(|(_, c)| !editable || c.query_field_id.is_none()).map(|(i, c)| (c.name.to_lowercase(), i)).collect();
    let mut taken = vec![false; file.len()];
    let mut found: Vec<_> = cols
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let field = table.columns.get(i).and_then(|c| c.query_field_id);
            let j = field.and_then(|id| by_field.get(&id)).copied().or_else(|| by_name.get(&name.to_lowercase()).copied())?;
            let slot = taken.get_mut(j).filter(|used| !**used)?;
            *slot = true;
            file.get(j)
        })
        .collect();
    // Unbound columns still follow a rename by position when no other column claimed that ID.
    for (j, f) in found.iter_mut().enumerate().take(table.columns.len()) {
        if f.is_none()
            && let Some(c) = file.get(j).filter(|c| !editable || c.query_field_id.is_none())
            && let Some(slot) = taken.get_mut(j).filter(|used| !**used)
        {
            *slot = true;
            *f = Some(c);
        }
    }
    if !editable && file.iter().zip(taken).any(|(c, used)| !used && c.query_field_id.is_some()) {
        return None;
    }
    Some(found)
}

/// Where GridCraft's control entries go in a kept `<controls>` fragment: just before the close
/// tag of the `<controls>` element the reader reads (`controls::controls_of`), whatever its
/// namespace prefix. In an `mc:AlternateContent` with separate `<controls>` elements in its
/// Choice and Fallback branches that is the Choice's, the one an application that knows the
/// x14 extensions reads; the Fallback's is left as the file had it. With no Choice, or a Choice
/// without a `<controls>` element, it is the first `<controls>` element (a plain fragment, or a
/// Fallback alone).
fn controls_insert_at(x: &str) -> Option<usize> {
    let from = open_tag(x, "Choice").unwrap_or(0);
    close_tag_from(x, from, "controls")
}

/// The local name of the tag whose text starts at `name` (`x:controls` → `controls`).
fn local_name(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

/// The byte offset of the first open tag of `local` in `x`, with any namespace prefix.
fn open_tag(x: &str, local: &str) -> Option<usize> {
    x.match_indices('<').find_map(|(i, _)| {
        let rest = x.get(i + 1..)?;
        let end = rest.find(|c: char| c.is_whitespace() || c == '>' || c == '/')?;
        (local_name(rest.get(..end)?) == local).then_some(i)
    })
}

/// The byte offset of the first close tag of `local` at or after `from` in `x`, with any
/// namespace prefix (`</controls>`, `</x:controls>`).
fn close_tag_from(x: &str, from: usize, local: &str) -> Option<usize> {
    x.get(from..)?.match_indices("</").find_map(|(i, _)| {
        let rest = x.get(from + i + 2..)?;
        let name = rest.get(..rest.find('>')?)?.trim_end();
        (local_name(name) == local).then_some(from + i)
    })
}

// ---------------------------------------------------------------- linked workbooks

/// `wb` as it is saved into the folder `to` (absolute): the relative paths of its linked
/// workbooks, relative to the folder it was read from, are rewritten relative to `to`, as Excel
/// does on Save As, or made absolute when no relative path exists (another drive). `None` when
/// nothing changes.
pub fn rebase_links(wb: &Workbook, to: &Path) -> Option<Workbook> {
    let p = wb.preserved.as_deref()?;
    let from = Folder::of(wb.source_dir.as_deref()?)?;
    let to = Folder::of(to)?;
    if from == to {
        return None;
    }
    let mut parts = p.parts.clone();
    let mut changed = false;
    for r in parts.iter_mut().flat_map(|part| part.rels.iter_mut()) {
        if r.external
            && is_kind(r, &["externalLinkPath"])
            && let Some(target) = rebase(&r.target, &from, &to)
        {
            r.target = target;
            changed = true;
        }
    }
    if !changed {
        return None;
    }
    let mut out = wb.clone();
    out.preserved = Some(Arc::new(Preserved { parts, ..p.clone() }));
    Some(out)
}

/// An absolute folder, lexically normalized.
#[derive(PartialEq)]
struct Folder {
    /// Drive or share and root separator (`/`, `C:\`, `\\server\share\`).
    root: String,
    names: Vec<String>,
}

impl Folder {
    fn of(dir: &Path) -> Option<Folder> {
        if !dir.is_absolute() {
            return None;
        }
        let mut f = Folder { root: String::new(), names: vec![] };
        for c in dir.components() {
            match c {
                Component::Prefix(_) | Component::RootDir => f.root.push_str(&c.as_os_str().to_string_lossy()),
                Component::CurDir => {}
                Component::ParentDir => {
                    f.names.pop();
                }
                Component::Normal(n) => f.names.push(n.to_string_lossy().into_owned()),
            }
        }
        Some(f)
    }
}

/// A relative link target read from `from`, rewritten for `to`. `None` keeps it as it is: an
/// absolute path or URL, or a path that climbs above the root.
fn rebase(target: &str, from: &Folder, to: &Folder) -> Option<String> {
    if !is_relative_path(target) {
        return None;
    }
    // Each name as the file system knows it, and as it is written in a target. Names taken from
    // the original target keep their spelling.
    let mut path: Vec<(String, String)> = from.names.iter().map(|n| (n.clone(), encode_name(n))).collect();
    for seg in target.split(['/', '\\']) {
        match seg {
            "" | "." => {}
            ".." => {
                path.pop()?;
            }
            _ => path.push((decode_name(seg), seg.to_string())),
        }
    }
    let folders = path.len().checked_sub(1)?;
    if !from.root.eq_ignore_ascii_case(&to.root) {
        let sep = if from.root.contains('\\') { "\\" } else { "/" };
        let names: Vec<&str> = path.iter().map(|(name, _)| name.as_str()).collect();
        return Some(format!("file:///{}{}", from.root, names.join(sep)));
    }
    let common = to.names.iter().zip(&path).take(folders).take_while(|(a, (b, _))| *a == b).count();
    let up = "../".repeat(to.names.len().saturating_sub(common));
    let down: Vec<&str> = path.iter().skip(common).map(|(_, written)| written.as_str()).collect();
    Some(format!("{up}{}", down.join("/")))
}

/// Not empty, no root, no scheme or drive (`file:`, `http:`, `C:`).
fn is_relative_path(target: &str) -> bool {
    let scheme = target.split_once(':').is_some_and(|(s, _)| {
        s.starts_with(|c: char| c.is_ascii_alphabetic()) && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    });
    !target.is_empty() && !target.starts_with(['/', '\\']) && !scheme
}

/// A folder name as a segment of a relationship target (a URI): ASCII characters a URI path
/// can't hold are percent-encoded, other characters are written as they are.
fn encode_name(name: &str) -> String {
    let mut s = String::with_capacity(name.len());
    for c in name.chars() {
        if !c.is_ascii() || c.is_ascii_alphanumeric() || "-._~!$&'()+,;=@".contains(c) {
            s.push(c);
        } else {
            let _ = write!(s, "%{:02X}", c as u32);
        }
    }
    s
}

/// A target segment with its percent-escapes decoded; as written when they don't decode to UTF-8.
fn decode_name(seg: &str) -> String {
    let b = seg.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        let hex = b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(byte) if c == b'%' => {
                out.push(byte);
                i += 3;
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| seg.to_string())
}
