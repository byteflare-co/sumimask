//! Opt-in candidate rules. The vocabulary is deliberately narrower than the
//! legal concepts. No raw match, word, file path or position goes in review.
use crate::{MaskError, Options, Result};
use regex::Regex;
use std::{borrow::Cow, cell::Cell, str::FromStr, sync::OnceLock};
use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum Policy {
    /// Broader masking and a content-free set of cues for manual review.
    /// Does not establish compliance, identifiability or anonymity.
    #[serde(rename = "jp-appi")]
    JpAppi,
}

impl Policy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::JpAppi => "jp-appi",
        }
    }
}

impl FromStr for Policy {
    type Err = MaskError;
    fn from_str(raw: &str) -> Result<Self> {
        match raw {
            "jp-appi" => Ok(Self::JpAppi),
            _ => Err(MaskError("unknown policy; use jp-appi")),
        }
    }
}

impl Options {
    pub(crate) fn ocr_languages(&self) -> Cow<'_, str> {
        if self.policy.is_some() && !self.lang.split('+').any(|s| s == "jpn") {
            Cow::Owned(format!("jpn+{}", self.lang))
        } else {
            Cow::Borrowed(&self.lang)
        }
    }
}

pub(crate) const WARNING: &str = "jp-appi is a screening aid. Review the output and possible combinations with other records. No result establishes legal compliance or anonymity.";
pub(crate) const IDENTIFIER: &str = "JP_IDENTIFIER";
pub(crate) const SENSITIVE: &str = "JP_SENSITIVE";
pub(crate) type Pending = Option<&'static str>;

// Aliases describe labels used in practice, not a determination that a given
// number meets the requirements for a personal identification code.
const IDS: &[&str] = &[
    "旅券番号",
    "日本国旅券番号",
    "外国旅券番号",
    "旅券の番号",
    "パスポート番号",
    "passportnumber",
    "passportno",
    "passport",
    "運転免許証番号",
    "運転免許番号",
    "免許証番号",
    "免許情報記録番号",
    "免許情報記録の番号",
    "driverslicensenumber",
    "driverlicensenumber",
    "driverslicense",
    "個人番号",
    "マイナンバー",
    "mynumber",
    "individualnumber",
    "住民票コード",
    "residentrecordcode",
    "基礎年金番号",
    "年金番号",
    "basicpensionnumber",
    "pensionnumber",
    "在留カード番号",
    "在留カードの番号",
    "residencecardnumber",
    "特別永住者証明書番号",
    "特別永住者証明書の番号",
    "被保険者記号番号",
    "被保険者等記号番号",
    "被保険者番号",
    "被保険者記号",
    "被保険者等番号",
    "保険者番号",
    "健康保険証番号",
    "健康保険被保険者番号",
    "健康保険被保険者記号番号",
    "保険証番号",
    "健康保険被保険者等記号番号",
    "健康保険被保険者記号",
    "健康保険被保険者等記号",
    "被保険者等記号",
    "被保険者証記号番号",
    "被保険者証番号",
    "医療保険の被保険者番号",
    "介護保険被保険者番号",
    "後期高齢者医療被保険者証番号",
    "加入者等記号",
    "組合員等記号",
    "後期高齢者医療被保険者番号",
    "国民健康保険被保険者記号番号",
    "国民健康保険被保険者番号",
    "雇用保険被保険者番号",
    "雇用保険被保険者証番号",
    "船員保険被保険者番号",
    "healthinsurancenumber",
    "employmentinsurancenumber",
    "加入者等記号番号",
    "組合員等記号番号",
    "組合員記号番号",
    "組合員番号",
    "加入者番号",
];
const BIO_FIELDS: &[&str] = &[
    "指紋テンプレート",
    "顔認証テンプレート",
    "顔特徴量",
    "顔認証データ",
    "虹彩コード",
    "静脈認証データ",
    "指紋データ",
    "声紋データ",
    "歩容認証データ",
    "dna型",
    "指紋特徴量",
    "掌紋データ",
    "生体認証データ",
    "fingerprinttemplate",
    "facialtemplate",
    "biometrictemplate",
    "faceembedding",
    "iriscode",
];
const CARE_FIELDS: &[&str] = &[
    "人種",
    "民族的出身",
    "信条",
    "信仰",
    "宗教",
    "社会的身分",
    "病歴",
    "既往歴",
    "現病歴",
    "持病",
    "病名",
    "傷病名",
    "診断名",
    "診断結果",
    "医療情報",
    "受診結果",
    "診断書",
    "診療情報",
    "診療内容",
    "受診歴",
    "治療歴",
    "健康診断結果",
    "健診結果",
    "健康診断の結果",
    "検査結果",
    "服薬歴",
    "服薬情報",
    "処方薬",
    "処方内容",
    "調剤情報",
    "障害",
    "障がい",
    "障害名",
    "障害の有無",
    "障害等級",
    "障害種別",
    "障害者手帳番号",
    "犯罪の経歴",
    "犯罪歴",
    "前科",
    "前歴",
    "犯罪被害",
    "犯罪被害歴",
    "被害歴",
    "刑事手続",
    "逮捕歴",
    "少年保護事件",
    "少年審判",
    "保護処分歴",
    "アレルギー",
    "アレルギー情報",
    "健康状態",
    "medicalhistory",
    "diagnosis",
    "healthcheckresults",
    "medication",
    "allergies",
    "disability",
    "criminalrecord",
    "criminalhistory",
    "religion",
    "creed",
    "race",
    "socialstatus",
];
// A cue can survive a second pass (e.g. the heading 病歴). Keep it separate
// from the number of values actually replaced.
const CARE_CUES: &[&str] = &[
    "通院",
    "入院",
    "退院",
    "治療中",
    "受診",
    "診療",
    "投薬",
    "処方",
    "調剤",
    "服薬",
    "診断され",
    "健康診断",
    "健康診査",
    "診察",
    "犯罪により害を被",
    "刑事事件",
    "刑事訴訟",
    "保護観察",
    "障害者",
    "身体障害",
    "精神障害",
    "知的障害",
    "発達障害",
    "逮捕され",
    "逮捕された",
    "起訴され",
    "勾留",
    "犯罪の被害",
    "犯罪の被害者",
    "被疑者",
    "被告人",
    "少年事件",
    "保護処分",
    "糖尿病",
    "高血圧",
    "うつ病",
    "ぜんそく",
    "喘息",
    "がん治療",
    "hospitalized",
    "diagnosedwith",
    "undergoingtreatment",
];
const BIO_CUES: &[&str] = &[
    "顔認証",
    "生体認証",
    "虹彩",
    "指紋",
    "掌紋",
    "声紋",
    "静脈認証",
    "歩容認証",
    "dna鑑定",
    "dna配列",
    "顔の特徴量",
    "顔特徴量",
    "biometric",
    "facerecognition",
    "facialrecognition",
    "fingerprint",
    "voiceprint",
];
const LINK_CUES: &[&str] = &[
    "宿泊日",
    "宿泊期間",
    "チェックイン",
    "チェックアウト",
    "予約日",
    "到着日",
    "出発日",
    "予約番号",
    "宿泊人数",
    "部屋番号",
    "客室番号",
    "号室",
    "部屋タイプ",
    "客室タイプ",
    "勤務先",
    "学校名",
    "所属部署",
    "役職",
    "社員番号",
    "従業員番号",
    "会員番号",
    "顧客番号",
    "顧客id",
    "患者番号",
    "患者id",
    "学籍番号",
    "診察券番号",
    "生年月日",
    "郵便番号",
    "位置情報",
    "緯度",
    "経度",
    "乗車日時",
    "来院日",
    "入社日",
    "利用日時",
    "checkin",
    "checkout",
    "roomnumber",
    "roomtype",
    "staydate",
    "guestcount",
    "reservationid",
    "bookingid",
    "bookingnumber",
    "dateofbirth",
    "postalcode",
    "employer",
    "employeeid",
    "customerid",
    "patientid",
    "studentid",
];

const INVALID: MaskError = MaskError("cannot initialize jp-appi rules");

pub(crate) struct Rules {
    labels: Regex,
    next_field: Regex,
    cues: [Regex; 3],
    leading_field: Regex,
}

fn after_label(tail: &str) -> &str {
    tail.strip_prefix([']', '】', ')']).unwrap_or(tail)
}

fn canonical_label(label: &str) -> String {
    label
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn label_pattern(s: &str) -> String {
    s.chars()
        .map(|c| regex::escape(&c.to_string()))
        .collect::<Vec<_>>()
        .join(r"[ \t_・-]*")
}

// Only match whole Latin words: "trace" isn't "race", "checking" isn't
// "check-in". Japanese compounds do not require spaces between words.
fn cue_pattern<'a>(patterns: impl Iterator<Item = &'a &'static str>) -> Result<Regex> {
    let parts = patterns
        .map(|word| {
            let pattern = label_pattern(word);
            if word.is_ascii() {
                format!(r"(?-u:\b){pattern}(?-u:\b)")
            } else {
                pattern
            }
        })
        .collect::<Vec<_>>()
        .join("|");
    Regex::new(&format!("(?i:{parts})")).map_err(|_| INVALID)
}

fn make_rules() -> Result<Rules> {
    // Preserve the original coordinates while allowing OCR to split a label
    // into several words. A line break always separates records here.
    let mut names: Vec<_> = IDS.iter().chain(BIO_FIELDS).chain(CARE_FIELDS).collect();
    names.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let alternatives = names
        .into_iter()
        .map(|s| {
            let name = label_pattern(s);
            if *s == "passportno" || (!s.is_ascii() && IDS.contains(s)) {
                format!(r"{name}\.?")
            } else {
                name
            }
        })
        .collect::<Vec<_>>()
        .join("|");
    let labels = Regex::new(&format!(r"(?i:{alternatives})")).map_err(|_| INVALID)?;
    let next_field = Regex::new(
        r"(?:[ \t]*[;；|｜、,，。]|[ \t]+)(?:[ \t]*[a-zA-Z_][a-zA-Z0-9_-]{0,40}|[ \t]*[\p{Han}\p{Hiragana}\p{Katakana}ー・]{1,24})[ \t]*[:=]|[ \t]+[|｜][ \t]+"
    ).map_err(|_| INVALID)?;
    let leading_field = Regex::new(
        r"^[ \t]*(?:[a-zA-Z_][a-zA-Z0-9_-]{0,40}|[\p{Han}\p{Hiragana}\p{Katakana}ー・]{1,24})[ \t]*[:=]"
    ).map_err(|_| INVALID)?;
    Ok(Rules {
        labels,
        next_field,
        leading_field,
        cues: [
            cue_pattern(BIO_FIELDS.iter().chain(BIO_CUES))?,
            cue_pattern(LINK_CUES.iter())?,
            cue_pattern(CARE_FIELDS.iter().chain(CARE_CUES))?,
        ],
    })
}

pub(crate) fn field(key: &str) -> Pending {
    if IDS.contains(&key) || BIO_FIELDS.contains(&key) {
        Some(IDENTIFIER)
    } else if CARE_FIELDS.contains(&key) {
        Some(SENSITIVE)
    } else {
        None
    }
}

pub(crate) struct Appi {
    rules: &'static Rules,
    seen: Cell<u8>,
}

impl Appi {
    pub(crate) fn new() -> Result<Self> {
        static RULES: OnceLock<Result<Rules>> = OnceLock::new();
        Ok(Self {
            rules: RULES
                .get_or_init(make_rules)
                .as_ref()
                .map_err(Clone::clone)?,
            seen: Cell::new(0),
        })
    }

    // Use the same canonical key as structured value masking. Separators
    // such as dots in medical.history disappear when matching a field.
    pub(crate) fn observe_field(&self, key: &str) {
        self.observe(key);
    }

    pub(crate) fn observe(&self, raw: &str) {
        if raw.is_empty() || self.seen.get() == 7 {
            return;
        }
        let key: Cow<'_, str> = if raw.is_ascii() {
            Cow::Borrowed(raw)
        } else {
            Cow::Owned(raw.nfkc().collect())
        };
        for (i, cues) in self.rules.cues.iter().enumerate() {
            if self.seen.get() & (1 << i) == 0 && cues.is_match(&key) {
                self.seen.set(self.seen.get() | (1 << i));
            }
        }
    }

    /// An explicit custom field can contain a value such as "ABC:123".
    /// Only a known heading should end that field without masking its value.
    pub(crate) fn known_heading(&self, line: &str) -> bool {
        let line = line
            .trim_start()
            .trim_start_matches(['[', '【', '('])
            .trim_start();
        if let Some((key, _)) = line.split_once([':', '=']) {
            if key.len() <= 256 && LINK_CUES.contains(&canonical_label(key).as_str()) {
                return true;
            }
        }
        self.rules.labels.find(line).is_some_and(|label| {
            let tail = after_label(&line[label.end()..]).trim_start();
            label.start() == 0
                && (tail.starts_with([':', '='])
                    || (tail.is_empty() && IDS.contains(&canonical_label(label.as_str()).as_str())))
        })
    }

    fn begins_field(&self, line: &str) -> bool {
        self.rules.leading_field.is_match(line) || self.known_heading(line)
    }

    pub(crate) fn trailing_label(&self, text: &str, pending: Pending) -> Pending {
        // Reuse the same field boundaries as detection. The no-op callback
        // cannot return an error or affect the replacement counts.
        self.scan(text, pending, |_, _, _| Ok(())).ok().flatten()
    }

    pub(crate) fn review(&self) -> Vec<&'static str> {
        ["BIOMETRIC", "LINKAGE", "SPECIAL_CARE"]
            .into_iter()
            .enumerate()
            .filter_map(|(i, name)| (self.seen.get() & (1 << i) != 0).then_some(name))
            .collect()
    }

    /// Call on width-folded text. The callback receives UTF-8 byte ranges,
    /// including values whose label was at the end of the previous page.
    pub(crate) fn scan(
        &self,
        text: &str,
        mut pending: Pending,
        mut emit: impl FnMut(usize, usize, &'static str) -> Result<()>,
    ) -> Result<Pending> {
        self.observe(text);
        let mut base = 0;
        for row in text.split_inclusive('\n') {
            let line = row.trim_end();
            if !line.is_empty() {
                let mut active = pending
                    .take()
                    .filter(|_| !self.begins_field(line))
                    .map(|kind| (0, kind));
                // Walk column boundaries once. A heading in a new column
                // starts a field even if OCR dropped the colon.
                let mut boundaries = self.rules.next_field.find_iter(line).peekable();
                for label in self.rules.labels.find_iter(line) {
                    let prefix = &line[..label.start()];
                    if label
                        .as_str()
                        .starts_with(|c: char| c.is_ascii_alphabetic())
                        && prefix.ends_with(|c: char| c.is_ascii_alphanumeric())
                    {
                        continue;
                    }
                    let tail = after_label(&line[label.end()..]);
                    let japanese_value = !label.as_str().is_ascii() && tail.starts_with('は');
                    if !japanese_value
                        && !tail.is_empty()
                        && !tail.starts_with([':', '=', ' ', '\t'])
                    {
                        continue;
                    }
                    let key = canonical_label(label.as_str());
                    let Some(kind) = field(&key) else { continue };
                    let tail = if japanese_value {
                        &tail['は'.len_utf8()..]
                    } else {
                        tail
                    };
                    let value = tail.trim_start_matches([' ', '\t', '=', ':']);
                    if let Some((start, old_kind)) = active {
                        // A value can contain or end in another label, e.g.
                        // 病歴：精神障害. Only an explicit second field can
                        // end the first one. Otherwise mask the whole value.
                        while boundaries.peek().is_some_and(|b| b.start() < start) {
                            boundaries.next();
                        }
                        let before = &line[start..label.start()];
                        let separated = tail.trim_start().starts_with([':', '='])
                            || before.trim_end().ends_with(['|', '｜'])
                            // A bare identifier heading can introduce the next
                            // line. A bare care term can be part of a list.
                            || ((kind == IDENTIFIER || !value.is_empty())
                                && before.trim_end().ends_with([';', '；']))
                            || boundaries.peek().is_some_and(|b| b.start() < label.start());
                        if !separated || before.trim().is_empty() {
                            continue;
                        }
                        self.value(
                            &line[start..label.start()],
                            base + start,
                            old_kind,
                            &mut emit,
                        )?;
                    }
                    if value.is_empty() {
                        pending = Some(kind);
                        active = None;
                        break;
                    }
                    active = Some((line.len() - value.len(), kind));
                }
                if let Some((start, kind)) = active {
                    self.value(&line[start..], base + start, kind, &mut emit)?;
                }
            }
            base += row.len();
        }
        Ok(pending)
    }

    fn value(
        &self,
        raw: &str,
        base: usize,
        kind: &'static str,
        emit: &mut impl FnMut(usize, usize, &'static str) -> Result<()>,
    ) -> Result<()> {
        let end = self
            .rules
            .next_field
            .find(raw)
            .map_or(raw.len(), |s| s.start());
        let raw = &raw[..end];
        let value = raw.trim_start();
        let start = base + raw.len() - value.len();
        let value = value.trim_end_matches([' ', '\t', ',', '，', '、', ';', '；', '|', '｜']);
        if !value.is_empty()
            && !matches!(
                (kind, value),
                (IDENTIFIER, "[JP_IDENTIFIER]") | (SENSITIVE, "[JP_SENSITIVE]")
            )
        {
            emit(start, start + value.len(), kind)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mask_bytes;

    #[test]
    fn every_declared_field_and_review_term_survives_normalization() -> Result<()> {
        let options = Options {
            policy: Some(Policy::JpAppi),
            ..Default::default()
        };
        for (fields, kind, code) in [
            (IDS, IDENTIFIER, None),
            (BIO_FIELDS, IDENTIFIER, Some("BIOMETRIC")),
            (CARE_FIELDS, SENSITIVE, Some("SPECIAL_CARE")),
        ] {
            for key in fields {
                for (fmt, input) in [
                    ("txt", format!("{key}：AX7")),
                    ("txt", format!("{key}：\nAX7")),
                    ("csv", format!("{key}\nAX7\n")),
                    ("json", serde_json::json!({*key: "AX7"}).to_string()),
                ] {
                    let result = mask_bytes(input.as_bytes(), fmt, &options)?;
                    assert!(!result.text.contains("AX7"), "{key} in {fmt}");
                    assert_eq!(result.counts.get(kind), Some(&1), "{key} in {fmt}");
                    if let Some(code) = code {
                        assert!(result.review.unwrap().contains(&code), "{key} in {fmt}");
                    }
                }
            }
        }
        for (cues, code) in [
            (BIO_CUES, "BIOMETRIC"),
            (LINK_CUES, "LINKAGE"),
            (CARE_CUES, "SPECIAL_CARE"),
        ] {
            for cue in cues {
                let result = mask_bytes(cue.as_bytes(), "txt", &options)?;
                assert!(result.review.unwrap().contains(&code), "{cue}");
            }
        }
        Ok(())
    }
}
