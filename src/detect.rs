use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::OnceLock;

use aho_corasick::{AhoCorasick, MatchKind};
use regex::Regex;
use unicode_normalization::UnicodeNormalization;

use crate::{
    appi::{self, Appi, Pending},
    MaskError, Options, Result, MAX_OUTPUT, MAX_TEXT,
};

const MAX_DICTIONARY_ENTRIES: usize = 4096;
const MAX_DICTIONARY_BYTES: usize = 256 * 1024;
const MAX_ENTRY_BYTES: usize = 1024;
const MAX_MATCHES: usize = 100_000;

const EMAIL: &str = "EMAIL";
const PHONE: &str = "PHONE";
const NAME: &str = "NAME";
const ADDRESS: &str = "ADDRESS";
const DOB: &str = "DOB";
const POSTAL_CODE: &str = "POSTAL_CODE";
const CARD: &str = "CARD";
const MY_NUMBER: &str = "MY_NUMBER";
const IP: &str = "IP";
const SSN: &str = "SSN";
const MAC: &str = "MAC";
const CUSTOM: &str = "CUSTOM";
const URL: &str = "URL";
const ID: &str = "ID";
const NUMBER: &str = "NUMBER";
const HANDLE: &str = "HANDLE";
const BASE_MARKERS: &str =
    r"\[(?:EMAIL|PHONE|NAME|ADDRESS|DOB|POSTAL_CODE|CARD|MY_NUMBER|IP|ID|SSN|MAC|CUSTOM)\]";

pub(crate) struct Masker {
    pub(crate) counts: BTreeMap<String, usize>,
    terms: Option<AhoCorasick>,
    fields: BTreeSet<String>,
    max_field_len: usize,
    rules: &'static Rules,
    strict: bool,
    appi: Option<Appi>,
}

impl Masker {
    pub(crate) fn configured(options: &Options) -> Result<Self> {
        let mut m = Self::new(&options.terms, &options.fields)?
            .with_strict(options.strict || options.policy.is_some());
        if options.policy.is_some() {
            m.appi = Some(Appi::new()?);
        }
        Ok(m)
    }

    pub(crate) fn observe(&self, text: &str) {
        if let Some(ref policy) = self.appi {
            policy.observe(text);
        }
    }

    pub(crate) fn observe_key(&self, key: &str) {
        if let Some(policy) = &self.appi {
            policy.observe(key);
            policy.observe_field(&self.rules.field_key(key));
        }
    }

    pub(crate) fn has_policy(&self) -> bool {
        self.appi.is_some()
    }

    pub(crate) fn review(&self, warnings: &mut Vec<&'static str>) -> Option<Vec<&'static str>> {
        let policy = self.appi.as_ref()?;
        warnings.push(appi::WARNING);
        let codes = policy.review();
        if !codes.is_empty() {
            warnings.push("Manual review required. Context may remain even if counts are empty.");
        }
        Some(codes)
    }

    pub(crate) fn new(terms: &[String], fields: &[String]) -> Result<Self> {
        if terms.len().saturating_add(fields.len()) > MAX_DICTIONARY_ENTRIES {
            return Err(MaskError("too many dictionary entries"));
        }
        let mut bytes = 0;
        for entry in terms.iter().chain(fields) {
            if entry.len() > MAX_ENTRY_BYTES || entry.trim().is_empty() {
                return Err(MaskError("invalid dictionary entry"));
            }
            bytes += entry.len();
            if bytes > MAX_DICTIONARY_BYTES {
                return Err(MaskError("dictionary exceeds byte limit"));
            }
        }

        let rules = RULES
            .get_or_init(Rules::new)
            .as_ref()
            .map_err(Clone::clone)?;
        let fields = fields
            .iter()
            .map(|field| rules.field_key(field))
            .collect::<BTreeSet<_>>();
        if fields.contains("") {
            return Err(MaskError("invalid field name"));
        }
        let terms = if terms.is_empty() {
            None
        } else {
            let terms = terms
                .iter()
                .map(|term| fold_width(term))
                .collect::<BTreeSet<_>>();
            Some(
                AhoCorasick::builder()
                    .match_kind(MatchKind::Standard)
                    .build(terms.iter().map(|term| term.as_bytes()))
                    .map_err(|_| MaskError("could not build dictionary"))?,
            )
        };
        Ok(Self {
            counts: BTreeMap::new(),
            terms,
            max_field_len: fields.iter().map(String::len).max().unwrap_or(0),
            fields,
            rules,
            strict: false,
            appi: None,
        })
    }

    // Normalize each token once and stop when even the longest configured
    // label cannot match. Long rows often contain thousands of spaces.
    fn ends_in_custom_label(&self, prefix: &str) -> bool {
        let mut suffix = String::new();
        for word in prefix.split(label_boundary).rev().filter(|s| !s.is_empty()) {
            if word.len() > 2048 {
                break;
            }
            let key = self.rules.field_key(word);
            if key.len() + suffix.len() > self.max_field_len {
                break;
            }
            suffix.insert_str(0, &key);
            if self.fields.contains(&suffix) {
                return true;
            }
        }
        false
    }

    /// Position after a user-specified label, shared by extraction and redaction.
    /// An empty remainder means the value is on the following recognized line.
    pub(crate) fn custom_value_start(&self, line: &str) -> Option<usize> {
        if self.fields.is_empty() {
            return None;
        }
        let mut segment = 0;
        for (pos, ch) in line
            .char_indices()
            .filter(|(_, c)| matches!(c, ':' | '：' | '=' | '＝' | ';' | '；' | '|' | '｜'))
        {
            if matches!(ch, ':' | '：' | '=' | '＝') {
                let prefix = line[segment..pos].trim_end();
                if self.ends_in_custom_label(prefix) {
                    let rest = line[pos..].trim_start_matches(|c: char| {
                        c.is_whitespace() || matches!(c, ':' | '：' | '=' | '＝')
                    });
                    if rest
                        .chars()
                        .all(|ch| ch.is_whitespace() || ";；|｜".contains(ch))
                    {
                        return Some(line.len());
                    }
                    return Some(line.len() - rest.len());
                }
            }
            segment = pos + ch.len_utf8();
        }
        // An explicitly configured field can also have a policy category.
        // Keep its syntax available even if only this matcher understands it.
        let selected =
            |label: &str| label.len() <= 2048 && self.fields.contains(&self.rules.field_key(label));
        if selected(line) {
            return Some(line.len());
        }
        // An OCR engine can turn a gap between columns into a single space.
        let start = line.trim_start();
        let (label, rest) = start.split_once(char::is_whitespace)?;
        selected(label).then(|| line.len() - rest.trim_start().len())
    }

    fn pending_field(&self, line: &str) -> bool {
        if self.fields.is_empty() {
            return false;
        }
        let label =
            line.trim_end_matches(|c: char| c.is_whitespace() || ":：=＝;；|｜".contains(c));
        if label.len() == line.trim_end().len() {
            return self.custom_value_start(line) == Some(line.len());
        }
        let key = label
            .rsplit([';', '；', '|', '｜', ':', '：', '=', '＝'])
            .next()
            .unwrap_or("");
        self.ends_in_custom_label(key)
    }

    pub(crate) fn ends_with_pending_field(&self, text: &str, previous: Pending) -> Pending {
        // Derive the next state from the same text and incoming field as
        // the actual pass, including preceding lines within a page or block.
        let line = text.trim_end().lines().next_back()?;
        if let Some(policy) = &self.appi {
            let pending = previous.filter(|kind| *kind != CUSTOM);
            if let Some(kind) = policy.trailing_label(&fold_width(text), pending) {
                return Some(kind);
            }
        }
        self.pending_field(line).then_some(CUSTOM)
    }

    pub(crate) fn custom_continuation(&self, line: &str) -> bool {
        !self
            .appi
            .as_ref()
            .is_some_and(|policy| policy.known_heading(&fold_width(line)))
    }

    fn collect_fields(&self, text: &str, matches: &mut Vec<Span>, mut pending: bool) -> Result<()> {
        let mut offset = 0;
        // A pipe embedded in an identifier is data, e.g. "AX|B7".
        let boundaries = text
            .match_indices(['\n', ';', '；', '|', '｜'])
            .filter(|(i, sep)| {
                if *sep == "\n" {
                    return true;
                }
                let right = &text[*i + sep.len()..];
                let next = right
                    .split(['\n', ';', '；', '|', '｜'])
                    .next()
                    .unwrap_or("");
                let label = next
                    .trim_start()
                    .split([':', '：', '=', '＝'])
                    .next()
                    .unwrap_or("");
                (right.starts_with(char::is_whitespace)
                    && (matches!(*sep, ";" | "；") || text[..*i].ends_with(char::is_whitespace)))
                    || (label.len() < next.trim_start().len()
                        && label.chars().any(char::is_alphabetic))
                    || self.custom_value_start(next).is_some()
            })
            .chain([(text.len(), "")]);
        for (end, sep) in boundaries {
            let line = text[offset..end].trim_end();
            if !line.is_empty() {
                let value_start = if pending && self.custom_continuation(line) {
                    Some(line.len() - line.trim_start().len())
                } else {
                    self.custom_value_start(line)
                };
                pending = self.pending_field(line);
                if let Some(start) = value_start.filter(|&s| s < line.len()) {
                    let value = &line[start..];
                    if !(value == "[CUSTOM]"
                        || self.appi.is_some()
                            && matches!(value, "[JP_SENSITIVE]" | "[JP_IDENTIFIER]"))
                    {
                        push_match(matches, offset, start, line.len(), CUSTOM, 0)?;
                    }
                }
            }
            offset = end + sep.len();
        }
        Ok(())
    }

    pub(crate) fn has_terms(&self) -> bool {
        self.terms.is_some()
    }

    pub(crate) fn with_strict(mut self, enabled: bool) -> Self {
        self.strict = enabled;
        self
    }

    pub(crate) fn field_kind(&self, key: &str) -> Option<&'static str> {
        if key.is_empty() {
            return None;
        }
        let key = self.rules.field_key(key);
        if let Some(policy) = &self.appi {
            policy.observe_field(&key);
            if let Some(kind) = appi::field(&key) {
                return Some(kind);
            }
        }
        if self.fields.contains(&key) {
            return Some(CUSTOM);
        }
        if self.strict
            && matches!(
                key.as_str(),
                "bookingnumber"
                    | "bookingid"
                    | "bookingreference"
                    | "reservationnumber"
                    | "reservationid"
                    | "reservationcode"
                    | "confirmationnumber"
                    | "confirmationcode"
                    | "trackingnumber"
                    | "trackingid"
                    | "trackingcode"
                    | "memberid"
                    | "membernumber"
                    | "membershipid"
                    | "membershipnumber"
                    | "予約番号"
                    | "予約コード"
                    | "確認番号"
                    | "確認コード"
                    | "認証コード"
                    | "追跡番号"
                    | "会員番号"
                    | "会員id"
                    | "送り状番号"
                    | "暗証番号"
                    | "解錠コード"
                    | "入室番号"
                    | "入室コード"
                    | "ドアコード"
                    | "キーボックス"
                    | "パスコード"
                    | "アクセスコード"
                    | "ワンタイムパスワード"
                    | "認証番号"
                    | "pin"
                    | "pincode"
                    | "passcode"
                    | "doorcode"
                    | "accesscode"
                    | "keybox"
                    | "verificationcode"
                    | "otp"
            )
        {
            return Some(ID);
        }
        Some(match key.as_str() {
            "ssn" | "socialsecuritynumber" => SSN,
            "macaddress" | "macアドレス" => MAC,
            "passport"
            | "passportnumber"
            | "パスポート番号"
            | "旅券番号"
            | "driverslicense"
            | "driverslicensenumber"
            | "免許証番号"
            | "nationalid"
            | "bankaccountnumber"
            | "口座番号"
            | "iban" => ID,
            "email"
            | "emailaddress"
            | "mailaddress"
            | "メール"
            | "メールアドレス"
            | "電子メール"
            | "電子メールアドレス"
            | "eメール"
            | "eメールアドレス" => EMAIL,
            "phone"
            | "phonenumber"
            | "telephone"
            | "telephonenumber"
            | "tel"
            | "telno"
            | "mobile"
            | "mobilenumber"
            | "mobilephone"
            | "mobilephonenumber"
            | "cellphone"
            | "cellphonenumber"
            | "fax"
            | "faxnumber"
            | "電話"
            | "電話番号"
            | "連絡先電話番号"
            | "携帯"
            | "携帯番号"
            | "携帯電話"
            | "携帯電話番号"
            | "固定電話番号"
            | "fax番号" => PHONE,
            "displayname" | "contactname" | "patientname" | "guestname" | "顧客名" | "担当者名"
            | "name" | "fullname" | "firstname" | "lastname" | "middlename" | "givenname"
            | "familyname" | "surname" | "legalname" | "customername" | "氏名" | "名前"
            | "お名前" | "姓名" | "姓" | "名" | "名字" | "苗字" | "フルネーム" | "ふりがな"
            | "フリガナ" | "氏名カナ" | "氏名かな" => NAME,
            "address" | "address1" | "address2" | "addressline1" | "addressline2"
            | "streetaddress" | "homeaddress" | "shippingaddress" | "billingaddress" | "住所"
            | "ご住所" | "現住所" | "自宅住所" | "所在地" | "都道府県" | "市区町村" | "番地"
            | "建物名" => ADDRESS,
            "dob" | "birthdate" | "dateofbirth" | "birthday" | "生年月日" | "誕生日" => DOB,
            "postalcode" | "postcode" | "zipcode" | "zip" | "郵便番号" => POSTAL_CODE,
            "cardnumber"
            | "creditcardnumber"
            | "creditcard"
            | "paymentcardnumber"
            | "カード番号"
            | "クレジットカード番号" => CARD,
            "mynumber" | "individualnumber" | "マイナンバー" | "個人番号" => MY_NUMBER,
            "ip" | "ipaddress" | "ipv4" | "ipv6" | "ipv4address" | "ipv6address" | "ipアドレス" => {
                IP
            }
            _ => return None,
        })
    }

    pub(crate) fn replace(&mut self, kind: &str) -> String {
        self.record(kind);
        format!("[{kind}]")
    }

    fn record(&mut self, kind: &str) {
        let count = self.counts.entry(kind.to_owned()).or_default();
        *count = count.saturating_add(1);
    }

    /// Half-open UTF-8 ranges in the original input, before width normalization.
    pub(crate) fn spans(&self, text: &str) -> Result<Vec<(usize, usize, &'static str)>> {
        self.spans_with_pending(text, None)
    }

    pub(crate) fn spans_with_pending(
        &self,
        text: &str,
        pending: Pending,
    ) -> Result<Vec<(usize, usize, &'static str)>> {
        if text.len() > MAX_TEXT {
            return Err(MaskError("text exceeds byte limit"));
        }
        let folded = fold_width(text);
        let mut matches = Vec::new();
        // A URL can start inside another identifier (including an email
        // address). Detect both on the original input before merging spans.
        if let Some(policy) = &self.appi {
            policy.scan(
                &folded,
                pending.filter(|k| *k != CUSTOM),
                |start, end, kind| push_match(&mut matches, 0, start, end, kind, 0),
            )?;
        }
        if !self.fields.is_empty() {
            self.collect_fields(&folded, &mut matches, pending == Some(CUSTOM))?;
        }
        self.collect_unprotected(&folded, 0, &mut matches)?;
        if self.strict {
            for url in self.rules.url.find_iter(&folded) {
                let value = trim_url(url.as_str());
                if ascii_word_start(&folded, url.start())
                    && !folded[..url.start()].ends_with(['@', '.'])
                    && valid_url(value)
                {
                    push_match(
                        &mut matches,
                        0,
                        url.start(),
                        url.start() + value.len(),
                        URL,
                        0,
                    )?;
                }
            }
        }
        Self::original_ranges(text, folded, matches)
    }

    pub(crate) fn term_spans(&self, text: &str) -> Result<Vec<(usize, usize, &'static str)>> {
        let Some(terms) = &self.terms else {
            return Ok(vec![]);
        };
        let folded = fold_width(text);
        let mut matches = Vec::new();
        for found in terms.find_overlapping_iter(folded.as_ref()) {
            push_match(&mut matches, 0, found.start(), found.end(), CUSTOM, 0)?;
        }
        Self::original_ranges(text, folded, matches)
    }

    fn original_ranges(
        text: &str,
        folded: Cow<'_, str>,
        mut matches: Vec<Span>,
    ) -> Result<Vec<(usize, usize, &'static str)>> {
        if matches.is_empty() {
            return Ok(Vec::new());
        }

        matches.sort_unstable_by_key(|span| span.start);
        let mut merged: Vec<Span> = Vec::new();
        for span in matches {
            if let Some(previous) = merged
                .last_mut()
                .filter(|previous| span.start < previous.end)
            {
                previous.end = previous.end.max(span.end);
                if matches!(span.kind, appi::IDENTIFIER | appi::SENSITIVE)
                    || span.priority < previous.priority
                {
                    previous.kind = span.kind;
                    previous.priority = span.priority;
                }
            } else {
                merged.push(span);
            }
        }

        if merged.len() > MAX_MATCHES {
            return Err(MaskError("too many matches"));
        }
        let width_changed = matches!(folded, Cow::Owned(_));
        let mut cursor = 0;
        let mut original = 0;
        let mut ranges = Vec::with_capacity(merged.len());
        for span in merged {
            let plain = &folded[cursor..span.start];
            let start = original + original_len(&text[original..], plain, width_changed);
            let value = &folded[span.start..span.end];
            original = start + original_len(&text[start..], value, width_changed);
            ranges.push((start, original, span.kind));
            cursor = span.end;
        }
        Ok(ranges)
    }

    pub(crate) fn mask(&mut self, text: &str) -> Result<String> {
        self.mask_with_pending(text, None)
    }

    pub(crate) fn mask_with_pending(&mut self, text: &str, pending: Pending) -> Result<String> {
        let ranges = self.spans_with_pending(text, pending)?;
        if ranges.is_empty() {
            return Ok(text.to_owned());
        }
        let mut masked = self.mask_ranges(text, ranges)?;
        // A replacement can expose a new boundary next to a number or IP.
        // Limit repeat scans and never return a still-changing strict result.
        if self.strict {
            for _ in 0..3 {
                let next = self.spans(&masked)?;
                if next.is_empty() {
                    return Ok(masked);
                }
                masked = self.mask_ranges(&masked, next)?;
            }
            if !self.spans(&masked)?.is_empty() {
                return Err(MaskError("strict masking did not stabilize"));
            }
        }
        Ok(masked)
    }

    /// Apply the union when two views describe overlapping parts of one value.
    pub(crate) fn mask_ranges(
        &mut self,
        text: &str,
        mut ranges: Vec<(usize, usize, &'static str)>,
    ) -> Result<String> {
        ranges.sort_by_key(|range| range.0);
        let mut count = 0;
        let mut output = String::with_capacity(text.len().min(MAX_TEXT));
        let mut cursor = 0;
        for (start, end, kind) in ranges {
            if start < cursor {
                cursor = cursor.max(end);
                continue;
            }
            count += 1;
            if count > MAX_MATCHES {
                return Err(MaskError("too many matches"));
            }
            output.push_str(&text[cursor..start]);
            output.push('[');
            output.push_str(kind);
            output.push(']');
            self.record(kind);
            cursor = end;
        }
        output.push_str(&text[cursor..]);
        if output.len() > MAX_OUTPUT {
            return Err(MaskError("masked text exceeds byte limit"));
        }
        Ok(output)
    }

    fn collect_unprotected(
        &self,
        text: &str,
        offset: usize,
        matches: &mut Vec<Span>,
    ) -> Result<()> {
        let mut start = 0;
        let protected = if self.appi.is_some() {
            &self.rules.appi_protected
        } else if self.strict {
            &self.rules.strict_protected
        } else {
            &self.rules.protected
        };
        for protected in protected.find_iter(text) {
            self.collect(&text[start..protected.start()], offset + start, matches)?;
            start = protected.end();
        }
        self.collect(&text[start..], offset + start, matches)
    }

    fn collect(&self, text: &str, offset: usize, matches: &mut Vec<Span>) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let strict = if self.strict {
            &self.rules.strict[..]
        } else {
            &[]
        };
        // Find the next label independently: a name must not consume the
        // beginning of "Last name:" in a row of labelled values.
        let mut labels = self
            .rules
            .name_label
            .find_iter(text)
            .filter(|label| {
                !text.as_bytes()[label.start()].is_ascii() || ascii_word_start(text, label.start())
            })
            .peekable();
        while let Some(label) = labels.next() {
            let after = label.end();
            let until = labels.peek().map_or(text.len(), |next| next.start());
            if let Some(value) = self.rules.name_value.find(&text[after..until]) {
                let mut end = after + value.end();
                if let Some((prefix, last)) = value.as_str().rsplit_once(char::is_whitespace) {
                    if text[end..].starts_with(|c: char| c.is_ascii_digit())
                        || (text[end..].starts_with([':', '='])
                            && (self.field_kind(last).is_some()
                                || last.to_ascii_lowercase().ends_with("name")))
                    {
                        end = after + prefix.trim_end_matches([',', ' ', '\t']).len();
                    }
                }
                if let Some(reading) = self.rules.name_reading.find(&text[end..]) {
                    end += reading.end();
                }
                if end > after && valid_name(text, after, end) {
                    push_match(matches, offset, after, end, NAME, 1)?;
                }
            }
        }
        for (priority, rule) in self.rules.detectors.iter().chain(strict).enumerate() {
            if rule.capture {
                for captures in rule.pattern.captures_iter(text) {
                    if let Some(value) = captures.name("value") {
                        let label_start =
                            captures.get(0).map_or(value.start(), |label| label.start());
                        let mut end = value.start() + value.as_str().trim_end().len();
                        // Never discard a labelled name because the next token
                        // was only the alphabetic prefix of a reference number.
                        if rule.kind == NAME
                            && text[end..].starts_with(|c: char| c.is_ascii_digit())
                        {
                            if let Some((prefix, _)) =
                                value.as_str().rsplit_once(char::is_whitespace)
                            {
                                end =
                                    value.start() + prefix.trim_end_matches([',', ' ', '\t']).len();
                            }
                        }
                        if (label_start == value.start()
                            || !text.as_bytes()[label_start].is_ascii()
                            || ascii_word_start(text, label_start))
                            && (rule.valid)(text, value.start(), end)
                        {
                            push_match(matches, offset, value.start(), end, rule.kind, priority)?;
                        } else if rule.kind == NAME && label_start == value.start() {
                            // A long organization name can consume the left half of
                            // the honorific pattern. Keep the separate surname.
                            if let Some((_, surname)) =
                                text[value.start()..end].rsplit_once(char::is_whitespace)
                            {
                                let start = end - surname.len();
                                if !surname.is_empty() && (rule.valid)(text, start, end) {
                                    push_match(matches, offset, start, end, NAME, priority)?;
                                }
                            }
                        }
                    }
                }
            } else {
                let mut next = 0;
                while let Some(value) = rule.pattern.find_at(text, next) {
                    next = value.end();
                    if (rule.valid)(text, value.start(), value.end()) {
                        let mut from = value.start();
                        if rule.kind == EMAIL {
                            if value.as_str().starts_with(['|', '\'', '*', '_', '-'])
                                && matches
                                    .last()
                                    .is_some_and(|p| p.kind == EMAIL && p.end == offset + from)
                            {
                                from += 1;
                            } else if let Some((prefix, _)) = value.as_str().rsplit_once("...") {
                                from += prefix.len() + 3;
                            }
                        }
                        push_match(matches, offset, from, value.end(), rule.kind, priority)?;
                    } else if matches!(rule.kind, PHONE | IP | CARD | MY_NUMBER) {
                        // A rejected candidate can straddle a timestamp and
                        // the start of a valid value. These patterns begin in ASCII.
                        next = value.start() + 1;
                    }
                }
            }
        }
        if let Some(terms) = &self.terms {
            for value in terms.find_overlapping_iter(text) {
                push_match(
                    matches,
                    offset,
                    value.start(),
                    value.end(),
                    CUSTOM,
                    self.rules.detectors.len() + strict.len(),
                )?;
            }
        }
        Ok(())
    }
}

struct Span {
    start: usize,
    end: usize,
    kind: &'static str,
    priority: usize,
}

fn push_match(
    matches: &mut Vec<Span>,
    offset: usize,
    start: usize,
    end: usize,
    kind: &'static str,
    priority: usize,
) -> Result<()> {
    if matches.len() >= MAX_MATCHES * 4 {
        return Err(MaskError("too many matches"));
    }
    matches.push(Span {
        start: offset + start,
        end: offset + end,
        kind,
        priority,
    });
    Ok(())
}

fn canonical_field(field: &str) -> String {
    field
        .nfkc()
        .flat_map(char::to_lowercase)
        .filter(|ch| ch.is_alphanumeric())
        .collect()
}

fn fold_width(text: &str) -> Cow<'_, str> {
    if !text.chars().any(|ch| {
        matches!(
            ch,
            '\u{00a0}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{3000}' | '\u{ff01}'..='\u{ff5e}' | '‐' | '‑' | '‒' | '–' | '−'
        )
    }) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(
        text.chars()
            .map(|ch| match ch {
                '\u{00a0}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{3000}' => ' ',
                '‐' | '‑' | '‒' | '–' | '−' => '-',
                '\u{ff01}'..='\u{ff5e}' => char::from_u32(ch as u32 - 0xfee0).unwrap_or(ch),
                _ => ch,
            })
            .collect(),
    )
}

fn original_len(original: &str, folded_part: &str, width_changed: bool) -> usize {
    match width_changed {
        false => folded_part.len(),
        true => original
            .char_indices()
            .nth(folded_part.chars().count())
            .map_or(original.len(), |(offset, _)| offset),
    }
}

struct Rule {
    pattern: Regex,
    kind: &'static str,
    capture: bool,
    valid: fn(&str, usize, usize) -> bool,
}

struct Rules {
    protected: Regex,
    strict_protected: Regex,
    appi_protected: Regex,
    name_label: Regex,
    name_value: Regex,
    name_reading: Regex,
    detectors: Vec<Rule>,
    strict: Vec<Rule>,
    url: Regex,
}

static RULES: OnceLock<Result<Rules>> = OnceLock::new();

impl Rules {
    fn field_key(&self, key: &str) -> String {
        // A masked header only matches an explicitly selected, literal
        // marker. Otherwise a second pass could treat "[EMAIL]" as "email".
        if self
            .strict_protected
            .find(key)
            .is_some_and(|span| span.range() == (0..key.len()))
        {
            key.to_owned()
        } else {
            canonical_field(key)
        }
    }

    fn new() -> Result<Self> {
        let mut detectors = Vec::new();
        let mut rule = |kind, pattern, capture, valid| -> Result<()> {
            detectors.push(Rule {
                pattern: compile(pattern)?,
                kind,
                capture,
                valid,
            });
            Ok(())
        };

        rule(
            EMAIL,
            r"[A-Za-z0-9!#$%'*+^_{|}~-][A-Za-z0-9.!#$%'*+^_{|}~-]{0,63}@[A-Za-z0-9](?:[A-Za-z0-9.-]{0,251}[A-Za-z0-9])?\.[A-Za-z]{2,63}",
            false,
            valid_email,
        )?;
        rule(
            DOB,
            r"(?i:date[ _-]*of[ _-]*birth|birth[ _-]*date|birthday|dob|生年月日|誕生日)[ \t]{0,8}(?:[:=]|は)[ \t]{0,8}(?P<value>[0-9]{4}(?:[./-][0-9]{1,2}[./-][0-9]{1,2}|年[ \t]{0,2}[0-9]{1,2}月[ \t]{0,2}[0-9]{1,2}日)|[0-9]{1,2}[./-][0-9]{1,2}[./-][0-9]{4}|[0-9]{8})",
            true,
            valid_date,
        )?;
        rule(
            DOB,
            r"(?i:date[ _-]*of[ _-]*birth|birth[ _-]*date|birthday|dob|生年月日|誕生日)[ \t]{0,8}(?:[:=]|は)[ \t]{0,8}(?P<value>(?:明治|大正|昭和|平成|令和)[ \t]*(?:元|[0-9]{1,2})[ \t]*年[ \t]*[0-9]{1,2}[ \t]*月[ \t]*[0-9]{1,2}[ \t]*日|(?i:[MTSHR])[0-9]{1,2}[./-][0-9]{1,2}[./-][0-9]{1,2}|(?i:(?:[0-9]{1,2}[ \t]+)?(?:Jan(?:uary)?|Feb(?:ruary)?|Mar(?:ch)?|Apr(?:il)?|May|Jun(?:e)?|Jul(?:y)?|Aug(?:ust)?|Sep(?:t(?:ember)?)?|Oct(?:ober)?|Nov(?:ember)?|Dec(?:ember)?)\.?[ \t]+(?:[0-9]{1,2}(?:st|nd|rd|th)?,?[ \t]+)?[0-9]{4}))",
            true,
            |_, _, _| true,
        )?;
        rule(
            ADDRESS,
            r"(?i:(?:(?:home|street|shipping|billing)[ _-]*)?address|ご住所|現住所|住所|所在地)[ \t]{0,8}(?:[:=]|は)[ \t]{0,8}(?P<value>[^ \t\r\n;；。!?、「」\[\]{}<>|][^\t\r\n;；。!?、「」\[\]{}<>|]{0,255})",
            true,
            valid_address,
        )?;
        rule(
            CARD,
            r"[0-9]{4}[ -][0-9]{6}[ -][0-9]{5}|[0-9]{4}[ -][0-9]{4}[ -][0-9]{4}[ -][0-9]{4}(?:[ -][0-9]{3})?|[0-9]{13,19}",
            false,
            valid_card,
        )?;
        rule(
            MY_NUMBER,
            r"[0-9]{4}[ -][0-9]{4}[ -][0-9]{4}|[0-9]{12}",
            false,
            valid_my_number,
        )?;
        rule(
            IP,
            r"(?:(?-u:\b)[0-9A-Fa-f]{1,4}:|::)(?:[0-9A-Fa-f:.]{0,42}[0-9A-Fa-f:])?|(?-u:\b)(?:[0-9]{1,3}\.){3}[0-9]{1,3}",
            false,
            valid_ip,
        )?;
        rule(
            PHONE,
            r"\+1[ .-]?(?:\([2-9][0-9]{2}\)|[2-9][0-9]{2})[ .-]?[0-9]{3}[ .-]?[0-9]{4}|\+81[ -]?(?:\(0\)[ -]?)?(?:[5789]0[ -]?[0-9]{4}|120[ -]?[0-9]{3}|800[ -]?[0-9]{3}|[36][ -]?[0-9]{4}|[1-9][0-9]{1,3}[ -][0-9]{1,3}|[1-9][0-9]{4})[ -]?[0-9]{3,4}|\+[2-9][0-9]{0,2}(?:[ -]?(?:\([0-9]{1,5}\)|[0-9]{1,5})){1,4}",
            false,
            valid_international,
        )?;
        rule(
            PHONE,
            r"0[1-9][0-9]{0,3}\([0-9]{1,4}\)[0-9]{4}|0[5789]0ー[0-9]{4}ー[0-9]{4}|(?:0[5789]0|\(0[5789]0\))[ -]?[0-9]{4}[ -]?[0-9]{4}|(?:0120|\(0120\)|0800|\(0800\)|0570|\(0570\))[ -]?[0-9]{3}[ -]?[0-9]{3,4}|(?:0[36]|\(0[36]\))[ -]?[0-9]{4}[ -]?[0-9]{4}|(?:0[1-9][0-9]{0,3}[ -]|\(0[1-9][0-9]{0,3}\)[ -]?)[0-9]{1,4}[ -][0-9]{4}|0[1-9][0-9]{8}",
            false,
            valid_domestic,
        )?;
        rule(
            PHONE,
            r"(?:\([2-9][0-9]{2}\)[ .-]?|[2-9][0-9]{2}[ .-])[2-9][0-9]{2}[ .-][0-9]{4}",
            false,
            separated_number_edges,
        )?;
        rule(
            SSN,
            r"[0-9]{3}-[0-9]{2}-[0-9]{4}",
            false,
            separated_number_edges,
        )?;
        rule(
            MAC,
            r"(?-u:\b)(?:[a-fA-F0-9]{2}:){5}[a-fA-F0-9]{2}(?-u:\b)|(?-u:\b)(?:[a-fA-F0-9]{2}-){5}[a-fA-F0-9]{2}(?-u:\b)",
            false,
            |_, _, _| true,
        )?;
        rule(
            ADDRESS,
            r"(?:東京都|北海道|(?:大阪|京都)府|[\p{Han}]{2,3}県)[\p{Han}\p{Katakana}\p{Hiragana}ー]{1,24}(?:市|区|郡|町|村)[\p{Han}\p{Katakana}\p{Hiragana}ー]{0,24}[0-9]{1,5}(?:[-−丁目番地号のー0-9]{1,20})?",
            false,
            valid_address,
        )?;
        rule(
            POSTAL_CODE,
            r"(?i:(?:postal|post)[ _-]*code|zip(?:[ _-]*code)?|郵便番号)[ \t]{0,8}(?:[:=]|は)[ \t]{0,8}(?P<value>[0-9]{3}-[0-9]{4}|[0-9]{7}|[0-9]{5}(?:-[0-9]{4})?)",
            true,
            separated_number_edges,
        )?;
        rule(
            POSTAL_CODE,
            r"(?:〒[ \t]{0,4})?[0-9]{3}-[0-9]{4}|〒[ \t]{0,4}[0-9]{7}",
            false,
            separated_number_edges,
        )?;
        rule(
            NAME,
            r"(?P<value>[\p{Han}々]{1,4}[ \t]+[\p{Han}々]{1,4}|[\p{Han}々]{2,6})[ \t]*(?:様|さま|さん|氏)",
            true,
            valid_honorific,
        )?;
        rule(
            NAME,
            r"(?:Mr\.?|Mrs\.?|Ms\.?|Miss|Dr\.|Prof\.)[ \t]+(?P<value>(?:\p{Lu}\.|\p{Lu}[\p{Latin}\p{M}'’-]+)(?:[ \t]+(?:\p{Lu}\.|\p{Lu}[\p{Latin}\p{M}'’-]+|de|del|van|von|la)){0,5})",
            true,
            valid_name,
        )?;
        let mut strict = Vec::new();
        let mut rule = |kind, pattern, capture, valid| -> Result<()> {
            strict.push(Rule {
                pattern: compile(pattern)?,
                kind,
                capture,
                valid,
            });
            Ok(())
        };
        rule(
            ID,
            r"(?ix)(?:
                (?:(?:booking|reservation|confirmation|tracking|membership|member|loyalty)
                    [\x20_-]*(?:number|code|no|id|ref(?:erence)?(?:[\x20_-]*number)?)\b\.?
                    |(?:booking|reservation|confirmation|tracking|member(?:ship)?)[\x20\t]*\#)
                |(?:予約|確認|認証|追跡|配送|荷物|会員|メンバー)(?:番号|コード|ID|No\b\.?)
                |お問い合わせ番号|伝票番号|送り状番号)
                [\x20\t]*(?:[:=\#は][\x20\t]*)?
                (?P<value>[A-Za-z0-9]+(?:[-_‐‑−][A-Za-z0-9]+)*)",
            true,
            valid_labeled_id,
        )?;
        rule(
            ID,
            r"(?i:暗証番号|解錠コード|入室番号|入室コード|ドアコード|キーボックス|パスコード|アクセスコード|ワンタイムパスワード|認証番号|PIN(?:\x20*code)?|passcode|door\x20*code|access\x20*code|key\x20*box|verification\x20*code|OTP)[ \t]{0,10}(?:(?:[:=はが]|is)[ \t]{0,10})?(?P<value>[#*]?[A-Za-z0-9_-]{3,32}[#*]?)",
            true,
            valid_labeled_id,
        )?;
        rule(ID, r"[A-Za-z0-9]{8,}", false, |t, a, b| {
            t[a..b].bytes().any(|c| c.is_ascii_digit())
                && t[a..b].bytes().any(|c| c.is_ascii_alphabetic())
        })?;
        rule(
            HANDLE,
            r"@[A-Za-z0-9_]+(?:[.-][A-Za-z0-9_]+)*",
            false,
            valid_handle,
        )?;
        rule(
            PHONE,
            r"\+(?:\([0-9]+\)|[0-9]+)(?:[ \t\p{Zs}.‐‑‒–−-]*(?:\([0-9]+\)|[0-9]+))*",
            false,
            |text, start, end| text[start..end].bytes().filter(u8::is_ascii_digit).count() >= 8,
        )?;
        rule(
            NUMBER,
            r"(?:\([0-9]+\)|[0-9]+)(?:[ \t\p{Zs}‐‑‒–−-]+(?:\([0-9]+\)|[0-9]+))+",
            false,
            |text, start, end| {
                let value = &text[start..end];
                value.bytes().filter(u8::is_ascii_digit).count() >= 8
                    && !(value.bytes().all(|ch| ch.is_ascii_digit() || ch == b'-')
                        && value.bytes().filter(|&ch| ch == b'-').count() == 2
                        && valid_date(text, start, end))
            },
        )?;
        rule(NUMBER, r"[0-9]{5,}", false, |_, _, _| true)?;
        rule(
            NAME,
            r"(?P<value>(?:[\p{Han}々\p{Katakana}ー]{1,12}|\p{Hiragana}{2,8})[ \t・]+(?:[\p{Han}々\p{Katakana}ー]{1,12}|\p{Hiragana}{2,8})|[\p{Han}々\p{Katakana}ー]{2,12})[ \t]*(?:様|さま|さん|氏|殿|先生|君|くん|ちゃん)",
            true,
            valid_strict_honorific,
        )?;
        rule(
            NAME,
            r"(?i:Mr\.?|Mrs\.?|Ms\.?|Mx\.?|Miss|Dr\.?|Prof\.?)[ \t]+(?P<value>(?:[A-Z]\.|[A-Z][A-Za-z'’-]+)(?:[ \t]+(?:[A-Z]\.|[A-Z][A-Za-z'’-]+)){0,3})",
            true,
            valid_name,
        )?;
        Ok(Self {
            protected: compile(BASE_MARKERS)?,
            name_label: compile(
                r"(?i:(?:(?:full|first|last|given|family|customer|guest|legal|contact|sur|nick)[ _-]*)?name|氏名(?:\(漢字\))?|姓名|お名前|名前|フリガナ|ふりがな|顧客名|担当者名)[ \t]{0,8}(?:[:=]|は)[ \t]{0,8}",
            )?,
            name_reading: compile(r"^[ \t]*[(（][\p{Hiragana}\p{Katakana}ーｰﾞﾟ・ \t]+[)）]")?,
            name_value: compile(
                r"^(?:[\p{Han}\p{Hiragana}\p{Katakana}々ーｰﾞﾟ]+(?:[ \t・]+[\p{Han}\p{Hiragana}\p{Katakana}々ーｰﾞﾟ]+){0,3}|(?:\p{Latin}\.|\p{Latin}[\p{Latin}\p{M}'’-]*)(?:(?:,[ \t]*|[ \t]+)(?:\p{Latin}\.|\p{Latin}[\p{Latin}\p{M}'’-]*))*)",
            )?,
            appi_protected: compile(&format!(
                r"{BASE_MARKERS}|\[(?:URL|NUMBER|HANDLE|JP_IDENTIFIER|JP_SENSITIVE)\]"
            ))?,
            strict_protected: compile(&format!(r"{BASE_MARKERS}|\[(?:URL|NUMBER|HANDLE)\]"))?,
            detectors,
            strict,
            url: compile(
                r#"(?i:https?://|www\.|(?:[a-z0-9-]+\.)+[a-z]{2,20}(?::[0-9]+)?[/?])[^\s\p{Cc}<>"`\\、。，．！？；：「」『』【】〈〉《》（）]+"#,
            )?,
        })
    }
}

fn compile(pattern: &str) -> Result<Regex> {
    Regex::new(pattern).map_err(|_| MaskError("could not build detection rules"))
}

fn trim_url(value: &str) -> &str {
    let mut parentheses = 0;
    let mut brackets = 0;
    let mut braces = 0;
    let end = value.bytes().position(|ch| {
        let (balance, delta) = match ch {
            b'(' => (&mut parentheses, 1),
            b')' => (&mut parentheses, -1),
            b'[' => (&mut brackets, 1),
            b']' => (&mut brackets, -1),
            b'{' => (&mut braces, 1),
            b'}' => (&mut braces, -1),
            _ => return false,
        };
        *balance += delta;
        *balance < 0
    });
    value[..end.unwrap_or(value.len())].trim_end_matches(['.', ',', ';', ':', '!', '?', '\''])
}

fn valid_url(value: &str) -> bool {
    let (has_scheme, address) = match value.split_once("://") {
        Some((scheme, address))
            if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") =>
        {
            (true, address)
        }
        _ => (false, value),
    };
    let authority = address.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    if let Some((host, port)) = host_port
        .strip_prefix('[')
        .and_then(|host| host.split_once(']'))
    {
        return has_scheme
            && host.parse::<Ipv6Addr>().is_ok()
            && (port.is_empty() || port.strip_prefix(':').is_some_and(valid_url_port));
    }
    let host = match host_port.split_once(':') {
        Some((host, port)) if valid_url_port(port) => host,
        Some(_) => return false,
        None => host_port,
    };
    if !has_scheme && !host.contains('.') {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.chars().all(|ch| ch.is_alphanumeric() || ch == '-')
    })
}

fn valid_url_port(port: &str) -> bool {
    !port.is_empty() && port.bytes().all(|ch| ch.is_ascii_digit())
}

fn valid_labeled_id(text: &str, start: usize, end: usize) -> bool {
    let value = &text[start..end];
    value.bytes().any(|ch| ch.is_ascii_digit())
        || (value.len() >= 3 && value.bytes().all(|ch| !ch.is_ascii_lowercase()))
}

fn valid_handle(text: &str, start: usize, end: usize) -> bool {
    let before = text.as_bytes().get(start.wrapping_sub(1)).copied();
    !before.is_some_and(|ch| ch.is_ascii_alphanumeric() || b".!#$%'*+^_@{|}~-".contains(&ch))
        && !text[end..].starts_with('@')
}

fn valid_strict_honorific(text: &str, start: usize, end: usize) -> bool {
    valid_honorific(text, start, end)
        && !matches!(
            &text[start..end],
            "皆様"
                | "お客様"
                | "先生"
                | "お父"
                | "お母"
                | "お兄"
                | "お姉"
                | "ご担当者"
                | "お客"
                | "サポート"
                | "スタッフ"
                | "ユーザー"
                | "オーナー"
        )
        && !text[..start].ends_with(['御', '々'])
}

fn valid_address(text: &str, start: usize, end: usize) -> bool {
    let value = &text[start..end];
    !value.is_empty() && value.parse::<Ipv4Addr>().is_err() && value.parse::<Ipv6Addr>().is_err()
}

pub(crate) fn label_boundary(ch: char) -> bool {
    ch.is_whitespace() || ",，、。(（[【「『“\"'".contains(ch)
}

fn ascii_word_start(text: &str, start: usize) -> bool {
    !text
        .as_bytes()
        .get(start.wrapping_sub(1))
        .is_some_and(|ch| ch.is_ascii_alphanumeric() || *ch == b'_')
}

fn valid_name(text: &str, _start: usize, end: usize) -> bool {
    !text[end..]
        .starts_with(|ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '\'' | '’' | '-'))
}

fn valid_honorific(text: &str, start: usize, end: usize) -> bool {
    let suffix = text[end..].trim_start();
    if suffix.starts_with("氏名") || suffix.starts_with("様式") {
        return false;
    }
    let preceding = text[..start].chars().next_back();
    let value = &text[start..end];
    !matches!(
        value,
        "皆々" | "担当者" | "関係者" | "利用者" | "保護者" | "患者" | "読者"
    ) && !preceding.is_some_and(|ch| matches!(ch, '\u{3400}'..='\u{9fff}' | '々'))
}

fn valid_email(text: &str, start: usize, end: usize) -> bool {
    let (local, domain) = match text[start..end].split_once('@') {
        Some(parts) => parts,
        None => return false,
    };
    let before = text.as_bytes().get(start.wrapping_sub(1)).copied();
    let after = &text.as_bytes()[end..];
    (!before.is_some_and(|ch| ch.is_ascii_alphanumeric() || b".!#$%'*+^_@{|}~-".contains(&ch))
        || local.starts_with(['|', '\'', '*', '_', '-'])
        || text[..start].ends_with("..."))
        && !after
            .first()
            .is_some_and(|ch| ch.is_ascii_alphanumeric() || *ch == b'@')
        && !(after.first() == Some(&b'.') && after.get(1).is_some_and(u8::is_ascii_alphanumeric))
        && !local.ends_with('.')
        && (!local.contains("..")
            || local
                .rsplit_once("...")
                .is_some_and(|(_, s)| !s.is_empty() && !s.contains("..")))
        && domain.len() <= 253
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

fn number_edges(text: &str, start: usize, end: usize) -> bool {
    let bytes = text.as_bytes();
    !bytes
        .get(start.wrapping_sub(1))
        .is_some_and(u8::is_ascii_digit)
        && !bytes.get(end).is_some_and(u8::is_ascii_digit)
}

fn separated_number_edges(text: &str, start: usize, end: usize) -> bool {
    let bytes = text.as_bytes();
    number_edges(text, start, end)
        && !(bytes.get(start.wrapping_sub(1)) == Some(&b'-')
            && bytes
                .get(start.wrapping_sub(2))
                .is_some_and(u8::is_ascii_digit))
        && !(bytes.get(end) == Some(&b'-') && bytes.get(end + 1).is_some_and(u8::is_ascii_digit))
}

fn valid_my_number(text: &str, start: usize, end: usize) -> bool {
    let value = &text[start..end];
    if text[..start].ends_with('+') || !separated_number_edges(text, start, end) {
        return false;
    }
    if value.contains(' ') {
        let previous_group = text[..start].strip_suffix(' ').is_some_and(|prefix| {
            prefix
                .as_bytes()
                .iter()
                .rev()
                .take_while(|digit| digit.is_ascii_digit())
                .take(4)
                .count()
                == 4
        });
        let next_group = text[end..].strip_prefix(' ').is_some_and(|suffix| {
            suffix
                .as_bytes()
                .iter()
                .take_while(|digit| digit.is_ascii_digit())
                .take(4)
                .count()
                == 4
        });
        return !previous_group && !next_group;
    }
    true
}

fn valid_date(text: &str, start: usize, end: usize) -> bool {
    if !number_edges(text, start, end) {
        return false;
    }
    let date = &text[start..end];
    let mut parts = date
        .split(|ch: char| !ch.is_ascii_digit())
        .filter(|part| !part.is_empty());
    let Some(first) = parts.next() else {
        return false;
    };
    let (year, month, day) = if first.len() == 8 {
        (&first[..4], &first[4..6], &first[6..])
    } else {
        let (Some(second), Some(third)) = (parts.next(), parts.next()) else {
            return false;
        };
        if first.len() == 4 {
            (first, second, third)
        } else {
            (third, first, second)
        }
    };
    let (Ok(year), Ok(month), Ok(day)) =
        (year.parse::<u16>(), month.parse::<u8>(), day.parse::<u8>())
    else {
        return false;
    };
    calendar_date(year, month, day) || (first.len() <= 2 && calendar_date(year, day, month))
}

fn calendar_date(year: u16, month: u8, day: u8) -> bool {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return false,
    };
    year > 0 && day > 0 && day <= days
}

fn valid_card(text: &str, start: usize, end: usize) -> bool {
    if !separated_number_edges(text, start, end) {
        return false;
    }
    let mut digits = text[start..end].bytes().rev().filter(u8::is_ascii_digit);
    let first = digits.next();
    let mut distinct = false;
    let mut sum = 0;
    for (index, digit) in first.into_iter().chain(digits).enumerate() {
        distinct |= Some(digit) != first;
        let digit = digit - b'0';
        let value = if index % 2 == 0 { digit } else { digit * 2 };
        sum += u16::from(if value > 9 { value - 9 } else { value });
    }
    distinct && sum % 10 == 0
}

fn valid_ip(text: &str, start: usize, end: usize) -> bool {
    let before = text.as_bytes().get(start.wrapping_sub(1)).copied();
    let tail = &text.as_bytes()[end..];
    let after = tail.first().copied();
    if before.is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
        || (before == Some(b':')
            && !text[start..end].contains('.')
            && text
                .as_bytes()
                .get(start.wrapping_sub(2))
                .is_some_and(|ch| ch.is_ascii_hexdigit() || *ch == b':'))
        || after.is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
        || (before == Some(b'.')
            && text
                .as_bytes()
                .get(start.wrapping_sub(2))
                .is_some_and(u8::is_ascii_digit))
        || (after == Some(b'.') && tail.get(1).is_some_and(u8::is_ascii_digit))
    {
        return false;
    }
    let value = &text[start..end];
    value.parse::<Ipv4Addr>().is_ok() || value.parse::<Ipv6Addr>().is_ok()
}

fn valid_international(text: &str, start: usize, end: usize) -> bool {
    let number = &text[start..end];
    let len = number.bytes().filter(u8::is_ascii_digit).count();
    separated_number_edges(text, start, end)
        && if number.starts_with("+1") {
            len == 11
        } else if number.starts_with("+81") {
            let trunk = usize::from(number.contains("(0)"));
            (11..=12).contains(&(len - trunk))
        } else {
            (8..=15).contains(&len)
        }
}

fn valid_domestic(text: &str, start: usize, end: usize) -> bool {
    let number = &text[start..end];
    let mut digits = number.bytes().filter(u8::is_ascii_digit);
    let mut prefix = [0; 4];
    for (slot, digit) in prefix.iter_mut().zip(digits.by_ref()) {
        *slot = digit;
    }
    let expected = if &prefix[..3] == b"050" || matches!(&prefix[..3], b"070" | b"080" | b"090") {
        11
    } else {
        10
    };
    text.as_bytes().get(start.wrapping_sub(1)) != Some(&b'+')
        && separated_number_edges(text, start, end)
        && digits.count() + prefix.len() == expected
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_mode_redacts_additional_values_and_rechecks_cleanly() -> Result<()> {
        let mut masker = Masker::new(&[], &[])?.with_strict(true);
        let long_url = format!(
            "https://sample@example.test/{}/[ID]?user=sample@example.test&ref=12345#more",
            "segment/".repeat(96)
        );
        let source = format!(
            concat!(
                "リンク（{}）を参照。\n",
                "ＷＷＷ．ｅｘａｍｐｌｅ．ｔｅｓｔ／予約／ＡＢ１２３４５？ｕ＝９８７６５。\n",
                "予約番号：ＡＢ－１２３; Confirmation code: QR_01; Tracking # ZX-42; 会員IDはMEM-7; Booking No. VX4\n",
                "参照 １２３４５、SNS：＠sample_user\n",
                "+44 (0)20‑7946 0958; １２３−４５６−７８９０\n",
                "サンプル・ミホ様、見本 次郎殿、Prof. A. Example"
            ),
            long_url
        );
        let expected = concat!(
            "リンク（[URL]）を参照。\n[URL]。\n",
            "予約番号：[ID]; Confirmation code: [ID]; Tracking # [ID]; 会員IDは[ID]; Booking No. [ID]\n",
            "参照 [NUMBER]、SNS：[HANDLE]\n[PHONE]; [NUMBER]\n",
            "[NAME]様、[NAME]殿、Prof. [NAME]"
        );
        assert_eq!(masker.mask(&source)?, expected);
        let counts = masker.counts.clone();
        assert!(masker.spans(expected)?.is_empty());
        assert_eq!(masker.mask(expected)?, expected);
        assert_eq!(masker.counts, counts);
        assert_eq!(masker.field_kind("reservation_id"), Some(ID));
        Ok(())
    }

    #[test]
    fn strict_mode_preserves_existing_kinds_and_surrounding_text() -> Result<()> {
        let mut masker = Masker::new(&[], &[])?.with_strict(true);
        assert_eq!(
            masker.mask(concat!(
                "090-1234-5678; 4111 1111 1111 1111; 123-4567; 1234-5678-9012\n",
                "alice@www.example.test; (https://[2001:db8::1]:8443/a(b)?ref=7)."
            ))?,
            concat!(
                "[PHONE]; [CARD]; [POSTAL_CODE]; [MY_NUMBER]\n",
                "[EMAIL]; ([URL])."
            )
        );
        let ordinary = "Version 1.2.3; 2026-12-30; 24 items; 皆さん、スタッフさん。 Booking number unavailable";
        assert_eq!(masker.mask(ordinary)?, ordinary);
        Ok(())
    }

    #[test]
    fn strict_handles_bare_links_reference_tokens_and_short_codes() -> Result<()> {
        let mut masker = Masker::new(&[], &[])?.with_strict(true);
        let value = masker
            .mask("example.org/guest?ref=ABC123XZ / AB93C8D4 / 暗証番号：4321 / PIN: 9876")?;
        assert_eq!(value, "[URL] / [ID] / 暗証番号：[ID] / PIN: [ID]");
        assert_eq!(value, masker.mask(&value)?);
        Ok(())
    }

    #[test]
    fn labelled_names_and_explicit_fields_cover_complete_values() -> Result<()> {
        let mut m = Masker::new(&[], &["member_ref".into()])?;
        for name in [
            "Alice de Example",
            "Maël D’Exémple",
            "María del Río",
            "Jose\u{301} Silva",
        ] {
            assert_eq!(m.mask(&format!("Name: {name}"))?, "Name: [NAME]");
        }
        for sep in [": ", "：", "\n", "  ", ":\n\n"] {
            let masked = m.mask(&format!("member_ref{sep}AX7"))?;
            assert_eq!(masked, format!("member_ref{sep}[CUSTOM]"));
            assert_eq!(m.mask(&masked)?, masked);
        }
        Ok(())
    }

    #[test]
    fn common_document_punctuation_labels_and_unicode_hyphens() -> Result<()> {
        let mut m = Masker::new(&[], &["member_ref".into()])?;
        for email in [
            "_demo@example.org_",
            "demo@example.org-2024",
            "Contact...demo@example.org",
        ] {
            let result = m.mask(email)?;
            assert!(result.contains("[EMAIL]") && !result.contains("demo"));
        }
        for dob in [
            "平成2年1月1日",
            "昭和６３年１月２日",
            "令和元年5月1日",
            "July 2, 1990",
            "2 July 1990",
        ] {
            assert_eq!(m.mask(&format!("生年月日：{dob}"))?, "生年月日：[DOB]");
        }
        assert_eq!(
            m.mask("Name: John Q. Public; Name: Smith, John; Name: Alice Smith ref123")?,
            "Name: [NAME]; Name: [NAME]; Name: [NAME] ref123"
        );
        assert_eq!(
            m.mask("Public; member_ref: AX7 | other")?,
            "Public; member_ref: [CUSTOM] | other"
        );
        for dash in ['‐', '‑', '‒', '–', '−', '－'] {
            assert_eq!(
                m.mask(&format!(
                    "公 ０９０{dash}１２３４{dash}５６７８ 〒123{dash}4567"
                ))?,
                "公 [PHONE] [POSTAL_CODE]"
            );
        }
        Ok(())
    }

    #[test]
    fn repeated_fields_and_ordinary_document_separators() -> Result<()> {
        for strict in [false, true] {
            let mut m =
                Masker::new(&[], &["member_ref".into(), "会員番号".into()])?.with_strict(strict);
            for sep in ["|", "_", "'", "*"] {
                assert_eq!(
                    m.mask(&format!("a@example.org{sep}b@example.com"))?,
                    format!("[EMAIL]{sep}[EMAIL]")
                );
            }
            assert_eq!(
                m.mask("First name: John Last name: Public")?,
                "First name: [NAME] Last name: [NAME]"
            );
            assert_eq!(m.mask("Dr. John Q. Public")?, "Dr. [NAME]");
            assert_eq!(
                m.mask("氏名：見本  太郎\n氏名：ｽｽﾞｷ ｲﾁﾛｳ")?,
                "氏名：[NAME]\n氏名：[NAME]"
            );
            assert_eq!(
                m.mask("status=ok member_ref=A17")?,
                "status=ok member_ref=[CUSTOM]"
            );
            assert_eq!(
                m.mask("日付：12/30 会員番号：A17")?,
                "日付：12/30 会員番号：[CUSTOM]"
            );
        }
        Ok(())
    }

    #[test]
    fn labels_before_punctuation_and_following_lines() -> Result<()> {
        let mut m = Masker::new(&[], &["member_ref".into()])?;
        assert_eq!(
            m.mask("Name: Alice Smith: confirmed")?,
            "Name: [NAME]: confirmed"
        );
        assert_eq!(m.mask("Name: Smith,John")?, "Name: [NAME]");
        for raw in [
            "member_ref::\nAX7",
            "member_ref:;\nAX7",
            "member_ref:|\nAX7",
            "Status: OK; member_ref AX7",
            "OK|member_ref BZ9",
            "member_ref=AX7 member_ref=\nBZ9",
            "member_ref = : \nAX7",
        ] {
            let masked = m.mask(raw)?;
            assert!(!masked.contains("AX7") && !masked.contains("BZ9"));
        }
        Ok(())
    }

    #[test]
    fn distinguishes_values_from_nearby_labels() -> Result<()> {
        for strict in [false, true] {
            let mut m =
                Masker::new(&[], &["member_ref".into(), "会員番号".into()])?.with_strict(strict);
            assert_eq!(
                m.mask("member_ref: AX7; Status: OK")?,
                "member_ref: [CUSTOM]; Status: OK"
            );
            assert_eq!(m.mask("member_ref: AX|B7")?, "member_ref: [CUSTOM]");
            for raw in [
                "日付：12/30、会員番号：A17",
                "見本様（会員番号：A17）",
                "status=ok,member_ref=A17",
            ] {
                assert!(!m.mask(raw)?.contains("A17"), "{raw}");
            }
            assert_eq!(
                m.mask("name=Alice username=alice01")?
                    .split_whitespace()
                    .next(),
                Some("name=[NAME]")
            );
            assert_eq!(
                m.mask("First name: John Surname: Public")?,
                "First name: [NAME] Surname: [NAME]"
            );
            assert_eq!(
                m.mask("Name: Alice Smith, Nickname: Al")?,
                "Name: [NAME], Nickname: [NAME]"
            );
            for raw in [
                "見本商事株式会社 山田様",
                "見本商事株式会社 山田 様",
                "東京営業部 山田様",
            ] {
                assert!(!m.mask(raw)?.contains("山田"));
            }
            assert_eq!(
                m.mask("番号 氏名 住所\n別紙 様式")?,
                "番号 氏名 住所\n別紙 様式"
            );
        }
        Ok(())
    }

    #[test]
    fn additional_contact_spellings() -> Result<()> {
        let mut m = Masker::new(&[], &[])?;
        assert_eq!(m.mask("連絡先...demo@example.org")?, "連絡先...[EMAIL]");
        assert!(!m.mask("a@example.org-b@example.com")?.contains('@'));
        assert_eq!(m.mask("090ー1234ー5678 03(1234)5678")?, "[PHONE] [PHONE]");
        assert!(!m.mask("Name: Prof. Alice Example")?.contains("Alice"));
        assert_eq!(m.mask("contact_name: Alice")?, "contact_name: [NAME]");
        for raw in ["平成 2 年 1 月 1 日", "S55.1.2", "July 2nd, 1990"] {
            assert_eq!(m.mask(&format!("生年月日：{raw}"))?, "生年月日：[DOB]");
        }
        Ok(())
    }

    #[test]
    fn candidate_after_date_and_honorific_spacing() -> Result<()> {
        let mut m = Masker::new(&[], &["member_ref".into()])?;
        for prefix in ["2026-01-05", "10:02:07", "サンプルビル101"] {
            assert_eq!(
                m.mask(&format!("{prefix} 090-1234-5678"))?,
                format!("{prefix} [PHONE]")
            );
        }
        assert_eq!(m.mask("0001 4111-1111-1111-1111")?, "0001 [CARD]");
        assert_eq!(m.mask("0001 1234-5678-9012")?, "0001 [MY_NUMBER]");
        assert_eq!(m.mask("12:192.0.2.1")?, "12:[IP]");
        assert_eq!(m.mask("見本 太郎 様\n見本　様")?, "[NAME] 様\n[NAME]　様");
        assert_eq!(m.mask("氏名：見本 太郎（ミホン タロウ）")?, "氏名：[NAME]");
        assert_eq!(m.mask("member_ref: AX|B7")?, "member_ref: [CUSTOM]");
        Ok(())
    }

    #[test]
    fn strict_urls_do_not_split_other_identifiers() -> Result<()> {
        let mut m = Masker::new(&["start https://example.org/ end".into()], &[])?.with_strict(true);
        let masked = m.mask("demo+www.shop@example.test start https://example.org/ end")?;
        assert_eq!(masked, "[EMAIL] [URL]");
        assert_eq!(m.mask(&masked)?, masked);
        Ok(())
    }

    #[test]
    fn strict_rules_are_opt_in() -> Result<()> {
        let mut masker = Masker::new(&["URL".into()], &[])?.with_strict(false);
        let extras =
            "https://example.test/12345; Booking number: AB-42; @sample; 12345; サンプル様";
        assert_eq!(masker.mask(extras)?, extras);
        assert_eq!(masker.mask("[URL]")?, "[[CUSTOM]]");
        assert_eq!(masker.field_kind("reservation_id"), None);
        Ok(())
    }

    #[test]
    fn masks_japanese_text_preserving_width_and_surrounding_text() -> Result<()> {
        let mut masker = Masker::new(&[], &[])?;
        let source = concat!(
            "連絡先はａｌｉｃｅ＠ｅｘａｍｐｌｅ．ｔｅｓｔです。\n",
            "氏名：山田　太郎\n",
            "住所：架空県見本市１丁目２−３\n",
            "生年月日：２０００年２月２９日\n",
            "〒１２３－４５６７、電話は０９０－１２３４－５６７８です。山田さん"
        );
        let expected = concat!(
            "連絡先は[EMAIL]です。\n氏名：[NAME]\n住所：[ADDRESS]\n",
            "生年月日：[DOB]\n[POSTAL_CODE]、電話は[PHONE]です。[NAME]さん"
        );
        assert_eq!(masker.mask(source)?, expected);
        assert_eq!(masker.counts[NAME], 2);
        let counts = masker.counts.clone();
        assert_eq!(masker.mask(expected)?, expected);
        assert_eq!(masker.counts, counts);
        Ok(())
    }

    #[test]
    fn masks_english_labels_numbers_and_documentation_addresses() -> Result<()> {
        let mut masker = Masker::new(&[], &[])?;
        let source = concat!(
            "Full name: Alice Example\n",
            "Date of birth: 1995-01-02\n",
            "Home address: 42 Example St, Sampletown\n",
            "Dr. Alice Example; 123456789012; 4111 1111 1111 1111\n",
            "192.0.2.1, 2001:db8::1, ::1, ::ffff:192.0.2.2; 2001:db8::\n",
            "[2001:db8::2]:443"
        );
        let expected = concat!(
            "Full name: [NAME]\nDate of birth: [DOB]\nHome address: [ADDRESS]\n",
            "Dr. [NAME]; [MY_NUMBER]; [CARD]\n[IP], [IP], [IP], [IP]; [IP]\n[[IP]]:443"
        );
        assert_eq!(masker.mask(source)?, expected);
        assert_eq!(masker.counts[IP], 6);
        Ok(())
    }

    #[test]
    fn recognizes_label_variants_and_preserves_value_boundaries() -> Result<()> {
        let mut masker = Masker::new(&[], &[])?;
        assert_eq!(
            masker.mask(concat!(
                "郵便番号：１２３４５６７; ZIP code: 12345-6789; ",
                "マイナンバー 1234-5678-9012; IP address: 192.0.2.1\n",
                "Dr. Alice McExample; DOB: 29/02/2000; IP:2001:db8::1\n",
                "住所は架空県見本市   。"
            ))?,
            concat!(
                "郵便番号：[POSTAL_CODE]; ZIP code: [POSTAL_CODE]; ",
                "マイナンバー [MY_NUMBER]; IP address: [IP]\n",
                "Dr. [NAME]; DOB: [DOB]; IP:[IP]\n",
                "住所は[ADDRESS]   。"
            )
        );
        let invalid = "4111 1111 1111 1112; DOB: 29/02/2001";
        assert_eq!(masker.mask(invalid)?, invalid);
        Ok(())
    }

    #[test]
    fn masks_domestic_and_international_phone_formats() -> Result<()> {
        let mut masker = Masker::new(&[], &[])?;
        for source in [
            "09012345678",
            "050-1234-5678",
            "0312345678",
            "(03) 1234-5678",
            "042-123-4567",
            "0120-123-456",
            "0800-123-4567",
            "+819012345678",
            "+81-90-1234-5678",
            "+81 (0)3 1234 5678",
            "+1 (202) 555-0100",
            "+12025550100",
            "+44 20 7946 0958",
        ] {
            assert_eq!(masker.mask(source)?, "[PHONE]", "fixture: {source}");
        }
        Ok(())
    }

    #[test]
    fn merges_overlaps_and_protects_existing_replacements() -> Result<()> {
        let mut masker = Masker::new(
            &[
                "abc".into(),
                "bcd".into(),
                "example".into(),
                "EMAIL".into(),
                "a+b".into(),
            ],
            &[],
        )?;
        assert_eq!(
            masker.mask("[EMAIL] abcd; alice@example.test; ａ＋ｂ; aaab")?,
            "[EMAIL] [CUSTOM]; [EMAIL]; [CUSTOM]; aaab"
        );
        assert_eq!(masker.counts[CUSTOM], 2);
        assert_eq!(masker.counts[EMAIL], 1);
        assert_eq!(
            masker.mask("abc, abc, abc")?,
            "[CUSTOM], [CUSTOM], [CUSTOM]"
        );
        assert_eq!(masker.counts[CUSTOM], 5);
        Ok(())
    }

    #[test]
    fn normalizes_field_names_and_honors_custom_selection() -> Result<()> {
        let mut masker = Masker::new(&[], &["Member Ref".into(), "full_name".into()])?;
        for (key, kind) in [
            ("ＦｕｌｌＮａｍｅ", CUSTOM),
            ("memberRef", CUSTOM),
            ("last_name", NAME),
            ("billingAddress", ADDRESS),
            ("date_of_birth", DOB),
            ("生 年 月 日", DOB),
            ("電話番号", PHONE),
            ("postal_code", POSTAL_CODE),
            ("creditCardNumber", CARD),
            ("個人番号", MY_NUMBER),
            ("E-mail Address", EMAIL),
            ("IPアドレス", IP),
        ] {
            assert_eq!(masker.field_kind(key), Some(kind));
        }
        assert_eq!(masker.field_kind("username"), None);
        assert_eq!(masker.replace(NAME), "[NAME]");
        assert_eq!(masker.counts[NAME], 1);
        Ok(())
    }

    #[test]
    fn preserves_non_matches_and_empty_text() -> Result<()> {
        let mut masker = Masker::new(&[], &[])?;
        let source = concat!(
            "品物ＡＢＣ／通常文。ここは空。\n",
            "V1.2.3.4 256.1.2.3 1.2.3.4.5 12:30:45\n",
            "not..valid@example.test; support@example; 4111111111111112\n",
            "1234567890123 12345-1234 123-45678; 0901234567\n",
            "username: anonymous; 生年月日: 2001-02-29; 皆さん、こんにちは。"
        );
        assert_eq!(masker.mask(source)?, source);
        assert_eq!(masker.mask("")?, "");
        assert!(masker.counts.is_empty());
        Ok(())
    }

    #[test]
    fn bounds_text_dictionary_and_match_counts_without_partial_updates() -> Result<()> {
        let mut masker = Masker::new(&["xy".into()], &[])?;
        let mut long = "a".repeat(MAX_TEXT - 3);
        long.push_str(" xy");
        let masked = masker.mask(&long)?;
        assert_eq!(masked.len(), MAX_TEXT + 6);
        assert!(masked.ends_with(" [CUSTOM]"));
        assert!(masker.mask(&"a".repeat(MAX_TEXT + 1)).is_err());
        assert!(masker.mask(&"xy ".repeat(MAX_MATCHES + 1)).is_err());
        assert_eq!(masker.counts[CUSTOM], 1);
        assert!(Masker::new(&["".into()], &[]).is_err());
        assert!(Masker::new(&[" ".into()], &[]).is_err());
        assert!(Masker::new(&["x".repeat(MAX_ENTRY_BYTES + 1)], &[]).is_err());
        assert!(Masker::new(&vec!["x".into(); MAX_DICTIONARY_ENTRIES + 1], &[]).is_err());
        assert!(Masker::new(
            &vec!["x".repeat(MAX_ENTRY_BYTES); MAX_DICTIONARY_BYTES / MAX_ENTRY_BYTES + 1],
            &[]
        )
        .is_err());
        Ok(())
    }
}
