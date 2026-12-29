use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, Cursor, Read};

use roxmltree::{Document, Node, ParsingOptions};
use zip::ZipArchive;

use crate::detect::Masker;
use crate::structured::mask_cell;
use crate::{MaskError, Result, MAX_INPUT, MAX_OUTPUT, MAX_TEXT};

const MAX_ENTRIES: usize = 2_048;
const MAX_EXPANDED: u64 = 64 * 1024 * 1024;
const MAX_XML: u64 = 16 * 1024 * 1024;
const MAX_NODES: u32 = 500_000;
const MAX_COLUMNS: usize = 16_384;
const MAX_ITEMS: usize = 100_000;
const MAX_DEPTH: usize = 64;
const INVALID: MaskError = MaskError("invalid or unsupported Office document");
const LIMIT: MaskError = MaskError("Office document exceeds resource limits");
const EMPTY: MaskError = MaskError("Office document has no extractable body text");

const W: &str = "wordprocessingml";
const P: &str = "presentationml";
const A: &str = "drawingml";
const S: &str = "spreadsheetml";
const REL: &str = "relationships";
const OD_OFFICE: &str = "urn:oasis:names:tc:opendocument:xmlns:office:1.0";
const OD_TEXT: &str = "urn:oasis:names:tc:opendocument:xmlns:text:1.0";
const OD_DRAW: &str = "urn:oasis:names:tc:opendocument:xmlns:drawing:1.0";
const OD_TABLE: &str = "urn:oasis:names:tc:opendocument:xmlns:table:1.0";
const OD_STYLE: &str = "urn:oasis:names:tc:opendocument:xmlns:style:1.0";

pub(crate) fn mask_office(data: &[u8], fmt: &str, masker: &mut Masker) -> Result<String> {
    let mut package = Package::open(data)?;
    let mut body = Body::default();
    match fmt {
        "docx" => {
            let xml = package.xml("word/document.xml")?;
            let doc = parse(&xml)?;
            let root = root(&doc, W, "document")?;
            word_blocks(required(root, W, "body")?, &mut body, 0)?;
        }
        "pptx" => presentations(&mut package, &mut body)?,
        "xlsx" => workbooks(&mut package, &mut body)?,
        "odt" | "odp" | "ods" => {
            let xml = package.xml("content.xml")?;
            let doc = parse(&xml)?;
            let root = root(&doc, OD_OFFICE, "document-content")?;
            let content = required(root, OD_OFFICE, "body")?;
            match fmt {
                "odt" => odf_blocks(required(content, OD_OFFICE, "text")?, &mut body, 0)?,
                "odp" => odf_blocks(required(content, OD_OFFICE, "presentation")?, &mut body, 0)?,
                _ => {
                    let mut styles = HashMap::new();
                    if package.zip.index_for_name("styles.xml").is_some() {
                        let styles_xml = package.xml("styles.xml")?;
                        let styles_doc = parse(&styles_xml)?;
                        sheet_styles(
                            self::root(&styles_doc, OD_OFFICE, "document-styles")?,
                            &mut styles,
                        )?;
                    }
                    sheet_styles(root, &mut styles)?;
                    odf_sheets(
                        required(content, OD_OFFICE, "spreadsheet")?,
                        &styles,
                        &mut body,
                    )?;
                }
            }
        }
        _ => return Err(INVALID),
    }
    package.verify_remaining()?;
    body.mask(masker)
}

struct Package<'a> {
    zip: ZipArchive<Cursor<&'a [u8]>>,
    verified: HashSet<usize>,
}

impl<'a> Package<'a> {
    fn open(data: &'a [u8]) -> Result<Self> {
        if data.len() > MAX_INPUT {
            return Err(LIMIT);
        }
        let (start, count) = directory(data)?;
        let mut zip = ZipArchive::new(Cursor::new(data)).map_err(|_| INVALID)?;
        // zip indexes by name and silently replaces earlier entries with the same name.
        if zip.offset() != 0 || zip.central_directory_start() != start as u64 || zip.len() != count
        {
            return Err(INVALID);
        }
        let mut total = 0_u64;
        for index in 0..count {
            let part = zip.by_index_raw(index).map_err(|_| INVALID)?;
            if part.enclosed_name().is_none()
                || part.name().contains('\\')
                || part
                    .name()
                    .trim_end_matches('/')
                    .split('/')
                    .any(|component| matches!(component, "" | "." | ".."))
            {
                return Err(INVALID);
            }
            total = total.checked_add(part.size()).ok_or(LIMIT)?;
            if total > MAX_EXPANDED {
                return Err(LIMIT);
            }
        }
        Ok(Self {
            zip,
            verified: HashSet::new(),
        })
    }

    fn xml(&mut self, name: &str) -> Result<String> {
        let index = self.zip.index_for_name(name).ok_or(INVALID)?;
        let part = self.zip.by_index(index).map_err(|_| INVALID)?;
        let size = part.size();
        if size > MAX_XML {
            return Err(LIMIT);
        }
        let mut bytes = Vec::new();
        part.take(size + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| INVALID)?;
        if bytes.len() as u64 != size {
            return Err(INVALID);
        }
        self.verified.insert(index);
        String::from_utf8(bytes).map_err(|_| INVALID)
    }

    fn verify_remaining(&mut self) -> Result<()> {
        for index in 0..self.zip.len() {
            if self.verified.contains(&index) {
                continue;
            }
            let part = self.zip.by_index(index).map_err(|_| INVALID)?;
            let size = part.size();
            let actual =
                io::copy(&mut part.take(size + 1), &mut io::sink()).map_err(|_| INVALID)?;
            if actual != size {
                return Err(INVALID);
            }
        }
        Ok(())
    }
}

// Bound the number of central records before the ZIP reader allocates its index.
// Office packages use single-disk ZIP with a regular end-of-directory record.
fn directory(data: &[u8]) -> Result<(usize, usize)> {
    let end = data
        .len()
        .checked_sub(22)
        .and_then(|last| {
            (last.saturating_sub(65_535)..=last).rev().find(|&offset| {
                let record = &data[offset..];
                record.starts_with(b"PK\x05\x06") && le16(record, 20) + 22 == record.len()
            })
        })
        .ok_or(INVALID)?;
    let record = &data[end..];
    let count = le16(record, 10);
    if count > MAX_ENTRIES {
        return Err(LIMIT);
    }
    if count == 0 || le16(record, 4) != 0 || le16(record, 6) != 0 || le16(record, 8) != count {
        return Err(INVALID);
    }
    let start = le32(record, 16);
    if start.checked_add(le32(record, 12)) != Some(end) {
        return Err(INVALID);
    }
    let mut cursor = start;
    for _ in 0..count {
        let header = data.get(cursor..end).ok_or(INVALID)?;
        if header.len() < 46 || !header.starts_with(b"PK\x01\x02") {
            return Err(INVALID);
        }
        cursor += 46 + le16(header, 28) + le16(header, 30) + le16(header, 32);
    }
    if cursor != end {
        return Err(INVALID);
    }
    Ok((start, count))
}

fn le16(bytes: &[u8], at: usize) -> usize {
    u16::from_le_bytes([bytes[at], bytes[at + 1]]) as usize
}

fn le32(bytes: &[u8], at: usize) -> usize {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize
}

fn parse(xml: &str) -> Result<Document<'_>> {
    Document::parse_with_options(
        xml,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: MAX_NODES,
            ..ParsingOptions::default()
        },
    )
    .map_err(|error| match error {
        roxmltree::Error::NodesLimitReached => LIMIT,
        _ => INVALID,
    })
}

fn namespace(uri: &str, ns: &str) -> bool {
    if ns.starts_with("urn:") {
        return uri == ns;
    }
    uri.strip_prefix("http://schemas.openxmlformats.org/")
        .or_else(|| uri.strip_prefix("http://purl.oclc.org/ooxml/"))
        .is_some_and(|path| {
            if ns == REL {
                matches!(
                    path,
                    "package/2006/relationships"
                        | "officeDocument/2006/relationships"
                        | "officeDocument/relationships"
                )
            } else {
                path.strip_prefix(ns)
                    .is_some_and(|suffix| matches!(suffix, "/2006/main" | "/main"))
            }
        })
}

fn in_ns(node: Node<'_, '_>, ns: &str) -> bool {
    node.is_element()
        && node
            .tag_name()
            .namespace()
            .is_some_and(|uri| namespace(uri, ns))
}

fn is(node: Node<'_, '_>, ns: &str, local: &str) -> bool {
    in_ns(node, ns) && node.tag_name().name() == local
}

fn children<'a, 'i>(
    node: Node<'a, 'i>,
    ns: &'a str,
    local: &'a str,
) -> impl Iterator<Item = Node<'a, 'i>> + 'a {
    node.children().filter(move |&item| is(item, ns, local))
}

fn child<'a, 'i>(node: Node<'a, 'i>, ns: &str, local: &str) -> Result<Option<Node<'a, 'i>>> {
    let mut matches = node.children().filter(|&item| is(item, ns, local));
    let first = matches.next();
    if matches.next().is_some() {
        return Err(INVALID);
    }
    Ok(first)
}

fn required<'a, 'i>(node: Node<'a, 'i>, ns: &str, local: &str) -> Result<Node<'a, 'i>> {
    child(node, ns, local)?.ok_or(INVALID)
}

fn root<'a, 'i>(doc: &'a Document<'i>, ns: &str, local: &str) -> Result<Node<'a, 'i>> {
    let node = doc.root_element();
    is(node, ns, local).then_some(node).ok_or(INVALID)
}

fn attr<'a>(node: Node<'a, '_>, ns: &str, local: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name() == local && a.namespace().is_some_and(|uri| namespace(uri, ns)))
        .map(|a| a.value())
}

fn append(out: &mut String, value: &str, limit: usize) -> Result<()> {
    if value.len() > limit.saturating_sub(out.len()) {
        return Err(LIMIT);
    }
    out.push_str(value);
    Ok(())
}

fn text_element(node: Node<'_, '_>, out: &mut String) -> Result<()> {
    for item in node.children() {
        if item.is_element() {
            return Err(INVALID);
        }
        if item.is_text() {
            append(out, item.text().unwrap_or_default(), MAX_TEXT)?;
        }
    }
    Ok(())
}

type Row = BTreeMap<usize, String>;

enum Block {
    Text(String),
    Table(Vec<Row>),
}

#[derive(Default)]
struct Body {
    blocks: Vec<Block>,
    bytes: usize,
    items: usize,
}

impl Body {
    fn charge(&mut self, bytes: usize, items: usize) -> Result<()> {
        self.bytes += bytes;
        self.items += items;
        if self.bytes > MAX_TEXT || self.items > MAX_ITEMS {
            return Err(LIMIT);
        }
        Ok(())
    }

    fn text(&mut self, text: String) -> Result<()> {
        if !text.trim().is_empty() {
            self.charge(text.len() + 1, 1)?;
            self.blocks.push(Block::Text(text));
        }
        Ok(())
    }

    fn row(&mut self, rows: &mut Vec<Row>, row: Row) -> Result<()> {
        if !row.is_empty() {
            let width = row.last_key_value().ok_or(INVALID)?.0 + 1;
            let bytes = row.values().map(String::len).sum::<usize>();
            self.charge(bytes + width, row.len() + 1)?;
            rows.push(row);
        }
        Ok(())
    }

    fn table(&mut self, rows: Vec<Row>) {
        if !rows.is_empty() {
            self.blocks.push(Block::Table(rows));
        }
    }

    fn mask(self, masker: &mut Masker) -> Result<String> {
        if self.blocks.is_empty() {
            return Err(EMPTY);
        }
        let mut out = String::new();
        let mut pending = false;
        for block in self.blocks {
            if !out.is_empty() {
                append(&mut out, "\n", MAX_OUTPUT)?;
            }
            match block {
                Block::Text(text) => {
                    let masked = if pending {
                        masker.replace("CUSTOM")
                    } else {
                        masker.mask(&text)?
                    };
                    pending = text
                        .lines()
                        .next_back()
                        .is_some_and(|line| masker.pending_field(line));
                    append(&mut out, &masked, MAX_OUTPUT)?;
                }
                Block::Table(rows) => {
                    pending = false;
                    mask_rows(&rows, masker, &mut out)?;
                }
            }
        }
        Ok(out)
    }
}

fn mask_rows(rows: &[Row], masker: &mut Masker, out: &mut String) -> Result<()> {
    let headers: BTreeMap<_, _> = rows
        .first()
        .ok_or(INVALID)?
        .iter()
        .filter_map(|(&column, key)| masker.field_kind(key).map(|kind| (column, kind)))
        .collect();
    for (number, row) in rows.iter().enumerate() {
        if number > 0 {
            append(out, "\n", MAX_OUTPUT)?;
        }
        let mut position = 0;
        for (&column, value) in row {
            for _ in position..column + usize::from(position != 0) {
                append(out, "\t", MAX_OUTPUT)?;
            }
            let field = if number == 0 {
                None
            } else {
                headers.get(&column).copied()
            };
            let masked = mask_cell(value, field, masker)?;
            for fragment in masked.split_inclusive(['\\', '\t', '\r', '\n']) {
                let escaped = match fragment.as_bytes().last() {
                    Some(b'\\') => "\\\\",
                    Some(b'\t') => "\\t",
                    Some(b'\r') => "\\r",
                    Some(b'\n') => "\\n",
                    _ => "",
                };
                let len = fragment.len() - usize::from(!escaped.is_empty());
                append(out, &fragment[..len], MAX_OUTPUT)?;
                append(out, escaped, MAX_OUTPUT)?;
            }
            position = column + 1;
        }
    }
    Ok(())
}

fn depth_check(depth: usize) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(LIMIT);
    }
    Ok(())
}

fn add_cell(row: &mut Row, column: usize, text: String) -> Result<()> {
    if column >= MAX_COLUMNS {
        return Err(LIMIT);
    }
    if !text.trim().is_empty() && row.insert(column, text).is_some() {
        return Err(INVALID);
    }
    Ok(())
}

fn join_paragraph(out: &mut String, text: &str) -> Result<()> {
    if !out.is_empty() {
        append(out, "\n", MAX_TEXT)?;
    }
    append(out, text, MAX_TEXT)
}

fn word_blocks(parent: Node<'_, '_>, body: &mut Body, depth: usize) -> Result<()> {
    depth_check(depth)?;
    for node in parent.children().filter(|&node| in_ns(node, W)) {
        match node.tag_name().name() {
            "p" => {
                let mut text = String::new();
                word_inline(node, &mut text, 0)?;
                body.text(text)?;
            }
            "tbl" => {
                let mut rows = Vec::new();
                for tr in children(node, W, "tr") {
                    let mut row = Row::new();
                    let mut column = match child(tr, W, "trPr")? {
                        Some(props) => word_number(props, "gridBefore", 0)?,
                        None => 0,
                    };
                    for tc in children(tr, W, "tc") {
                        let mut text = String::new();
                        for p in children(tc, W, "p") {
                            let mut paragraph = String::new();
                            word_inline(p, &mut paragraph, 0)?;
                            join_paragraph(&mut text, &paragraph)?;
                        }
                        add_cell(&mut row, column, text)?;
                        let span = match child(tc, W, "tcPr")? {
                            Some(props) => word_number(props, "gridSpan", 1)?,
                            None => 1,
                        };
                        column = column
                            .checked_add(span)
                            .filter(|&n| n <= MAX_COLUMNS)
                            .ok_or(LIMIT)?;
                    }
                    body.row(&mut rows, row)?;
                }
                body.table(rows);
            }
            "sdt" => word_blocks(required(node, W, "sdtContent")?, body, depth + 1)?,
            "ins" | "moveTo" | "customXml" => word_blocks(node, body, depth + 1)?,
            _ => {}
        }
    }
    Ok(())
}

fn word_number(node: Node<'_, '_>, name: &str, default: usize) -> Result<usize> {
    match child(node, W, name)? {
        Some(element) => attr(element, W, "val")
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|&value| value > 0 && value <= MAX_COLUMNS)
            .ok_or(INVALID),
        None => Ok(default),
    }
}

fn word_inline(parent: Node<'_, '_>, out: &mut String, depth: usize) -> Result<()> {
    depth_check(depth)?;
    for node in parent.children().filter(|&node| in_ns(node, W)) {
        match node.tag_name().name() {
            "t" => text_element(node, out)?,
            "tab" => append(out, "\t", MAX_TEXT)?,
            "br" | "cr" => append(out, "\n", MAX_TEXT)?,
            "noBreakHyphen" => append(out, "‑", MAX_TEXT)?,
            "r" => {
                if let Some(props) = child(node, W, "rPr")? {
                    if ["vanish", "webHidden", "specVanish"]
                        .into_iter()
                        .any(|name| {
                            children(props, W, name).any(|flag| {
                                !matches!(attr(flag, W, "val"), Some("false" | "0" | "off"))
                            })
                        })
                    {
                        continue;
                    }
                }
                word_inline(node, out, depth + 1)?;
            }
            "hyperlink" | "sdtContent" | "ins" | "moveTo" | "customXml" | "smartTag"
            | "fldSimple" => {
                word_inline(node, out, depth + 1)?;
            }
            "sdt" => word_inline(required(node, W, "sdtContent")?, out, depth + 1)?,
            _ => {}
        }
    }
    Ok(())
}

struct Relationship<'a> {
    kind: &'a str,
    target: &'a str,
    external: bool,
}

fn relationships<'a>(doc: &'a Document<'_>) -> Result<HashMap<&'a str, Relationship<'a>>> {
    let mut links = HashMap::new();
    for node in children(root(doc, REL, "Relationships")?, REL, "Relationship") {
        let id = node.attribute("Id").ok_or(INVALID)?;
        let kind = node.attribute("Type").ok_or(INVALID)?;
        let target = node.attribute("Target").ok_or(INVALID)?;
        let external = match node.attribute("TargetMode") {
            None | Some("Internal") => false,
            Some("External") => true,
            _ => return Err(INVALID),
        };
        if links
            .insert(
                id,
                Relationship {
                    kind,
                    target,
                    external,
                },
            )
            .is_some()
        {
            return Err(INVALID);
        }
    }
    Ok(links)
}

fn link_kind(kind: &str, local: &str) -> bool {
    kind.strip_prefix("http://schemas.openxmlformats.org/officeDocument/2006/relationships/")
        .or_else(|| kind.strip_prefix("http://purl.oclc.org/ooxml/officeDocument/relationships/"))
        == Some(local)
}

fn part_name(link: &Relationship<'_>, base: &str, folder: &str) -> Result<String> {
    if link.external || link.target.contains(['\\', ':', '%', '?', '#']) {
        return Err(INVALID);
    }
    let target = match link.target.strip_prefix('/') {
        Some(path) => path.to_owned(),
        None => format!("{base}/{}", link.target),
    };
    let file = target.strip_prefix(folder).ok_or(INVALID)?;
    if !file.ends_with(".xml") || file.contains('/') {
        return Err(INVALID);
    }
    Ok(target)
}

fn defined_part(
    node: Node<'_, '_>,
    links: &HashMap<&str, Relationship<'_>>,
    kind: &str,
    base: &str,
    folder: &str,
    seen: &mut HashSet<String>,
) -> Result<String> {
    let id = attr(node, REL, "id").ok_or(INVALID)?;
    let link = links
        .get(id)
        .filter(|link| link_kind(link.kind, kind))
        .ok_or(INVALID)?;
    let path = part_name(link, base, folder)?;
    if !seen.insert(path.clone()) {
        return Err(INVALID);
    }
    Ok(path)
}

fn flag(node: Node<'_, '_>, name: &str) -> bool {
    matches!(node.attribute(name), Some("1" | "true" | "on"))
}

fn presentations(package: &mut Package<'_>, body: &mut Body) -> Result<()> {
    let xml = package.xml("ppt/presentation.xml")?;
    let links_xml = package.xml("ppt/_rels/presentation.xml.rels")?;
    let doc = parse(&xml)?;
    let links_doc = parse(&links_xml)?;
    let links = relationships(&links_doc)?;
    let slides = required(root(&doc, P, "presentation")?, P, "sldIdLst")?;
    let mut seen = HashSet::new();
    for slide in children(slides, P, "sldId") {
        let path = defined_part(slide, &links, "slide", "ppt", "ppt/slides/", &mut seen)?;
        let slide_xml = package.xml(&path)?;
        let slide_doc = parse(&slide_xml)?;
        let slide_root = root(&slide_doc, P, "sld")?;
        if matches!(slide_root.attribute("show"), Some("0" | "false" | "off")) {
            continue;
        }
        let canvas = required(slide_root, P, "cSld")?;
        drawing_blocks(required(canvas, P, "spTree")?, body, 0)?;
    }
    Ok(())
}

fn drawing_paragraph(node: Node<'_, '_>) -> Result<String> {
    let mut text = String::new();
    for run in node.children().filter(|&node| in_ns(node, A)) {
        match run.tag_name().name() {
            "r" | "fld" => {
                if let Some(value) = child(run, A, "t")? {
                    text_element(value, &mut text)?;
                }
            }
            "br" => append(&mut text, "\n", MAX_TEXT)?,
            _ => {}
        }
    }
    Ok(text)
}

fn drawing_blocks(parent: Node<'_, '_>, body: &mut Body, depth: usize) -> Result<()> {
    depth_check(depth)?;
    for node in parent.children().filter(|&node| in_ns(node, P)) {
        let properties = match node.tag_name().name() {
            "sp" => "nvSpPr",
            "grpSp" => "nvGrpSpPr",
            "graphicFrame" => "nvGraphicFramePr",
            _ => continue,
        };
        if let Some(props) = child(node, P, properties)? {
            if child(props, P, "cNvPr")?.is_some_and(|props| flag(props, "hidden")) {
                continue;
            }
        }
        match node.tag_name().name() {
            "grpSp" => drawing_blocks(node, body, depth + 1)?,
            "sp" => {
                if let Some(text) = child(node, P, "txBody")? {
                    for p in children(text, A, "p") {
                        body.text(drawing_paragraph(p)?)?;
                    }
                }
            }
            _ => {
                if let Some(graphic) = child(node, A, "graphic")? {
                    if let Some(data) = child(graphic, A, "graphicData")? {
                        if let Some(table) = child(data, A, "tbl")? {
                            drawing_table(table, body)?;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn drawing_table(table: Node<'_, '_>, body: &mut Body) -> Result<()> {
    let mut rows = Vec::new();
    for tr in children(table, A, "tr") {
        let mut row = Row::new();
        for (column, tc) in children(tr, A, "tc").enumerate() {
            if flag(tc, "hMerge") || flag(tc, "vMerge") {
                continue;
            }
            let mut text = String::new();
            if let Some(content) = child(tc, A, "txBody")? {
                for p in children(content, A, "p") {
                    join_paragraph(&mut text, &drawing_paragraph(p)?)?;
                }
            }
            add_cell(&mut row, column, text)?;
        }
        body.row(&mut rows, row)?;
    }
    body.table(rows);
    Ok(())
}

fn workbooks(package: &mut Package<'_>, body: &mut Body) -> Result<()> {
    let xml = package.xml("xl/workbook.xml")?;
    let links_xml = package.xml("xl/_rels/workbook.xml.rels")?;
    let doc = parse(&xml)?;
    let links_doc = parse(&links_xml)?;
    let links = relationships(&links_doc)?;
    let mut strings_links = links
        .values()
        .filter(|link| link_kind(link.kind, "sharedStrings"));
    let strings = match strings_links.next() {
        Some(link) => {
            if strings_links.next().is_some() {
                return Err(INVALID);
            }
            let path = part_name(link, "xl", "xl/")?;
            shared_strings(&package.xml(&path)?)?
        }
        None => Vec::new(),
    };
    let sheets = required(root(&doc, S, "workbook")?, S, "sheets")?;
    let mut seen = HashSet::new();
    for sheet in children(sheets, S, "sheet") {
        let id = attr(sheet, REL, "id").ok_or(INVALID)?;
        let link = links.get(id).ok_or(INVALID)?;
        if link_kind(link.kind, "chartsheet") {
            continue;
        }
        let path = defined_part(
            sheet,
            &links,
            "worksheet",
            "xl",
            "xl/worksheets/",
            &mut seen,
        )?;
        match sheet.attribute("state") {
            Some("hidden" | "veryHidden") => continue,
            None | Some("visible") => {}
            _ => return Err(INVALID),
        }
        worksheet(&package.xml(&path)?, &strings, body)?;
    }
    Ok(())
}

fn spreadsheet_string(node: Node<'_, '_>) -> Result<String> {
    let mut text = String::new();
    for item in node.children().filter(|&node| in_ns(node, S)) {
        match item.tag_name().name() {
            "t" => text_element(item, &mut text)?,
            "r" => {
                if let Some(run) = child(item, S, "t")? {
                    text_element(run, &mut text)?;
                }
            }
            _ => {}
        }
    }
    decode_spreadsheet_string(&text)
}

// SpreadsheetML stores characters forbidden by XML as UTF-16 escape units.
fn decode_spreadsheet_string(text: &str) -> Result<String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some(offset) = rest.find("_x") {
        out.push_str(&rest[..offset]);
        rest = &rest[offset..];
        if let Some(unit) = escaped_unit(rest) {
            rest = &rest[7..];
            let codepoint = if (0xd800..=0xdbff).contains(&unit) {
                let low = escaped_unit(rest)
                    .filter(|low| (0xdc00..=0xdfff).contains(low))
                    .ok_or(INVALID)?;
                rest = &rest[7..];
                0x10000 + ((u32::from(unit) - 0xd800) << 10) + (u32::from(low) - 0xdc00)
            } else {
                u32::from(unit)
            };
            out.push(char::from_u32(codepoint).ok_or(INVALID)?);
        } else {
            out.push('_');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    crate::check_controls(&out)?;
    Ok(out)
}

fn escaped_unit(value: &str) -> Option<u16> {
    if !value.starts_with("_x") || value.as_bytes().get(6) != Some(&b'_') {
        return None;
    }
    let digits = value.get(2..6)?;
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u16::from_str_radix(digits, 16).ok()
}

fn shared_strings(xml: &str) -> Result<Vec<String>> {
    let doc = parse(xml)?;
    let root = root(&doc, S, "sst")?;
    let mut strings = Vec::new();
    for item in children(root, S, "si") {
        if strings.len() == MAX_ITEMS {
            return Err(LIMIT);
        }
        strings.push(spreadsheet_string(item)?);
    }
    Ok(strings)
}

fn number(value: Option<&str>, max: usize) -> Result<usize> {
    value
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|&value| value > 0 && value <= max)
        .ok_or(INVALID)
}

fn coordinate(reference: &str) -> Result<(usize, usize)> {
    let split = reference.bytes().take_while(u8::is_ascii_uppercase).count();
    if !(1..=3).contains(&split) {
        return Err(INVALID);
    }
    let (letters, digits) = reference.split_at(split);
    let column = letters
        .bytes()
        .fold(0, |value, byte| value * 26 + usize::from(byte - b'A' + 1));
    if column > MAX_COLUMNS {
        return Err(INVALID);
    }
    Ok((column - 1, number(Some(digits), 1_048_576)?))
}

fn worksheet(xml: &str, strings: &[String], body: &mut Body) -> Result<()> {
    let doc = parse(xml)?;
    let root = root(&doc, S, "worksheet")?;
    let mut hidden = vec![false; MAX_COLUMNS];
    if let Some(cols) = child(root, S, "cols")? {
        let mut previous = 0;
        for col in children(cols, S, "col") {
            let min = number(col.attribute("min"), MAX_COLUMNS)?;
            let max = number(col.attribute("max"), MAX_COLUMNS)?;
            if min <= previous || max < min {
                return Err(INVALID);
            }
            hidden[min - 1..max].fill(flag(col, "hidden"));
            previous = max;
        }
    }
    let mut rows = Vec::new();
    let mut previous_row = 0;
    let default_hidden =
        child(root, S, "sheetFormatPr")?.is_some_and(|props| flag(props, "zeroHeight"));
    for element in children(required(root, S, "sheetData")?, S, "row") {
        let row_number = match element.attribute("r") {
            Some(value) => number(Some(value), 1_048_576)?,
            None => previous_row + 1,
        };
        if row_number <= previous_row || row_number > 1_048_576 {
            return Err(INVALID);
        }
        previous_row = row_number;
        if flag(element, "hidden")
            || (default_hidden
                && element.attribute("ht").is_none()
                && !matches!(element.attribute("hidden"), Some("0" | "false" | "off")))
        {
            continue;
        }
        let mut row = Row::new();
        let mut next_column = 0;
        let mut bytes = 0;
        for cell in children(element, S, "c") {
            let column = match cell.attribute("r") {
                Some(reference) => {
                    let (column, cell_row) = coordinate(reference)?;
                    if cell_row != row_number || column < next_column {
                        return Err(INVALID);
                    }
                    column
                }
                None => next_column,
            };
            next_column = column + 1;
            if *hidden.get(column).ok_or(LIMIT)? || child(cell, S, "f")?.is_some() {
                continue;
            }
            let text = excel_value(cell, strings)?;
            bytes += text.len();
            if bytes > MAX_TEXT.saturating_sub(body.bytes) {
                return Err(LIMIT);
            }
            add_cell(&mut row, column, text)?;
        }
        body.row(&mut rows, row)?;
    }
    body.table(rows);
    Ok(())
}

fn excel_value(cell: Node<'_, '_>, strings: &[String]) -> Result<String> {
    if cell.attribute("t") == Some("inlineStr") {
        return child(cell, S, "is")?.map_or_else(|| Ok(String::new()), spreadsheet_string);
    }
    let Some(value) = child(cell, S, "v")? else {
        return Ok(String::new());
    };
    let mut text = String::new();
    text_element(value, &mut text)?;
    match cell.attribute("t") {
        Some("s") => {
            let index = text.parse::<usize>().map_err(|_| INVALID)?;
            strings.get(index).cloned().ok_or(INVALID)
        }
        Some("str") => decode_spreadsheet_string(&text),
        None | Some("n" | "b" | "d" | "e") => Ok(text),
        _ => Err(INVALID),
    }
}

fn odf_blocks(parent: Node<'_, '_>, body: &mut Body, depth: usize) -> Result<()> {
    depth_check(depth)?;
    for node in parent.children().filter(Node::is_element) {
        if is(node, OD_TEXT, "p") || is(node, OD_TEXT, "h") {
            let mut text = String::new();
            odf_inline(node, &mut text, 0)?;
            body.text(text)?;
        } else if is(node, OD_TABLE, "table") {
            odf_table(node, body)?;
        } else if matches!(
            (node.tag_name().namespace(), node.tag_name().name()),
            (
                Some(OD_TEXT),
                "list" | "list-item" | "list-header" | "section"
            ) | (
                Some(OD_DRAW),
                "page" | "g" | "frame" | "text-box" | "custom-shape"
            )
        ) && attr(node, OD_TEXT, "display") != Some("none")
            && attr(node, OD_DRAW, "display") != Some("none")
            && attr(
                node,
                "urn:oasis:names:tc:opendocument:xmlns:presentation:1.0",
                "visibility",
            ) != Some("hidden")
        {
            odf_blocks(node, body, depth + 1)?;
        }
    }
    Ok(())
}

fn odf_inline(parent: Node<'_, '_>, out: &mut String, depth: usize) -> Result<()> {
    depth_check(depth)?;
    for node in parent.children() {
        if let Some(text) = node.text().filter(|_| node.is_text()) {
            append(out, text, MAX_TEXT)?;
        } else if in_ns(node, OD_TEXT) {
            match node.tag_name().name() {
                "span" | "a" => odf_inline(node, out, depth + 1)?,
                "s" => {
                    let spaces = odf_repeat(node, OD_TEXT, "c", MAX_TEXT)?;
                    if spaces > MAX_TEXT.saturating_sub(out.len()) {
                        return Err(LIMIT);
                    }
                    out.extend(std::iter::repeat_n(' ', spaces));
                }
                "tab" => append(out, "\t", MAX_TEXT)?,
                "line-break" => append(out, "\n", MAX_TEXT)?,
                _ => {}
            }
        }
    }
    Ok(())
}

fn odf_repeat(node: Node<'_, '_>, ns: &str, name: &str, max: usize) -> Result<usize> {
    match attr(node, ns, name) {
        Some(value) => {
            let repeat = value
                .parse::<usize>()
                .ok()
                .filter(|&n| n > 0)
                .ok_or(INVALID)?;
            if repeat > max {
                return Err(LIMIT);
            }
            Ok(repeat)
        }
        None => Ok(1),
    }
}

struct SheetStyle {
    hidden: Option<bool>,
    parent: Option<String>,
}

fn sheet_styles(node: Node<'_, '_>, styles: &mut HashMap<String, SheetStyle>) -> Result<()> {
    for section in ["styles", "automatic-styles"] {
        let Some(section) = child(node, OD_OFFICE, section)? else {
            continue;
        };
        for style in children(section, OD_STYLE, "style") {
            if attr(style, OD_STYLE, "family") != Some("table") {
                continue;
            }
            let name = attr(style, OD_STYLE, "name").ok_or(INVALID)?;
            let hidden = child(style, OD_STYLE, "table-properties")?
                .and_then(|properties| attr(properties, OD_TABLE, "display"))
                .map(|display| matches!(display, "false" | "0"));
            let parent = attr(style, OD_STYLE, "parent-style-name").map(str::to_owned);
            if styles
                .insert(name.to_owned(), SheetStyle { hidden, parent })
                .is_some()
            {
                return Err(INVALID);
            }
        }
    }
    Ok(())
}

fn sheet_hidden(sheet: Node<'_, '_>, styles: &HashMap<String, SheetStyle>) -> Result<bool> {
    let mut name = attr(sheet, OD_TABLE, "style-name");
    for _ in 0..MAX_DEPTH {
        let Some(style) = name.and_then(|name| styles.get(name)) else {
            return Ok(false);
        };
        if let Some(hidden) = style.hidden {
            return Ok(hidden);
        }
        name = style.parent.as_deref();
    }
    Err(LIMIT)
}

fn odf_sheets(
    content: Node<'_, '_>,
    styles: &HashMap<String, SheetStyle>,
    body: &mut Body,
) -> Result<()> {
    for sheet in children(content, OD_TABLE, "table") {
        if !sheet_hidden(sheet, styles)? {
            odf_table(sheet, body)?;
        }
    }
    Ok(())
}

fn odf_table(table: Node<'_, '_>, body: &mut Body) -> Result<()> {
    if matches!(attr(table, OD_TABLE, "display"), Some("false" | "0")) {
        return Ok(());
    }
    let mut hidden = Vec::new();
    odf_columns(table, &mut hidden, 0)?;
    let visible: Vec<_> = hidden
        .iter()
        .enumerate()
        .filter_map(|(column, &hidden)| (!hidden).then_some(column))
        .collect();
    let mut rows = Vec::new();
    odf_rows(table, (&visible, hidden.len()), &mut rows, body, 0)?;
    body.table(rows);
    Ok(())
}

fn odf_columns(parent: Node<'_, '_>, hidden: &mut Vec<bool>, depth: usize) -> Result<()> {
    depth_check(depth)?;
    for col in parent.children().filter(|&node| in_ns(node, OD_TABLE)) {
        match col.tag_name().name() {
            "table-column" => {
                let count = odf_repeat(col, OD_TABLE, "number-columns-repeated", MAX_COLUMNS)?;
                let len = hidden.len() + count;
                if len > MAX_COLUMNS {
                    return Err(LIMIT);
                }
                hidden.resize(len, odf_hidden(col));
            }
            "table-column-group" | "table-columns" | "table-header-columns" => {
                odf_columns(col, hidden, depth + 1)?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn odf_hidden(node: Node<'_, '_>) -> bool {
    matches!(
        attr(node, OD_TABLE, "visibility"),
        Some("collapse" | "filter")
    )
}

fn odf_rows(
    parent: Node<'_, '_>,
    columns: (&[usize], usize),
    rows: &mut Vec<Row>,
    body: &mut Body,
    depth: usize,
) -> Result<()> {
    depth_check(depth)?;
    for element in parent.children().filter(|&node| in_ns(node, OD_TABLE)) {
        match element.tag_name().name() {
            "table-row" if !odf_hidden(element) => {
                let row = odf_row(element, columns)?;
                if row.is_empty() {
                    // Editors emit repeated, unused trailing rows.
                    odf_repeat(element, OD_TABLE, "number-rows-repeated", 1_048_576)?;
                    continue;
                }
                let count = odf_repeat(element, OD_TABLE, "number-rows-repeated", MAX_ITEMS)?;
                for _ in 1..count {
                    body.row(rows, row.clone())?;
                }
                body.row(rows, row)?;
            }
            "table-row-group" | "table-rows" | "table-header-rows" => {
                odf_rows(element, columns, rows, body, depth + 1)?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn odf_row(element: Node<'_, '_>, (visible, defined): (&[usize], usize)) -> Result<Row> {
    let mut row = Row::new();
    let mut next_column = 0;
    let mut bytes = 0;
    for cell in element.children().filter(|&node| in_ns(node, OD_TABLE)) {
        let name = cell.tag_name().name();
        if !matches!(name, "table-cell" | "covered-table-cell") {
            continue;
        }
        let count = odf_repeat(cell, OD_TABLE, "number-columns-repeated", MAX_COLUMNS)?;
        let columns = next_column..next_column + count;
        next_column = columns.end;
        if next_column > MAX_COLUMNS {
            return Err(LIMIT);
        }
        if name != "table-cell" || attr(cell, OD_TABLE, "formula").is_some() {
            continue;
        }
        let mut value = String::new();
        for p in children(cell, OD_TEXT, "p") {
            let mut paragraph = String::new();
            odf_inline(p, &mut paragraph, 0)?;
            join_paragraph(&mut value, &paragraph)?;
        }
        if value.is_empty() {
            for attribute in [
                "string-value",
                "value",
                "boolean-value",
                "date-value",
                "time-value",
            ] {
                if let Some(raw) = attr(cell, OD_OFFICE, attribute) {
                    append(&mut value, raw, MAX_TEXT)?;
                    break;
                }
            }
        }
        if value.trim().is_empty() {
            continue;
        }
        let start = visible.partition_point(|&column| column < columns.start);
        let end = visible.partition_point(|&column| column < columns.end);
        for column in visible[start..end]
            .iter()
            .copied()
            .chain(columns.start.max(defined)..columns.end)
        {
            bytes += value.len();
            if bytes > MAX_TEXT {
                return Err(LIMIT);
            }
            add_cell(&mut row, column, value.clone())?;
        }
    }
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    const WORD_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    const SHEET_NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    const PACKAGE_RELS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
    const OFFICE_RELS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

    fn archive(parts: &[(&str, &str)]) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (name, content) in parts {
            writer.start_file(*name, options).unwrap();
            writer.write_all(content.as_bytes()).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn mask(bytes: &[u8], fmt: &str) -> Result<String> {
        mask_office(bytes, fmt, &mut Masker::new(&[], &[])?)
    }

    fn word(body: &str) -> String {
        format!(r#"<w:document xmlns:w="{WORD_NS}"><w:body>{body}</w:body></w:document>"#)
    }

    #[test]
    fn docx_joins_runs_and_omits_non_body_parts() -> Result<()> {
        let document = word(
            r#"<w:p><w:r><w:t>reader@</w:t></w:r><w:hyperlink><w:r><w:t>example.test</w:t></w:r></w:hyperlink>
              <w:r><w:rPr><w:vanish/></w:rPr><w:t>Hidden text</w:t></w:r>
              <w:del><w:r><w:t>Deleted text</w:t></w:r></w:del><w:r><w:instrText>Private instruction</w:instrText></w:r></w:p>
              <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Name</w:t></w:r></w:p></w:tc></w:tr>
              <w:tr><w:tc><w:p><w:r><w:t>Sample Person</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#,
        );
        let bytes = archive(&[
            ("word/document.xml", &document),
            ("word/comments.xml", "Excluded comment"),
            ("word/embeddings/item.bin", "Excluded attachment"),
        ]);
        assert_eq!(mask(&bytes, "docx")?, "[EMAIL]\nName\n[NAME]");
        Ok(())
    }

    #[test]
    fn pptx_follows_slide_order_and_ignores_notes_and_hidden_slides() -> Result<()> {
        let p = "http://schemas.openxmlformats.org/presentationml/2006/main";
        let a = "http://schemas.openxmlformats.org/drawingml/2006/main";
        let deck = format!(
            r#"<p:presentation xmlns:p="{p}" xmlns:r="{OFFICE_RELS}"><p:sldIdLst><p:sldId r:id="two"/><p:sldId r:id="hide"/><p:sldId r:id="one"/></p:sldIdLst></p:presentation>"#
        );
        let relations = format!(
            r#"<Relationships xmlns="{PACKAGE_RELS}">
            <Relationship Id="one" Type="{OFFICE_RELS}/slide" Target="slides/slide1.xml"/>
            <Relationship Id="two" Type="{OFFICE_RELS}/slide" Target="/ppt/slides/slide2.xml"/>
            <Relationship Id="hide" Type="{OFFICE_RELS}/slide" Target="slides/slide3.xml"/>
            </Relationships>"#
        );
        let slide = |show, text| {
            format!(
                r#"<p:sld xmlns:p="{p}" xmlns:a="{a}" show="{show}"><p:cSld><p:spTree><p:sp><p:txBody><a:p>{text}</a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
            )
        };
        let one = slide("1", "<a:r><a:t>First file</a:t></a:r>");
        let two = slide(
            "1",
            "<a:r><a:t>reader@</a:t></a:r><a:r><a:t>example.test</a:t></a:r>",
        );
        let hidden = slide("0", "<a:r><a:t>Hidden slide</a:t></a:r>");
        let bytes = archive(&[
            ("ppt/presentation.xml", &deck),
            ("ppt/_rels/presentation.xml.rels", &relations),
            ("ppt/slides/slide1.xml", &one),
            ("ppt/slides/slide2.xml", &two),
            ("ppt/slides/slide3.xml", &hidden),
            ("ppt/notesSlides/notesSlide2.xml", "Excluded notes"),
        ]);
        assert_eq!(mask(&bytes, "pptx")?, "[EMAIL]\nFirst file");
        Ok(())
    }

    #[test]
    fn xlsx_keeps_sparse_column_context_and_hides_cached_formula_values() -> Result<()> {
        let workbook = format!(
            r#"<workbook xmlns="{SHEET_NS}" xmlns:r="{OFFICE_RELS}"><sheets><sheet name="Private title" r:id="visible"/><sheet name="Hidden title" state="veryHidden" r:id="hidden"/></sheets></workbook>"#
        );
        let relations = format!(
            r#"<Relationships xmlns="{PACKAGE_RELS}">
            <Relationship Id="visible" Type="{OFFICE_RELS}/worksheet" Target="worksheets/sheet1.xml"/>
            <Relationship Id="hidden" Type="{OFFICE_RELS}/worksheet" Target="worksheets/sheet2.xml"/>
            <Relationship Id="strings" Type="{OFFICE_RELS}/sharedStrings" Target="sharedStrings.xml"/>
            </Relationships>"#
        );
        let strings = format!(
            r#"<sst xmlns="{SHEET_NS}"><si><r><t>Na</t></r><r><t>me</t></r></si><si><t>reader_x0040_example.test</t><rPh><t>Excluded pronunciation</t></rPh></si></sst>"#
        );
        let sheet = format!(
            r#"<worksheet xmlns="{SHEET_NS}"><cols><col min="2" max="2" hidden="1"/></cols><sheetData>
            <row r="1"><c r="A1" t="inlineStr"><is><t>Label</t></is></c><c r="C1" t="s"><v>0</v></c><c r="D1" t="inlineStr"><is><t>Phone</t></is></c></row>
            <row r="2"><c r="A2" t="s"><v>1</v></c><c r="B2" t="str"><v>Hidden column</v></c><c r="C2" t="inlineStr"><is><r><t>Sample </t></r><r><t>Person</t></r></is></c><c r="D2"><v>12025550123</v></c><c r="E2" t="str"><f>Private formula</f><v>Private cached result</v></c></row>
            <row r="3" hidden="1"><c r="A3" t="str"><v>Hidden row</v></c></row>
            </sheetData></worksheet>"#
        );
        let bytes = archive(&[
            ("xl/workbook.xml", &workbook),
            ("xl/_rels/workbook.xml.rels", &relations),
            ("xl/sharedStrings.xml", &strings),
            ("xl/worksheets/sheet1.xml", &sheet),
            ("xl/worksheets/sheet2.xml", "Hidden worksheet"),
        ]);
        assert_eq!(
            mask(&bytes, "xlsx")?,
            "Label\t\tName\tPhone\n[EMAIL]\t\t[NAME]\t[PHONE]"
        );
        Ok(())
    }

    #[test]
    fn odf_joins_text_and_omits_annotations_and_notes() -> Result<()> {
        for (fmt, body) in [
            ("odt", "<office:text><text:p>reader@<text:span>example.test</text:span><office:annotation><text:p>Private annotation</text:p></office:annotation></text:p></office:text>"),
            ("odp", "<office:presentation><draw:page><draw:frame><draw:text-box><text:p>reader@<text:span>example.test</text:span></text:p></draw:text-box></draw:frame><office:notes><text:p>Private notes</text:p></office:notes></draw:page></office:presentation>"),
            ("ods", "<office:spreadsheet><table:table><table:table-row><table:table-cell><text:p>Name</text:p></table:table-cell></table:table-row><table:table-row><table:table-cell><text:p>Sample Person</text:p></table:table-cell><table:table-cell table:formula='of:=1+1'><text:p>Private cached result</text:p></table:table-cell></table:table-row></table:table></office:spreadsheet>"),
        ] {
            let xml = format!(r#"<office:document-content xmlns:office="{OD_OFFICE}" xmlns:text="{OD_TEXT}" xmlns:draw="{OD_DRAW}" xmlns:table="{OD_TABLE}"><office:body>{body}</office:body></office:document-content>"#);
            let expected = if fmt == "ods" { "Name\n[NAME]" } else { "[EMAIL]" };
            assert_eq!(mask(&archive(&[("content.xml", &xml)]), fmt)?, expected);
        }
        Ok(())
    }

    #[test]
    fn ods_uses_sheet_styles_and_excludes_hidden_rows_and_columns() -> Result<()> {
        let xml = format!(
            r#"<office:document-content xmlns:office="{OD_OFFICE}" xmlns:text="{OD_TEXT}" xmlns:table="{OD_TABLE}" xmlns:style="{OD_STYLE}">
            <office:automatic-styles>
                <style:style style:family="table" style:name="hidden"><style:table-properties table:display="false"/></style:style>
            </office:automatic-styles>
            <office:body><office:spreadsheet>
                <table:table table:style-name="hidden"><table:table-row><table:table-cell><text:p>Hidden sheet</text:p></table:table-cell></table:table-row></table:table>
                <table:table><table:table-column table:number-columns-repeated="2" table:visibility="collapse"/>
                    <table:table-row><table:table-cell table:number-columns-repeated="2"><text:p>Hidden column</text:p></table:table-cell><table:table-cell><text:p>Name</text:p></table:table-cell></table:table-row>
                    <table:table-row table:visibility="filter"><table:table-cell table:number-columns-repeated="3"><text:p>Hidden row</text:p></table:table-cell></table:table-row>
                    <table:table-row><table:table-cell table:number-columns-repeated="2"/><table:table-cell><text:p>Sample Person</text:p></table:table-cell></table:table-row>
                </table:table>
            </office:spreadsheet></office:body>
        </office:document-content>"#
        );
        assert_eq!(
            mask(&archive(&[("content.xml", &xml)]), "ods")?,
            "\t\tName\n\t\t[NAME]"
        );
        Ok(())
    }

    #[test]
    fn rejects_missing_empty_dtd_corruption_and_duplicate_entries() {
        let empty = word("<w:p><w:r><w:t> </w:t></w:r></w:p>");
        assert_eq!(
            mask(&archive(&[("word/document.xml", &empty)]), "docx"),
            Err(EMPTY)
        );
        let with_dtd = format!("<!DOCTYPE w:document>{empty}");
        assert_eq!(
            mask(&archive(&[("word/document.xml", &with_dtd)]), "docx"),
            Err(INVALID)
        );
        assert_eq!(
            mask(&archive(&[("other.xml", &empty)]), "docx"),
            Err(INVALID)
        );
        assert_eq!(mask(b"not a zip", "docx"), Err(INVALID));

        let document = word("<w:p><w:r><w:t>Sample text</w:t></w:r></w:p>");
        let mut corrupt = archive(&[("word/document.xml", &document)]);
        let at = corrupt
            .windows(b"Sample text".len())
            .position(|w| w == b"Sample text")
            .unwrap();
        corrupt[at] = b'X';
        assert_eq!(mask(&corrupt, "docx"), Err(INVALID));

        let mut duplicate = archive(&[
            ("word/document.xml", &document),
            ("word/duplicat.xml", &document),
        ]);
        let alternate = b"word/duplicat.xml";
        for at in (0..=duplicate.len() - alternate.len()).rev() {
            if &duplicate[at..at + alternate.len()] == alternate {
                duplicate[at..at + alternate.len()].copy_from_slice(b"word/document.xml");
            }
        }
        assert_eq!(mask(&duplicate, "docx"), Err(INVALID));
    }

    #[test]
    fn rejects_document_over_body_and_archive_entry_limits() {
        let large = word(&format!(
            "<w:p><w:r><w:t>{}</w:t></w:r></w:p>",
            "x".repeat(MAX_TEXT + 1)
        ));
        assert_eq!(
            mask(&archive(&[("word/document.xml", &large)]), "docx"),
            Err(LIMIT)
        );
        let names: Vec<_> = (0..=MAX_ENTRIES)
            .map(|index| format!("part-{index}"))
            .collect();
        let parts: Vec<_> = names.iter().map(|name| (name.as_str(), "")).collect();
        assert_eq!(mask(&archive(&parts), "docx"), Err(LIMIT));
    }
}
