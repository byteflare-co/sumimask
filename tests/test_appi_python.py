"""APPI policy through the public Python API using synthetic inputs."""

import io
import json

import pytest
import sumimask
from PIL import Image, ImageDraw, ImageFont


def test_text_policy_preserves_string_return_and_enables_strict():
    assert sumimask.mask_text("旅券番号：AB12345", policy="jp-appi") == (
        "旅券番号：[JP_IDENTIFIER]"
    )
    assert sumimask.mask_text("Ref 12345678", policy="jp-appi") == "Ref [NUMBER]"
    assert sumimask.mask_text("Ref 12345678") == "Ref 12345678"


def test_policy_review_is_sorted_unique_and_separate_from_counts():
    source = "病歴：架空値\n宿泊日\n顔認証\n宿泊日"
    result = sumimask.mask_bytes(source.encode(), "txt", policy="jp-appi")
    assert result.policy == "jp-appi"
    assert result.review == ["BIOMETRIC", "LINKAGE", "SPECIAL_CARE"]
    assert result.counts == {"JP_SENSITIVE": 1}
    assert "病歴：[JP_SENSITIVE]" in result.text
    assert "架空値" not in result.text


def test_json_policy_through_bytes_and_file(tmp_path):
    source = {"旅券番号": "AB12345", "病歴": "架空値"}
    data = json.dumps(source, ensure_ascii=False).encode()
    path = tmp_path / "input.json"
    path.write_bytes(data)

    from_bytes = sumimask.mask_bytes(data, "json", policy="jp-appi")
    from_file = sumimask.mask_file(path, policy="jp-appi")
    assert from_file == from_bytes
    assert from_file.format == "json"
    assert from_file.policy == "jp-appi"
    assert from_file.review == ["SPECIAL_CARE"]
    assert json.loads(from_file.text) == {
        "旅券番号": "[JP_IDENTIFIER]",
        "病歴": "[JP_SENSITIVE]",
    }
    assert path.read_bytes() == data


def test_inactive_policy_preserves_the_legacy_result_shape():
    first = sumimask.mask_bytes(b"Ordinary heading", "txt")
    second = sumimask.mask_bytes(b"Ordinary heading", "txt", policy=None)
    assert first == second
    assert set(vars(first)) == {"text", "format", "counts", "warnings"}
    assert type(first) is sumimask.MaskResult
    active = sumimask.mask_bytes(b"Ordinary heading", "txt", policy="jp-appi")
    assert isinstance(active, sumimask.PolicyMaskResult)
    assert active.policy == "jp-appi" and active.review == []
    assert set(vars(active)) == set(vars(first)) | {"policy", "review"}


def test_image_policy_through_extraction_and_redaction(tmp_path):
    source = Image.new("RGB", (1500, 360), "white")
    draw = ImageDraw.Draw(source)
    font = ImageFont.load_default(size=90)
    draw.text((65, 40), "Ref 12345678", font=font, fill="black")
    draw.text((65, 220), "Public reference", font=font, fill="black")
    stream = io.BytesIO()
    source.save(stream, "PNG")
    data = stream.getvalue()
    path = tmp_path / "input.png"
    path.write_bytes(data)
    output = tmp_path / "masked.png"

    extracted = sumimask.mask_bytes(data, "png", policy="jp-appi")
    assert extracted.policy == "jp-appi"
    assert extracted.review == []
    assert "[NUMBER]" in extracted.text

    binary, report = sumimask.redact_bytes(data, "png", policy="jp-appi")
    saved_report = sumimask.redact_file(path, output, policy="jp-appi")
    assert saved_report == report
    assert report.policy == "jp-appi"
    assert report.review == []
    assert report.counts == {"NUMBER": 1}
    assert output.read_bytes() == binary
    assert path.read_bytes() == data


@pytest.mark.parametrize(
    "policy", ["secret-canary", "JP-APPI", " jp-appi", "", "\ud800"]
)
def test_invalid_policy_rejected_before_processing(tmp_path, policy):
    source = tmp_path / "missing.png"
    output = tmp_path / "masked.png"
    calls = (
        (sumimask.mask_text, ("sample",)),
        (sumimask.mask_bytes, (b"sample", "txt")),
        (sumimask.mask_file, (source,)),
        (sumimask.redact_bytes, (b"invalid image", "png")),
        (sumimask.redact_file, (source, output)),
    )
    for function, args in calls:
        with pytest.raises(sumimask.MaskError, match="^unsupported policy$"):
            function(*args, policy=policy)
    assert not output.exists()
