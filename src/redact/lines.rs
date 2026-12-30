use crate::appi::{self, Pending};
use std::collections::BTreeMap;
use std::ops::Range;

use unicode_normalization::UnicodeNormalization;

use super::{Hit, Line, Rect, Word};
use crate::{
    detect::{label_boundary, Masker},
    MaskError, Result,
};

const INVALID_TSV: MaskError = MaskError("invalid OCR TSV or word coordinates");
const HEADER: &str =
    "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext";

pub(super) fn parse_tsv(tsv: &[u8], width: u32, height: u32) -> Result<Vec<Line>> {
    let mut rows = std::str::from_utf8(tsv).map_err(|_| INVALID_TSV)?.lines();
    if rows.next() != Some(HEADER) {
        return Err(INVALID_TSV);
    }

    let mut lines = BTreeMap::<[u32; 4], BTreeMap<u32, Word>>::new();
    for row in rows {
        let mut columns = row.split('\t');
        let mut numbers = [0; 10];
        for number in &mut numbers {
            *number = columns
                .next()
                .ok_or(INVALID_TSV)?
                .parse::<u32>()
                .map_err(|_| INVALID_TSV)?;
        }
        let confidence = columns
            .next()
            .ok_or(INVALID_TSV)?
            .parse::<f32>()
            .map_err(|_| INVALID_TSV)?;
        let text = columns.next().ok_or(INVALID_TSV)?;
        let [level, page, block, paragraph, line, word, x, y, w, h] = numbers;
        let hierarchy = [page, block, paragraph, line, word];
        if columns.next().is_some()
            || text.chars().any(char::is_control)
            || !(1..=5).contains(&level)
            || hierarchy
                .iter()
                .enumerate()
                .any(|(index, &id)| (id != 0) != (index < level as usize))
            || !(-1.0..=100.0).contains(&confidence)
            || x > width
            || y > height
            || w > width - x
            || h > height - y
        {
            return Err(INVALID_TSV);
        }
        if level != 5 {
            if !text.trim().is_empty() {
                return Err(INVALID_TSV);
            }
            continue;
        }
        if text.trim().is_empty() {
            continue;
        }
        if w == 0 || h == 0 || confidence < 0.0 {
            return Err(INVALID_TSV);
        }
        let previous = lines
            .entry([page, block, paragraph, line])
            .or_default()
            .insert(
                word,
                Word {
                    text: text.trim().to_owned(),
                    rect: Rect { x, y, w, h },
                },
            );
        if previous.is_some() {
            return Err(INVALID_TSV);
        }
    }

    Ok(lines
        .into_values()
        .map(|words| words.into_values().collect())
        .collect())
}

struct Projection {
    text: String,
    words: Vec<Range<usize>>,
    gaps: Vec<bool>,
}

impl Projection {
    fn push(&mut self, text: &str, separator: &str) {
        if !self.words.is_empty() {
            self.text.push_str(separator);
        }
        let start = self.text.len();
        self.text.push_str(text);
        self.words.push(start..self.text.len());
    }

    // OCR inserts spaces on both sides of punctuation even inside a code.
    // Treat a standalone pipe as a column divider only with actual whitespace.
    fn separated_column(&self, line: &Line, pos: usize) -> bool {
        let i = self.words.partition_point(|r| r.end <= pos);
        if i == 0 || i + 1 >= line.len() {
            return false;
        }
        let left = line[i - 1].rect;
        let mid = line[i].rect;
        let right = line[i + 1].rect;
        mid.x.saturating_sub(left.x + left.w) >= mid.h
            && right.x.saturating_sub(mid.x + mid.w) >= mid.h
    }

    fn word_range(&self, bytes: Range<usize>) -> Range<usize> {
        let first = self.words.partition_point(|word| word.end <= bytes.start);
        let end = self.words.partition_point(|word| word.start < bytes.end);
        first..end
    }
}

#[cfg(test)]
pub(super) fn find_hits(lines: &[Line], masker: &Masker, whole_line: bool) -> Result<Vec<Hit>> {
    find_page_hits(lines, masker, whole_line, None).map(|(hits, _)| hits)
}

pub(super) fn find_page_hits(
    lines: &[Line],
    masker: &Masker,
    whole_line: bool,
    mut pending: Pending,
) -> Result<(Vec<Hit>, Pending)> {
    // A page may have only an OCR view or only a text layer. An empty
    // view must not carry an already-consumed field into the next page.
    if lines.is_empty() {
        return Ok((Vec::new(), None));
    }
    let mut hits = Vec::new();
    for line in lines {
        let mut spaced = Projection {
            text: String::new(),
            words: Vec::new(),
            gaps: Vec::new(),
        };
        for (i, word) in line.iter().enumerate() {
            spaced.gaps.push(
                i > 0 && {
                    let prev = line[i - 1].rect;
                    let gap = word.rect.x.saturating_sub(prev.x + prev.w);
                    gap.saturating_mul(4) >= prev.h.min(word.rect.h)
                },
            );
            spaced.push(&word.text, " ");
        }

        let mut matches = Vec::new();
        if pending == Some("CUSTOM") && !line.is_empty() && masker.custom_continuation(&spaced.text)
        {
            matches.push((0..line.len(), "CUSTOM"));
        }
        if masker.has_policy() {
            // Inspect the complete recognition line before splitting it into
            // columns. Carry over the kind of a label on the previous page.
            for (from, to, kind) in masker.spans_with_pending(&spaced.text, pending)? {
                if matches!(kind, appi::IDENTIFIER | appi::SENSITIVE) {
                    matches.push((spaced.word_range(from..to), kind));
                }
            }
        }
        pending = masker.ends_with_pending_field(&spaced.text, pending);
        // A literal term may cross a field boundary or include punctuation.
        if masker.has_terms() {
            let mut joined = Projection {
                text: String::new(),
                words: Vec::new(),
                gaps: Vec::new(),
            };
            for word in line {
                joined.push(&word.text, "");
            }
            let mut punctuation = Projection {
                text: String::new(),
                words: Vec::new(),
                gaps: Vec::new(),
            };
            for word in line {
                let sep = if punctuation
                    .text
                    .ends_with([';', '；', '|', '｜', ':', '：', '=', '＝'])
                {
                    ""
                } else {
                    " "
                };
                punctuation.push(&word.text, sep);
            }
            for view in [&spaced, &joined, &punctuation] {
                for (from, to, kind) in masker.term_spans(&view.text)? {
                    matches.push((view.word_range(from..to), kind));
                }
            }
        }
        let mut start = 0;
        let mut kind = None;
        // Labels in forms often occupy a separate column without a colon.
        // Split only a recognized leading label at a large horizontal gap.
        for (i, pair) in line.windows(2).enumerate() {
            let (left, right) = (pair[0].rect, pair[1].rect);
            let boundary = spaced.words[i].end;
            if boundary > 2048 {
                break;
            }
            if right.x.saturating_sub(left.x + left.w) > left.h.max(right.h) * 2 {
                let label = &spaced.text[..boundary];
                if let Some(field) = masker
                    .field_kind(label)
                    .or_else(|| visual_field_kind(label))
                {
                    start = spaced.words[i + 1].start;
                    kind = Some(field);
                    break;
                }
            }
        }
        let offset = start;
        for (pos, ch) in spaced.text[offset..].char_indices() {
            let end = offset + pos;
            match ch {
                ';' | '；' => {
                    collect_segment(&spaced, start..end, kind, masker, &mut matches)?;
                    start = end + ch.len_utf8();
                    kind = None;
                }
                '|' | '｜'
                    if (kind != Some("CUSTOM") || spaced.separated_column(line, end))
                        && spaced.text[..end].ends_with(char::is_whitespace)
                        && spaced.text[end + ch.len_utf8()..].starts_with(char::is_whitespace) =>
                {
                    collect_segment(&spaced, start..end, kind, masker, &mut matches)?;
                    start = end + ch.len_utf8();
                    kind = None;
                }
                ':' | '：' | '=' | '＝' => {
                    if let Some((label, next_kind)) = find_label(&spaced, start, end, masker) {
                        collect_segment(&spaced, start..label, kind, masker, &mut matches)?;
                        start = end + ch.len_utf8();
                        kind = Some(next_kind);
                    }
                }
                _ => {}
            }
        }
        collect_segment(
            &spaced,
            start..spaced.text.len(),
            kind,
            masker,
            &mut matches,
        )?;

        matches.sort_by_key(|(words, _)| words.start);
        if whole_line {
            if let Some(&(_, kind)) = matches.first() {
                hits.push(Hit {
                    rect: enclosing_rect(line),
                    kind,
                });
            }
            continue;
        }

        let mut merged: Vec<(Range<usize>, &'static str)> = Vec::new();
        for (words, kind) in matches {
            if let Some((previous, _)) = merged.last_mut().filter(|(p, _)| words.start < p.end) {
                previous.end = previous.end.max(words.end);
            } else {
                merged.push((words, kind));
            }
        }
        hits.extend(merged.into_iter().map(|(words, kind)| Hit {
            rect: enclosing_rect(&line[words]),
            kind,
        }));
    }
    Ok((hits, pending))
}

fn find_label(
    spaced: &Projection,
    start: usize,
    end: usize,
    masker: &Masker,
) -> Option<(usize, &'static str)> {
    // Dictionary entries are limited to 1024 bytes. The extra space accounts for
    // separators inserted between fragments of those entries.
    let earliest = start.max(end.saturating_sub(2048));
    let first = spaced.words.partition_point(|word| word.start < earliest);
    let last = spaced.words.partition_point(|word| word.start < end);
    let extra = spaced.text[start..end]
        .char_indices()
        .rev()
        .take_while(|(i, _)| start + i >= earliest)
        .filter(|(_, ch)| !ch.is_whitespace() && label_boundary(*ch))
        .map(|(i, ch)| start + i + ch.len_utf8());
    let starts = (start == earliest)
        .then_some(start)
        .into_iter()
        .chain(spaced.words[first..last].iter().map(|word| word.start))
        .chain(extra);
    for key_start in starts {
        let key = spaced.text[key_start..end].trim();
        if key.is_empty()
            || !key
                .chars()
                .all(|ch| ch.is_alphanumeric() || ch.is_whitespace() || "_-．－＿.".contains(ch))
        {
            continue;
        }
        if let Some(kind) = masker.field_kind(key).or_else(|| visual_field_kind(key)) {
            return Some((key_start, kind));
        }
    }
    None
}

fn visual_field_kind(key: &str) -> Option<&'static str> {
    let normalized: String = key
        .nfkc()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    match normalized.as_str() {
        "mail" => Some("EMAIL"),
        "会員番号" | "会員id" | "membershipnumber" | "membershipid" | "membernumber"
        | "memberid" => Some("ID"),
        _ => None,
    }
}

fn collect_segment(
    spaced: &Projection,
    bytes: Range<usize>,
    field: Option<&'static str>,
    masker: &Masker,
    matches: &mut Vec<(Range<usize>, &'static str)>,
) -> Result<()> {
    let raw = &spaced.text[bytes.clone()];
    let text = raw.trim();
    if text.is_empty() {
        return Ok(());
    }
    let start = bytes.start + raw.len() - raw.trim_start().len();
    let end = start + text.len();
    let words = spaced.word_range(start..end);
    if let Some(
        kind @ ("NAME" | "ADDRESS" | "CUSTOM" | "ID" | appi::IDENTIFIER | appi::SENSITIVE),
    ) = field
    {
        matches.push((words, kind));
        return Ok(());
    }

    let first_match = matches.len();
    for (from, to, kind) in masker.spans(text)? {
        let matched = spaced.word_range(start + from..start + to);
        matches.push((matched, kind));
    }
    if words.len() > 1 {
        let mut compact = Projection {
            text: String::new(),
            words: Vec::new(),
            gaps: Vec::new(),
        };
        for index in words.clone() {
            let word = &spaced.words[index];
            let value = &spaced.text[word.start.max(start)..word.end.min(end)];
            // Keep a visible space between independent Latin words. Preserve
            // tight character runs, punctuation splits and Japanese fragments.
            let separate = spaced.gaps[index]
                && compact.text.ends_with(|c: char| c.is_ascii_alphanumeric())
                && value.starts_with(|c: char| c.is_ascii_alphanumeric());
            let separator = if separate { " " } else { "" };
            compact.push(value, separator);
        }
        for (from, to, kind) in masker.spans(&compact.text)? {
            let relative = compact.word_range(from..to);
            let matched = words.start + relative.start..words.start + relative.end;
            // A valid suffix must not suppress a longer match, e.g. when
            // recognition splits an email's local part into two tokens.
            matches.push((matched, kind));
        }
    }
    if let Some(kind) = field {
        if !matches[first_match..]
            .iter()
            .any(|(_, found)| *found == kind)
        {
            matches.push((words, kind));
        }
    }
    Ok(())
}

fn enclosing_rect(line: &[Word]) -> Rect {
    let first = line[0].rect;
    let (mut left, mut top, mut right, mut bottom) =
        (first.x, first.y, first.x + first.w, first.y + first.h);
    for word in &line[1..] {
        let rect = word.rect;
        left = left.min(rect.x);
        top = top.min(rect.y);
        right = right.max(rect.x + rect.w);
        bottom = bottom.max(rect.y + rect.h);
    }
    Rect {
        x: left,
        y: top,
        w: right - left,
        h: bottom - top,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tsv_distinguishes_all_four_line_ids() -> Result<()> {
        let tsv = format!(
            "{HEADER}\n{}",
            concat!(
                "1\t1\t0\t0\t0\t0\t0\t0\t100\t100\t-1\t\n",
                "5\t1\t1\t1\t1\t2\t20\t3\t8\t9\t96.3\t次\n",
                "5\t1\t1\t1\t1\t1\t2\t4\t6\t7\t95\t先\n",
                "5\t1\t1\t1\t2\t1\t2\t14\t6\t7\t95\t二\n",
                "5\t1\t1\t2\t1\t1\t2\t24\t6\t7\t95\t三\n",
                "5\t1\t2\t1\t1\t1\t2\t34\t6\t7\t95\t四\n",
                "5\t2\t1\t1\t1\t1\t2\t4\t6\t7\t95\t五\n",
            )
        );
        let lines = parse_tsv(tsv.as_bytes(), 100, 100)?;
        assert_eq!(
            lines.iter().map(Vec::len).collect::<Vec<_>>(),
            [2, 1, 1, 1, 1]
        );
        assert_eq!(lines[0][0].text, "先");
        assert_eq!(lines[0][1].text, "次");
        assert_eq!(
            lines[0][1].rect,
            Rect {
                x: 20,
                y: 3,
                w: 8,
                h: 9
            }
        );
        Ok(())
    }

    #[test]
    fn tsv_rejects_invalid_rows_and_accepts_empty_pages() -> Result<()> {
        let blank = format!("{HEADER}\r\n1\t1\t0\t0\t0\t0\t0\t0\t20\t20\t-1\t\r\n");
        assert!(parse_tsv(blank.as_bytes(), 20, 20)?.is_empty());
        let row = "5\t1\t1\t1\t1\t1\t1\t2\t3\t4\t95\t合成";
        for invalid in [
            row.replace("\t3\t4\t", "\t4294967295\t4\t"),
            row.replace("\t3\t4\t", "\t0\t4\t"),
            row.replace("\t95\t", "\tNaN\t"),
            row.replacen("5\t1\t1", "5\t1\t0", 1),
            format!("{row}\textra"),
            format!("{row}\n{row}"),
        ] {
            assert!(parse_tsv(format!("{HEADER}\n{invalid}\n").as_bytes(), 20, 20).is_err());
        }
        assert!(parse_tsv(b"", 20, 20).is_err());
        assert!(parse_tsv(&[0xff], 20, 20).is_err());
        Ok(())
    }

    fn line(texts: &[&str]) -> Line {
        texts
            .iter()
            .enumerate()
            .map(|(i, text)| Word {
                text: (*text).to_owned(),
                rect: Rect {
                    x: 10 * i as u32,
                    y: 4 + (i % 2) as u32,
                    w: 8,
                    h: 3,
                },
            })
            .collect()
    }

    fn ranges(words: &Line, masker: &Masker) -> Result<Vec<(u32, u32, &'static str)>> {
        Ok(find_hits(std::slice::from_ref(words), masker, false)?
            .into_iter()
            .map(|hit| (hit.rect.x, hit.rect.w, hit.kind))
            .collect())
    }

    #[test]
    fn joins_fragments_and_maps_back_to_original_words() -> Result<()> {
        let masker = Masker::new(&["架空コード".into(), "BLUE STAR".into()], &[])?;
        let words = line(&[
            "公",
            "架",
            "空コ",
            "ード",
            "；",
            "BLUE",
            "STAR",
            "；",
            "ｑ",
            "＠",
            "ｅｘ",
            "ａｍｐｌｅ",
            "．ｉｎｖａｌｉｄ",
        ]);
        assert_eq!(
            ranges(&words, &masker)?,
            [(10, 28, "CUSTOM"), (50, 18, "CUSTOM"), (80, 48, "EMAIL")]
        );
        let whole = find_hits(&[words, line(&["公開"])], &masker, true)?;
        assert_eq!(whole.len(), 1);
        assert_eq!(
            whole[0].rect,
            Rect {
                x: 0,
                y: 4,
                w: 128,
                h: 4
            }
        );
        Ok(())
    }

    #[test]
    fn recognizes_split_fields_without_swallowing_the_next_label() -> Result<()> {
        let masker = Masker::new(&[], &["受付番号".into()])?;
        let words = line(&[
            "氏",
            "名",
            "：",
            "架空",
            "太郎",
            "Address",
            ":",
            "1",
            "Example",
            "Way",
            "電話",
            "番号",
            "：",
            "０９",
            "０１２",
            "３４５６７８",
            "Mail",
            ":",
            "q",
            "@",
            "example.invalid",
            "会員",
            "番号",
            ":",
            "Ｘ",
            "００",
            "受付",
            "番号",
            ":",
            "Ａ",
            "０１",
            ";",
            "公開",
        ]);
        assert_eq!(
            ranges(&words, &masker)?,
            [
                (30, 18, "NAME"),
                (70, 28, "ADDRESS"),
                (130, 28, "PHONE"),
                (180, 28, "EMAIL"),
                (240, 18, "ID"),
                (290, 18, "CUSTOM")
            ]
        );
        Ok(())
    }

    #[test]
    fn partial_email_and_terms_crossing_separators_are_fully_covered() -> Result<()> {
        let masker = Masker::new(&["Alpha; Beta".into()], &[])?;
        let mut words = line(&["Contact", "demo", "user@example.invalid"]);
        words[2].rect.x = 18;
        assert_eq!(ranges(&words, &masker)?, [(10, 16, "EMAIL")]);
        assert_eq!(
            ranges(&line(&["Alpha;", "Beta"]), &masker)?,
            [(0, 18, "CUSTOM")]
        );
        Ok(())
    }

    #[test]
    fn complete_email_does_not_absorb_public_words() -> Result<()> {
        let masker = Masker::new(&[], &[])?;
        let words = line(&["Public", "q@example.invalid", "Notes"]);
        assert_eq!(ranges(&words, &masker)?, [(10, 8, "EMAIL")]);
        assert_eq!(
            ranges(&line(&["taro.", "user@example.invalid"]), &masker)?,
            [(0, 18, "EMAIL")]
        );
        assert_eq!(
            ranges(&line(&["山", "田", "太", "郎様"]), &masker)?,
            [(0, 38, "NAME")]
        );
        let multi = Masker::new(&["Alpha;Beta Gamma".into()], &[])?;
        assert_eq!(
            ranges(&line(&["Alpha;", "Beta", "Gamma"]), &multi)?,
            [(0, 28, "CUSTOM")]
        );
        let m = Masker::new(&["Alpha;Beta".into()], &[])?;
        for whole in [false, true] {
            let hits = find_hits(&[line(&["Alpha;", "Beta"])], &m, whole)?;
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].rect.w, 18);
        }
        Ok(())
    }

    #[test]
    fn punctuation_inside_a_word_or_a_split_code() -> Result<()> {
        let m = Masker::new(&[], &["member_ref".into(), "会員番号".into()])?;
        assert_eq!(
            ranges(&line(&["member_ref:", "AX", "|", "B7"]), &m)?,
            [(10, 28, "CUSTOM")]
        );
        for label in [
            "12/30、会員番号：",
            "見本様（会員番号：",
            "status=ok,member_ref=",
        ] {
            let hits = ranges(&line(&[label, "A17"]), &m)?;
            assert!(
                hits.iter().any(|(x, w, k)| *x + *w >= 18 && *k == "CUSTOM"),
                "{label}: {hits:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn custom_label_value_on_the_next_line_is_hidden() -> Result<()> {
        let m = Masker::new(&[], &["member_ref".into()])?;
        let rows = [line(&["member_ref:"]), line(&["AX7"]), line(&["other"])];
        let found = find_hits(&rows, &m, false)?;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, "CUSTOM");
        assert_eq!(found[0].rect, rows[1][0].rect);
        Ok(())
    }

    #[test]
    fn sensitive_suffix_consumed_as_a_value_does_not_cover_the_next_line_or_page() -> Result<()> {
        let m = Masker::configured(&crate::Options {
            policy: Some(crate::Policy::JpAppi),
            ..Default::default()
        })?;
        let rows = [
            line(&["病歴："]),
            line(&["精神障害"]),
            line(&["次回は来週"]),
        ];
        let (hits, left) = find_page_hits(&rows, &m, false, None)?;
        assert_eq!(hits.len(), 1);
        assert!(left.is_none());
        let (_, pending) = find_page_hits(&rows[..1], &m, false, None)?;
        assert_eq!(pending, Some(appi::SENSITIVE));
        let (hits, pending) = find_page_hits(&rows[1..2], &m, false, pending)?;
        assert_eq!(hits.len(), 1);
        assert!(pending.is_none());
        let (hits, _) = find_page_hits(&rows[2..], &m, false, pending)?;
        assert!(hits.is_empty());
        assert_eq!(m.ends_with_pending_field("病歴：\n精神障害", None), None);
        let (hits, _) = find_page_hits(&[line(&["部屋番号：302"])], &m, false, Some("CUSTOM"))?;
        assert!(hits.is_empty());
        let (hits, _) = find_page_hits(&[line(&["ABC:123"])], &m, false, Some("CUSTOM"))?;
        assert_eq!(hits.len(), 1);
        Ok(())
    }

    #[test]
    fn custom_field_at_page_boundary_protects_next_value() -> Result<()> {
        let m = Masker::new(&[], &["member_ref".into()])?;
        let (_, pending) = find_page_hits(&[line(&["member_ref::"])], &m, false, None)?;
        assert_eq!(pending, Some("CUSTOM"));
        let (_, empty_view) = find_page_hits(&[], &m, false, pending)?;
        let (found, remaining) = find_page_hits(&[line(&["AX7"])], &m, false, pending)?;
        let (third, _) = find_page_hits(&[line(&["Public"])], &m, false, empty_view.or(remaining))?;
        assert!(third.is_empty());
        assert_eq!(found.len(), 1);
        assert!(remaining.is_none());
        Ok(())
    }

    #[test]
    fn form_column_label_stays_visible_but_the_entire_name_is_covered() -> Result<()> {
        let masker = Masker::new(&[], &[])?;
        let mut words = line(&["氏名", "見本", "太郎", "様"]);
        for w in &mut words[1..] {
            w.rect.x += 200;
        }
        assert_eq!(ranges(&words, &masker)?, [(210, 28, "NAME")]);
        Ok(())
    }

    #[test]
    fn compact_japanese_name_masks_all_words_overlapping_the_name() -> Result<()> {
        let masker = Masker::new(&[], &[])?;
        let words = line(&["山", "田", "太", "郎", "様"]);
        assert_eq!(ranges(&words, &masker)?, [(0, 38, "NAME")]);
        Ok(())
    }
}
