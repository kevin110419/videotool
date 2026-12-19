#!/usr/bin/env python3
"""
1. Cut clips from a source video based on timestamp pairs listed in a
   text file.
2. Concatenate the generated clips into a single output video.

All files (timestamp file, source video, clips, merged output) are
expected to live in the same folder.

Usage:
    python cut_and_merge.py [folder]

If no folder is given, VIDEO_FOLDER below is used.

Timestamp file format:
    Line 1:      original video filename (e.g. 260710.mp4)
    Line 2+:     two HHMMSS values per line (start end), e.g.:
                 001230 002500
                 003000 004512
"""

import subprocess
import sys
from pathlib import Path

# --- Configuration ---
VIDEO_FOLDER = Path(".")
TIMESTAMP_FILENAME = "timestamps.txt"
CONCAT_LIST_FILENAME = "merge.txt"
MERGED_OUTPUT_FILENAME = "output.mp4"
# ----------------------


def parse_hhmmss(raw: str) -> str:
    """Convert an 'HHMMSS' string (no separators) into 'HH:MM:SS' for ffmpeg."""
    if len(raw) != 6 or not raw.isdigit():
        raise ValueError(f"Invalid timestamp format: '{raw}' (expected HHMMSS)")
    return f"{raw[0:2]}:{raw[2:4]}:{raw[4:6]}"


def read_config(timestamp_file: Path):
    """
    Read the timestamp file. The first line is the original video
    filename; the remaining lines are start/end timestamp pairs.
    """
    with timestamp_file.open("r", encoding="utf-8") as f:
        lines = f.readlines()

    if not lines or not lines[0].strip():
        raise ValueError("First line must contain the original video filename")

    video_name = lines[0].strip()

    pairs = []
    for line_number, line in enumerate(lines[1:], start=2):
        line = line.strip()
        if not line:
            continue
        parts = line.split()
        if len(parts) != 2:
            raise ValueError(
                f"Line {line_number}: expected 2 values, got {len(parts)} ('{line}')"
            )
        start_raw, end_raw = parts
        pairs.append((parse_hhmmss(start_raw), parse_hhmmss(end_raw)))

    return video_name, pairs


def cut_clips(original_video: Path, pairs, folder: Path, basename: str, extension: str):
    """
    Cut one clip per timestamp pair, saved inside `folder`. Returns the
    list of successfully created clip paths, in generation order (used
    directly for merging, so no separate numeric sort step is needed
    afterward).
    """
    clip_paths = []

    for count, (start_time, end_time) in enumerate(pairs, start=1):
        output_path = folder / f"{basename}_{count}{extension}"

        print()
        print(f"[{count}] Clip generating...")
        print(f"  - START: {start_time}")
        print(f"  - END: {end_time}")
        print(f"  - SAVE: {output_path}")

        cmd = [
            "ffmpeg",
            "-i", str(original_video),
            "-ss", start_time,
            "-to", end_time,
            "-vcodec", "copy",
            "-acodec", "copy",
            str(output_path),
        ]

        try:
            subprocess.run(cmd, check=True)
            clip_paths.append(output_path)
        except subprocess.CalledProcessError as exc:
            print(f"  - ffmpeg failed for clip {count}: {exc}")

    return clip_paths


def write_concat_list(clip_paths, list_file: Path):
    with list_file.open("w", encoding="utf-8") as f:
        for path in clip_paths:
            # ffmpeg concat demuxer format: file 'path'
            # Use an absolute path: ffmpeg resolves relative paths in
            # the list file relative to the list file's own folder,
            # not the current working directory, which would double
            # up the folder prefix here (e.g. "0/0/clip.ts").
            # Single quotes inside the path must be escaped as '\''.
            escaped = str(path.resolve()).replace("'", "'\\''")
            f.write(f"file '{escaped}'\n")


def merge_clips(clip_paths, list_file: Path, merged_output: Path):
    if not clip_paths:
        print("No clips available to merge.")
        return

    write_concat_list(clip_paths, list_file)

    cmd = [
        "ffmpeg",
        "-f", "concat",
        "-safe", "0",
        "-i", str(list_file),
        "-c", "copy",
        str(merged_output),
    ]

    print()
    print(f"Merging {len(clip_paths)} clip(s) into {merged_output}...")
    try:
        subprocess.run(cmd, check=True)
    finally:
        # list_file is only a temporary intermediate for the concat step
        list_file.unlink(missing_ok=True)


def main():
    folder = Path(sys.argv[1]) if len(sys.argv) > 1 else VIDEO_FOLDER

    if not folder.is_dir():
        print(f"Folder not found: {folder}")
        sys.exit(1)

    timestamp_file = folder / TIMESTAMP_FILENAME
    concat_list_file = folder / CONCAT_LIST_FILENAME
    merged_output_file = folder / MERGED_OUTPUT_FILENAME

    if not timestamp_file.exists():
        print(f"Timestamp file not found: {timestamp_file}")
        sys.exit(1)

    try:
        video_name, pairs = read_config(timestamp_file)
    except ValueError as exc:
        print(f"Error: {exc}")
        sys.exit(1)

    original_video = folder / video_name

    if not original_video.exists():
        print(f"Original video not found: {original_video}")
        sys.exit(1)

    if not pairs:
        print("No timestamp pairs found.")
        sys.exit(1)

    basename = original_video.stem
    extension = original_video.suffix

    print()
    print(f"Original file: {original_video}")
    print(f"Timestamp file: {timestamp_file}")

    clip_paths = cut_clips(original_video, pairs, folder, basename, extension)

    merge_clips(clip_paths, concat_list_file, merged_output_file)

    print()
    print("Done.")


if __name__ == "__main__":
    main()
