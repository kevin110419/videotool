r"""
faster-whisper 기반 SRT 자막 생성 스크립트

요구사항:
    pip install faster-whisper

사용법:
    # 단일 파일 (기본 모델: large-v3-turbo)
    python stt.py video.mp4
    python stt.py video.mp4 --language ja

    # 폴더 내 전체 처리
    python stt.py /path/to/folder
    python stt.py /path/to/folder --language ja

    # 다른 모델 사용 (별칭 또는 HF repo id / 로컬 CT2 모델 폴더 경로)
    python stt.py video.mp4 --model large-v3
    python stt.py video.mp4 --model medium
    python stt.py video.mp4 --model "D:/models/my-custom-ct2-model"

    # models.ini로 별칭 커스터마이징 (translate_srt.py의 models.ini와 동일한 방식)
    python stt.py video.mp4 --model my-alias --models-ini D:\config\models.ini

    # 사용 가능한 모델 별칭 목록 확인
    python stt.py --list-models

    # 출력 경로 지정
    python stt.py video.mp4 --output D:\subtitles
    python stt.py /path/to/folder --output D:\subtitles

    # 공통 옵션
    python stt.py /path/to/folder --device cpu --compute-type int8
"""

import argparse
import configparser
import os
import sys
import time
from pathlib import Path

CUDA12_BIN = r'C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v12.9\bin'
os.environ['PATH'] = CUDA12_BIN + os.pathsep + os.environ['PATH']

from faster_whisper import WhisperModel

os.environ['KMP_DUPLICATE_LIB_OK'] = 'TRUE'
# ─────────────────────────────────────────────
# 상수
# ─────────────────────────────────────────────

VIDEO_EXTENSIONS = {
    ".mp4", ".mkv", ".avi", ".mov", ".wmv",
    ".flv", ".webm", ".m4v", ".ts", ".mts",
    ".m2ts", ".mpeg", ".mpg", ".vob",
}

# 자주 쓰는 모델 별칭 → faster-whisper용 모델 식별자
# (HF repo id 또는 faster-whisper 내장 shorthand. large-v3/medium 등은
#  faster-whisper가 자동으로 Systran 공식 CT2 변환 repo에서 다운로드합니다.)
BUILTIN_MODEL_ALIASES: dict[str, str] = {
    "large-v3-turbo":   "deepdml/faster-whisper-large-v3-turbo-ct2",
    "large-v3":         "large-v3",
    "large-v2":         "large-v2",
    "large-v1":         "large-v1",
    "distil-large-v3":  "distil-large-v3",
    "distil-large-v2":  "distil-large-v2",
    "medium":           "medium",
    "small":            "small",
    "base":             "base",
    "tiny":             "tiny",
}
DEFAULT_MODEL = "large-v3-turbo"
DEFAULT_MODELS_INI = Path(__file__).resolve().parent / "models.ini"


# ─────────────────────────────────────────────
# 모델 별칭 해석 (translate_srt.py의 models.ini 방식과 동일)
# ─────────────────────────────────────────────

def load_model_aliases(models_ini: Path | None) -> dict[str, str]:
    r"""
    내장 별칭에 models.ini 파일의 [models] 섹션을 덧씌워 반환합니다.
    ini 파일이 없으면 내장 별칭만 사용합니다.

    models.ini 예시:
        [models]
        large-v3-turbo = deepdml/faster-whisper-large-v3-turbo-ct2
        my-custom = D:\models\my-ct2-model
    """
    aliases = dict(BUILTIN_MODEL_ALIASES)

    if models_ini and models_ini.exists():
        parser = configparser.ConfigParser()
        parser.read(models_ini, encoding="utf-8")
        if parser.has_section("models"):
            for key, value in parser.items("models"):
                aliases[key] = value
        else:
            print(f"[경고] {models_ini} 에 [models] 섹션이 없습니다. 내장 별칭만 사용합니다.", file=sys.stderr)

    return aliases


def resolve_model(model_arg: str, aliases: dict[str, str]) -> str:
    """
    --model 인자를 실제 faster-whisper 모델 식별자로 변환합니다.
    별칭 목록에 있으면 매핑된 값을, 없으면 입력값을 그대로 사용합니다.
    (HF repo id나 로컬 CT2 모델 폴더 경로를 직접 지정할 수 있습니다.)
    """
    return aliases.get(model_arg, model_arg)


def print_model_list(aliases: dict[str, str]) -> None:
    print("사용 가능한 모델 별칭:")
    width = max(len(k) for k in aliases)
    for alias, target in aliases.items():
        marker = " (기본값)" if alias == DEFAULT_MODEL else ""
        print(f"  {alias:<{width}}  →  {target}{marker}")
    print()
    print("별칭 대신 HF repo id나 로컬 CT2 모델 폴더 경로를 --model에 직접 지정할 수도 있습니다.")


# ─────────────────────────────────────────────
# 디바이스 감지
# ─────────────────────────────────────────────

def detect_device() -> str:
    """
    사용 가능한 연산 디바이스를 우선순위에 따라 반환합니다.

    우선순위: CUDA → CPU
    (faster-whisper/CTranslate2는 Vulkan을 지원하지 않으므로 CPU로 fallback합니다.)

    Returns:
        "cuda" 또는 "cpu"
    """
    try:
        import torch
        if torch.cuda.is_available():
            gpu_name = torch.cuda.get_device_name(0)
            print(f"[디바이스] CUDA 감지됨: {gpu_name}")
            return "cuda"
    except ImportError:
        pass

    print("[디바이스] CUDA 미감지 — CPU로 fallback합니다.")
    print("[안내] AMD iGPU(Vulkan)를 활용하려면 whisper-cpp-python 사용을 권장합니다.")
    return "cpu"


# ─────────────────────────────────────────────
# SRT 유틸리티
# ─────────────────────────────────────────────

def format_timestamp(seconds: float) -> str:
    """초(float)를 SRT 타임스탬프 형식(HH:MM:SS,mmm)으로 변환."""
    assert seconds >= 0, "음수 타임스탬프는 허용되지 않습니다."
    milliseconds = round(seconds * 1000)
    hours, remainder = divmod(milliseconds, 3_600_000)
    minutes, remainder = divmod(remainder, 60_000)
    secs, ms = divmod(remainder, 1_000)
    return f"{hours:02d}:{minutes:02d}:{secs:02d},{ms:03d}"


def format_duration(seconds: float) -> str:
    """초를 사람이 읽기 쉬운 시:분:초 형식으로 변환."""
    h = int(seconds // 3600)
    m = int((seconds % 3600) // 60)
    s = int(seconds % 60)
    if h > 0:
        return f"{h}:{m:02d}:{s:02d}"
    return f"{m:02d}:{s:02d}"


# ─────────────────────────────────────────────
# 입력 경로 해석
# ─────────────────────────────────────────────

def collect_video_files(input_path: Path) -> list[Path]:
    """
    단일 파일 또는 폴더 경로를 받아 처리 대상 비디오 파일 목록을 반환합니다.
    폴더인 경우 하위 폴더는 탐색하지 않습니다(비재귀).
    파일명 오름차순으로 정렬됩니다.
    """
    if input_path.is_file():
        if input_path.suffix.lower() not in VIDEO_EXTENSIONS:
            print(f"[오류] 지원하지 않는 파일 형식입니다: {input_path.suffix}", file=sys.stderr)
            sys.exit(1)
        return [input_path]

    if input_path.is_dir():
        files = sorted(
            f for f in input_path.iterdir()
            if f.is_file() and f.suffix.lower() in VIDEO_EXTENSIONS
        )
        if not files:
            print(f"[오류] 폴더 내에 처리할 비디오 파일이 없습니다: {input_path}", file=sys.stderr)
            sys.exit(1)
        return files

    print(f"[오류] 경로를 찾을 수 없습니다: {input_path}", file=sys.stderr)
    sys.exit(1)


# ─────────────────────────────────────────────
# 단일 파일 처리
# ─────────────────────────────────────────────

def transcribe_one(
    model: WhisperModel,
    video_path: Path,
    language: str | None,
    index: int,
    total: int,
    output_dir: Path | None = None,
) -> bool:
    """
    단일 비디오 파일을 처리하여 SRT를 저장합니다.

    Args:
        model:      로드된 WhisperModel 인스턴스
        video_path: 처리할 비디오 파일 경로
        language:   언어 코드(None이면 자동 감지)
        index:      현재 파일 번호 (1-based)
        total:      전체 파일 수
        output_dir: SRT 저장 폴더. None이면 video_path와 동일한 폴더에 저장

    Returns:
        성공 여부
    """
    prefix = f"[{index}/{total}]"
    print(f"\n{'━' * 70}")
    print(f"{prefix} {video_path.name}")
    print(f"{'━' * 70}")

    t_file = time.perf_counter()

    # ── 음성 인식 ──────────────────────────────────
    print(f"  [1/2] 음성 인식 중 ...")
    print(f"        {'타임코드':<13}  문장")
    print(f"        {'─' * 13}  {'─' * 56}")

    try:
        segments_gen, info = model.transcribe(
            str(video_path),
            language=language,
            beam_size=5,
            best_of=5,
            patience=2.0,
            temperature=[0.0, 0.2, 0.4, 0.6, 0.8, 1.0],
            # 루프 감지 시 Temperature 증가 후 재시도(기본값 0.0)
            vad_filter=False,
            vad_parameters=dict(
                min_silence_duration_ms=10000,
                threshold=0.1,                  # 발화 감지 민감도(기본값 0.5, 높을수록 둔감)
                min_speech_duration_ms=100,     # 감지 발화 길이
                speech_pad_ms=400,              # 발화 전후 쿠션 길이
        ),
            length_penalty=0.7,                 # 세그먼트 길이 Penalty(default=1.0, 높을수록 짧아짐)
            repetition_penalty=1.5,             # 반복 Penalty(default=1.0, 높을수록 반복 줄어듦)
            word_timestamps=False,
            condition_on_previous_text=False,   # 루프 세그먼트 방지(True → False)
            no_speech_threshold=0.4,            # 무음 구간 판정 임계값(높을수록 둔감)
            log_prob_threshold=-1.5,            # 저인식률 세그먼트 임계값(낮을수록 둔감)
            compression_ratio_threshold=2.0,    # 반복 텍스트 감지 및 폐기(높을수록 둔감)
            # 다른 언어 환각 보정
            #suppress_blsank=True,
            #language_detection_threshold=0.7,   # 추가: 언어 감지 신뢰도 기준 상향
            #language_detection_segments=3,      # 추가: 감지에 사용할 세그먼트 수 증가
        )

        segment_list = []
        for segment in segments_gen:
            segment_list.append(segment)
            text = segment.text.strip()
            if text:
                timecode = f"[{format_duration(segment.start)}]"
                print(f"        {timecode:<13}  {text}")

    except Exception as e:
        print(f"\n  [오류] 음성 인식 실패: {e}", file=sys.stderr)
        return False

    detected_language = language if language else info.language
    srt_filename = video_path.with_suffix(f".{detected_language}.srt").name
    srt_path = (output_dir / srt_filename) if output_dir else video_path.with_suffix(f".{detected_language}.srt")

    print()
    print(f"        감지 언어 : {info.language} (확률: {info.language_probability:.2%})")
    print(f"        세그먼트  : {len(segment_list)}개")

    # ── SRT 저장 ───────────────────────────────────
    print(f"  [2/2] SRT 파일 저장 중 ...")
    try:
        srt_lines: list[str] = []
        idx = 1
        for segment in segment_list:
            text = segment.text.strip()
            if not text:
                continue
            start = format_timestamp(segment.start)
            end   = format_timestamp(segment.end)
            srt_lines.append(str(idx))
            srt_lines.append(f"{start} --> {end}")
            srt_lines.append(text)
            srt_lines.append("")
            idx += 1

        srt_path.write_text("\n".join(srt_lines), encoding="utf-8")
    except Exception as e:
        print(f"  [오류] SRT 저장 실패: {e}", file=sys.stderr)
        return False

    elapsed = time.perf_counter() - t_file
    print(f"        저장 완료 : {srt_path.name}  ({idx - 1}개 자막, {elapsed:.1f}s)")
    return True


# ─────────────────────────────────────────────
# 배치 처리 진입점
# ─────────────────────────────────────────────

def run(
    input_path: str,
    language: str | None = None,
    device: str = "cuda",
    compute_type: str = "float16",
    output: str | None = None,
    model_arg: str = DEFAULT_MODEL,
    models_ini: str | None = None,
) -> None:
    """
    단일 파일 또는 폴더를 입력받아 모든 비디오를 순차 처리합니다.
    모델은 최초 1회만 로드하고 모든 파일에 재사용합니다.

    Args:
        output:     SRT 저장 폴더 경로. None이면 각 비디오와 동일한 폴더에 저장.
                    지정 시 폴더가 없으면 자동 생성.
        model_arg:  모델 별칭, HF repo id, 또는 로컬 CT2 모델 폴더 경로.
        models_ini: 별칭 정의가 담긴 ini 파일 경로. None이면 스크립트와 같은
                    폴더의 models.ini를 사용(있는 경우).
    """
    input_path = Path(input_path).resolve()
    video_files = collect_video_files(input_path)
    total = len(video_files)

    output_dir: Path | None = None
    if output:
        output_dir = Path(output).resolve()
        output_dir.mkdir(parents=True, exist_ok=True)

    # ── 모델 식별자 해석 ────────────────────────────
    ini_path = Path(models_ini).resolve() if models_ini else DEFAULT_MODELS_INI
    aliases = load_model_aliases(ini_path)
    model_id = resolve_model(model_arg, aliases)

    # ── 디바이스 결정 ──────────────────────────────
    if device == "auto":
        device = detect_device()
    else:
        print(f"[디바이스] 수동 지정: {device}")

    if compute_type == "auto":
        compute_type = "float16" if device == "cuda" else "int8"

    print()
    print(f"[정보] 처리 대상  : {total}개 파일  ({input_path})")
    print(f"[정보] 출력 경로  : {output_dir if output_dir else '(원본과 동일 폴더)'}")
    print(f"[정보] 디바이스   : {device} / {compute_type}")
    print(f"[정보] 언어       : {language or '자동 감지'}")
    print(f"[정보] 모델       : {model_arg}  →  {model_id}")

    # ── 모델 로드 (1회) ────────────────────────────
    print()
    print(f"[모델] {model_arg} 로드 중 ...")
    t0 = time.perf_counter()
    try:
        model = WhisperModel(
            model_id,
            device=device,
            compute_type=compute_type,
            cpu_threads=os.cpu_count() or 4,
            download_root=r'.\models'
        )
    except Exception as e:
        print(f"[오류] 모델 로드 실패: {e}", file=sys.stderr)
        print(f"[안내] --list-models 로 사용 가능한 별칭을 확인하거나, "
              f"HF repo id 또는 로컬 CT2 모델 폴더 경로를 --model에 직접 지정하세요.", file=sys.stderr)
        sys.exit(1)
    print(f"[모델] 로드 완료 ({time.perf_counter() - t0:.1f}s)")

    # ── 파일별 순차 처리 ───────────────────────────
    succeeded: list[str] = []
    failed:    list[str] = []

    for i, vf in enumerate(video_files, start=1):
        ok = transcribe_one(
            model=model,
            video_path=vf,
            language=language,
            index=i,
            total=total,
            output_dir=output_dir,
        )
        (succeeded if ok else failed).append(vf.name)

    # ── 최종 요약 ──────────────────────────────────
    total_elapsed = time.perf_counter() - t0
    print(f"\n{'━' * 70}")
    print(f"[완료] 총 소요 시간: {total_elapsed:.1f}s")
    print(f"       성공 {len(succeeded)}개 / 실패 {len(failed)}개 / 전체 {total}개")
    if failed:
        print("       실패 파일:")
        for name in failed:
            print(f"         - {name}")
    print(f"{'━' * 70}")


# ─────────────────────────────────────────────
# CLI 진입점
# ─────────────────────────────────────────────

def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="faster-whisper 기반 SRT 자막 생성기",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog="""
예시:
  python stt.py video.mp4
  python stt.py /path/to/folder
  python stt.py /path/to/folder --language ja
  python stt.py video.mp4 --model large-v3
  python stt.py video.mp4 --model D:/models/my-custom-ct2-model
  python stt.py --list-models
  python stt.py /path/to/folder --device cpu --compute-type int8
        """,
    )
    parser.add_argument(
        "input",
        nargs="?",
        default=None,
        help="처리할 비디오 파일 경로 또는 폴더 경로 (--list-models 사용 시 생략 가능)",
    )
    parser.add_argument(
        "--language", "-l",
        default=None,
        help="언어 코드 (예: ko, en, ja). 생략 시 자동 감지",
    )
    parser.add_argument(
        "--device", "-d",
        default="cuda",
        choices=["auto", "cuda", "cpu"],
        help="연산 디바이스 (기본값: cuda, 미감지 시 CPU)",
    )
    parser.add_argument(
        "--compute-type", "-c",
        default="float16",
        choices=["auto", "float16", "float32", "int8", "int8_float16"],
        help="모델 연산 타입 (기본값: float32)",
    )
    parser.add_argument(
        "--output", "-o",
        default=None,
        help="SRT 저장 폴더 경로. 생략 시 각 비디오와 동일한 폴더에 저장. 폴더가 없으면 자동 생성",
    )
    parser.add_argument(
        "--model", "-m",
        default=DEFAULT_MODEL,
        help=f"모델 별칭, HF repo id, 또는 로컬 CT2 모델 폴더 경로 (기본값: {DEFAULT_MODEL})",
    )
    parser.add_argument(
        "--models-ini",
        default=None,
        help="모델 별칭 정의 ini 파일 경로 (기본값: 스크립트와 같은 폴더의 models.ini)",
    )
    parser.add_argument(
        "--list-models",
        action="store_true",
        help="사용 가능한 모델 별칭 목록을 출력하고 종료",
    )
    return parser


if __name__ == "__main__":
    parser = build_parser()
    args = parser.parse_args()

    if args.list_models:
        ini_path = Path(args.models_ini).resolve() if args.models_ini else DEFAULT_MODELS_INI
        print_model_list(load_model_aliases(ini_path))
        sys.exit(0)

    if not args.input:
        parser.error("input 인자가 필요합니다 (또는 --list-models 사용)")

    run(
        input_path=args.input,
        language=args.language,
        device=args.device,
        compute_type=args.compute_type,
        output=args.output,
        model_arg=args.model,
        models_ini=args.models_ini,
    )
