"""End-to-end checks with synthetic text only."""

import concurrent.futures
import json
import os
import shutil
import stat
import subprocess
from pathlib import Path

import pytest
from sumimask import MaskError, mask_bytes, mask_file, mask_text

CLI = Path("target/debug/sumimask").absolute()
EMAIL = "demo@example.org"


def run(*args, data=b"", binary=CLI):
    return subprocess.run(
        [binary, *args], input=data, capture_output=True, check=False, timeout=15
    )


def test_identical_interfaces(tmp_path):
    path = tmp_path / "source.csv"
    path.write_bytes(
        "氏名,email,visit_code\n見本 太郎,demo@example.org,private\n".encode()
    )
    expected = mask_file(path, fields=["visitCode"])
    result = mask_bytes(path.read_bytes(), "csv", fields=["visitCode"])
    assert result == expected
    assert result.text == "氏名,email,visit_code\n[NAME],[EMAIL],[CUSTOM]\n"
    assert result.text not in repr(result)
    for binary in (CLI, shutil.which("sumimask")):
        assert binary
        for args in (["--format", "csv"], ["--", path]):
            proc = run(
                "--json",
                "--field",
                "visitCode",
                *args,
                data=path.read_bytes(),
                binary=binary,
            )
            assert proc.returncode == 0 and not proc.stderr
            assert json.loads(proc.stdout) == vars(result)


def test_check_and_report_never_print_the_body():
    for data, code in [(b"ordinary text", 0), (EMAIL.encode(), 1)]:
        proc = run("--report", "--check", data=data)
        assert proc.returncode == code and not proc.stdout and data not in proc.stderr
        assert json.loads(proc.stderr)["counts"] == ({"EMAIL": 1} if code else {})
    assert run("--check", "--json", data=EMAIL.encode()).returncode == 2


def test_dictionary_and_pipe(tmp_path):
    terms = tmp_path / "local.txt"
    terms.write_bytes("架空社\nA+B\n".encode())
    text = "架空社 A+B " + EMAIL
    proc = run("--terms-file", terms, "-", data=text.encode())
    expected = "[CUSTOM] [CUSTOM] [EMAIL]"
    assert proc.returncode == 0 and proc.stdout.decode() == expected
    assert mask_text(text, terms=["架空社", "A+B"]) == expected
    assert mask_text(expected, terms=["架空社", "A+B"]) == expected
    with pytest.raises(TypeError):
        mask_text(text, terms="A+B")


def test_rejects_fifos_without_waiting_for_a_writer(tmp_path):
    pipe = tmp_path / "input.txt"
    os.mkfifo(pipe)
    for args in ([pipe], ["--terms-file", pipe]):
        proc = run(*args)
        assert proc.returncode == 2 and not proc.stdout


def test_new_file_atomic_no_clobber_and_private_mode(tmp_path):
    path = tmp_path / "input.txt"
    path.write_text(EMAIL, encoding="utf-8")
    dest = tmp_path / "out.txt"
    link = tmp_path / "link.txt"
    link.symlink_to(path)
    assert run(path, "-o", path).returncode == 2
    assert run(path, "-o", link).returncode == 2
    with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
        procs = list(pool.map(lambda _: run(path, "--report", "-o", dest), range(2)))
    assert sorted(p.returncode for p in procs) == [0, 2]
    assert all(not p.stdout for p in procs)
    assert stat.S_IMODE(dest.stat().st_mode) & 0o077 == 0
    assert path.read_text() == EMAIL and dest.read_text() == "[EMAIL]"
    assert set(tmp_path.iterdir()) == {path, link, dest}


@pytest.mark.parametrize(
    "fmt", ["mp3", "mp4", "unknown", "jsonl", "docx", "xlsx", "png", "pdf"]
)
def test_failure_leaves_no_partial_artifacts_or_echo(tmp_path, fmt):
    source = tmp_path / f"{EMAIL}.{fmt}"
    original = b'{"email":"demo@example.org"}\nprivate'
    source.write_bytes(original)
    dest = tmp_path / "out.txt"
    proc = run(source, "-o", dest)
    assert proc.returncode == 2 and not proc.stdout
    assert EMAIL.encode() not in proc.stderr and b"private" not in proc.stderr
    assert list(tmp_path.iterdir()) == [source] and source.read_bytes() == original
    with pytest.raises(MaskError) as error:
        mask_file(source)
    assert EMAIL not in str(error.value)
    source.write_text('{"email":"demo@example.org"}\n', encoding="utf-8")
    assert run(source, "-f", "jsonl", "-o", dest).returncode == 0
    assert EMAIL not in dest.read_text()


def test_no_tools_needed_for_text_and_no_input_in_argument_errors():
    proc = subprocess.run(
        [CLI],
        input=EMAIL.encode(),
        env={**os.environ, "PATH": ""},
        capture_output=True,
        check=False,
    )
    assert proc.stdout == b"[EMAIL]" and not proc.stderr
    error = run("--" + EMAIL)
    assert error.returncode == 2 and EMAIL.encode() not in error.stderr


def test_invalid_encoding_and_input_limits():
    for data in [b"demo@example.org\x00", b"\xff", b"x" * (4 * 1024 * 1024 + 1)]:
        proc = run(data=data)
        assert proc.returncode == 2 and not proc.stdout
    with pytest.raises(MaskError):
        mask_bytes(b"incomplete", "pdf", lang="../invalid")


def test_invalid_unicode_does_not_echo_source():
    with pytest.raises(MaskError, match="invalid text encoding") as exc:
        mask_text("PrivateCanary\ud800")
    assert "Canary" not in str(exc.value)


def test_mismatched_table_and_document_destinations(tmp_path):
    for extension in ["csv", "tsv", "xlsx", "docx", "odt", "pptx"]:
        output = tmp_path / f"output.{extension}"
        result = run("--format", "txt", "-o", output, data=b"=1+2")
        assert result.returncode == 2 and not output.exists() and not result.stdout


def test_jp_appi_check_and_report_separate_review_from_replacements(tmp_path):
    value = b"PrivateFixture"
    for source, expected, counts, review in [
        (b"fixture", 0, {}, []),
        ("宿泊日 8月12日 302号室".encode(), 1, {}, ["LINKAGE"]),
        ("病歴：".encode() + value, 1, {"JP_SENSITIVE": 1}, ["SPECIAL_CARE"]),
        ("病歴：[JP_SENSITIVE]".encode(), 1, {}, ["SPECIAL_CARE"]),
        ("旅券番号：".encode() + value, 1, {"JP_IDENTIFIER": 1}, []),
    ]:
        args = ("--policy", "jp-appi")
        result = run(*args, "--report", "--check", data=source)
        assert result.returncode == expected and not result.stdout
        report = json.loads(result.stderr)
        assert set(report) == {"format", "counts", "policy", "review", "warnings"}
        assert report["counts"] == counts and report["review"] == review
        assert report["policy"] == "jp-appi" and report["warnings"]
        assert source not in result.stderr and value not in result.stderr
        body = run(*args, "--json", data=source)
        assert body.returncode == 0 and not body.stderr and value not in body.stdout
        obj = json.loads(body.stdout)
        assert isinstance(obj.pop("text"), str) and obj == report
    legacy = run("--check", "--report", data="宿泊日".encode())
    assert legacy.returncode == 0 and set(json.loads(legacy.stderr)) == {
        "format",
        "counts",
        "warnings",
    }
    normal = run("--policy", "jp-appi", data="302号室".encode())
    assert b"LINKAGE" in normal.stderr and "302号室" == normal.stdout.decode()
    dst = tmp_path / "out.txt"
    bad = run("--policy", "invalid-canary", "-o", dst, data=value)
    assert bad.returncode == 2 and not dst.exists() and not bad.stdout
    assert b"invalid-canary" not in bad.stderr and value not in bad.stderr
