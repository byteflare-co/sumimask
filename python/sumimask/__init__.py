"""Mask text and files locally with the Sumimask Rust engine."""

import os
import sys
from collections.abc import Sequence
from dataclasses import dataclass, field

from . import _native

__all__ = [
    "MaskError",
    "MaskResult",
    "PolicyMaskResult",
    "PolicyRedactionReport",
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


@dataclass(frozen=True)
class PolicyMaskResult(MaskResult):
    """Additional metadata present only when a policy was selected."""

    policy: str
    review: list[str]


def _process(
    data, path, format, terms, fields, lang, ocr_all, encoding, strict, policy
):
    if isinstance(terms, str) or isinstance(fields, str):
        raise TypeError("terms and fields must be sequences of strings")
    try:
        *result, selected, review = _native.process(
            data,
            path,
            format,
            (terms, fields, lang, ocr_all, encoding, strict, policy),
        )
        if selected is not None:
            return PolicyMaskResult(*result, selected, review)
        return MaskResult(*result)
    except ValueError as error:
        raise MaskError(str(error)) from None


def mask_text(
    text: str,
    *,
    terms: Sequence[str] = (),
    strict: bool = False,
    policy: str | None = None,
) -> str:
    """Replace detected spans and optional literal terms in a string.

    Use ``mask_bytes(text.encode("utf-8"), "txt", policy="jp-appi")``
    to receive policy review codes alongside the masked text.
    """
    if not isinstance(text, str):
        raise TypeError("text must be a string")
    try:
        encoded = text.encode("utf-8")
    except UnicodeEncodeError:
        raise MaskError("invalid text encoding") from None
    return mask_bytes(encoded, "txt", terms=terms, strict=strict, policy=policy).text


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
    policy: str | None = None,
) -> MaskResult | PolicyMaskResult:
    """Mask bytes with an explicit input format, for example 'json' or 'pdf'."""
    if not isinstance(format, str) or not isinstance(data, bytes):
        raise TypeError("provide bytes and a format string")
    return _process(
        data, None, format, terms, fields, lang, ocr_all, encoding, strict, policy
    )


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
    policy: str | None = None,
) -> MaskResult | PolicyMaskResult:
    """Read a local file and return a masked result without modifying the file."""
    return _process(
        None,
        os.fspath(path),
        format,
        terms,
        fields,
        lang,
        ocr_all,
        encoding,
        strict,
        policy,
    )


@dataclass(frozen=True)
class RedactionReport:
    """Output format, counts, warnings and policy review codes. Review the resulting pixels."""

    format: str
    counts: dict[str, int]
    warnings: list[str]


@dataclass(frozen=True)
class PolicyRedactionReport(RedactionReport):
    """Additional metadata present only when a policy was selected."""

    policy: str
    review: list[str]


def _redact(
    data, path, format, output, terms, fields, lang, strict, whole_line, policy
):
    if isinstance(terms, str) or isinstance(fields, str):
        raise TypeError("terms and fields must be sequences of strings")
    try:
        result, *report_fields, selected, review = _native.redact(
            data,
            path,
            format,
            output,
            (terms, fields, lang, strict, whole_line, policy),
        )
        if selected is not None:
            return result, PolicyRedactionReport(*report_fields, selected, review)
        return result, RedactionReport(*report_fields)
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
    policy: str | None = None,
) -> RedactionReport | PolicyRedactionReport:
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
        policy,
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
    policy: str | None = None,
) -> tuple[bytes, RedactionReport | PolicyRedactionReport]:
    """Redact an image or PDF entirely in memory and return new bytes and a report."""
    if not isinstance(data, bytes) or not isinstance(format, str):
        raise TypeError("provide bytes and a format string")
    result, report = _redact(
        data, None, format, None, terms, fields, lang, strict, whole_line, policy
    )
    return bytes(result), report


def _main() -> int:
    return _native.cli(["sumimask", *sys.argv[1:]])
