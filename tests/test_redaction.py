"""Black-box redaction checks using only generated inputs and local tools."""

import io
import json
import os
import subprocess
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from threading import Barrier

import pytest
from PIL import Image, ImageChops, ImageDraw, ImageFont, PngImagePlugin
from pypdf import PdfReader, PdfWriter
from reportlab.lib.utils import ImageReader
from reportlab.pdfgen import canvas

CLI = Path("target/debug/sumimask").absolute()
BLACK = (0, 0, 0)
WHITE = (255, 255, 255)
INK = (0, 35, 80)
EMAIL = "demo@example.org"
NATIVE_EMAIL = "staff@example.com"
SCAN_EMAIL = "help@example.org"
CANARY = "SyntheticPrivateCanary"


@pytest.fixture
def sumimask_api():
    import sumimask

    return sumimask


def run_cli(*args, data=None, env=None):
    return subprocess.run(
        [CLI, *args],
        input=data,
        env=env,
        capture_output=True,
        check=False,
        timeout=60,
    )


def redact(source, output, *args, env=None):
    return run_cli("--redact", "--report", *args, "-o", output, "--", source, env=env)


def report(proc, fmt, counts):
    assert proc.returncode == 0, proc.stderr
    assert proc.stdout == b""
    result = json.loads(proc.stderr)
    assert result.keys() == {"counts", "format", "warnings"}
    assert result["format"] == fmt
    assert result["counts"] == counts
    assert isinstance(result["warnings"], list)
    assert all(isinstance(warning, str) for warning in result["warnings"])
    assert_no_original(proc.stderr)
    return result


def assert_no_original(data):
    for value in (EMAIL, NATIVE_EMAIL, SCAN_EMAIL, CANARY):
        assert value.encode() not in data


def assert_failure(proc):
    assert proc.returncode == 2, proc.stderr
    assert proc.stdout == b""
    assert_no_original(proc.stderr)


def sample(*, text=f"Contact {EMAIL}", mode="RGB"):
    background = WHITE if mode == "RGB" else (20, 100, 230, 0)
    image = Image.new(mode, (1500, 360), background)
    draw = ImageDraw.Draw(image)
    font = ImageFont.load_default(size=90)
    draw.text((65, 40), text, font=font, fill=INK)
    draw.text((65, 220), "Public reference", font=font, fill=INK)
    return image


def assert_solid(image, box, color=BLACK):
    assert image.crop(box).getextrema() == tuple((value, value) for value in color)


def assert_pdf_surroundings(image, box, color):
    # Poppler rounds down by one when resampling a PDF background.
    for (low, high), expected in zip(image.crop(box).getextrema(), color, strict=True):
        assert expected - 1 <= low <= high <= expected + 1


def assert_same_region(source, result, box):
    expected = source.crop(box)
    assert expected.getextrema() != ((255, 255),) * 3
    assert result.crop(box).tobytes() == expected.tobytes()


@pytest.mark.parametrize("encoding", ["png", "jpeg", "bmp", "webp", "tiff"])
def test_cli_encodes_each_supported_image_as_rgb_png(tmp_path, encoding):
    src = tmp_path / f"original.{encoding}"
    out = tmp_path / "redacted.png"
    source = sample()
    info = PngImagePlugin.PngInfo()
    info.add_text("Author", CANARY)
    source.save(src, encoding, pnginfo=info)
    original = src.read_bytes()

    report(redact(src, out, "--lang", "eng"), "png", {"EMAIL": 1})
    assert src.read_bytes() == original
    with Image.open(out) as result:
        assert (result.format, result.mode, result.size) == ("PNG", "RGB", source.size)
        assert not result.getexif()
        assert CANARY.encode() not in out.read_bytes()
        assert "Author" not in result.info
        assert_solid(result, (425, 85, 1180, 105))
        assert_solid(source, (400, 85, 405, 105), WHITE)
        assert_solid(result, (400, 85, 405, 105))
        assert_solid(result, (1235, 85, 1260, 105), WHITE)
        assert result.crop((65, 60, 380, 135)).getextrema()[0][0] < 100


@pytest.mark.parametrize("whole_line", [False, True])
def test_cli_stdin_word_or_whole_line_keeps_other_region(tmp_path, whole_line):
    source = sample()
    stream = io.BytesIO()
    source.save(stream, "PNG")
    out = tmp_path / "redacted.png"
    args = ["--whole-line"] if whole_line else []

    proc = run_cli(
        "--redact",
        "--report",
        "--format",
        "png",
        *args,
        "-o",
        out,
        data=stream.getvalue(),
    )
    report(proc, "png", {"EMAIL": 1})
    with Image.open(out) as result:
        assert_solid(result, (425, 85, 1180, 105))
        if whole_line:
            assert_solid(result, (75, 85, 1180, 105))
        else:
            assert_same_region(source, result, (65, 60, 380, 135))
        assert_same_region(source, result, (65, 225, 725, 315))
        assert_solid(result, (75, 170, 1180, 195), WHITE)


def test_whole_line_does_not_merge_reused_line_numbers_across_columns(tmp_path):
    source = Image.new("RGB", (2100, 550), WHITE)
    draw = ImageDraw.Draw(source)
    font = ImageFont.load_default(size=66)
    rows = (
        ("Contact " + EMAIL, "Public column"),
        ("Public reference", "Local reference"),
        ("Ordinary heading", "Document notes"),
        ("General details", "Public details"),
    )
    for y, (left, right) in enumerate(rows, start=1):
        draw.text((65, y * 100 - 65), left, font=font, fill=INK)
        # Stagger the columns so Tesseract separates them into distinct blocks.
        draw.text((1450, y * 100 - 15), right, font=font, fill=INK)
    src = tmp_path / "columns.png"
    out = tmp_path / "redacted.png"
    source.save(src)

    report(redact(src, out, "--whole-line"), "png", {"EMAIL": 1})
    with Image.open(out) as result:
        assert_solid(result, (80, 75, 870, 90))
        assert_same_region(source, result, (1450, 85, 2020, 155))
        assert_same_region(source, result, (65, 135, 570, 205))


def test_python_orients_rgba_and_composites_on_white(tmp_path, sumimask_api):
    source = sample(text="Contact Redwood", mode="RGBA")
    ImageDraw.Draw(source).rectangle((1250, 40, 1310, 100), fill=(255, 0, 0, 128))
    # Store sideways. EXIF orientation 6 restores the upright layout.
    stored = source.transpose(Image.Transpose.ROTATE_90)
    exif = Image.Exif()
    exif[274] = 6
    exif[315] = CANARY
    info = PngImagePlugin.PngInfo()
    info.add_text("Author", CANARY)
    src = tmp_path / "rotated.png"
    out = tmp_path / "redacted.png"
    stored.save(src, exif=exif, pnginfo=info)

    result = sumimask_api.redact_file(src, out, terms=("Redwood",), lang="eng")
    assert isinstance(result, sumimask_api.RedactionReport)
    assert result.counts == {"CUSTOM": 1}
    assert result.format == "png"
    assert all(isinstance(warning, str) for warning in result.warnings)
    with Image.open(out) as image:
        assert (image.format, image.mode, image.size) == ("PNG", "RGB", source.size)
        assert not image.getexif()
        assert "Author" not in image.info
        assert CANARY.encode() not in out.read_bytes()
        assert_solid(image, (430, 84, 740, 105))
        assert_solid(image, (1260, 50, 1300, 90), (255, 127, 127))
        assert_solid(image, (20, 20, 40, 40), WHITE)
        expected = Image.alpha_composite(Image.new("RGBA", source.size, WHITE), source)
        assert_same_region(expected.convert("RGB"), image, (65, 60, 380, 135))


def actual_text(doc, x, y, visible, native):
    encoded = native.encode("utf-16-be").hex()
    doc.addLiteral(f"/Span << /ActualText <FEFF{encoded}> >> BDC")
    doc.drawString(x, y, visible)
    doc.addLiteral("EMC")


def write_pdf(path, *pages, rotate=False):
    data = io.BytesIO()
    doc = canvas.Canvas(data, pagesize=(750, 460))
    doc.setAuthor(CANARY)
    for kind in pages:
        if kind in ("native", "mixed"):
            doc.setFont("Helvetica", 32)
            doc.drawString(50, 350, "Native")
            doc.drawString(230, 350, NATIVE_EMAIL)
            doc.setFillColorRGB(1, 0, 0)
            doc.rect(18, 20, 20, 18, fill=1, stroke=0)
        if kind in ("scan", "mixed"):
            scan = sample(text=f"Contact {SCAN_EMAIL}")
            doc.drawImage(ImageReader(scan), 45, 53, width=660, height=158.4)
        if kind in ("fullwidth", "invalid"):
            doc.setFont("Helvetica", 32)
            actual_text(doc, 135, 350, "Prefix", "ＰＲＥＦＩＸ")
            actual_text(
                doc,
                230,
                350,
                "Visible",
                "ＴＡＲ" if kind == "fullwidth" else CANARY + "\x01",
            )
            actual_text(doc, 355, 350, "Sample", "ＧＥＴ")
            actual_text(doc, 475, 350, "Suffix", "ＳＵＦＦＩＸ")
        doc.showPage()
    doc.save()

    writer = PdfWriter(clone_from=io.BytesIO(data.getvalue()))
    writer.add_attachment("private.txt", CANARY.encode())
    if rotate:
        page = writer.pages[0]
        page.rotate(90)
        page.cropbox.lower_left = (45, 45)
        page.cropbox.upper_right = (710, 430)
    writer.write(path)


def render_page(path, page):
    proc = subprocess.run(
        ["pdftoppm", "-r", "72", "-f", str(page), "-l", str(page), "-singlefile", path],
        capture_output=True,
        check=True,
        timeout=30,
    )
    with Image.open(io.BytesIO(proc.stdout)) as image:
        return image.convert("RGB")


def test_pdf_mixed_page_and_scan_page_become_only_redacted_pixels(tmp_path):
    src = tmp_path / "mixed.pdf"
    out = tmp_path / "redacted.pdf"
    write_pdf(src, "mixed", "scan")

    report(redact(src, out), "pdf", {"EMAIL": 3})
    original = PdfReader(src)
    result = PdfReader(out)
    assert original.attachments["private.txt"] == [CANARY.encode()]
    assert original.metadata.author == CANARY
    assert len(result.pages) == 2
    assert not result.attachments
    assert CANARY not in str(result.metadata)
    assert_no_original(out.read_bytes())
    for page in result.pages:
        assert page.extract_text() == ""
        assert not page.get("/Annots")
        assert len(page.images) == 1
        assert next(iter(page.images)).image.mode == "RGB"
    for number in (1, 2):
        before = render_page(src, number)
        after = render_page(out, number)
        assert before.size == after.size == (750, 460)
        assert_solid(after, (245, 284, 535, 294))
        assert_pdf_surroundings(after, (620, 284, 650, 294), WHITE)
        assert after.crop((75, 275, 200, 310)).getextrema()[0][0] < 100
        if number == 1:
            assert_solid(after, (245, 97, 500, 104))
            assert_pdf_surroundings(after, (24, 425, 32, 434), (255, 0, 0))
        else:
            assert_pdf_surroundings(after, (245, 97, 500, 104), WHITE)


@pytest.mark.parametrize("term", ["TARGET", "TAR GET"])
def test_pdf_fullwidth_native_span_maps_to_both_words(tmp_path, term):
    src = tmp_path / "fullwidth.pdf"
    out = tmp_path / "redacted.pdf"
    dictionary = tmp_path / "terms.txt"
    dictionary.write_text(term + "\n", encoding="utf-8")
    # The drawn glyphs say "Visible Sample"; only native extraction finds the term.
    write_pdf(src, "fullwidth")

    report(redact(src, out, "--terms-file", dictionary), "pdf", {"CUSTOM": 1})
    image = render_page(out, 1)
    assert_solid(image, (240, 96, 310, 105))
    assert_solid(image, (365, 96, 440, 105))
    for box in ((135, 90, 212, 116), (487, 90, 550, 116)):
        assert image.crop(box).getextrema()[0][0] < 100


def test_rotated_pdf_does_not_reveal_content_outside_the_crop_box(tmp_path):
    src = tmp_path / "rotated.pdf"
    out = tmp_path / "redacted.pdf"
    write_pdf(src, "native", rotate=True)

    report(redact(src, out), "pdf", {"EMAIL": 1})
    image = render_page(out, 1)
    assert image.size == (385, 665)
    assert_solid(image, (311, 200, 318, 455))
    assert_pdf_surroundings(image, (311, 515, 318, 555), WHITE)
    # A red marker is present on the original media outside the visible area.
    assert_pdf_surroundings(render_page(src, 1), (24, 23, 34, 32), (255, 0, 0))
    assert (
        ImageChops.subtract(image.getchannel("R"), image.getchannel("G")).getextrema()[
            1
        ]
        < 20
    )


@pytest.mark.parametrize("bad_page", ["blank", "invalid"])
def test_pdf_page_failure_has_no_partial_output(tmp_path, bad_page, sumimask_api):
    src = tmp_path / "incomplete.pdf"
    out = tmp_path / "redacted.pdf"
    write_pdf(src, "mixed", bad_page, "scan")

    assert_failure(redact(src, out))
    assert set(tmp_path.iterdir()) == {src}
    with pytest.raises(sumimask_api.MaskError) as error:
        sumimask_api.redact_file(src, out)
    assert_no_original(str(error.value).encode())
    assert set(tmp_path.iterdir()) == {src}


def test_cli_refuses_invalid_image_and_missing_ocr(tmp_path):
    src = tmp_path / "source.png"
    out = tmp_path / "redacted.png"
    src.write_bytes(f"Invalid image {CANARY} {EMAIL}".encode())
    assert_failure(redact(src, out))
    assert set(tmp_path.iterdir()) == {src}

    sample().save(src)
    assert_failure(redact(src, out, env={**os.environ, "PATH": ""}))
    assert set(tmp_path.iterdir()) == {src}


def test_redaction_requires_output_and_rejects_conflicting_modes(tmp_path):
    src = tmp_path / "source.png"
    out = tmp_path / "redacted.png"
    sample().save(src)

    assert_failure(run_cli("--redact", "--", src))
    assert_failure(run_cli("--redact", "--json", "-o", out, "--", src))
    assert_failure(redact(src, out, "--check"))
    assert set(tmp_path.iterdir()) == {src}
    checked = run_cli("--check", "--report", "--", src)
    assert checked.returncode == 1
    assert checked.stdout == b""
    assert json.loads(checked.stderr)["counts"] == {"EMAIL": 1}
    assert_no_original(checked.stderr)
    extracted = run_cli("--", src)
    assert extracted.returncode == 0
    assert extracted.stdout.split() == [b"Contact", b"[EMAIL]", b"Public", b"reference"]
    text_out = tmp_path / "redacted.txt"
    report(run_cli("--report", "-o", text_out, "--", src), "txt", {"EMAIL": 1})
    assert text_out.read_bytes() == extracted.stdout


def test_zero_matches_warns_and_still_writes_png(tmp_path):
    src = tmp_path / "source.png"
    out = tmp_path / "redacted.png"
    source = sample(text="Ordinary heading")
    source.save(src)

    result = report(redact(src, out), "png", {})
    assert any("no regions" in warning.lower() for warning in result["warnings"])
    with Image.open(out) as image:
        assert_same_region(source, image, (65, 40, 740, 145))


@pytest.mark.parametrize("existing", ["file", "symlink", "dangling"])
def test_output_never_follows_or_replaces_existing_path(
    tmp_path, existing, sumimask_api
):
    src = tmp_path / "source.png"
    out = tmp_path / "redacted.png"
    target = tmp_path / "destination.png"
    sample().save(src)
    original = src.read_bytes()
    if existing == "file":
        out.write_bytes(b"existing bytes")
    else:
        if existing == "symlink":
            target.write_bytes(b"existing bytes")
        out.symlink_to(target)
    paths = set(tmp_path.iterdir())

    assert_failure(redact(src, out))
    with pytest.raises(sumimask_api.MaskError):
        sumimask_api.redact_file(src, out)
    assert src.read_bytes() == original
    assert set(tmp_path.iterdir()) == paths
    if existing == "file":
        assert out.read_bytes() == b"existing bytes"
    else:
        assert out.readlink() == target
        if existing == "symlink":
            assert target.read_bytes() == b"existing bytes"
        else:
            assert not target.exists()


def test_concurrent_redactions_save_only_the_winning_image(tmp_path):
    out = tmp_path / "redacted.png"
    colors = [(255, 0, 0), (0, 0, 255)]
    sources = []
    for index, color in enumerate(colors):
        image = sample()
        ImageDraw.Draw(image).rectangle((1300, 275, 1330, 305), fill=color)
        source = tmp_path / f"input-{index}.png"
        image.save(source)
        sources.append(source)

    start = Barrier(2)

    def compete(source):
        start.wait(timeout=10)
        return redact(source, out)

    with ThreadPoolExecutor(max_workers=2) as executor:
        results = list(executor.map(compete, sources))
    assert sorted(proc.returncode for proc in results) == [0, 2]
    winner = next(index for index, proc in enumerate(results) if proc.returncode == 0)
    report(results[winner], "png", {"EMAIL": 1})
    assert_failure(results[1 - winner])
    with Image.open(out) as image:
        assert_solid(image, (425, 85, 1180, 105))
        assert_solid(image, (1305, 280, 1325, 300), colors[winner])
    assert set(tmp_path.iterdir()) == {*sources, out}


def test_strict_across_memory_and_file_interfaces(tmp_path, sumimask_api):
    stream = io.BytesIO()
    sample(text="Ref 12345678").save(stream, "PNG")
    raw = stream.getvalue()
    binary, result = sumimask_api.redact_bytes(raw, "png", strict=True)
    assert isinstance(binary, bytes)
    assert result.counts == {"NUMBER": 1}
    dst = tmp_path / "masked.png"
    proc = run_cli("--redact", "--report", "--strict", "-o", dst, "-f", "png", data=raw)
    report(proc, "png", result.counts)
    assert dst.read_bytes() == binary
    assert sumimask_api.mask_text("Ref 12345678") == "Ref 12345678"
    assert sumimask_api.mask_text("Ref 12345678", strict=True) == "Ref [NUMBER]"
    assert sumimask_api.mask_bytes(binary, "png", strict=True).counts == {}


def test_visual_file_type_must_match_mode(tmp_path):
    src = tmp_path / "source.png"
    sample().save(src)
    dst = tmp_path / "target.pdf"
    assert_failure(redact(src, dst))
    assert_failure(run_cli("-o", dst, src))
    assert_failure(run_cli("--whole-line", "-o", dst, src))
    assert list(tmp_path.iterdir()) == [src]


@pytest.mark.parametrize("all_pages", [False, True])
def test_pdf_check_keeps_tiny_native_text_and_omits_cropped_margin(all_pages):
    stream = io.BytesIO()
    doc = canvas.Canvas(stream, pagesize=(600, 600))
    doc.setFont("Helvetica", 24)
    doc.drawString(40, 550, "OutsideHidden")
    doc.drawString(40, 375, "Visible content")
    doc.setFont("Helvetica", 2)
    doc.drawString(50, 275, EMAIL)
    doc.showPage()
    doc.save()
    page = PdfReader(stream).pages[0]
    page.cropbox.upper_right = (600, 490)
    writer = PdfWriter()
    writer.add_page(page)
    output = io.BytesIO()
    writer.write(output)
    data = output.getvalue()
    flags = ["--ocr-all"] if all_pages else []
    probe = run_cli("-f", "pdf", "--check", "--report", *flags, data=data)
    assert probe.returncode == 1 and not probe.stdout
    assert json.loads(probe.stderr)["counts"]["EMAIL"] >= 1
    extracted = run_cli("-f", "pdf", *flags, data=data)
    assert extracted.returncode == 0
    assert b"OutsideHidden" not in extracted.stdout
    assert b"Visible content" in extracted.stdout
    assert EMAIL.encode() not in extracted.stdout and b"[EMAIL]" in extracted.stdout


def test_check_and_redaction_both_recognize_a_custom_field(tmp_path):
    src = tmp_path / "form.png"
    dst = tmp_path / "form-out.png"
    sample(text="Member: AX7").save(src)
    check = run_cli("--check", "--field", "Member", "--report", src)
    assert check.returncode == 1 and not check.stdout
    assert json.loads(check.stderr)["counts"] == {"CUSTOM": 1}
    report(redact(src, dst, "--field", "Member"), "png", {"CUSTOM": 1})
    with Image.open(dst) as image:
        assert_solid(image, (470, 85, 560, 105))


def test_pin_checks_and_active_output_refusal(tmp_path):
    data = "暗証番号,passcode\n4567,1234\n".encode()
    probe = run_cli("--strict", "--check", "--report", "-f", "csv", data=data)
    assert probe.returncode == 1 and not probe.stdout
    assert json.loads(probe.stderr)["counts"] == {"ID": 2}
    for ext in ("html", "SVG"):
        dst = tmp_path / f"result.{ext}"
        assert_failure(run_cli("-o", dst, data=b"demo"))
        assert not dst.exists()


def test_custom_field_across_pdf_page_break(tmp_path):
    source = tmp_path / "pages.pdf"
    doc = canvas.Canvas(str(source), pagesize=(550, 250))
    for value in ("Member:", "AX7"):
        doc.setFont("Helvetica", 34)
        doc.drawString(60, 140, value)
        doc.showPage()
    doc.save()
    probe = run_cli("--check", "--report", "--field", "Member", source)
    assert probe.returncode == 1 and not probe.stdout
    assert json.loads(probe.stderr)["counts"] == {"CUSTOM": 1}
    result = run_cli("--field", "Member", source)
    assert b"AX7" not in result.stdout and b"[CUSTOM]" in result.stdout
    out = tmp_path / "masked.pdf"
    response = redact(source, out, "--field", "Member")
    assert response.returncode == 0
    assert json.loads(response.stderr)["counts"].get("CUSTOM", 0) >= 1
    assert_solid(render_page(out, 2), (65, 92, 118, 104))


def test_repeated_custom_field_across_pdf_pages(tmp_path):
    source = tmp_path / "continuation.pdf"
    doc = canvas.Canvas(str(source), pagesize=(640, 270))
    for value in ("member_ref=AX7 member_ref=", "BZ9"):
        doc.setFont("Helvetica", 30)
        doc.drawString(40, 135, value)
        doc.showPage()
    doc.save()
    for mode in [[], ["--ocr-all"]]:
        result = run_cli(*mode, "--field", "member_ref", source)
        assert result.returncode == 0 and b"[CUSTOM]" in result.stdout
        assert b"BZ9" not in result.stdout and b"AX7" not in result.stdout
        probe = run_cli(*mode, "--check", "--report", "--field", "member_ref", source)
        assert probe.returncode == 1 and not probe.stdout
        assert json.loads(probe.stderr)["counts"]["CUSTOM"] >= 2


def test_image_only_pdf_consumes_field_once_across_three_pages(tmp_path):
    source, output = tmp_path / "scanned.pdf", tmp_path / "masked.pdf"
    doc = canvas.Canvas(str(source), pagesize=(600, 200))
    for value in ("Member:", "Example", "Public"):
        im = Image.new("RGB", (1200, 400), WHITE)
        ImageDraw.Draw(im).text(
            (100, 95), value, fill=INK, font=ImageFont.load_default(size=100)
        )
        doc.drawImage(ImageReader(im), 0, 0, width=600, height=200)
        doc.showPage()
    doc.save()
    report(redact(source, output, "--field", "Member"), "pdf", {"CUSTOM": 1})
    assert_solid(render_page(output, 2), (65, 71, 149, 89))
    assert render_page(output, 3).crop((65, 71, 149, 89)).getextrema()[2][0] > 30


def test_jp_appi_redacted_pdf_and_check_share_context_across_pages(tmp_path):
    src = tmp_path / "form.pdf"
    dst = tmp_path / "result.pdf"
    doc = canvas.Canvas(str(src), pagesize=(640, 270))
    for row in ("Passport number:", "Alpha", "Diagnosis: Beta", "Room number: 12"):
        doc.setFont("Helvetica", 30)
        doc.drawString(42, 148, row)
        doc.showPage()
    doc.save()
    args = ("--policy", "jp-appi")
    result = run_cli(*args, "--json", src)
    assert result.returncode == 0
    data = json.loads(result.stdout)
    assert data["review"] == ["LINKAGE", "SPECIAL_CARE"]
    assert "Alpha" not in data["text"] and "Beta" not in data["text"]
    assert "[JP_IDENTIFIER]" in data["text"] and "[JP_SENSITIVE]" in data["text"]
    redaction = redact(src, dst, *args)
    assert redaction.returncode == 0 and not redaction.stdout
    report = json.loads(redaction.stderr)
    assert b"Alpha" not in redaction.stderr and b"Beta" not in redaction.stderr
    assert report["policy"] == "jp-appi" and report["review"] == data["review"]
    assert report["counts"]["JP_IDENTIFIER"] and report["counts"]["JP_SENSITIVE"]
    assert_solid(render_page(dst, 2), (45, 106, 101, 115))
    assert_solid(render_page(dst, 3), (205, 106, 240, 115))
    assert render_page(dst, 4).getpixel((130, 115)) == WHITE
    pages = PdfReader(dst).pages
    assert len(pages) == 4 and all(not p.extract_text() for p in pages)


def test_jp_appi_png_whole_line_and_missing_language(tmp_path):
    src, dst = tmp_path / "note.png", tmp_path / "result.png"
    sample(text="Diagnosis: Alpha").save(src)
    args = ("--policy", "jp-appi")
    result = redact(src, dst, *args, "--whole-line")
    assert result.returncode == 0 and b"Alpha" not in result.stderr
    report = json.loads(result.stderr)
    assert report["review"] == ["SPECIAL_CARE"]
    assert report["counts"].get("JP_SENSITIVE")
    with Image.open(dst) as image:
        assert_solid(image, (100, 90, 680, 100))
    missing = tmp_path / "missing.png"
    assert_failure(redact(src, missing, *args, "--lang", "absentFixtureLanguage"))
    assert not missing.exists()
