//! Synthetic examples of automatic replacements and independent review cues.
use serde_json::{json, Value};
use sumimask::{mask_bytes, MaskResult, Options, Policy, Result};

fn policy() -> Options {
    Options {
        policy: Some(Policy::JpAppi),
        ..Default::default()
    }
}

fn mask(text: &str, format: &str) -> Result<MaskResult> {
    mask_bytes(text.as_bytes(), format, &policy())
}

#[test]
fn labelled_identifier_families_take_priority_over_generic_patterns() -> Result<()> {
    let cases = [
        ("個人番号", "1234-5678-9012"),
        ("基礎年金番号", "1234-567890"),
        ("健康保険 被保険者記号・番号", "見本 11-XY"),
        ("被保険者等記号・番号", "A17"),
        ("介護保険被保険者番号", "A17"),
        ("組合員等記号・番号", "AB-1"),
        ("雇用保険被保険者番号", "AB-1"),
        ("住民票コード", "00000000000"),
        ("運転免許証番号", "１２３４５６７８９０１２"),
        ("免許情報記録の番号", "00XX"),
        ("在留カード番号", "X00"),
        ("特別永住者証明書番号", "A12"),
        ("旅券番号", "ＡＢ１２３４５６７"),
        ("passport_number", "XYZ"),
        ("顔特徴量", "[0.5, 0.2]"),
    ];
    for (key, value) in cases {
        let raw = format!("{key}：{value}");
        let result = mask(&raw, "txt")?;
        assert_eq!(result.text, format!("{key}：[JP_IDENTIFIER]"), "{key}");
        assert_eq!(result.counts.get("JP_IDENTIFIER"), Some(&1), "{key}");
        let again = mask(&result.text, "txt")?;
        assert!(again.counts.is_empty(), "{key}");
        assert_eq!(again.text, result.text);
    }
    assert_eq!(
        mask("旅券番号はA17", "txt")?.text,
        "旅券番号は[JP_IDENTIFIER]"
    );
    assert!(!mask("管理用 123456789012", "txt")?
        .counts
        .contains_key("JP_IDENTIFIER"));
    Ok(())
}

#[test]
fn sensitive_value_that_looks_like_a_label_is_still_hidden() -> Result<()> {
    let r = mask("病歴：障害 あり\n診断名：障害\nOK\n既往歴：\n障害", "txt")?;
    assert_eq!(
        r.text,
        "病歴：[JP_SENSITIVE]\n診断名：[JP_SENSITIVE]\nOK\n既往歴：\n[JP_SENSITIVE]"
    );
    assert_eq!(r.counts.get("JP_SENSITIVE"), Some(&3));
    for value in ["精神障害", "食物アレルギー", "発達障害 あり", "精神 障害"] {
        let input = format!("病歴：{value}\n次回は来週");
        let result = mask(&input, "txt")?;
        assert_eq!(result.text, "病歴：[JP_SENSITIVE]\n次回は来週");
        assert_eq!(result.counts.get("JP_SENSITIVE"), Some(&1));
    }
    let r = mask("病歴：架空例　旅券番号：A17\nPassport No.: B19", "txt")?;
    assert_eq!(
        r.text,
        "病歴：[JP_SENSITIVE]　旅券番号：[JP_IDENTIFIER]\nPassport No.: [JP_IDENTIFIER]"
    );
    Ok(())
}

#[test]
fn care_values_are_hidden_but_context_remains_reviewable() -> Result<()> {
    for label in [
        "人種",
        "信条",
        "社会的身分",
        "既往歴",
        "病歴",
        "犯罪の経歴",
        "犯罪被害歴",
        "障害の有無",
        "健康診断結果",
        "診療情報",
        "処方内容",
        "刑事手続",
        "少年保護事件",
        "medical_history",
    ] {
        let result = mask(&format!("{label}：架空 値； Status: OK"), "txt")?;
        assert_eq!(
            result.text,
            format!("{label}：[JP_SENSITIVE]； Status: OK"),
            "{label}"
        );
        assert_eq!(result.review, Some(vec!["SPECIAL_CARE"]));
        assert_eq!(result.counts.get("JP_SENSITIVE"), Some(&1));
    }
    let raw = "旅 券 番 号：\r\n\r\nAA7\n既往歴：\n\n架空値\n宿泊日：8月1日\n通院中です。顔認証を希望\n顔認証を希望";
    let r = mask(raw, "txt")?;
    assert_eq!(r.review, Some(vec!["BIOMETRIC", "LINKAGE", "SPECIAL_CARE"]));
    assert!(r.text.contains("通院中です。顔認証を希望"));
    assert!(r.text.contains("宿泊日：8月1日"));
    assert!(!r.text.contains("AA7") && !r.text.contains("架空値"));
    let second = mask(&r.text, "txt")?;
    assert_eq!(second.text, r.text);
    assert!(second.detected() && second.counts.is_empty());
    assert_eq!(r.review, second.review);
    Ok(())
}

#[test]
fn no_legal_verdict_and_no_flag_from_unrelated_strings() -> Result<()> {
    for s in [
        "",
        "test trace and checking",
        "国籍：日本",
        "開館時間は午前中です。",
    ] {
        let r = mask(s, "txt")?;
        assert!(!r.detected(), "{s}: {:?}", r.review);
        assert_eq!(r.review, Some(vec![]));
        assert!(r.warnings.iter().any(|m| m.contains("compliance")));
    }
    let raw = "宿泊日：8月5日 302号室";
    let r = mask(raw, "txt")?;
    assert_eq!(r.text, raw);
    assert!(r.detected() && r.counts.is_empty());
    assert_eq!(r.review, Some(vec!["LINKAGE"]));
    assert!("JP-APPI".parse::<Policy>().is_err());
    let legacy = mask_bytes(raw.as_bytes(), "txt", &Options::default())?;
    let j = serde_json::to_value(legacy).unwrap();
    assert!(j.get("policy").is_none() && j.get("review").is_none());
    Ok(())
}

#[test]
fn policy_preserves_existing_strict_dictionary_and_structural_rules() -> Result<()> {
    let mut opts = policy();
    opts.fields = vec!["member_ref".into(), "病歴".into()];
    opts.terms = vec!["架空商店".into()];
    let src = "病歴：架空の値\nmember_ref: AX7\n架空商店\nhttps://example.org";
    let x = mask_bytes(src.as_bytes(), "txt", &opts)?;
    assert_eq!(
        x.text,
        "病歴：[JP_SENSITIVE]\nmember_ref: [CUSTOM]\n[CUSTOM]\n[URL]"
    );
    opts.strict = true;
    assert_eq!(mask_bytes(src.as_bytes(), "txt", &opts)?.text, x.text);
    let raw = r#"{"旅券番号":"A7","病歴":{"past":["顔認証","宿泊日"]},"ok":true,"other":null}"#;
    let a = mask(raw, "json")?;
    assert_eq!(a.review, Some(vec!["BIOMETRIC", "LINKAGE", "SPECIAL_CARE"]));
    assert_eq!(
        serde_json::from_str::<Value>(&a.text).unwrap(),
        json!({"旅券番号":"[JP_IDENTIFIER]","病歴":"[JP_SENSITIVE]","ok":true,"other":null})
    );
    let again = mask(&a.text, "json")?;
    assert_eq!(again.text, a.text);
    assert!(again.counts.is_empty());
    Ok(())
}

#[test]
fn multiple_formats_use_the_same_policy() -> Result<()> {
    for (fmt,body) in [
        ("csv","病歴,旅券番号,宿泊日\nAlpha,A17,8月1日\n"),
        ("tsv","病歴\t旅券番号\t宿泊日\nAlpha\tA17\t8月1日\n"),
        ("jsonl","{\"病歴\":\"Alpha\"}\n{\"旅券番号\":\"A17\",\"宿泊日\":\"8月1日\"}\n"),
        ("yaml","病歴: Alpha\n旅券番号: A17\n宿泊日: 8月1日"),
        ("toml","\"病歴\"='Alpha'\n\"旅券番号\"='A17'\n\"宿泊日\"='8月1日'"),
        ("html","<div>病<b>歴</b>：Alpha</div><p>旅券番号：A17</p><p>宿泊日 8月1日</p>"),
        ("xml","<r><病歴>Alpha</病歴><旅券番号>A17</旅券番号><宿泊日>8月1日</宿泊日></r>"),
        ("eml","Subject: Test\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\n病歴：Alpha\r\n旅券番号：A17\r\n宿泊日 8月1日"),
    ] {
        let r=mask(body,fmt)?;
        assert!(!r.text.contains("Alpha") && !r.text.contains("A17"),"{fmt}: {}",r.text);
        assert!(r.text.contains("8月1日"),"{fmt}: {}",r.text);
        assert_eq!(r.counts.get("JP_IDENTIFIER"),Some(&1),"{fmt}");
        assert_eq!(r.counts.get("JP_SENSITIVE"),Some(&1),"{fmt}");
        assert_eq!(r.review,Some(vec!["LINKAGE","SPECIAL_CARE"]),"{fmt}");
    }
    Ok(())
}

#[test]
fn explicit_fields_keep_fallback_and_normalized_keys_keep_cues() -> Result<()> {
    let mut opts = policy();
    opts.fields = vec!["旅券番号".into(), "病歴".into()];
    let input = "【旅券番号】：A17\n病歴：架空例\n旅券番号：B17";
    let result = mask_bytes(input.as_bytes(), "txt", &opts)?;
    assert!(!result.text.contains("A17"));
    assert!(result
        .text
        .ends_with("病歴：[JP_SENSITIVE]\n旅券番号：[JP_IDENTIFIER]"));
    let again = mask_bytes(result.text.as_bytes(), "txt", &opts)?;
    assert!(again.counts.is_empty());
    assert_eq!(again.text, result.text);
    let input = r#"{"medical.history":"Test","face.embedding":"Z","room.number":"8"}"#;
    let result = mask(input, "json")?;
    assert_eq!(
        result.review,
        Some(vec!["BIOMETRIC", "LINKAGE", "SPECIAL_CARE"])
    );
    assert_eq!(result.review, mask(&result.text, "json")?.review);
    Ok(())
}

#[test]
fn column_boundaries_and_whitespace_fields_retain_all_values_for_masking() -> Result<()> {
    let mut opts = policy();
    opts.fields = vec!["旅券.番号".into()];
    for sep in [" ", "\t", "：", "\n", "\r\n\n", " = "] {
        let input = format!("旅券.番号{sep}A17");
        let result = mask_bytes(input.as_bytes(), "txt", &opts)?;
        assert!(!result.text.contains("A17"), "{input}");
        assert_eq!(result.counts.values().sum::<usize>(), 1);
        assert!(mask_bytes(result.text.as_bytes(), "txt", &opts)?
            .counts
            .is_empty());
    }
    for sep in [
        " | ",
        " ｜ ",
        "; ",
        "；",
        " | 状態：完了 | ",
        " | Public | ",
    ] {
        for label in ["旅券番号", "在留カード番号"] {
            let input = format!("旅券番号：A17{sep}{label} B19");
            let r = mask(&input, "txt")?;
            assert_eq!(
                r.text,
                format!("旅券番号：[JP_IDENTIFIER]{sep}{label} [JP_IDENTIFIER]"),
                "{input}"
            );
            assert_eq!(r.counts.get("JP_IDENTIFIER"), Some(&2));
            assert!(mask(&r.text, "txt")?.counts.is_empty());
        }
    }
    Ok(())
}

#[test]
fn normalized_cues_are_included_inside_a_removed_field() -> Result<()> {
    for key in ["face.embedding", "face.recognition"] {
        let raw = json!({"medical.history":{key:"test"}});
        let r = mask(&raw.to_string(), "json")?;
        assert_eq!(r.review, Some(vec!["BIOMETRIC", "SPECIAL_CARE"]));
    }
    let text = "He won the race. Results follow.";
    assert_eq!(mask(text, "txt")?.text, text);
    Ok(())
}

#[test]
fn an_empty_field_does_not_consume_a_following_multiword_heading() -> Result<()> {
    for fields in [vec![], vec!["旅券番号".into()]] {
        let mut opts = policy();
        opts.fields = fields;
        for next in [
            "Passport No.:",
            "Passport No.",
            "Passport number:",
            "【旅券番号】：",
            "旅 券 番 号 ：",
        ] {
            let input = format!("旅券番号：\n{next}\nA17\n部屋番号：302");
            let r = mask_bytes(input.as_bytes(), "txt", &opts)?;
            assert_eq!(
                r.text,
                format!("旅券番号：\n{next}\n[JP_IDENTIFIER]\n部屋番号：302")
            );
            assert_eq!(r.counts.get("JP_IDENTIFIER"), Some(&1));
            assert!(mask_bytes(r.text.as_bytes(), "txt", &opts)?
                .counts
                .is_empty());
        }
        let no_value = "旅券番号：\n部屋番号：302";
        assert_eq!(
            mask_bytes(no_value.as_bytes(), "txt", &opts)?.text,
            no_value
        );
    }
    Ok(())
}

#[test]
fn custom_values_with_colons_and_punctuation_in_japanese_forms() -> Result<()> {
    for heading in ["在留カード番号", "Passport No."] {
        for sep in [";", "；", " ; "] {
            let input = format!("旅券番号：A17{sep}{heading}\nB19\n次回は来週");
            let result = mask(&input, "txt")?;
            assert_eq!(
                result.text,
                format!("旅券番号：[JP_IDENTIFIER]{sep}{heading}\n[JP_IDENTIFIER]\n次回は来週")
            );
            assert_eq!(result.counts.get("JP_IDENTIFIER"), Some(&2));
            assert!(mask(&result.text, "txt")?.counts.is_empty());
        }
    }
    let mut opts = policy();
    opts.fields = vec!["会員コード".into(), "旅券.番号".into()];
    let src = "会員コード：\nABC:123\n旅券.番号：\n部屋番号：302";
    let r = mask_bytes(src.as_bytes(), "txt", &opts)?;
    assert_eq!(r.text, "会員コード：\n[CUSTOM]\n旅券.番号：\n部屋番号：302");
    assert_eq!(r.counts.get("CUSTOM"), Some(&1));
    for (raw, expected) in [
        ("旅券番号. A17", "旅券番号. [JP_IDENTIFIER]"),
        (
            "旅券番号：\nPassport No.\nA17",
            "旅券番号：\nPassport No.\n[JP_IDENTIFIER]",
        ),
        (
            "病歴：喘息；アレルギー\n次回は来週",
            "病歴：[JP_SENSITIVE]\n次回は来週",
        ),
    ] {
        assert_eq!(mask(raw, "txt")?.text, expected);
    }
    Ok(())
}
