"""Mask text and files locally with the Sumimask Rust engine."""

import os
import sys
from collections.abc import Sequence
from dataclasses import dataclass, field

from . import _native

__all__ = ["MaskError", "MaskResult", "mask_bytes", "mask_file", "mask_text"]


class MaskError(ValueError):
    """The input could not be processed. No partial result is returned."""


@dataclass(frozen=True)
class MaskResult:
    """A new text artifact. The body is omitted from repr to reduce accidental logging."""

    text: str = field(repr=False)
    format: str
    counts: dict[str, int]
    warnings: list[str]


def _process(data, path, format, terms, fields, lang, ocr_all, encoding):
    if isinstance(terms, str) or isinstance(fields, str):
        raise TypeError("terms and fields must be sequences of strings")
    try:
        return MaskResult(
            *_native.process(
                data, path, format, (terms, fields, lang, ocr_all, encoding)
            )
        )
    except ValueError as error:
        raise MaskError(str(error)) from None


def mask_text(text: str, *, terms: Sequence[str] = ()) -> str:
    """Replace detected spans and optional literal terms in a string."""
    if not isinstance(text, str):
        raise TypeError("text must be a string")
    return mask_bytes(text.encode("utf-8"), "txt", terms=terms).text


def mask_bytes(
    data: bytes,
    format: str,
    *,
    terms: Sequence[str] = (),
    fields: Sequence[str] = (),
    lang: str = "eng",
    ocr_all: bool = False,
    encoding: str = "utf-8",
) -> MaskResult:
    """Mask bytes with an explicit input format, for example 'json' or 'pdf'."""
    if not isinstance(format, str) or not isinstance(data, bytes):
        raise TypeError("provide bytes and a format string")
    return _process(data, None, format, terms, fields, lang, ocr_all, encoding)


def mask_file(
    path: str | os.PathLike[str],
    *,
    format: str | None = None,
    terms: Sequence[str] = (),
    fields: Sequence[str] = (),
    lang: str = "eng",
    ocr_all: bool = False,
    encoding: str = "utf-8",
) -> MaskResult:
    """Read a local file and return a masked result without modifying the file."""
    return _process(
        None, os.fspath(path), format, terms, fields, lang, ocr_all, encoding
    )


def _main() -> int:
    return _native.cli(["sumimask", *sys.argv[1:]])
