# 업데이트 보류 및 검토 대기 항목 (Update Pending)

기준 시점: `v1.0.1` (Phase 8 완료, Windows `NSIS` 및 Linux `.deb`/`AppImage` 패키징 검증 기준)

본 문서는 즉시 반영하지 않고 추후 업데이트 또는 사용자 검토 후 반영해야 하는 신버전 의존성·바이너리·매니페스트 항목과, 기능 동작 변경 또는 의존성 교체가 수반되는 버그·빌드 이슈를 기록한다.

---

## 1. 의존성·바이너리·매니페스트 신버전 업데이트 대기 항목

### 1.1 내장 매니페스트 및 외부 실행 바이너리

| 대상 | 현재 버전 / 구성 | 확인된 최신 버전 / 상태 | 관련 파일 | 비고 |
|---|---|---|---|---|
| `llama.cpp` | `b13563` (Win·Linux `cuda-13.5`, Vulkan, CPU 및 Win ROCm) | `b13565` (`cuda-13.5-x64` 및 `cudart` 동반 아카이브 포함) | `src-tauri/src/runtime/manifest.rs` | 최신 릴리즈 갱신 시 모든 OS/백엔드 URL, 크기, SHA-256 일괄 갱신 필요 |
| `whisper.cpp` | `b5907` (Win `cpu`, Linux `cpu`), `whisper-subs`의 `v1.9.5` (Linux Vulkan), 직접 빌드한 `b5907` (Win Vulkan, 설치 파일에 포함) | 공식 바이너리 첨부 최신 태그 `b5907` (`v1.9.6`은 바이너리 미첨부) | `src-tauri/src/runtime/manifest.rs` | 후속 공식 바이너리 릴리즈(CUDA 12.8+/13.5, Linux CUDA/Vulkan 포함 여부) 출시 시 갱신 |
| `ONNX Runtime` | `1.31.1` (Win/Linux CPU) | `1.32.0` | `src-tauri/src/runtime/manifest.rs` | `ort` 크레이트 `api-31` 호환성 확인 후 동반 갱신 필요 |
| `FFmpeg / FFprobe` | `BtbN/FFmpeg-Builds` `latest` 롤링 URL | 롤링 최신 빌드 (`checksums.sha256` 동적 검증) | `src-tauri/src/media/downloader.rs` | 릴리즈 재현성 확보가 필요하면 특정 날짜 태그 고정 매니페스트로 전환 검토 |
| `Silero VAD` | `v6.3` | `v6.3` (최신) | `src-tauri/src/runtime/manifest.rs` | 현재 최신 상태 |
| 매니페스트 `dependencies` 스키마 | `companion_archives`로 동반 아카이브만 표현 | `F-09-4`용 일반 의존성 그래프 필드 미도입 | `src-tauri/src/runtime/manifest.rs` | 추가 기능 `F-09-4`(통합 의존성 일괄 다운로드 팝업) 착수 시 스키마 확장 필요 |

### 1.2 Rust 크레이트 의존성 (`src-tauri/Cargo.toml`)

| 크레이트 | 현재 버전 | 최신 안정 버전 | 비고 |
|---|---|---|---|
| `ort` | `2.0.0-rc.15` | `2.0.0-rc.15` (프리릴리즈) | 정식 `2.0.0` 릴리즈 출시 시 전환 대상 |
| `rusqlite` | `0.32` (`bundled`) | `0.44.0` | 내장 SQLite 버전 및 API 변경 확인 필요 |
| `sysinfo` | `0.33` | `0.40.5` | 프로세스/메모리 조회 API 변경 확인 필요 |
| `reqwest` | `0.12` (`rustls-tls`) | `0.13.5` | TLS/스트리밍 API 변경 확인 필요 |
| `toml` | `0.8` | `1.2.3+spec-1.1.0` | `config.toml` 파싱·복구 테스트 재검증 필요 |
| `windows` | `0.58` (DXGI) | `0.101.0` | Win32 DXGI 바인딩 시그니처 변경 확인 필요 |
| `zip` | `2` (`deflate`) | `9.10.0` | 아카이브 추출 API 및 피처 변경 확인 필요 |
| `tauri` | `2.13.1` | `2.13.1` (`3.0.0-alpha.7` 프리릴리즈) | v2 안정 계열 유지, v3 정식 출시 이후 별도 검토 |

### 1.3 프론트엔드 npm 의존성 (`package.json`)

| 패키지 | 현재 버전 | 최신 버전 | 구분 | 비고 |
|---|---|---|---|---|
| `immer` | `10.2.0` | `11.2.15` | 런타임 | Zustand `immer` 미들웨어 호환성 확인 필요 |
| `vite` | `7.3.8` | `8.4.4` | 개발/빌드 | Rolldown 기반 메이저 업그레이드 |
| `@vitejs/plugin-react` | `5.2.0` | `6.3.1` | 개발/빌드 | `vite 8` 전환 시 동반 업그레이드 |
| `vitest` | `4.1.12` | `5.1.2` | 테스트 | `vite 8` 및 `jsdom` 호환성 확인 필요 |
| `typescript` | `5.9.3` | `7.1.2` | 타입 검사 | TypeScript 7 메이저 전환 검토 필요 |
| `jsdom` | `27.4.0` | `31.3.0` | 테스트 | 테스트 환경 DOM API 변경 확인 필요 |
| `@testing-library/jest-dom` | `6.9.1` | `8.0.0` | 테스트 | 매처 API 변경 확인 필요 |

---

## 2. 빌드에 사용자의 검토가 필요한 버그 및 결정 사항

### 2.1 기능의 작동 방식이 바뀌는 경우

1. **NVIDIA 환경의 STT 백엔드(`whisper.cpp` CUDA 13.5 공식 파일 부재)**
   - **현상**: `whisper.cpp`의 공식 x64 CUDA 파일은 11.8과 12.4뿐이며, 12.4 파일에는 RTX 50 시리즈(`sm_120`)용 코드가 없어 최초 추론이 약 50~60초 지연된다. 따라서 CUDA 환경의 STT는 Windows에서 앱에 포함된 Vulkan 파일로, Linux에서 CPU로 실행한다. 번역은 `llama.cpp` 공식 `cuda-13.5` 파일을 사용하며 Windows의 RTX 5060에서 확인했다. Linux의 CUDA 파일, GTX 10 시리즈 이하의 Vulkan, RTX 5060 외 NVIDIA GPU의 Vulkan STT는 확인하지 않았다.
   - **작동 방식 변경 지점**: 공식 `whisper.cpp` 릴리즈에 CUDA 13.5 또는 Linux CUDA 파일이 추가되면 매니페스트에 등록해 STT를 CUDA로 전환할 수 있다. 전환하면 다운로드 용량이 늘어난다(12.4 파일 기준 약 735MB).

   `large-v3-turbo` `q8_0`, 120초 음성, `beam_size=5` 기준 전체 실행 시간(Windows, RTX 5060 Laptop / Radeon 780M). GPU 실행의 인식 결과는 모두 같다.

   | 실행 파일 | 최초 실행 | 재실행 |
   |---|---|---|
   | 공식 CUDA 12.4 | 64.6초 | 4.9초 |
   | 자체 빌드 CUDA 13.5 | 7.8초 | 4.7초 |
   | 자체 빌드 Vulkan (RTX 5060) | 10.8초 | 5.3초 |
   | 자체 빌드 Vulkan (Radeon 780M) | 14.7초 | 14.4초 |
   | CPU | 110초 이상(시간 제한으로 중단) | - |

2. **Windows ROCm 드라이버 프로빙(`amdhip64_7.dll` 미포함) 및 내장 iGPU/중복 DXGI 어댑터 보고**
   - **현상**: `src-tauri/src/runtime/hardware.rs`의 Windows 드라이버 프로빙은 `amdhip64.dll`과 `amdhip64_6.dll`만 검사하며, 최신 AMD 드라이버에 포함된 `amdhip64_7.dll`은 검사하지 않는다. 또한 AMD Radeon 780M iGPU 환경에서 `amdhip64_6.dll` 존재만으로 `rocm_available=true`가 설정되며, DXGI 열거 결과에 동일 iGPU 어댑터가 중복 표시되는 현상이 확인되었다.
   - **작동 방식 변경 지점**: DXGI 어댑터 중복 제거, ROCm 지원 외장 GPU 필터링, `amdhip64_7.dll` 탐지 추가 시 하드웨어 상태 UI 표시와 가용/권장 백엔드 판별 동작이 달라진다.

3. **Linux `AppImage` 패키지 크기와 `NO_STRIP=true`**
   - **현상**: 자동 빌드(`.github/workflows/linux-build.yml`, `ubuntu-24.04`)는 `linuxdeploy`의 `strip` 및 FUSE 마운트 호환 이슈를 피하기 위해 `NO_STRIP=true APPIMAGE_EXTRACT_AND_RUN=1`을 사용한다. 이 설정으로 빌드한 `v1.0.1` 기준 `AppImage` 크기는 85.79 MiB이다(`.deb`는 6.65 MiB).
   - **작동 방식 변경 지점**: `NO_STRIP=true`를 제거하면 패키지 크기를 줄일 수 있으나, `ubuntu-24.04`에서 `strip`이 정상 동작하는지 자동 빌드로 확인해야 한다.

4. **`whisper.cpp` Vulkan 실행 파일의 확인 범위**
   - **현상**: `ggml-org/whisper.cpp` 공식 릴리즈(`b5907`)에 Linux GPU 및 Windows Vulkan/ROCm 파일이 없다. Windows는 `b5907` 소스를 Vulkan SDK 1.4.370.0으로 수정 없이 빌드해 설치 파일에 포함했으며, NVIDIA와 AMD GPU에서 동작을 확인했다. VC++ 재배포 패키지가 없는 PC와 AVX2가 없는 PC에서는 확인하지 않았다. 장치를 지정하지 않으면 0번 장치를 사용하며, 시험한 PC에서는 내장 GPU인 Radeon 780M이 0번, RTX 5060이 1번이다. `-dev 1`로 실행하는 동안 RTX 5060의 사용률이 최대 81%, 메모리 사용량이 1,191 MiB였고, `-dev 0`과 장치 미지정에서는 모두 0이었다. Linux는 `whisper-subs`의 Vulkan 파일을 매니페스트에 등록했으며, WSL에서 실행과 음성 인식은 확인했으나 GPU 장치가 없어 GPU 가속은 확인하지 않았다. 이 파일은 glibc 2.38 이상과 AVX2가 필요하고, 조건을 충족하지 못하면 CPU로 폴백한다.
   - **작동 방식 변경 지점**: `whisper.cpp`를 새 버전으로 바꿀 때 Windows Vulkan 파일은 다시 빌드해 교체해야 한다. ROCm 전용 환경과 Linux NVIDIA 환경(CUDA)의 STT는 CPU로 실행한다.

5. **Linux(WebKitGTK) 영상 미리보기 재생 불가**
   - **현상**: WebKitGTK의 `<video>`가 커스텀 프로토콜(`media://`) 주소의 영상을 재생하지 못하고 `NotSupportedError`를 반환한다(WSL Ubuntu 26.04에서 확인). 같은 파일을 blob 주소로 바꾸면 재생되므로 코덱이 아닌 스트리밍 방식의 문제이다. 프로젝트 열기·저장, 자동 저장 복구, 실행 취소는 동작한다.
   - **작동 방식 변경 지점**: Linux에서 로컬 루프백 HTTP 서버로 스트리밍하도록 바꾸면 재생할 수 있으나, 앱이 로컬 포트를 열게 되므로 접근 제한 방식(임의 토큰 등)과 적용 범위 결정이 필요하다.

### 2.2 의존성 교체가 필요한 경우

1. **`ort` (`2.0.0-rc.15`) 프리릴리즈 → 정식 릴리즈 및 `ONNX Runtime 1.32.0` 동반 전환**
   - **이유**: 현재 `ort` 크레이트가 `2.0.0-rc.15` 프리릴리즈(`api-31`)에 고정되어 있어 `ONNX Runtime 1.32.0` 단독 업그레이드 시 동적 로드 C API 불일치 위험이 있다. 정식 `ort 2.0` 릴리즈 전환 및 `api-32` 대응 여부를 검토해야 한다.

2. **`lzma-rs` (`0.3.0`) 대체 검토 및 `zip` (`2` → `9`) 메이저 교체**
   - **이유**: `src-tauri/src/media/downloader.rs`의 Linux FFmpeg `.tar.xz` 압축 해제에 사용 중인 `lzma-rs 0.3.0`은 유지보수가 정체되어 있으며 대용량 아카이브 해제 성능이 낮다(`xz2` 또는 `lzma-rust2`로 교체 검토). `zip` 2 → 9 전환은 압축 해제 코드 및 Cargo 피처 구성 변경을 수반한다.

3. **프론트엔드 빌드·테스트 스택 메이저 업그레이드 (`vite 8`, `typescript 7`, `vitest 5`, `immer 11`)**
   - **이유**: `vite 8`(Rolldown 전환)과 `typescript 7`은 내부 컴파일러·번들러 교체 수준의 메이저 변경이며 `@tailwindcss/vite`, `@vitejs/plugin-react 6`, `vitest 5`, `jsdom 31`, `@testing-library/jest-dom 8`과의 동시 호환성 검증 및 설정 마이그레이션이 필요하다.

4. **핵심 Rust 시스템 크레이트 메이저 업그레이드 (`windows 0.101`, `rusqlite 0.44`, `reqwest 0.13`, `sysinfo 0.40`, `toml 1.2`)**
   - **이유**: DXGI 어댑터 열거, SQLite 마이그레이션, 온디맨드 스트리밍 다운로드, 프로세스 트리 종료 확인 로직 전반에 브레이킹 API 변경이 포함되므로 일괄 교체 시 Windows·Linux 양쪽 빌드 및 E2E 재검증이 필요하다.
