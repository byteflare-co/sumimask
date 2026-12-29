"""Mask text and files locally with the Sumimask Rust engine."""

import os
import sys
from collections.abc import Sequence
from dataclasses import dataclass, field

from . import _native

__all__ = [
    "MaskError",
    "MaskResult",
    "RedactionReport",
    "mask_bytes",
    "mask_file",
    "mask_text",
    "redact_bytes",
    "redact_file",
]


class MaskError(ValueError):
    """The input could not be processed. No partial result is returned."""


@dataclass(frozen=True)
class MaskResult:
    """A new text artifact. The body is omitted from repr to reduce accidental logging."""

    text: str = field(repr=False)
    format: str
    counts: dict[str, int]
    warnings: list[str]


def _process(data, path, format, terms, fields, lang, ocr_all, encoding, strict):
    if isinstance(terms, str) or isinstance(fields, str):
        raise TypeError("terms and fields must be sequences of strings")
    try:
        return MaskResult(
            *_native.process(
                data, path, format, (terms, fields, lang, ocr_all, encoding, strict)
            )
        )
    except ValueError as error:
        raise MaskError(str(error)) from None


def mask_text(text: str, *, terms: Sequence[str] = (), strict: bool = False) -> str:
    """Replace detected spans and optional literal terms in a string."""
    if not isinstance(text, str):
        raise TypeError("text must be a string")
    try:
        encoded = text.encode("utf-8")
    except UnicodeEncodeError:
        raise MaskError("invalid text encoding") from None
    return mask_bytes(encoded, "txt", terms=terms, strict=strict).text


def mask_bytes(
    data: bytes,
    format: str,
    *,
    terms: Sequence[str] = (),
    fields: Sequence[str] = (),
    lang: str = "eng",
    ocr_all: bool = False,
    encoding: str = "utf-8",
    strict: bool = False,
) -> MaskResult:
    """Mask bytes with an explicit input format, for example 'json' or 'pdf'."""
    if not isinstance(format, str) or not isinstance(data, bytes):
        raise TypeError("provide bytes and a format string")
    return _process(data, None, format, terms, fields, lang, ocr_all, encoding, strict)


def mask_file(
    path: str | os.PathLike[str],
    *,
    format: str | None = None,
    terms: Sequence[str] = (),
    fields: Sequence[str] = (),
    lang: str = "eng",
    ocr_all: bool = False,
    encoding: str = "utf-8",
    strict: bool = False,
) -> MaskResult:
    """Read a local file and return a masked result without modifying the file."""
    return _process(
        None, os.fspath(path), format, terms, fields, lang, ocr_all, encoding, strict
    )


@dataclass(frozen=True)
class RedactionReport:
    """Counts, warnings and output format only. Always review the resulting pixels."""

    format: str
    counts: dict[str, int]
    warnings: list[str]


def _redact(data, path, format, output, terms, fields, lang, strict, whole_line):
    if isinstance(terms, str) or isinstance(fields, str):
        raise TypeError("terms and fields must be sequences of strings")
    try:
        result, fmt, counts, warnings = _native.redact(
            data, path, format, output, (terms, fields, lang, strict, whole_line)
        )
        return result, RedactionReport(fmt, counts, warnings)
    except ValueError as error:
        raise MaskError(str(error)) from None


def redact_file(
    input_path: str | os.PathLike[str],
    output_path: str | os.PathLike[str],
    *,
    terms: Sequence[str] = (),
    fields: Sequence[str] = (),
    lang: str = "eng",
    strict: bool = False,
    whole_line: bool = False,
) -> RedactionReport:
    """Save a new redacted PNG or raster-only PDF without overwriting any file."""
    _, report = _redact(
        None,
        os.fspath(input_path),
        None,
        os.fspath(output_path),
        terms,
        fields,
        lang,
        strict,
        whole_line,
    )
    return report


def redact_bytes(
    data: bytes,
    format: str,
    *,
    terms: Sequence[str] = (),
    fields: Sequence[str] = (),
    lang: str = "eng",
    strict: bool = False,
    whole_line: bool = False,
) -> tuple[bytes, RedactionReport]:
    """Redact an image or PDF entirely in memory and return new bytes and a report."""
    if not isinstance(data, bytes) or not isinstance(format, str):
        raise TypeError("provide bytes and a format string")
    result, report = _redact(
        data, None, format, None, terms, fields, lang, strict, whole_line
    )
    return bytes(result), report


def _main() -> int:
    return _native.cli(["sumimask", *sys.argv[1:]])
