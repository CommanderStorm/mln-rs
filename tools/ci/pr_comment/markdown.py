"""Markdown escaping, URL sanitization, and byte-delta formatting helpers."""

from __future__ import annotations

import urllib.parse

PAGES_HOST = "mln-rs.pages.dev"
RAW_HOST = "raw.githubusercontent.com"


def escape_md(text: str) -> str:
    """Escape untrusted text for safe inclusion inside Markdown tables/links."""
    return (
        text.replace("\\", "\\\\")
        .replace("|", "\\|")
        .replace("[", "\\[")
        .replace("]", "\\]")
        .replace("<", "&lt;")
        .replace(">", "&gt;")
        .replace("\r", " ")
        .replace("\n", " ")
    )


def literal_md(text: str) -> str:
    """Untrusted text as literal Markdown: every character that could format,
    link or mention escaped, and line breaks flattened."""
    out: list[str] = []
    for ch in text.replace("\r", " ").replace("\n", " "):
        if ch == "<":
            out.append("&lt;")
        elif ch == ">":
            out.append("&gt;")
        elif ch == "&":
            out.append("&amp;")
        elif ch in "\\`*_{}[]()#+-.!|~@:$":
            out.append("\\" + ch)
        else:
            out.append(ch)
    return "".join(out)


def sanitize_preview_url(url: str | None) -> str | None:
    """Allow only HTTPS URLs hosted on mln-rs.pages.dev."""
    if not url or not isinstance(url, str):
        return None
    cleaned = url.strip()
    parsed = urllib.parse.urlparse(cleaned)
    if parsed.scheme != "https" or not parsed.hostname:
        return None
    host = parsed.hostname.lower()
    if host != PAGES_HOST and not host.endswith(f".{PAGES_HOST}"):
        return None
    if parsed.username or parsed.password:
        return None
    if any(ch in cleaned for ch in " \t\r\n<>()[]"):
        return None
    return cleaned


def sanitize_raw_url(url: object) -> str | None:
    """Allow only HTTPS URLs of raw.githubusercontent.com that need no escaping in HTML."""
    if not isinstance(url, str):
        return None
    parsed = urllib.parse.urlparse(url)
    if parsed.scheme != "https" or parsed.hostname != RAW_HOST or parsed.username or parsed.password:
        return None
    if any(ch in url for ch in " \t\r\n<>()[]\"'`"):
        return None
    return url


def format_kib(num_bytes: int) -> str:
    """Format byte counts in KiB with one decimal place, matching binary-size."""
    tenths = round(abs(num_bytes) / 102.4)
    sign = "-" if num_bytes < 0 else ""
    return f"{sign}{tenths // 10:,}.{tenths % 10} KiB"


def format_delta(base: int, current: int) -> str:
    """Format a signed byte delta and percentage."""
    diff = current - base
    if diff == 0:
        return "0 B (0.0%)"
    sign = "+" if diff > 0 else "-"
    magnitude = format_kib(abs(diff)) if abs(diff) >= 1024 else f"{abs(diff):,} B"
    if base == 0:
        return f"{sign}{magnitude} (new)"
    pct = 100.0 * abs(diff) / base
    return f"{sign}{magnitude} ({sign}{pct:.1f}%)"
