# 기술 스택 명세서 (Tech Stack Specification)

## 1. 시스템 아키텍처 개요

`videotool`은 **Tauri v2 (Rust 코어 + 웹 프론트엔드)** 기반의 크로스플랫폼 데스크톱 애플리케이션으로 설계한다. UI와 상태 관리는 웹 프론트엔드가 담당하고, 파일 시스템·작업 스케줄링·온디맨드 런타임 관리·미디어/AI 파이프라인 오케스트레이션은 Rust 코어가 담당한다. 연산 집약적 미디어 처리와 AI 추론 엔진(`FFmpeg`, `whisper.cpp`, `llama.cpp`, `ONNX Runtime`)은 백엔드별로 분리된 네이티브 사이드카 또는 동적 라이브러리로 격리 실행하여 크래시 격리, 메모리 회수, 온디맨드 다운로드를 용이하게 한다.

```mermaid
flowchart TB
    subgraph UI["Frontend (WebView - React + TypeScript)"]
        TL["타임라인 / 컷 후보 / 파형 (Canvas 2D)"]
        PV["비디오 플레이어 + 자막 오버레이"]
        SUB["자막 편집기 / 사용자 사전 UI"]
        MGR["백엔드·모델 다운로드 및 작업 큐 UI"]
    end

    subgraph CORE["Core Backend (Tauri v2 - Rust / Tokio)"]
        IPC["Tauri Commands & Events (IPC)"]
        ORCH["작업 스케줄러 / 파이프라인 오케스트레이터"]
        DLM["하드웨어 감지기 & 온디맨드 다운로드 매니저"]
        CV["장면 분석·분류 모듈 (CV + ONNX Runtime)"]
        SUBE["자막 엔진 (SRT, 사전 적용)"]
        DB["SQLite (프로젝트·사전·캐시·매니페스트)"]
    end

    subgraph ENGINES["로컬 실행 엔진 (사이드카 / 온디맨드 로드)"]
        FF["FFmpeg / FFprobe (자르기·병합·디코딩·오디오 추출)"]
        WH["whisper.cpp (STT - CUDA/Vulkan/ROCm/CPU)"]
        LL["llama.cpp server (번역 LLM - CUDA/Vulkan/ROCm/CPU)"]
        ORT["ONNX Runtime EP (비전 분류·얼굴 탐지·Silero VAD)"]
    end

    UI <--> IPC
    IPC <--> ORCH
    IPC <--> DLM
    ORCH --> FF
    ORCH --> CV
    CV --> ORT
    ORCH --> WH
    ORCH --> LL
    ORCH <--> SUBE
    SUBE <--> DB
    DLM <--> DB
```

---

## 2. 영역별 기술 스택

### 2.1 데스크톱 프레임워크 및 코어 백엔드
| 구분 | 기술 | 선정 이유 |
|---|---|---|
| **데스크톱 프레임워크** | **Tauri v2** | Electron 대비 설치 패키지 크기와 기본 메모리 점유가 작고, OS 네이티브 WebView(Windows WebView2, Linux WebKitGTK)를 활용하며 Rust 백엔드와 직접 통합된다. |
| **코어 언어** | **Rust (2021 Edition 이상)** | 멀티스레드 파이프라인 제어, 바이너리 프로세스 관리, 이미지/신호 처리, 메모리 안전성 및 Windows/Linux 크로스 컴파일에 적합하다. |
| **비동기 런타임** | **Tokio** | FFmpeg·whisper.cpp·llama.cpp 사이드카 스트리밍 I/O, 비동기 다운로드, 작업 큐 동시성 제어. |
| **직렬화 / IPC** | **Serde (`serde_json`, `toml`)** + Tauri Command/Channel | 프론트엔드-백엔드 간 타입 안전 IPC 및 대용량 진행률 스트리밍 전송. |

### 2.2 프론트엔드 및 편집기 UI
| 구분 | 기술 | 선정 이유 |
|---|---|---|
| **UI 프레임워크** | **React 19 + TypeScript** | 복잡한 타임라인·자막·컷 후보 상태를 컴포넌트 단위로 안정적으로 구성. |
| **빌드 도구** | **Vite** | 빠른 HMR 및 Tauri v2 공식 통합 지원. |
| **스타일링 / 컴포넌트** | **Tailwind CSS + Radix UI** | 접근성을 갖춘 데스크톱형 다이얼로그, 탭, 드롭다운, 툴팁을 경량으로 구현. |
| **상태 관리** | **Zustand** (Immer 미들웨어 포함) | 타임라인 컷 목록, Undo/Redo 히스토리 스택, 자막 세그먼트, 작업 큐의 고빈도 상태 업데이트를 낮은 오버헤드로 처리. |
| **타임라인 렌더링** | **HTML5 Canvas 2D** | 수 시간 분량 영상의 썸네일 스트립, 오디오 파형, 수백 개의 컷 후보 구간 및 자막 블록을 DOM 병목 없이 60fps로 렌더링. |
| **비디오 미리보기** | **HTML5 `<video>` + Tauri 커스텀 스트리밍 프로토콜** | 로컬 대용량 미디어 파일을 HTTP `Range` 요청으로 스트리밍하여 메모리 복사 없이 즉각적인 탐색(Seek) 지원. 브라우저 미지원 컨테이너·코덱은 사용자가 미리보기 만들기를 실행했을 때 생성하는 FFmpeg 경량 프록시로 보완. |

### 2.3 미디어 처리 엔진
| 구분 | 기술 | 용도 |
|---|---|---|
| **미디어 코어** | **FFmpeg / FFprobe** | 미디어 메타데이터·키프레임 조회, 오디오 추출(16kHz mono PCM/WAV), 프레임 샘플링, 오디오 파형 피크 추출, 자르기·병합 실행. |
| **무손실 고속 모드** | FFmpeg `-c copy` + `concat` demuxer | 키프레임에서 시작하는 컷의 무손실 스트림 복사 및 동일 포맷 클립 고속 병합. |
| **정밀 재인코딩 모드** | FFmpeg `libx264` / `libsvtav1` + 선택적 HW 인코더(`h264_nvenc`, `av1_nvenc`, `h264_amf`, `av1_amf`, `h264_qsv`, `av1_qsv`) | 프레임 정확도 절단 및 이종 코덱/해상도 클립 병합. HW 인코더가 실패하면 같은 코덱의 소프트웨어 인코더로 전환한다. |
| **썸네일·파형 생성** | FFmpeg `-skip_frame nokey` + `tile`, 8kHz mono PCM | 키프레임만 디코딩한 썸네일을 이미지 한 장으로 모으고, 초당 50개의 오디오 피크를 계산한다. 작업 실행기와 분리된 전용 실행기를 사용해 다른 작업을 막지 않는다. |

> **배포 및 라이선스 고려사항**: 초기 설치 패키지에는 FFmpeg/FFprobe를 번들링하지 않고 미디어 기능 최초 실행 시 OS/아키텍처별 공식 빌드(`BtbN/FFmpeg-Builds`)를 온디맨드 다운로드·SHA-256 검증하여 `runtimes/ffmpeg/`에 배치한다(`VIDEOTOOL_FFMPEG_DIR` 및 `config.toml` `[media].ffmpeg_dir`로 사용자 경로 오버라이드 가능). GPL 인코더(`libx264`)가 포함된 빌드는 앱과 분리된 외부 독립 실행 바이너리로만 호출하고 라이선스 고지를 준수한다.

### 2.4 동영상 분류 및 특정 장면 자동 인식 엔진
컴퓨터 비전(규칙·신호 기반 분석)과 로컬 경량 AI 모델을 결합한 하이브리드 파이프라인으로 구성한다.

| 구분 | 기술 | 용도 |
|---|---|---|
| **프레임 디코딩 파이프** | FFmpeg `rawvideo` 파이프 (저해상도 다운스케일 샘플링, 예: 1~2fps) | 원본 1080p/4K 영상을 고속으로 저해상도 샘플링하여 분석 속도 확보. |
| **CV 레이아웃·신호 분석** | Rust **`image` / `imageproc`** + FFmpeg `scdet` / `silencedetect` | 수직·수평 분할 경계선(2분할·3분할 그리드) 검출, 샷 전환 탐지, 정적 오버레이 영역 비율 측정, 오디오 에너지/무음 구간 분석. |
| **AI 추론 런타임** | **ONNX Runtime (`ort` 크레이트, 동적 로드 모드)** | 경량 비전 모델 및 VAD 모델 추론. 기본 CPU 실행을 포함하며, 선택 시 GPU Execution Provider를 동적 로드. |
| **얼굴 탐지 모델** | **YuNet (ONNX)** 또는 **SCRFD-2.5G (ONNX)** | 초경량(수 MB 이하)으로 실시간 스트림의 다중 얼굴·3분할 캠 영역 내 얼굴 존재 및 비율 고속 검증. |
| **장면/카테고리 분류 모델** | **MobileNetV3 / ConvNeXt-Tiny / SigLIP 경량 비전 인코더 (ONNX)** | 동영상 카테고리(실시간 스트림·게임·일반/토크) 자동 분류 및 장면 특징 임베딩 추출. |
| **시간축 후처리** | Rust 커스텀 스테이트 머신 (히스테리시스 + 최소 지속 시간 + 패딩 병합) | 단발성 오탐 제거 및 연속 구간을 컷 후보로 통합. |
| **프리셋 정의 포맷** | **JSON Schema 기반 프리셋 파일** | 카테고리별 탐지 파이프라인 그래프, 임계값, 태그 규칙을 선언적으로 정의하여 추후 신규 프리셋 확장 지원. |

### 2.5 STT (음성 인식) 엔진
| 구분 | 기술 | 선정 이유 |
|---|---|---|
| **STT 엔진** | **`whisper.cpp`** (로컬 사이드카 바이너리 + 백엔드별 공유 라이브러리) | C/C++ 기반 단일 바이너리로 Python 의존성이 없고, **CUDA / Vulkan / ROCm / CPU** 백엔드를 모두 공식 지원하며 메모리 효율이 높다. |
| **VAD 전처리** | **Silero VAD (ONNX)** | Whisper 실행 전 실제 발화 구간만 분리하여 무음 구간 환각(Hallucination)을 방지하고 타임스탬프 정확도를 향상시킨다. |
| **모델 포맷** | **GGML** (`base` `q8_0`, `small` `q8_0`, `large-v3-turbo` `q8_0`/`f16`, `large-v3` `f16`) | 사용자 하드웨어(VRAM/RAM)에 맞춰 속도·정확도 균형 선택 가능. |
| **사용자 사전 연동** | `--prompt` (`initial_prompt`) 주입 + Rust 후처리 치환 엔진 (`aho-corasick` / `regex`) | 고속 다중 패턴 매칭으로 STT 오인식 별칭을 표준 표기로 교정. |

### 2.6 로컬 LLM 번역 엔진
| 구분 | 기술 | 선정 이유 |
|---|---|---|
| **LLM 추론 엔진** | **`llama.cpp` (`llama-server` 로컬 사이드카)** | `whisper.cpp`와 동일한 `ggml` 생태계로 **CUDA / Vulkan / ROCm / CPU**를 모두 공식 지원한다. 번역 청크마다 프로세스를 재기동하지 않고 로컬 loopback(`127.0.0.1`, 동적 포트 + 일회성 세션 토큰) HTTP 서버로 유지하여 모델 재로딩 비용을 제거한다. |
| **모델 포맷** | **GGUF** (Q4_K_M / Q4_0 양자화) | 오픈 웨이트 모델(`Qwen3.5-9B`(기본값)·`Qwen3.5-4B` `Q4_K_M`, `Gemma 4 E4B QAT`·`Gemma 4 12B QAT` `Q4_0`)을 매니페스트 카탈로그에서 선택 다운로드. |
| **출력 정합성 보장** | `llama.cpp` GBNF Grammar / JSON Schema 제약 디코딩 | 세그먼트 ID와 번역문 매핑의 구조화 출력을 강제하여 타임스탬프 누락·밀림 방지. |
| **용어집(사용자 사전) 연동** | Rust `aho-corasick` 매칭 기반 동적 프롬프트 주입 | 현재 청크에 출현한 용어만 선별 주입하여 컨텍스트 길이 절약 및 용어 준수율 극대화. |

### 2.7 하드웨어 가속 백엔드 전략 (CUDA / Vulkan / ROCm / CPU)

#### OS 및 엔진별 백엔드 지원 매트릭스
| 백엔드 | Windows | Linux | `whisper.cpp` | `llama.cpp` | 비전/VAD (`ONNX Runtime`) |
|---|---|---|---|---|---|
| **CUDA** | 지원 (NVIDIA) | 지원 (NVIDIA) | 공식 지원 (`ggml-cuda`) | 공식 지원 (`ggml-cuda`) | CUDA EP (선택) / CPU |
| **Vulkan** | 지원 (AMD/Intel/NVIDIA) | 지원 (AMD/Intel/NVIDIA) | 공식 지원 (`ggml-vulkan`) | 공식 지원 (`ggml-vulkan`) | CPU (초경량 모델) 또는 DirectML(Win) |
| **ROCm (HIP)** | 제한적 지원 (HIP SDK 지원 AMD GPU) | 지원 (AMD ROCm) | 공식 지원 (`ggml-hip`) | 공식 지원 (`ggml-hip`) | ROCm EP (Linux) / CPU |
| **CPU (Fallback)** | 기본 지원 (AVX2/AVX-512) | 기본 지원 (AVX2/AVX-512) | 공식 지원 (`ggml-cpu`) | 공식 지원 (`ggml-cpu`) | 기본 CPU EP |

#### 환경별 실행 백엔드 (자동 선택)
| 운영체제 | 환경 | STT (`whisper.cpp`) | 번역 (`llama.cpp`) |
|---|---|---|---|
| Windows | NVIDIA, CUDA 13.5 조건 충족 | Vulkan (앱에 포함) | CUDA 13.5 |
| Windows | NVIDIA, CUDA 13.5 조건 미충족 | Vulkan (앱에 포함) | Vulkan |
| Windows | AMD·Intel | Vulkan (앱에 포함) | Vulkan |
| Windows | AMD, Vulkan 사용 불가·ROCm 사용 가능 | CPU | ROCm |
| Linux | NVIDIA, CUDA 13.5 조건 충족 | CPU | CUDA 13.5 |
| Linux | NVIDIA, CUDA 13.5 조건 미충족 | Vulkan | Vulkan |
| Linux | AMD·Intel | Vulkan | Vulkan |
| Linux | AMD, Vulkan 사용 불가·ROCm 사용 가능 | CPU | CPU |
| 공통 | 지원 GPU 또는 드라이버 없음 | CPU | CPU |

- CUDA 13.5 조건: 드라이버가 CUDA 13.5를 지원하고 GPU의 compute capability가 7.5(GTX 16 시리즈) 이상
- 백엔드를 직접 선택해도 엔진별 대응은 같다. CUDA를 선택하면 표의 CUDA 조건 충족 행을 따르고, ROCm을 선택하면 STT는 CPU로 실행한다.
- Windows의 CUDA 환경에서 Vulkan을 사용할 수 없으면 STT는 CPU로 실행한다.
- GPU 실행에 실패한 엔진은 CPU로 다시 실행한다. Silero VAD와 FFmpeg는 항상 CPU를 사용한다.

> **설계 원칙**:
> 1. `whisper.cpp`와 `llama.cpp` 모두 최신 `ggml` 동적 백엔드(`ggml-cuda`, `ggml-vulkan`, `ggml-hip`, `ggml-cpu`) 아키텍처를 활용한다.
> 2. 비전 분류(YuNet/MobileNet) 및 Silero VAD는 모델 크기가 수 MB 수준으로 CPU에서도 매우 빠르게 동작하므로, Vulkan 전용 환경 등 ONNX GPU EP가 불필요하거나 미지원인 경우 추가 대용량 라이브러리 없이 CPU로 즉시 처리한다.
> 3. **자동 폴백 메커니즘**: 사이드카 프로세스의 종료 코드와 오류 출력에서 드라이버 불일치·초기화 실패·VRAM OOM을 감지하면 자동으로 CPU 백엔드로 전환하여 재실행하고 사용자에게 원인을 통지한다. 감지된 GPU용 빌드가 매니페스트에 없는 엔진은 그 엔진만 CPU로 실행한다.

> 4. **실행 파일 출처**: 공식 릴리즈 파일을 우선 사용한다. `whisper.cpp`의 Linux Vulkan 파일은 `GeiserX/whisper-subs` 릴리즈(`whisper.cpp` `v1.9.5`를 수정 없이 빌드, glibc 2.38 이상과 AVX2 필요)를 SHA-256으로 고정해 사용한다. Windows Vulkan 파일은 `whisper.cpp` `b5907`을 직접 빌드해 `src-tauri/resources/`에 두고 Windows 설치 파일에 포함하며(`tauri.windows.conf.json`), 앱 실행 파일 옆의 `whisper-vulkan/`에서 실행한다. 내려받는 자산이 아니므로 매니페스트와 설치 인벤토리에 등록하지 않는다.
> 5. **GPU 선택**: 장치 번호는 백엔드마다 순서가 다르므로 Vulkan 로더·CUDA·HIP 드라이버에 직접 조회하고, 표시 장치 환경 변수로 STT와 번역 엔진에 동일하게 전달한다.

#### 하드웨어 자동 감지 스택
- **공통 시스템 정보**: Rust `sysinfo` (CPU 코어, SIMD 지원 여부, 시스템 RAM)
- **GPU 및 드라이버 탐지**:
  - NVIDIA: CUDA 드라이버 라이브러리에서 지원 CUDA 버전(`cuDriverGetVersion`)과 GPU별 compute capability(`cuDeviceGetAttribute`)를 조회해 CUDA 13.5 사용 가능 여부를 판별
  - Windows: DXGI 어댑터 열거(벤더/모델/전용 VRAM), `nvcuda.dll`(CUDA), `vulkan-1.dll`(Vulkan), `amdhip64.dll`(ROCm/HIP) 존재 여부 확인
  - Linux: `/sys/class/drm`·PCI 장치 정보, `libcuda.so`(CUDA), `libvulkan.so.1`(Vulkan), `/dev/kfd` 및 `libamdhip64.so`(ROCm) 확인

### 2.8 온디맨드 다운로드 및 패키지 관리
| 구분 | 기술 | 역할 |
|---|---|---|
| **HTTP 클라이언트** | **Rust `reqwest` (`rustls-tls`)** | 스트리밍 다운로드, HTTP `Range` 헤더 기반 이어받기(Resume), 취소 토큰(`CancellationToken`) 연동. 받는 중인 파일은 `downloads/<SHA-256>.part`에 저장한다. |
| **무결성 검증** | **`sha2`** | 다운로드 완료 후 파일 전체를 매니페스트에 정의된 SHA-256 체크섬으로 검증(불일치 시 파일 폐기). |
| **압축 해제** | **`zip` / `tar` + `lzma-rs` / `flate2` / `zstd`** | 백엔드별 프리빌트 바이너리 아카이브 압축 해제 및 원자적(Atomic) 디렉터리 배치. |
| **원격 카탈로그** | **버전 관리 `manifest.json`** | 미디어·AI 런타임 및 모델 URL, OS/아키텍처/백엔드 필터, 파일 크기, 권장 VRAM, 항목 간 의존성(`dependencies`), SHA-256 해시, 호환 앱 버전 정의. 통합 의존성 일괄 선택 다운로드 팝업(`F-09-4`) 및 온디맨드 다운로더의 공통 메타데이터 소스. |

### 2.9 데이터 저장소 및 자막 처리
| 구분 | 기술 | 용도 |
|---|---|---|
| **로컬 DB** | **SQLite (`rusqlite`, bundled)** | 프로젝트 이력, 컷 후보 캐시, 사용자 사전 프로파일 및 용어 데이터, 설치된 런타임/모델 인벤토리 관리. |
| **자막 파싱/생성** | **Rust 자체 자막 모듈** | SRT 파싱·직렬화, 타임코드 산술 연산. |
| **프로젝트 파일** | **JSON (`serde_json`, 형식 버전 포함)** | 원본 파일 경로, 컷 목록, 자막 트랙(세그먼트별 원문·번역문, 번역문의 언어) 저장. 임시 파일에 쓴 뒤 교체하여 저장 중 종료되어도 기존 파일을 유지한다. |
| **설정 파일** | **JSON / TOML** | 앱 전역 설정, 장면 탐지 프리셋, 사용자 사전 Import/Export(JSON, CSV via `csv` 크레이트). |

---

## 3. 디렉터리 및 런타임 파일 구조

### 3.1 프로젝트 소스 구조 (예시)
```text
videotool/
├── src/                        # React + TypeScript 프론트엔드
│   ├── components/             # 타임라인(Canvas), 플레이어, 컷 후보 패널, 자막 편집기, 사전 관리, 의존성 일괄 다운로드 팝업
│   ├── stores/                 # Zustand 상태 스토어 (편집, 자막, 작업 큐, 설정)
│   ├── services/               # Tauri IPC 호출 래퍼
│   └── types/                  # 공유 타입 정의
├── src-tauri/                  # Tauri v2 Rust 코어
│   ├── src/
│   │   ├── commands/           # Tauri IPC 커맨드 핸들러
│   │   ├── media/              # FFmpeg/FFprobe 래퍼, 스트리밍 프로토콜, 파형/썸네일
│   │   ├── vision/             # 동영상 분류, CV 레이아웃 분석, ONNX 추론, 컷 후보 생성
│   │   ├── stt/                # Silero VAD + whisper.cpp 오케스트레이션
│   │   ├── translate/          # llama.cpp 서버 관리, 청킹 번역, 검증
│   │   ├── subtitle/           # SRT 파서·포맷터, 사전 적용기
│   │   ├── dictionary/         # 사용자 사전 CRUD 및 패턴 매칭 엔진
│   │   ├── runtime/            # GPU 감지, 온디맨드 다운로더, 백엔드/폴백 관리자
│   │   ├── jobs/               # 비동기 작업 큐 및 취소 관리
│   │   └── db/                 # SQLite 마이그레이션 및 리포지토리
│   └── resources/
│       ├── presets/            # 기본 동영상 분류·장면 탐지 프리셋 JSON
│       └── whisper-vulkan-windows-x64/  # Windows 설치 파일에 포함하는 whisper.cpp Vulkan 실행 파일
├── docs/
│   ├── masterplan.md
│   ├── functions.md
│   └── tech_stack.md
```

### 3.2 사용자 로컬 데이터 구조 (온디맨드 자산 저장)
OS 표준 앱 데이터 경로(Windows: `%LOCALAPPDATA%\videotool`, Linux: `~/.local/share/videotool`) 하위에 관리한다.

```text
videotool/
├── db/
│   └── videotool.sqlite        # 프로젝트, 사용자 사전, 다운로드 인벤토리
├── config/
│   ├── config.toml             # 앱 설정, STT·번역·영상 저장 옵션, 선택된 백엔드와 GPU
│   └── presets/                # 사용자 정의 추가 프리셋
├── runtimes/
│   ├── ffmpeg/                 # 온디맨드 다운로드된 FFmpeg / FFprobe 바이너리
│   ├── whisper/                # 선택 다운로드된 백엔드별 whisper.cpp (Windows: cpu, Linux: vulkan/cpu)
│   ├── llama/                  # 선택 다운로드된 백엔드별 llama.cpp (Windows: cuda/vulkan/rocm/cpu, Linux: cuda/vulkan/cpu)
│   └── ort/                    # ONNX Runtime 및 선택된 EP 라이브러리
├── models/
│   ├── whisper/                # GGML Whisper 모델 파일
│   ├── llm/                    # GGUF 로컬 LLM 모델 파일
│   └── vision/                 # YuNet, 경량 분류기, Silero VAD ONNX 모델
├── downloads/                  # 받는 중이거나 중단된 다운로드 파일(설치가 끝나면 제거)
├── autosave/                   # 자동 저장 기록과 아직 저장하지 않은 작업의 자동 저장 파일
└── cache/                      # 썸네일 스트립, 오디오 파형, 미리보기 변환 파일·임시 작업 파일(앱 종료 시 비우고, 비정상 종료 후에는 다음 시작 시 비움)
```

---

## 4. 빌드, 패키징 및 테스트 전략

| 구분 | 도구 / 방식 | 설명 |
|---|---|---|
| **패키지 매니저** | `pnpm` (프론트엔드) + `Cargo` (Rust) | 의존성 잠금 및 빠른 빌드. |
| **설치 패키지** | Tauri Bundler — Windows: `NSIS`(user·admin), Linux: `AppImage`/`.deb` | Windows user 버전은 관리자 권한 없이 현재 사용자의 `%LOCALAPPDATA%\videotool`에, admin 버전은 관리자 권한으로 모든 사용자용 `C:\Program Files\videotool`에 기본 설치. 기본 설치 파일에는 경량 UI·Rust 코어만 포함하여 초기 다운로드 크기 최소화. |
| **Linux 자동 빌드** | GitHub Actions `.github/workflows/linux-build.yml` (`ubuntu-24.04`) | `main`에 앱 소스 변경이 푸시되면 `.deb`와 `AppImage`를 빌드해 실행 결과의 아티팩트로 보관한다. 테스트는 실행하지 않는다. |
| **릴리즈 빌드** | GitHub Actions `.github/workflows/release.yml` (수동 실행) | 태그를 지정해 실행하면 Windows user·admin 설치 파일과 Linux 패키지(선택)를 빌드·서명하고, 같은 태그의 릴리즈 초안에 설치 파일과 `latest.json`을 첨부한다. 릴리즈 노트는 초안의 본문을 사용한다. 서명 개인 키와 비밀번호는 저장소의 Actions 비밀 값 `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`에 보관하고 서명 단계에만 전달한다. |
| **앱 업데이트 (`추가`, `F-12-1`)** | **Tauri v2 `tauri-plugin-updater`** (Rust API) | 최신 GitHub 릴리즈의 `latest.json` 기반 버전 확인, Ed25519(minisign) 서명과 서명된 버전 검증(`requireSignedVersion`), Windows `NSIS` 및 Linux `AppImage` 인앱 업그레이드·재시작 지원(`.deb` 환경은 릴리즈 다운로드 안내 폴백). 다운로드는 작업 실행기(`JobRunner`)로 실행해 진행률과 취소를 처리한다. Windows 설치 유형은 admin 설치 파일에만 포함한 `admin-install.txt`의 존재로 구분하고, `latest.json`의 `windows-x86_64-user`, `windows-x86_64-admin` 항목에 대응한다. 설치 프로그램이 앱보다 먼저 실행되므로 `src-tauri/installer-hooks.nsh`에서 앱이 종료될 때까지 기다린 뒤 파일을 교체한다. |
| **단위 / 통합 테스트** | Rust `cargo test`, Frontend `Vitest` + `Testing Library` | SRT 파싱, 사용자 사전 치환, 컷 후보 시간축 병합, FFmpeg 명령 생성, JSON 청크 파싱 검증. |
| **E2E / 회귀 테스트** | 합성 테스트 영상(3분할 레이아웃·음성 포함 샘플) 기반 자동 파이프라인 테스트 | 자르기/병합 프레임 정합성, 3분할 장면 탐지 재현율, STT→사전→번역 파이프라인 회귀 검증. |

---

## 5. 주요 기술적 리스크 및 대응 전략

| 리스크 | 대응 전략 |
|---|---|
| **GPU 백엔드 호환성 파편화** (특히 Windows ROCm 및 구형 드라이버) | NVIDIA→CUDA(13.5를 사용할 수 없으면 Vulkan), AMD/Intel→Vulkan을 기본 권장하고 ROCm은 Vulkan을 사용할 수 없을 때만 선택한다. 모든 실행 경로에 자동 CPU 폴백을 강제한다. |
| **대용량 LLM + Whisper 동시 적재 시 VRAM 부족(OOM)** | 작업 큐에서 AI 추론 작업을 순차 실행하고, STT 완료 후 `whisper.cpp` 프로세스를 종료해 VRAM을 완전 회수한 뒤 `llama-server`를 기동한다. |
| **무손실 모드(Stream Copy) 자르기 시 키프레임 오차 및 코덱 불일치 병합 실패** | 저장 전에 FFprobe·FFmpeg로 컷 시작 지점의 키프레임 여부와 병합할 스트림의 파라미터를 검증하고, 조건에 맞지 않으면 컷을 바깥쪽 키프레임까지 넓히는 단순 저장과 정밀 재인코딩 중에서 선택받는다. 스트림 파라미터가 다르면 정밀 재인코딩만 선택할 수 있다. |
| **로컬 LLM 번역 시 자막 세그먼트 누락 또는 번호 밀림** | `llama.cpp` JSON Schema 제약 디코딩과 청크 크기 제한(예: 15~25 세그먼트 단위)을 적용하고, ID 매핑 검증 실패 시 더 작은 청크로 분할 재시도한다. |
| **실시간 스트림 등 초장시간 영상(4~10시간)의 장면 분석 시간 증가** | 저해상도(예: 360p~480p) + 적응형 프레임 샘플링(1~2fps)으로 1차 후보를 고속 탐색한 뒤, 경계 부근만 고밀도 재탐색하여 정확도와 속도를 동시에 확보한다. |
