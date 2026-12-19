#!/usr/bin/env python3
"""
Cut clips from a source video based on timestamp pairs listed in a
text file.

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
TIMESTAMP_FILE = Path("timestamps.txt")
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

    return Path(video_name), pairs


def run_ffmpeg_clip(original_video: Path, start_time: str, end_time: str, output_path: Path):
    cmd = [
        "ffmpeg",
        "-i", str(original_video),
        "-ss", start_time,
        "-to", end_time,
        "-vcodec", "copy",
        "-acodec", "copy",
        str(output_path),
    ]
    subprocess.run(cmd, check=True)


def main():
    if not TIMESTAMP_FILE.exists():
        print(f"Timestamp file not found: {TIMESTAMP_FILE}")
        sys.exit(1)

    try:
        original_video, pairs = read_config(TIMESTAMP_FILE)
    except ValueError as exc:
        print(f"Error: {exc}")
        sys.exit(1)

    if not original_video.exists():
        print(f"Original video not found: {original_video}")
        sys.exit(1)

    basename = original_video.stem
    extension = original_video.suffix

    print()
    print(f"Original file: {original_video}")
    print(f"Timestamp file: {TIMESTAMP_FILE}")

    for count, (start_time, end_time) in enumerate(pairs, start=1):
        output_path = Path(f"{basename}_{count}{extension}")

        print()
        print(f"[{count}] Clip generating...")
        print(f"  - START: {start_time}")
        print(f"  - END: {end_time}")
        print(f"  - SAVE: {output_path}")

        try:
            run_ffmpeg_clip(original_video, start_time, end_time, output_path)
        except subprocess.CalledProcessError as exc:
            print(f"  - ffmpeg failed for clip {count}: {exc}")

    print()
    print("Done.")


if __name__ == "__main__":
    main()
