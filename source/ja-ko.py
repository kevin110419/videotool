#!/usr/bin/env python3
"""
translate_srt.py  —  SRT 로컬 번역 스크립트
=============================================
llama-cpp-python을 통해 GGUF 형식의 로컬 LLM으로 SRT 자막을 번역합니다.
CUDA, Vulkan, CPU 세 가지 엔진을 지원하며 --engine 옵션으로 선택합니다.

지원 언어 코드 (--language):
  ko(기본), en, zh, zh-TW, ja, fr, de, es, pt, it, ru, vi, th, id, ar

엔진별 설치 방법:
  # CUDA (NVIDIA GPU)
  pip install llama-cpp-python \
      --extra-index-url https://abetlen.github.io/llama-cpp-python/whl/cu132

  # Vulkan (NVIDIA / AMD / Intel GPU — 크로스플랫폼)
  pip install llama-cpp-python \
      --extra-index-url https://abetlen.github.io/llama-cpp-python/whl/vulkan

  # CPU (GPU 없이 실행)
  pip install llama-cpp-python \
      --extra-index-url https://abetlen.github.io/llama-cpp-python/whl/cpu

모델 선택:
  --model을 지정하지 않으면 실행 시 대화형으로 모델을 선택합니다.
  1) --models-dir(기본: ./models) 폴더 내 기존 .gguf 파일 목록에서 선택
  2) 목록에 없으면 HuggingFace URL 또는 repo_id를 입력받아 자동 다운로드
     예: unsloth/Qwen3.5-9B-GGUF
     예: https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/blob/main/Qwen3.5-9B-Q4_K_M.gguf
  --model 옵션으로 경로를 직접 지정하면 대화형 선택을 건너뜁니다.

사용법:
  python translate_srt.py input.srt                        # 단일 파일 (모델 대화형 선택)
  python translate_srt.py ./subs/                          # 폴더 내 .srt 전체 처리
  python translate_srt.py input.srt --model ./models/Qwen3.5-9B-Q4_K_M.gguf   # 모델 직접 지정
  python translate_srt.py input.srt --models-dir D:/models # 모델 저장 폴더 변경
  python translate_srt.py input.srt --language en          # 영어 출력
  python translate_srt.py input.srt --language zh          # 중국어 간체 출력
  python translate_srt.py input.srt -o output.srt          # 출력 파일 지정 (단일 파일 전용)
  python translate_srt.py input.srt --engine vulkan        # Vulkan 엔진
  python translate_srt.py input.srt --engine cpu           # CPU 전용
  python translate_srt.py input.srt --gpu-layers 20        # GPU 레이어 수 조정
  python translate_srt.py input.srt --n-cpu-moe 20         # MoE 모델: 전문가 가중치 일부를 CPU에 유지
  python translate_srt.py input.srt --batch 10
  python translate_srt.py input.srt --encoding cp932

GPU 레이어 수 (--gpu-layers):
  -1   모든 레이어를 GPU에 적재 (기본값)
   0   전체 CPU 연산
  1~   지정한 수만큼만 GPU에 적재 (VRAM 부족 시 조정)

MoE 전문가 CPU 오프로드 (--n-cpu-moe):
  MoE(Mixture-of-Experts) 모델 전용 옵션입니다. 지정한 수만큼의 레이어에서
  라우팅 전문가(routed expert) 가중치를 CPU RAM에 유지하고, 어텐션 등
  항상 활성화되는 부분은 GPU에 남겨 VRAM 사용량을 줄입니다.
  덴스(dense) 모델에는 영향이 없으므로 생략해도 됩니다.
  설치된 llama-cpp-python 버전이 이 파라미터를 지원하지 않으면 오류로 안내합니다.
"""

import argparse
import os
import re
import sys
import time
from dataclasses import dataclass
from typing import Callable, Optional

ENGINE_CHOICES = ("cuda", "vulkan", "cpu")

DEFAULT_MODELS_DIR = "./models"
DEFAULT_GPU_LAYERS = -1


# ── 지원 언어 테이블 ──────────────────────────────────────────────────────────
# key  : --language 옵션에 전달하는 언어 코드 (BCP-47 기반)
# value: LLM 시스템 프롬프트에 사용할 영문 언어명

LANGUAGES: dict[str, str] = {
    "ko":    "Korean",
    "en":    "English",
    "zh":    "Simplified Chinese",
    "zh-TW": "Traditional Chinese",
    "ja":    "Japanese",
    "fr":    "French",
    "de":    "German",
    "es":    "Spanish",
    "pt":    "Portuguese",
    "it":    "Italian",
    "ru":    "Russian",
    "vi":    "Vietnamese",
    "th":    "Thai",
    "id":    "Indonesian",
    "ar":    "Arabic",
}

DEFAULT_LANG = "ko"


def lang_prompt_name(lang_code: str) -> str:
    """LLM 시스템 프롬프트에 사용할 언어명을 반환합니다."""
    return LANGUAGES[lang_code]


def lang_choices() -> list[str]:
    """argparse choices 용 언어 코드 리스트를 반환합니다."""
    return list(LANGUAGES.keys())


# ── SRT 파싱 / 직렬화 ─────────────────────────────────────────────────────────

@dataclass
class Subtitle:
    index: int
    timestamp: str
    text: str


def parse_srt(content: str) -> list[Subtitle]:
    blocks = re.split(r'\n{2,}', content.strip())
    subtitles: list[Subtitle] = []
    for block in blocks:
        lines = block.strip().splitlines()
        if len(lines) < 3:
            continue
        try:
            idx = int(lines[0].strip())
        except ValueError:
            continue
        timestamp = lines[1].strip()
        text = '\n'.join(lines[2:]).strip()
        if text:
            subtitles.append(Subtitle(index=idx, timestamp=timestamp, text=text))
    return subtitles


def serialize_srt(subtitles: list[Subtitle]) -> str:
    blocks = [f"{s.index}\n{s.timestamp}\n{s.text}" for s in subtitles]
    return '\n\n'.join(blocks) + '\n'


def default_output_path(input_path: str, lang_code: str = DEFAULT_LANG) -> str:
    """
    기본 출력 파일명을 생성합니다.
    예: Sample.srt + ko  →  Sample.ko.srt
    """
    base, ext = os.path.splitext(input_path)
    return f"{base}.{lang_code}{ext}"


# ── 번역 진행 루프 ────────────────────────────────────────────────────────────

def run_translation(
    subtitles: list[Subtitle],
    batch_size: int,
    translate_fn: Callable[[list[str]], list[str]],
    label: str,
) -> list[Subtitle]:
    translated: list[Subtitle] = []
    total = len(subtitles)
    batches = [subtitles[i:i + batch_size] for i in range(0, total, batch_size)]

    print(f"번역 시작: 총 {total}개 자막 / {len(batches)}개 배치 (배치 크기: {batch_size})")
    print(f"백엔드: {label}\n")

    for batch_num, batch in enumerate(batches, 1):
        texts = [sub.text for sub in batch]
        start = time.time()

        try:
            translated_texts = translate_fn(texts)
        except RuntimeError as e:
            print(f"\n[오류] 배치 {batch_num}: {e}", file=sys.stderr)
            sys.exit(1)

        elapsed = time.time() - start
        for sub, new_text in zip(batch, translated_texts):
            translated.append(Subtitle(
                index=sub.index,
                timestamp=sub.timestamp,
                text=new_text,
            ))

        done = min(batch_num * batch_size, total)
        pct = done / total * 100
        bar = '█' * int(pct / 5) + '░' * (20 - int(pct / 5))
        print(f"\r[{bar}] {done}/{total} ({pct:.0f}%)  {elapsed:.1f}s/배치", end='', flush=True)

    print("\n\n번역 완료.")
    return translated


# ── llama-cpp-python 임포트 헬퍼 ──────────────────────────────────────────────

def _import_llama_cpp(engine: str):
    try:
        from llama_cpp import Llama
        return Llama
    except ImportError:
        install_cmd = {
            "cuda":   "pip install llama-cpp-python "
                      "--extra-index-url https://abetlen.github.io/llama-cpp-python/whl/cu132",
            "vulkan": "pip install llama-cpp-python "
                      "--extra-index-url https://abetlen.github.io/llama-cpp-python/whl/vulkan",
            "cpu":    "pip install llama-cpp-python "
                      "--extra-index-url https://abetlen.github.io/llama-cpp-python/whl/cpu",
        }[engine]
        print(
            f"[오류] llama-cpp-python 패키지가 설치되지 않았습니다.\n"
            f"{engine.upper()} 엔진용 설치 명령:\n"
            f"  {install_cmd}",
            file=sys.stderr,
        )
        sys.exit(1)


# ── HuggingFace 입력 파싱 ─────────────────────────────────────────────────────

def parse_hf_repo_and_file(user_input: str) -> tuple[str, Optional[str]]:
    """
    HuggingFace URL 또는 repo_id 문자열을 파싱하여 (repo_id, filename)을 반환합니다.
    filename을 알 수 없는 경우 None을 반환합니다.

    지원 형식:
      unsloth/Qwen3.5-9B-GGUF
      https://huggingface.co/unsloth/Qwen3.5-9B-GGUF
      https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/blob/main/Qwen3.5-9B-Q4_K_M.gguf
      https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/main/Qwen3.5-9B-Q4_K_M.gguf
    """
    s = user_input.strip()

    m = re.match(r"^https?://huggingface\.co/([^/]+/[^/]+)/(?:blob|resolve)/[^/]+/(.+?)(?:\?.*)?$", s)
    if m:
        return m.group(1), m.group(2)

    m = re.match(r"^https?://huggingface\.co/([^/]+/[^/]+)/?$", s)
    if m:
        return m.group(1), None

    if re.match(r"^[\w.\-]+/[\w.\-]+$", s):
        return s, None

    raise ValueError(f"인식할 수 없는 HuggingFace 입력입니다: {user_input}")


def list_gguf_files(repo_id: str) -> list[str]:
    """저장소 내 .gguf 확장자 파일 목록을 반환합니다."""
    try:
        from huggingface_hub import HfApi
    except ImportError:
        print("[오류] huggingface_hub 패키지가 필요합니다.\n  pip install huggingface_hub",
              file=sys.stderr)
        sys.exit(1)

    try:
        files = HfApi().list_repo_files(repo_id)
    except Exception as e:
        print(f"[오류] 저장소 조회 실패 ({repo_id}): {e}", file=sys.stderr)
        sys.exit(1)

    return [f for f in files if f.lower().endswith(".gguf")]


# ── GGUF 모델 대화형 선택 / 다운로드 ──────────────────────────────────────────

def download_model_interactive(models_dir: str) -> str:
    """HuggingFace URL 또는 repo_id를 입력받아 GGUF 모델을 다운로드합니다."""
    hf_input = input(
        "\n다운로드할 모델의 HuggingFace URL 또는 repo_id를 입력하세요.\n"
        "  예: unsloth/Qwen3.5-9B-GGUF\n"
        "  예: https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/blob/main/Qwen3.5-9B-Q4_K_M.gguf\n"
        "> "
    ).strip()

    if not hf_input:
        print("[오류] 입력이 없습니다.", file=sys.stderr)
        sys.exit(1)

    try:
        repo_id, filename = parse_hf_repo_and_file(hf_input)
    except ValueError as e:
        print(f"[오류] {e}", file=sys.stderr)
        sys.exit(1)

    try:
        from huggingface_hub import hf_hub_download
    except ImportError:
        print("[오류] huggingface_hub 패키지가 필요합니다.\n  pip install huggingface_hub",
              file=sys.stderr)
        sys.exit(1)

    if filename is None:
        gguf_files = list_gguf_files(repo_id)
        if not gguf_files:
            print(f"[오류] {repo_id} 저장소에 GGUF 파일이 없습니다.", file=sys.stderr)
            sys.exit(1)

        print(f"\n{repo_id} 저장소에서 사용 가능한 GGUF 파일:\n")
        for i, f in enumerate(gguf_files, 1):
            print(f"  {i}. {f}")

        sel = input("\n다운로드할 파일 번호를 입력하세요: ").strip()
        if not (sel.isdigit() and 1 <= int(sel) <= len(gguf_files)):
            print("[오류] 잘못된 선택입니다.", file=sys.stderr)
            sys.exit(1)
        filename = gguf_files[int(sel) - 1]

    print(f"\n다운로드 시작: {repo_id}/{filename}")
    print("(파일 크기에 따라 시간이 걸릴 수 있습니다.)\n")

    os.makedirs(models_dir, exist_ok=True)
    downloaded = hf_hub_download(repo_id=repo_id, filename=filename, local_dir=models_dir)
    print(f"다운로드 완료: {downloaded}\n")
    return downloaded


def select_model_interactive(models_dir: str) -> str:
    """
    models_dir 내 기존 .gguf 파일 목록에서 선택하거나,
    선택지가 없으면 HuggingFace에서 새로 다운로드합니다.
    """
    os.makedirs(models_dir, exist_ok=True)
    existing = sorted(
        f for f in os.listdir(models_dir)
        if f.lower().endswith(".gguf") and os.path.isfile(os.path.join(models_dir, f))
    )

    print(f"모델 저장 폴더: {models_dir}\n")

    if existing:
        print("사용할 모델을 선택하세요.\n")
        for i, f in enumerate(existing, 1):
            size_gb = os.path.getsize(os.path.join(models_dir, f)) / (1024 ** 3)
            print(f"  {i}. {f}  ({size_gb:.2f} GB)")
        print(f"  0. 새 모델 다운로드 (HuggingFace URL 또는 repo_id 입력)")

        choice = input("\n번호를 입력하세요: ").strip()
        if choice.isdigit() and 1 <= int(choice) <= len(existing):
            return os.path.join(models_dir, existing[int(choice) - 1])
        # 0 또는 그 외 입력 시 다운로드 절차로 진행
    else:
        print("저장된 모델이 없습니다. 새로 다운로드합니다.")

    return download_model_interactive(models_dir)


def resolve_model_path(model_arg: Optional[str], models_dir: str) -> str:
    """
    --model 인자가 주어졌으면 해당 경로를 검증해 반환하고,
    주어지지 않았으면 대화형 선택/다운로드를 진행합니다.
    """
    if model_arg:
        if os.path.isfile(model_arg):
            return model_arg
        print(f"[오류] 모델 파일을 찾을 수 없습니다: {model_arg}", file=sys.stderr)
        print("      --model 옵션을 생략하면 대화형으로 모델을 선택할 수 있습니다.",
              file=sys.stderr)
        sys.exit(1)

    return select_model_interactive(models_dir)


# ── 로컬 번역기 (llama-cpp-python) ────────────────────────────────────────────

class LocalTranslator:
    """llama-cpp-python으로 GGUF 모델을 로컬에서 구동합니다."""

    def __init__(
        self,
        model_path: str,
        engine: str,
        gpu_layers: int,
        lang_code: str,
        n_cpu_moe: Optional[int] = None,
    ):
        Llama = _import_llama_cpp(engine)

        self._target_lang = lang_prompt_name(lang_code)
        engine_label = {"cuda": "CUDA", "vulkan": "Vulkan", "cpu": "CPU"}[engine]
        print(f"모델 로드 중: {model_path}")
        print(f"엔진: {engine_label}  /  GPU 레이어: {'전체' if gpu_layers == -1 else gpu_layers}")
        if n_cpu_moe is not None:
            print(f"MoE CPU 오프로드: 앞 {n_cpu_moe}개 레이어의 전문가 가중치를 CPU에 유지")
        print(f"출력 언어: {self._target_lang} ({lang_code})\n")

        effective_gpu_layers = 0 if engine == "cpu" else gpu_layers

        llm_kwargs = dict(
            model_path=model_path,
            n_gpu_layers=effective_gpu_layers,
            n_ctx=16384,
            verbose=False,
            chat_template_kwargs={"enable_thinking": False},
        )
        if n_cpu_moe is not None:
            llm_kwargs["n_cpu_moe"] = n_cpu_moe

        try:
            self._llm = Llama(**llm_kwargs)
        except TypeError as e:
            if n_cpu_moe is not None and "n_cpu_moe" in str(e):
                print(
                    "[오류] 설치된 llama-cpp-python 버전이 n_cpu_moe 파라미터를 "
                    "지원하지 않습니다.\n"
                    "      최신 버전으로 업그레이드하세요:\n"
                    "      pip install -U llama-cpp-python "
                    "--extra-index-url https://abetlen.github.io/llama-cpp-python/whl/"
                    f"{ {'cuda': 'cu124', 'vulkan': 'vulkan', 'cpu': 'cpu'}[engine] }",
                    file=sys.stderr,
                )
                sys.exit(1)
            raise
        print("모델 로드 완료.\n")

    def _system_prompt_batch(self) -> str:
        return (
            f"You are a professional subtitle translator. "
            f"Translate the given Japanese subtitle text segments into natural {self._target_lang}. "
            f"Keep the '---' separator between segments exactly as-is. "
            f"Output only the translated {self._target_lang} text, nothing else."
        )

    def _system_prompt_single(self) -> str:
        return (
            f"You are a professional subtitle translator. "
            f"Translate the given Japanese text into natural {self._target_lang}. "
            f"Output only the translated {self._target_lang} text, nothing else."
        )

    def _chat(self, messages: list[dict], max_tokens: int) -> str:
        self._llm.reset()  # clear KV cache position before each independent request
        response = self._llm.create_chat_completion(
            messages=messages,
            max_tokens=max_tokens,
            temperature=0.1,
        )
        return response["choices"][0]["message"]["content"].strip()

    def translate_batch(self, texts: list[str]) -> list[str]:
        joined = '\n---\n'.join(texts)
        messages = [
            {"role": "system", "content": self._system_prompt_batch()},
            {"role": "user",   "content": joined},
        ]
        result = self._chat(messages, max_tokens=1024)
        parts = [p.strip() for p in result.split('---')]

        if len(parts) != len(texts):
            return [self._translate_single(t) for t in texts]
        return parts

    def _translate_single(self, text: str) -> str:
        messages = [
            {"role": "system", "content": self._system_prompt_single()},
            {"role": "user",   "content": text},
        ]
        return self._chat(messages, max_tokens=256)


# ── 단일 파일 번역 ───────────────────────────────────────────────────────────

def translate_file(
    input_path: str,
    output_path: str,
    translate_fn,
    label: str,
    batch_size: int,
    encoding: str,
) -> bool:
    """
    SRT 파일 하나를 번역하여 저장합니다.
    성공 시 True, 실패 시 False를 반환합니다.
    """
    try:
        with open(input_path, encoding=encoding, errors='replace') as f:
            content = f.read()
    except OSError as e:
        print(f"  [오류] 파일 읽기 실패: {e}", file=sys.stderr)
        return False

    subtitles = parse_srt(content)
    if not subtitles:
        print(f"  [오류] 자막을 파싱할 수 없습니다: {input_path}", file=sys.stderr)
        return False

    print(f"  자막 수: {len(subtitles)}개")

    translated = run_translation(
        subtitles=subtitles,
        batch_size=batch_size,
        translate_fn=translate_fn,
        label=label,
    )

    try:
        with open(output_path, 'w', encoding='utf-8') as f:
            f.write(serialize_srt(translated))
    except OSError as e:
        print(f"  [오류] 파일 저장 실패: {e}", file=sys.stderr)
        return False

    print(f"  저장 완료: {output_path}")
    return True


# ── 메인 ──────────────────────────────────────────────────────────────────────

def main():
    parser = argparse.ArgumentParser(
        description="일본어 SRT 자막을 지정 언어로 번역합니다. (로컬 GGUF 모델)",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog=__doc__,
    )
    parser.add_argument(
        "input",
        help="입력 SRT 파일 경로 또는 폴더 경로 (폴더 지정 시 내부 .srt 전체 처리)",
    )
    parser.add_argument(
        "-o", "--output",
        help="출력 SRT 파일 경로 (단일 파일 전용, 기본: Sample.ko.srt 형식)",
    )
    parser.add_argument(
        "--language",
        default=DEFAULT_LANG,
        choices=lang_choices(),
        metavar="LANG",
        help=f"출력 언어 코드 (기본: {DEFAULT_LANG}) / "
             f"선택 가능: {', '.join(lang_choices())}",
    )
    parser.add_argument(
        "--model",
        default=None,
        help="GGUF 모델 파일 경로 (생략 시 대화형으로 선택/다운로드)",
    )
    parser.add_argument(
        "--models-dir",
        default=DEFAULT_MODELS_DIR,
        dest="models_dir",
        help=f"모델 저장 폴더 (기본: {DEFAULT_MODELS_DIR}, 대화형 선택 시 사용)",
    )
    parser.add_argument(
        "--engine",
        default="cuda",
        choices=ENGINE_CHOICES,
        help="실행 엔진: cuda=NVIDIA GPU(기본), vulkan=크로스플랫폼 GPU, cpu=CPU 전용",
    )
    parser.add_argument(
        "--gpu-layers",
        type=int,
        default=DEFAULT_GPU_LAYERS,
        dest="gpu_layers",
        help="GPU에 적재할 레이어 수 (기본: -1=전체, VRAM 부족 시 조정)",
    )
    parser.add_argument(
        "--n-cpu-moe",
        type=int,
        default=None,
        dest="n_cpu_moe",
        metavar="N",
        help="MoE 모델 전용: 앞 N개 레이어의 전문가(expert) 가중치를 CPU RAM에 유지 "
             "(덴스 모델에는 영향 없음, 생략 시 미사용)",
    )
    parser.add_argument(
        "--batch",
        type=int,
        default=20,
        help="배치당 자막 수 (기본: 20)",
    )
    parser.add_argument(
        "--encoding",
        default="utf-8",
        help="SRT 파일 인코딩 (기본: utf-8, 필요시 cp932, euc-jp 등)",
    )
    args = parser.parse_args()

    # CPU 엔진 → gpu_layers 강제 0
    if args.engine == "cpu" and args.gpu_layers != 0:
        print("[안내] --engine cpu 선택됨 → --gpu-layers 0 으로 자동 설정됩니다.\n")
        args.gpu_layers = 0

    # CPU 엔진에서는 --n-cpu-moe가 의미 없음 (이미 전체가 CPU)
    if args.engine == "cpu" and args.n_cpu_moe is not None:
        print("[안내] --engine cpu 에서는 --n-cpu-moe 옵션이 무시됩니다 (이미 전체 CPU 연산).\n")
        args.n_cpu_moe = None

    # ── 입력 대상 수집 ────────────────────────────────────────────────────────
    input_path = args.input

    if os.path.isdir(input_path):
        # 폴더 모드: 내부 .srt 파일 전체를 이름 순으로 수집
        srt_files = sorted(
            p for p in (
                os.path.join(input_path, f)
                for f in os.listdir(input_path)
                if f.lower().endswith(".srt")
            )
            if os.path.isfile(p)
        )
        if not srt_files:
            print(f"[오류] 폴더에 처리할 .srt 파일이 없습니다: {input_path}", file=sys.stderr)
            sys.exit(1)
        if args.output:
            print("[안내] 폴더 모드에서 -o/--output 옵션은 무시됩니다.\n")
        output_paths = [default_output_path(p, args.language) for p in srt_files]

    elif os.path.isfile(input_path):
        # 단일 파일 모드
        srt_files    = [input_path]
        output_paths = [args.output or default_output_path(input_path, args.language)]

    else:
        print(f"[오류] 파일 또는 폴더를 찾을 수 없습니다: {input_path}", file=sys.stderr)
        sys.exit(1)

    # ── 공통 준비 ─────────────────────────────────────────────────────────────
    target_lang_prompt = lang_prompt_name(args.language)
    engine_label        = {"cuda": "CUDA", "vulkan": "Vulkan", "cpu": "CPU"}[args.engine]

    # 모델은 전체 작업에서 한 번만 로드
    resolved_model_path = resolve_model_path(args.model, args.models_dir)
    translator = LocalTranslator(
        resolved_model_path, args.engine, args.gpu_layers, args.language,
        n_cpu_moe=args.n_cpu_moe,
    )

    translate_fn = translator.translate_batch
    label = f"로컬 GGUF ({os.path.basename(resolved_model_path)} / {engine_label} / → {target_lang_prompt})"
    batch_size = args.batch

    # ── 순차 처리 ─────────────────────────────────────────────────────────────
    total_files  = len(srt_files)
    success_list = []
    fail_list    = []

    for file_idx, (src, dst) in enumerate(zip(srt_files, output_paths), 1):
        print(f"\n[{file_idx}/{total_files}] {os.path.basename(src)}")
        ok = translate_file(
            input_path=src,
            output_path=dst,
            translate_fn=translate_fn,
            label=label,
            batch_size=batch_size,
            encoding=args.encoding,
        )
        (success_list if ok else fail_list).append(src)

    # ── 결과 요약 ─────────────────────────────────────────────────────────────
    if total_files > 1:
        print(f"\n{'='*50}")
        print(f"전체 결과: {total_files}개 중 {len(success_list)}개 성공"
              + (f", {len(fail_list)}개 실패" if fail_list else ""))
        if fail_list:
            print("실패 파일:")
            for p in fail_list:
                print(f"  {p}")


if __name__ == "__main__":
    main()
