use serde_json::{json, Value};
use sumimask::{mask_bytes, mask_text, MaskResult, Options, Result, MAX_TEXT};

fn process(input: &str, fmt: &str) -> Result<MaskResult> {
    mask_bytes(input.as_bytes(), fmt, &Options::default())
}

#[test]
fn daily_workflows_preserve_syntax_and_non_sensitive_text() -> Result<()> {
    let source="email=demo@example.org ip=192.0.2.1:443\nCall (202) 555-0111 or 202-555-0198 / 000-12-3456 / 02:00:00:00:00:01";
    let expected = "email=[EMAIL] ip=[IP]:443\nCall [PHONE] or [PHONE] / [SSN] / [MAC]";
    assert_eq!(mask_text(source)?, expected);
    assert_eq!(
        mask_text("ログ ＡＢＣ 〒１２３－４５６７ 東京都見本区サンプル町1-2-3")?,
        "ログ ＡＢＣ [POSTAL_CODE] [ADDRESS]"
    );
    assert_eq!(mask_text(expected)?, expected);
    assert_eq!(mask_text("")?, "");
    Ok(())
}

#[test]
fn maps_preserve_data_types_and_replace_keys_values_and_exponents() -> Result<()> {
    let input = r#"{"demo@example.org":{"items":[true,3,null,{"name":"Sample","phone":1234}]},"birthDate":null,"address":{"street":"Test"},"number":1.23456789012e11,"test":123456789012}"#;
    let result = process(input, "json")?;
    assert_eq!(
        serde_json::from_str::<Value>(&result.text).unwrap(),
        json!({"[EMAIL]":{"items":[true,3,null,{"name":"[NAME]","phone":"[PHONE]"}]},"birthDate":null,"address":"[ADDRESS]","number":"[ID]","test":"[MY_NUMBER]"})
    );
    assert_eq!(result.counts.values().sum::<usize>(), 6);
    let second = process(&result.text, "json")?;
    assert_eq!(second.text, result.text);
    assert!(!second.detected());
    Ok(())
}

#[test]
fn no_silent_data_loss_on_bad_records_or_collisions() {
    for (fmt, source) in [
        ("json", r#"[{"a":1,"a":2}]"#),
        ("json", r#"{"a@example.net":1,"b@example.net":2}"#),
        ("jsonl", "{\"name\":\"demo\"}\nnot-json\n"),
        ("csv", "a@example.net,b@example.net\none,two\n"),
        ("csv", "title,note\nx,\"incomplete"),
        ("tsv", "title\tnote\nshort\n"),
        ("yaml", "name: 1\nname: 2\n"),
        ("yaml", "a: &test secret\nb: *test\n"),
        ("xml", "<!DOCTYPE t [<!ENTITY demo 'test'>]><t>&demo;</t>"),
        ("xml", "<bad>"),
        ("html", "<script>no body</script>"),
    ] {
        assert!(
            process(source, fmt).is_err(),
            "unexpected success for {fmt} fixture"
        );
    }
}

#[test]
fn csv_handles_multiline_cells_and_keeps_leading_zeroes() -> Result<()> {
    let source = "code,氏名,note,member-id\n001,例示 太郎,\"line 1,\ndemo@example.org\",abc\n";
    let opts = Options {
        fields: vec!["memberId".into()],
        ..Options::default()
    };
    let first = mask_bytes(source.as_bytes(), "csv", &opts)?;
    assert_eq!(
        first.text,
        "code,氏名,note,member-id\n001,[NAME],\"line 1,\n[EMAIL]\",[CUSTOM]\n"
    );
    assert!(!mask_bytes(first.text.as_bytes(), "csv", &opts)?.detected());
    assert_eq!(
        process("tel\tnote\n0000\tgood\n", "tsv")?.text,
        "tel\tnote\n[PHONE]\tgood\n"
    );
    Ok(())
}

#[test]
fn formula_cells_are_rejected_after_normalization() {
    for source in [
        "name,=1+1\nBob,2\n",
        "a,b\n1,   ＝12\n",
        "a,b\n1,\t@SUM(2)\n",
        "a,b\n1,\u{200b}+1-1\n",
    ] {
        assert!(process(source, "csv").is_err());
    }
    assert!(process("a,b\n1,-2\n", "csv").is_ok());
}

#[test]
fn mapping_formats_and_markup_share_the_detector() -> Result<()> {
    for (fmt, input) in [
        ("yaml", "name: Example\nok: true\n"),
        ("toml", "name = \"Example\"\nok = true\n"),
    ] {
        let r = process(input, fmt)?;
        assert_eq!(r.format, "json");
        assert_eq!(
            serde_json::from_str::<Value>(&r.text).unwrap(),
            json!({"name":"[NAME]","ok":true})
        );
        assert!(!r.warnings.is_empty());
    }
    assert_eq!(
        process("{\"name\":\"one\"}\n{\"name\":\"two\"}\n", "ndjson")?.text,
        "{\"name\":\"[NAME]\"}\n{\"name\":\"[NAME]\"}\n"
    );
    assert_eq!(process("<main><style>Unused</style><p>Mail de<i>mo&#64;</i>example.org</p><img alt='Discard'></main>","html")?.text,"Mail [EMAIL]");
    assert_eq!(
        process(
            "<root><name><b>Sample</b></name> de<b>mo@</b>example.org</root>",
            "xml"
        )?
        .text,
        "[NAME] [EMAIL]"
    );
    Ok(())
}

#[test]
fn encoding_is_explicit_and_limits_are_checked() -> Result<()> {
    let (data, _, _) = encoding_rs::SHIFT_JIS.encode("氏名：見本 太郎");
    assert!(mask_bytes(&data, "txt", &Options::default()).is_err());
    let opts = Options {
        encoding: "shift_jis".into(),
        ..Options::default()
    };
    assert_eq!(mask_bytes(&data, "txt", &opts)?.text, "氏名：[NAME]");
    assert!(mask_text(&"x".repeat(MAX_TEXT + 1)).is_err());
    for f in ["mp3", "mp4", "wav", "mov", "bin", "zip", "exe"] {
        assert!(process("demo@example.org", f).is_err());
    }
    assert!(process("abc\0def", "txt").is_err());
    Ok(())
}

#[test]
fn configured_header_overrides_an_existing_marker() -> Result<()> {
    let opts = Options {
        fields: vec!["[ID]".into()],
        ..Options::default()
    };
    for (fmt, source, expected) in [
        (
            "csv",
            "[ID],plan\nSecret,basic\n",
            "[ID],plan\n[CUSTOM],basic\n",
        ),
        ("json", r#"{"[ID]":"Secret"}"#, r#"{"[ID]":"[CUSTOM]"}"#),
    ] {
        let result = mask_bytes(source.as_bytes(), fmt, &opts)?;
        assert_eq!(result.text, expected);
        assert_eq!(result.counts["CUSTOM"], 1);
        assert!(!mask_bytes(expected.as_bytes(), fmt, &opts)?.detected());
    }
    Ok(())
}

#[test]
fn toml_dates_are_strings_and_non_finite_numbers_fail() -> Result<()> {
    for value in ["nan", "inf", "-inf"] {
        assert!(process(&format!("data=[1, {{n={value}}}]"), "toml").is_err());
    }
    let result = process("day = 2020-01-02", "toml")?;
    assert_eq!(result.text, r#"{"day":"2020-01-02"}"#);
    Ok(())
}

#[test]
fn masked_headers_do_not_gain_a_new_meaning_on_recheck() -> Result<()> {
    let opts = Options {
        fields: vec!["email".into()],
        ..Options::default()
    };
    let result = mask_bytes(b"demo@example.org,email\npublic,hidden\n", "csv", &opts)?;
    assert_eq!(result.text, "[EMAIL],email\npublic,[CUSTOM]\n");
    let checked = mask_bytes(result.text.as_bytes(), "csv", &opts)?;
    assert!(!checked.detected());
    assert_eq!(checked.text, result.text);
    Ok(())
}

#[test]
fn strict_codes_in_structured_fields() -> Result<()> {
    let opts = Options {
        strict: true,
        ..Options::default()
    };
    for (fmt, input, expected) in [
        (
            "csv",
            "暗証番号,door_code,OTP\n1234,4321,0789\n",
            "暗証番号,door_code,OTP\n[ID],[ID],[ID]\n",
        ),
        (
            "json",
            r#"{"PIN":1234,"解錠コード":"1234"}"#,
            r#"{"PIN":"[ID]","解錠コード":"[ID]"}"#,
        ),
    ] {
        let r = mask_bytes(input.as_bytes(), fmt, &opts)?;
        assert!(r.detected());
        assert_eq!(r.text.trim(), expected.trim());
        assert!(!mask_bytes(r.text.as_bytes(), fmt, &opts)?.detected());
        assert!(!process(input, fmt)?.detected());
    }
    Ok(())
}

#[test]
fn strict_placeholders_are_not_columns_on_a_second_pass() -> Result<()> {
    let options = Options {
        strict: true,
        fields: vec!["url".into()],
        ..Options::default()
    };
    let output = mask_bytes(b"https://example.org/path\nPublic\n", "csv", &options)?;
    assert_eq!(output.text, "[URL]\nPublic\n");
    assert!(!mask_bytes(output.text.as_bytes(), "csv", &options)?.detected());
    Ok(())
}

#[test]
fn adjacent_xml_and_html_fields_do_not_hide_a_phone() -> Result<()> {
    assert_eq!(
        process("<r><item>090-1234-5678</item><qty>3</qty></r>", "xml")?.text,
        "[PHONE]3"
    );
    assert_eq!(
        process(
            "<dl><dd>090-1234-5678</dd><dd>03-1234-5678</dd></dl>",
            "html"
        )?
        .text,
        "[PHONE]\n[PHONE]"
    );
    assert_eq!(
        process("<r>demo<b>user@example.org</b></r>", "xml")?.text,
        "[EMAIL]"
    );
    Ok(())
}

#[test]
fn formatted_xml_contact_before_adjacent_quantity() -> Result<()> {
    for body in [
        "demo<b>@example.org</b>",
        "de<b>mo@</b>example.org",
        "demo@example.org",
    ] {
        let doc = format!("<r><contact>{body}</contact><qty>2</qty></r>");
        assert_eq!(process(&doc, "xml")?.text, "[EMAIL]2");
    }
    Ok(())
}
