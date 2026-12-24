"""Text cleanup, truncation and deterministic segmentation for speech."""
from __future__ import annotations

import re
from typing import Optional

from . import config

_TRIM_CHARS = " \t\r\n\f\v"
_SENTENCE_PUNCT = set("。！？!?；;….")
_END_PUNCT = ("。", "！", "？", "!", "?", "；", ";", "…", ".", ",", "，", ":", "：")
_URL_BODY = r"[A-Za-z0-9_\-\.~:/?#@!$&'()*+,;=]+"
_FENCED_BLOCK_WITH_LANG = re.compile(r"```[^\n]*\n.*?```", re.DOTALL)
_FENCED_BLOCK = re.compile(r"```.*?```", re.DOTALL)
_MD_IMAGE = re.compile(r"!\[([^\]]*)\]\([^)]*\)")
_MD_LINK = re.compile(r"\[([^\]]*)\]\([^)]*\)")
_URL_PATTERNS = (
    re.compile(r"https?://" + _URL_BODY),
    re.compile(r"ftp://" + _URL_BODY),
    re.compile(r"www\." + _URL_BODY),
)
_LINE_QUOTE = re.compile(r"^[ \t\f\v]*>[ \t\f\v]*")
_LINE_HEADING = re.compile(r"^[ \t\f\v]*#+[ \t\f\v]*")
_LINE_BULLET = re.compile(r"^[ \t\f\v]*[-*+][ \t\f\v]+")
_LINE_NUMBER = re.compile(r"^[ \t\f\v]*\d+[.)][ \t\f\v]+")
_LINE_SEPARATOR = re.compile(r"^[ \t\f\v]*[-*_]+[ \t\f\v]*$")
_TABLE_SEPARATOR = re.compile(r"^[ \t\f\v|:\-]+$")
_WHITESPACE = re.compile(r"[ \t\r\n\f\v]+")

_SEGMENT_SENTENCE_PUNCT = set("。！？!?；;….")
_SEGMENT_CLAUSE_PUNCT = set("，,、：:")
_SEGMENT_CLOSERS = set("”’）】」』)]}")
_SEGMENT_CLOSERS.add('"')
_SEGMENT_CLOSERS.add("'")


def _trim(value: str) -> str:
    return value.strip(_TRIM_CHARS)


def clean_text(text: Optional[str]) -> str:
    """Strip Markdown, code fences, links and bare URLs, keeping spoken prose.

    Whitespace is collapsed to single spaces. Mirrors the previous device-side
    cleanup so replies read the same way.
    """
    if not isinstance(text, str):
        return ""
    text = text.replace("\r\n", "\n").replace("\r", "\n")
    text = _FENCED_BLOCK_WITH_LANG.sub(" ", text)
    text = _FENCED_BLOCK.sub(" ", text)
    text = _MD_IMAGE.sub(r"\1", text)
    text = _MD_LINK.sub(r"\1", text)
    for pattern in _URL_PATTERNS:
        text = pattern.sub(" ", text)

    parts: list[str] = []
    for line in text.split("\n"):
        current = _LINE_QUOTE.sub("", line)
        current = _LINE_HEADING.sub("", current)
        current = _LINE_BULLET.sub("", current)
        current = _LINE_NUMBER.sub("", current)
        separator = bool(_LINE_SEPARATOR.match(current)) or (
            "|" in current and bool(_TABLE_SEPARATOR.match(current))
        )
        if not separator:
            current = current.replace("|", " ")
            current = current.replace("**", "").replace("__", "").replace("~~", "")
            current = current.replace("`", "").replace("*", "")
            current = _trim(current)
            if current:
                parts.append(current)

    joined = " ".join(parts)
    joined = "".join(" " if ord(ch) < 32 or ord(ch) == 127 else ch for ch in joined)
    return _trim(_WHITESPACE.sub(" ", joined))


def truncate_chars(text: str, limit: int) -> str:
    """Clip to at most ``limit`` characters, preferring a sentence/word cut."""
    if limit < 1 or not text:
        return ""
    total = 0
    end = 0
    last_sentence_end: Optional[int] = None
    last_sentence_chars = 0
    last_space_end: Optional[int] = None
    last_space_chars = 0
    for index, char in enumerate(text):
        if total >= limit:
            break
        total += 1
        end = index + 1
        if char in _SENTENCE_PUNCT:
            last_sentence_end = end
            last_sentence_chars = total
        elif char in (" ", "\t", "\n"):
            last_space_end = end
            last_space_chars = total
    else:
        return _trim(text)

    min_keep = max(1, (limit * 2) // 5)
    if last_sentence_end is not None and last_sentence_chars >= min_keep:
        return _trim(text[:last_sentence_end])
    if last_space_end is not None and last_space_chars >= min_keep:
        return _trim(text[:last_space_end])
    return _trim(text[:end])


def ends_with_punctuation(value: str) -> bool:
    return any(value.endswith(mark) for mark in _END_PUNCT)


def build_spoken_text(text: str, label: Optional[str], max_chars: int) -> str:
    """Compose the text sent to TTS: optional label first, then clean body.

    The user question is never sent here. Returns an empty string when there is
    no speakable body after cleanup.
    """
    body = clean_text(text)
    if not body:
        return ""
    body = truncate_chars(body, max_chars)
    prefix = clean_text(label)
    if not prefix:
        return body
    prefix = truncate_chars(prefix, config.LABEL_MAX_CHARS)
    if not ends_with_punctuation(prefix):
        prefix += "。"
    return prefix + body


def _segment_cut(text: str, start: int, limit: int) -> int:
    length = len(text)
    hard_end = min(length, start + limit)
    if hard_end >= length:
        return length
    # Ignore very early punctuation so a short label or opening phrase does not
    # become an isolated chunk; prefer a natural boundary in the back half.
    lower = min(hard_end, start + max(1, limit // 2))
    for puncts in (_SEGMENT_SENTENCE_PUNCT, _SEGMENT_CLAUSE_PUNCT):
        found: Optional[int] = None
        for index in range(lower, hard_end):
            if text[index] in puncts:
                cut = index + 1
                while cut < hard_end and text[cut] in _SEGMENT_CLOSERS:
                    cut += 1
                found = cut
        if found is not None:
            return found
    for index in range(hard_end - 1, lower - 1, -1):
        if text[index].isspace() and index > start:
            return index
    return hard_end


def split_spoken_segments(text: str) -> list[str]:
    """Split cleaned spoken text into ordered chunks without dropping words."""
    normalized = _trim(text)
    if not normalized:
        return []
    segments: list[str] = []
    position = 0
    length = len(normalized)
    while position < length:
        while position < length and normalized[position] in _TRIM_CHARS:
            position += 1
        if position >= length:
            break
        limit = config.FIRST_SEGMENT_CHARS if not segments else config.SEGMENT_CHARS
        cut = _segment_cut(normalized, position, limit)
        if cut <= position:
            cut = min(length, position + 1)
        piece = normalized[position:cut].strip(_TRIM_CHARS)
        if piece:
            segments.append(piece)
        position = cut
    return segments
