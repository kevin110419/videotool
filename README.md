# videotool

Windows·Linux 로컬 환경에서 동작하는 데스크톱 동영상 편집 및 AI 자막·번역 애플리케이션입니다.

- **아키텍처**: Tauri v2 (Rust / Tokio) + React 19 + TypeScript + HTML5 Canvas 2D
- **독립 기능 구조**: 동영상 편집, Whisper STT 자막 생성, 로컬 LLM 자막 번역을 독립 진입점으로 분리
- **완전 로컬·비파괴 처리**: 원본 동영상·외부 자막 파일 읽기 전용 취급, 런타임·모델 온디맨드 다운로드 이후 오프라인 실행 지원

---

## 주요 기능

### 1. 동영상 편집 및 자막 미리보기

![동영상 편집 작업 영역](docs/screenshots/edit-workspace.png)

- **미디어 불러오기 및 메타데이터 분석**
  - 파일 선택 대화상자·드래그 앤 드롭 기반 단일/복수 동영상 파일 로드 (MP4, MKV, MOV, WebM, TS 등 FFmpeg 지원 포맷)
  - FFprobe 기반 해상도, FPS, 코덱, 재생 시간, 오디오 스트림, 키프레임 정보 분석
  - 커스텀 HTTP `Range` 스트리밍 프로토콜 기반 대용량 영상 무복사 탐색
  - WebView에서 직접 재생할 수 없는 영상(TS 등)은 미리보기창의 `미리보기 만들기` 버튼으로 FFmpeg 변환 후 재생. 미리보기를 만들지 않아도 편집·STT·번역·내보내기 가능
- **재생 및 타임라인 제어**
  - 재생·일시정지(`Space`), 이전/다음 프레임 이동(`,` `.`), 이전/다음 키프레임 이동(`←` `→`), 볼륨 조절(`↑` `↓`)
  - 배속 재생(0.5x~4.0x), 구간 반복 재생(In/Out 지정 구간 → 선택한 컷 → 영상 전체 순으로 적용)
  - 타임라인 확대·축소(`Ctrl`+휠) 및 가로 이동(`Shift`+휠, 스크롤 막대)
  - 타임라인에 썸네일 스트립과 오디오 파형 표시(생성 중에도 재생·편집과 다른 작업 실행 가능)
  - `HHMMSS` 시간 입력 이동, Canvas 2D 타임라인 스크러빙(`Shift`+드래그는 1/10 속도로 미세 이동) 및 재생 시간 동기화
  - 영상 미리보기 위 실시간 자막 오버레이 표시 및 자막 트랙 블록·리스트 뷰 양방향 동기화
- **단일 트랙 컷 편집 및 내보내기**
  - In/Out 구간 지정, 클립 분할(Split), 삭제(Delete), 순서 재배열, 다중 파일 단일 트랙 배치
  - 단일 파일 병합 또는 개별 컷 일괄 저장, 저장 방식 선택: 무손실(`-c copy` + `concat` demuxer, 기본값) / 정밀 재인코딩(`MKV` + `libopus` 96k)
  - 정밀 재인코딩 옵션: 비디오 코덱(H.264 기본값, AV1), 품질값 또는 평균 비트레이트, 인코더(소프트웨어 기본값, NVIDIA NVENC, AMD AMF, Intel QSV). 하드웨어 인코더가 실패하면 원인을 안내하고 소프트웨어 인코더로 자동 전환
  - 개별 컷 파일명 패턴 지정: `{원본명}`, `{순번}`, `{시작}`, `{종료}` (기본값 `{원본명}_cut_{순번}`), 같은 이름의 파일이 있으면 번호를 붙여 저장
  - 저장 전 컷 시작 지점의 키프레임 여부와 병합할 스트림의 호환성(코덱·해상도·FPS·픽셀 포맷·오디오) 검증, 조건에 맞지 않으면 `단순(키프레임 기반)`(컷을 바깥쪽 키프레임까지 넓혀 무손실 저장)과 `정밀(재인코딩)` 중 선택
  - 병합 저장한 파일을 완료 안내의 버튼으로 STT 입력에 전달
- **프로젝트 저장 및 실행 취소**
  - 원본 파일 경로, 컷 목록, 자막(원문·번역문)을 텍스트 편집기로 수정할 수 있는 JSON(`.json`) 파일로 저장·복원 (`Ctrl+S` 저장, `Ctrl+Shift+S` 다른 이름으로 저장, `Ctrl+O` 열기)
  - 변경이 있으면 1분마다 프로젝트 파일 옆에 별도 파일로 자동 저장, 비정상 종료 후 다음 실행 시 복구 안내, 저장하지 않은 변경이 있으면 종료 전 확인
  - 컷 편집과 자막 편집(STT·번역에 의한 자막 교체 포함)의 실행 취소·다시 실행 최대 100단계 (`Ctrl+Z`, `Ctrl+Y`)
- **자막 편집 및 SRT 입출력**
  - 외부 SRT(`.srt`) 파일 불러오기, 세그먼트 텍스트·시작/종료 타임코드 직접 수정
  - 자막 추가·분할·병합·삭제, 찾기/바꾸기, `Shift`를 누른 채 자막 번호를 눌러 여러 자막 선택
  - 원문·번역문 나란히 편집, 미리보기 자막 표시 전환(원문 / 번역문 / 동시)
  - SRT 파일 내보내기: 내용(원문 / 번역문 / 번역문을 위에 둔 이중 자막)과 인코딩(UTF-8 BOM 기본값 / UTF-8) 선택

---

### 2. Whisper STT 자동 자막 생성

![STT 자동 자막 생성 작업 영역](docs/screenshots/stt-workspace.png)

- **음성 인식 및 언어 자동 감지**
  - FFmpeg 16kHz mono PCM/WAV 오디오 추출 및 `whisper.cpp` 사이드카 실행
  - 모델 선택: `base`(`q8_0`), `small`(`q8_0`), `large-v3-turbo`(`q8_0` 기본값, `f16`), `large-v3`(`f16`)
  - 원본 언어 자동 인식 또는 13개 언어 중 수동 지정, 감지 언어 결과 표시
- **Silero VAD 전처리 및 내장 설정 제어**
  - ONNX Runtime(CPU) 기반 Silero VAD 전처리로 무음 구간 환각 억제 및 발화 타임스탬프 매핑
  - 설정 화면에서 VAD 사용 여부와 VAD·Whisper 파라미터 수정, 또는 OS 표준 앱 데이터 경로의 `config.toml` 직접 수정(UTF-8로 저장) 및 오류 값 자동 기본값 복구 지원
- **편집기 즉시 연동**
  - 생성된 자막 세그먼트를 타임라인·미리보기 오버레이·자막 편집기에 자동 삽입하여 즉시 수정 및 SRT 내보내기 가능

---

### 3. 로컬 LLM 기반 독립 자막 번역

![로컬 LLM 자막 번역 작업 영역](docs/screenshots/translate-workspace.png)

- **독립 번역 파이프라인**
  - 편집·STT 단계 없이 외부 SRT 파일 단독 입력 또는 STT 생성 자막 입력으로 번역 실행(자막 편집기에서 수정한 내용 반영)
  - 번역 후에도 원문 유지, 선택한 자막만 다시 번역(범위 밖의 번역문은 변경하지 않음)
  - `llama.cpp`(`llama-server`)를 `127.0.0.1` 동적 포트 및 일회성 세션 토큰으로 격리 기동하고 작업 종료·취소 즉시 프로세스 종료 및 VRAM 회수
- **번역 설정**
  - 모델 선택: `Qwen3.5-9B`(`Q4_K_M`, 기본값), `Qwen3.5-4B`(`Q4_K_M`), `Gemma 4 E4B QAT`(`Q4_0`), `Gemma 4 12B QAT`(`Q4_0`)
  - 대상 언어 14개(기본값 한국어), 번역 스타일(구어체/방송 자막체 기본값, 격식체, 직역 중심), 한 줄 권장 글자 수(제한 없음 기본값, 10~60자) 선택
- **문맥 유지 청킹 및 타임스탬프 정합성 보장**
  - Sliding Window 청킹(`chunk_size=20`, `context_before=3`, `context_after=2`, `n_ctx=8192`, `temperature=0.2`, `enable_thinking=false`)
  - JSON Schema 제약 디코딩, 세그먼트 ID·개수·타임스탬프 100% 보존 검증 및 실패 청크 자동 이분 분할 재시도

---

### 4. 하드웨어 자동 감지·온디맨드 런타임 및 작업 제어

![하드웨어 가속 백엔드 및 온디맨드 자산 상태](docs/screenshots/runtime-status.png)

- **경량 설치 패키지 및 온디맨드 다운로드**
  - 초기 설치 패키지에 대용량 미디어·GPU 런타임 및 AI 모델 미포함
  - 기능 최초 실행 시 OS·아키텍처·GPU·드라이버(CUDA / Vulkan / ROCm / CPU)를 자동 감지해 필요한 FFmpeg, `whisper.cpp`, `llama.cpp`, ONNX Runtime 및 기본 모델만 다운로드
  - 다운로드 일시정지, 네트워크 중단·취소·앱 종료 후 이어받기
  - 설정 화면에서 설치된 런타임·모델의 용량 확인, 삭제, 업데이트
- **백엔드 및 GPU 선택**
  - 환경에 맞는 백엔드 자동 선택 또는 설정 화면에서 백엔드와 GPU 직접 선택

  | 환경 (자동 선택) | STT | 번역 |
  |---|---|---|
  | Windows, NVIDIA(GTX 16 시리즈 이상, CUDA 13.5 지원 드라이버) | Vulkan | CUDA |
  | Linux, NVIDIA(GTX 16 시리즈 이상, CUDA 13.5 지원 드라이버) | CPU | CUDA |
  | 그 외 NVIDIA, AMD, Intel | Vulkan | Vulkan |
  | Windows, AMD(Vulkan 없이 ROCm만 사용 가능) | CPU | ROCm |
  | 지원 GPU 또는 드라이버 없음 | CPU | CPU |

- **다운로드 검증**
  - 모든 다운로드 자산 대상 SHA-256 무결성 검증(불일치 시 폐기) 및 SQLite 설치 인벤토리 관리
- **GPU 실패 시 CPU 자동 폴백**
  - GPU 백엔드 초기화 실패·드라이버 미호환·VRAM 부족(OOM) 감지 시 크래시 없이 CPU 백엔드로 자동 전환 및 원인 안내
- **비동기 단일 작업 제어**
  - Tokio 기반 백그라운드 작업 실행, 실시간 진행률(%)·처리 단계 표시
  - AI 추론 작업 순차 실행 락 적용, 작업 취소·앱 종료 시 하위 사이드카 프로세스 트리 종료 및 임시 파일 정리 보장(앱 종료 시 미리보기 변환 파일 포함)

---

## 설치 및 실행

### 설치 패키지 (GitHub Releases)

- **Windows (x64)**: 아래 두 버전 중 하나만 설치합니다. 다른 버전으로 바꾸려면 설치된 버전을 먼저 제거합니다.
  - `videotool_<버전>_x64-user-setup.exe`: 관리자 권한 없이 현재 사용자용으로 설치 (기본 경로 `%LOCALAPPDATA%\videotool`)
  - `videotool_<버전>_x64-admin-setup.exe`: 관리자 권한으로 모든 사용자용으로 설치 (기본 경로 `C:\Program Files\videotool`)
- **Linux (x64)**: `videotool_<버전>_amd64.deb` (`.deb`) 또는 `videotool_<버전>_amd64.AppImage` (`AppImage`)

### 앱 업데이트

- 앱을 시작할 때 GitHub Releases에서 새 버전을 확인하며, 설정 화면의 `앱 업데이트`에서 직접 확인하거나 시작 시 확인을 끌 수 있습니다.
- Windows 설치본과 Linux `AppImage`는 앱에서 업데이트를 내려받아 설치하고, 서명을 확인할 수 없는 파일은 설치하지 않습니다. Linux `.deb`는 내려받을 주소를 안내합니다.
- `v1.5.2` 이하 버전에는 이 기능이 없으므로 새 설치 파일을 직접 내려받아 설치합니다.

### 로컬 데이터 경로

- **Windows**: `%LOCALAPPDATA%\videotool\` (`db/`, `config/config.toml`, `runtimes/`, `models/`, `downloads/`, `cache/`, `autosave/`)
- **Linux**: `~/.local/share/videotool/` (`db/`, `config/config.toml`, `runtimes/`, `models/`, `downloads/`, `cache/`, `autosave/`)

앱을 제거해도 이 폴더는 남습니다. 내려받은 런타임과 모델이 차지한 디스크 공간을 회수하려면 앱 제거 후 이 폴더를 직접 삭제합니다.

### 개발 환경 실행 및 빌드

```bash
# 의존성 설치
pnpm install

# 개발 모드 실행
pnpm tauri dev

# 테스트 실행
pnpm test
cargo test --manifest-path src-tauri/Cargo.toml

# Windows 설치 파일 빌드 (user·admin)
pnpm build:windows
```

Linux 설치 파일(`.deb`, `AppImage`)은 `main`에 앱 소스 변경이 푸시되면 GitHub Actions의 `Linux build` 워크플로가 자동으로 빌드합니다. 결과는 해당 실행의 아티팩트 `videotool-linux-x64`에서 받습니다.

### 릴리즈

앱 업데이트에는 서명된 파일이 필요하므로 릴리즈 파일은 GitHub Actions의 `Release` 워크플로로 빌드합니다. 서명 키는 저장소의 Actions 비밀 값 `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`에 등록되어 있어야 합니다.

```bash
# 태그를 푸시한 뒤 릴리즈 노트를 적은 초안 생성
gh release create v<버전> --draft --verify-tag --title "v<버전> - 설명" --notes-file notes.md

# 빌드·서명 후 초안에 설치 파일과 latest.json 첨부 (Linux 제외: -f linux=false)
gh workflow run release.yml --ref v<버전>
```

첨부된 파일을 확인하고 초안을 게시하면 설치된 앱에서 새 버전이 표시됩니다.

---

## 외부 바이너리 고지

- 본 애플리케이션은 설치 패키지에 FFmpeg·FFprobe를 포함하지 않으며, 미디어 기능 최초 실행 시 `BtbN/FFmpeg-Builds` 외부 독립 실행 바이너리를 온디맨드로 내려받아 호출합니다.
- Windows 설치 패키지에는 직접 빌드한 `whisper.cpp`(MIT 라이선스) Vulkan 실행 파일과 실행에 필요한 Microsoft Visual C++ 런타임 DLL이 포함됩니다.
- 외부 바이너리(`FFmpeg`, `whisper.cpp`, `llama.cpp`, `ONNX Runtime`) 및 AI 모델(`Whisper`, `Silero VAD`, `Qwen3.5`, `Gemma 4`)은 각 업스트림 프로젝트의 라이선스 조건을 따릅니다.
