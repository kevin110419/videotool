#!/usr/bin/env python3
"""
Recursively collect video files from a folder, sort them so that
trailing numbers in filenames are ordered numerically (not
lexicographically), write an ffmpeg concat list, then run ffmpeg to
merge them.

Usage:
    python merge_videos.py [folder]

If no folder is given, SOURCE_DIR below is used.
"""

import re
import subprocess
import sys
from pathlib import Path

# --- Configuration ---
SOURCE_DIR = Path(".")
VIDEO_EXTENSIONS = {".mp4", ".avi", ".mkv", ".mov", ".webm", ".ts"}
CONCAT_LIST_FILENAME = "merge.txt"
MERGED_OUTPUT_FILENAME = "output.mp4"
# ----------------------

# Matches a trailing run of digits at the end of the filename stem
TRAILING_DIGITS = re.compile(r"(\d+)$")


def sort_key(path: Path):
    """
    Build a sort key: non-digit prefix first (alphabetical grouping),
    then the trailing numeric part as an int (correct numeric order).
    """
    stem = path.stem
    match = TRAILING_DIGITS.search(stem)
    if match:
        prefix = stem[: match.start()]
        number = int(match.group(1))
    else:
        prefix = stem
        number = -1  # files without a trailing number sort first
    return (prefix, number, path.suffix.lower())


def collect_video_files(root: Path):
    files = [
        p for p in root.rglob("*")
        if p.is_file() and p.suffix.lower() in VIDEO_EXTENSIONS
    ]
    files.sort(key=sort_key)
    return files


def write_concat_list(files, list_file: Path):
    with list_file.open("w", encoding="utf-8") as f:
        for path in files:
            # ffmpeg concat demuxer format: file 'path'
            # Use an absolute path: ffmpeg resolves relative paths in
            # the list file relative to the list file's own folder,
            # not the current working directory, which would double
            # up the folder prefix here (e.g. "0/0/clip.ts").
            # Single quotes inside the path must be escaped as '\''.
            escaped = str(path.resolve()).replace("'", "'\\''")
            f.write(f"file '{escaped}'\n")


def run_ffmpeg(list_file: Path, output_video: Path):
    cmd = [
        "ffmpeg",
        "-f", "concat",
        "-safe", "0",
        "-i", str(list_file),
        "-c", "copy",
        str(output_video),
    ]
    subprocess.run(cmd, check=True)


def main():
    root = Path(sys.argv[1]) if len(sys.argv) > 1 else SOURCE_DIR

    if not root.is_dir():
        print(f"Folder not found: {root}")
        sys.exit(1)

    files = collect_video_files(root)

    if not files:
        print(f"No video files found in: {root}")
        sys.exit(1)

    list_file = root / CONCAT_LIST_FILENAME
    output_video = root / MERGED_OUTPUT_FILENAME

    write_concat_list(files, list_file)

    print(f"{len(files)} file(s) sorted for concat:")
    for path in files:
        print(f"  {path}")

    run_ffmpeg(list_file, output_video)


if __name__ == "__main__":
    main()
