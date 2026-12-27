#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Daniel Scharf
"""Fetch the exact upstream datasets required by the inherited tests."""

import hashlib
import json
import random
import sys
import time
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.request import urlopen


ROOT = Path(__file__).resolve().parent.parent
MANIFEST = json.loads((ROOT / "upstream/test-assets.json").read_text())
RETRYABLE_STATUS_CODES = {408, 429, 500, 502, 503, 504}
MAX_ATTEMPTS = 6


def git_blob_id(data):
    # Git hashes the object header as well as the file bytes.
    header = b"blob " + str(len(data)).encode("ascii") + b"\0"
    return hashlib.sha1(header + data).hexdigest()


def fetch_with_retry(url):
    for attempt in range(1, MAX_ATTEMPTS + 1):
        try:
            with urlopen(url, timeout=60) as response:
                return response.read()
        except HTTPError as exc:
            if exc.code not in RETRYABLE_STATUS_CODES or attempt == MAX_ATTEMPTS:
                raise
            retry_after = exc.headers.get("Retry-After") if exc.headers else None
            delay = None
            if retry_after and retry_after.isdigit():
                delay = min(30.0, float(retry_after))
            if delay is None:
                delay = min(30.0, (2 ** (attempt - 1)) + random.uniform(0.0, 1.0))
            print(
                f"Transient HTTP {exc.code} fetching {url} (attempt {attempt}/{MAX_ATTEMPTS}); retrying in {delay:.1f}s",
                file=sys.stderr,
            )
            time.sleep(delay)
        except (URLError, TimeoutError) as exc:
            if attempt == MAX_ATTEMPTS:
                raise
            delay = min(30.0, (2 ** (attempt - 1)) + random.uniform(0.0, 1.0))
            print(
                f"Transient network error fetching {url} ({exc}; attempt {attempt}/{MAX_ATTEMPTS}); retrying in {delay:.1f}s",
                file=sys.stderr,
            )
            time.sleep(delay)
    raise RuntimeError(f"Exhausted retries fetching {url}")


def main():
    for asset in MANIFEST["files"]:
        relative = Path(asset["path"])
        if relative.is_absolute() or ".." in relative.parts or relative.parts[0] != "assets":
            raise ValueError(f"Invalid asset path: {relative}")
        destination = ROOT / relative
        expected = asset["gitBlobSha1"]
        if destination.is_file() and git_blob_id(destination.read_bytes()) == expected:
            print(f"Verified {relative}")
            continue
        url = f"https://raw.githubusercontent.com/y-crdt/y-crdt/{MANIFEST['commit']}/{relative.as_posix()}"
        data = fetch_with_retry(url)
        if git_blob_id(data) != expected:
            raise ValueError(f"Upstream asset hash mismatch: {relative}")
        destination.parent.mkdir(parents=True, exist_ok=True)
        destination.write_bytes(data)
        print(f"Fetched and verified {relative}")


if __name__ == "__main__":
    main()
