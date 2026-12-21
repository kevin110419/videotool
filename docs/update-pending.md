# 업데이트 보류 및 검토 대기 항목 (Update Pending)

기준 시점: `v0.8.0` (Phase 8 완료, Windows `NSIS`/`MSI` 및 Linux `.deb`/`AppImage` 패키징 검증 기준)

본 문서는 즉시 반영하지 않고 추후 업데이트 또는 사용자 검토 후 반영해야 하는 신버전 의존성·바이너리·매니페스트 항목과, 기능 동작 변경 또는 의존성 교체가 수반되는 버그·빌드 이슈를 기록한다.

---

## 1. 의존성·바이너리·매니페스트 신버전 업데이트 대기 항목

### 1.1 내장 매니페스트 및 외부 실행 바이너리

| 대상 | 현재 버전 / 구성 | 확인된 최신 버전 / 상태 | 관련 파일 | 비고 |
|---|---|---|---|---|
| `llama.cpp` | `b13563` (Win `cuda-12.4`, Linux `cuda-12.8`, Vulkan, ROCm, CPU) | `b13565` (`cuda-13.5-x64` 및 `cudart` 동반 아카이브 포함) | `src-tauri/src/runtime/manifest.rs` | 최신 릴리즈 갱신 시 모든 OS/백엔드 URL, 크기, SHA-256 일괄 갱신 필요 |
| `whisper.cpp` | `b5907` (Win `cuda-12.4.0`, Win `cpu`, Linux `cpu`) | 공식 바이너리 첨부 최신 태그 `b5907` (`v1.9.6`은 바이너리 미첨부) | `src-tauri/src/runtime/manifest.rs` | 후속 공식 바이너리 릴리즈(CUDA 12.8+/13.5, Linux CUDA/Vulkan 포함 여부) 출시 시 갱신 |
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

1. **CUDA 12.4 바이너리의 RTX 50 시리즈(Blackwell `sm_120`) 최초 실행 지연 및 CUDA 12.8/13.5 전환 정책**
   - **현상**: 현재 Windows 매니페스트의 `whisper.cpp`(`cuda-12.4.0-x64`)와 `llama.cpp`(`cuda-12.4-x64`)는 `ARCHS=500..900`으로 빌드되어 있어 NVIDIA RTX 5060(`compute capability 12.0`)에서 최초 1회 추론 시 약 50초의 PTX JIT 컴파일 지연이 발생한다(드라이버 캐시 생성 이후 재실행은 1.66초).
   - **작동 방식 변경 지점**: `cuda-13.5-x64` 또는 `cuda-12.8+` 빌드로 단일 전환하면 RTX 50 시리즈의 최초 지연이 제거되지만, CUDA 12.4만 지원하는 구형 드라이버 환경에서는 초기화 실패 후 CPU 폴백으로 동작한다. 단일 CUDA 버전 상향(최소 드라이버 요구 상향) vs 드라이버 CUDA 버전 감지 기반 다중 매니페스트 선택 중 방향 결정이 필요하다.

2. **Windows ROCm 드라이버 프로빙(`amdhip64_7.dll` 미포함) 및 내장 iGPU/중복 DXGI 어댑터 보고**
   - **현상**: `src-tauri/src/runtime/hardware.rs`의 Windows 드라이버 프로빙은 `amdhip64.dll`과 `amdhip64_6.dll`만 검사하며, 최신 AMD 드라이버에 포함된 `amdhip64_7.dll`은 검사하지 않는다. 또한 AMD Radeon 780M iGPU 환경에서 `amdhip64_6.dll` 존재만으로 `rocm_available=true`가 설정되며, DXGI 열거 결과에 동일 iGPU 어댑터가 중복 표시되는 현상이 확인되었다.
   - **작동 방식 변경 지점**: DXGI 어댑터 중복 제거, ROCm 지원 외장 GPU 필터링, `amdhip64_7.dll` 탐지 추가 시 하드웨어 상태 UI 표시와 가용/권장 백엔드 판별 동작이 달라진다.

3. **Tauri 번들 식별자 `com.videotool.app`의 `.app` 접미사 경고**
   - **현상**: `src-tauri/tauri.conf.json`의 `identifier`가 `"com.videotool.app"`으로 설정되어 있어 Windows/Linux 릴리즈 빌드 시 macOS `.app` 번들 확장자 충돌 경고가 출력된다.
   - **작동 방식 변경 지점**: 식별자를 변경(예: `com.videotool.desktop`)하면 Windows MSI 업그레이드 식별자, Linux 설치 메타데이터, OS 앱 식별 기준이 변경되어 기존 설치본과 별도 앱으로 인식될 수 있으므로 최초 배포 전 변경 여부 결정이 필요하다.

4. **Linux `AppImage` 빌드 시 `NO_STRIP=true` 및 `APPIMAGE_EXTRACT_AND_RUN=1` 적용 필요**
   - **현상**: Ubuntu 26.04(최신 glibc/binutils) 및 WSL2 FUSE 미탑재 환경에서는 `linuxdeploy`의 기본 `strip` 및 FUSE 마운트 호환 이슈로 `NO_STRIP=true APPIMAGE_EXTRACT_AND_RUN=1` 설정이 필요하며, 이로 인해 `AppImage` 패키지 크기가 85.79 MiB로 증가한다(`.deb`는 6.65 MiB).
   - **작동 방식 변경 지점**: 공식 Linux 배포 빌드 기준 환경을 Ubuntu 22.04/24.04 LTS 컨테이너·CI로 고정할지, `NO_STRIP=true` 빌드를 유지할지에 따라 배포 바이너리의 glibc 최소 요구 버전과 패키지 크기가 달라진다.

5. **`whisper.cpp` 미등록 GPU 백엔드(Windows Vulkan/ROCm, Linux CUDA/Vulkan/ROCm)의 CPU 폴백 동작**
   - **현상**: `ggml-org/whisper.cpp` 공식 릴리즈(`b5907`)에 Linux GPU 및 Windows Vulkan/ROCm 프리빌트가 없어 현재 매니페스트는 Windows `cuda`/`cpu`, Linux `cpu`만 제공한다. AMD/Intel GPU(Windows Vulkan) 또는 Linux NVIDIA GPU 환경에서는 STT 실행 시 `AssetNotFound`를 거쳐 CPU 백엔드로 자동 폴백된다.
   - **작동 방식 변경 지점**: 자체 빌드 바이너리를 호스팅하여 매니페스트에 추가할지, 공식 업스트림 바이너리 제공 범위 내에서 CPU 폴백을 유지할지 배포 신뢰 경계 결정이 필요하다.

### 2.2 의존성 교체가 필요한 경우

1. **`ort` (`2.0.0-rc.15`) 프리릴리즈 → 정식 릴리즈 및 `ONNX Runtime 1.32.0` 동반 전환**
   - **이유**: 현재 `ort` 크레이트가 `2.0.0-rc.15` 프리릴리즈(`api-31`)에 고정되어 있어 `ONNX Runtime 1.32.0` 단독 업그레이드 시 동적 로드 C API 불일치 위험이 있다. 정식 `ort 2.0` 릴리즈 전환 및 `api-32` 대응 여부를 검토해야 한다.

2. **`lzma-rs` (`0.3.0`) 대체 검토 및 `zip` (`2` → `9`) 메이저 교체**
   - **이유**: `src-tauri/src/media/downloader.rs`의 Linux FFmpeg `.tar.xz` 압축 해제에 사용 중인 `lzma-rs 0.3.0`은 유지보수가 정체되어 있으며 대용량 아카이브 해제 성능이 낮다(`xz2` 또는 `lzma-rust2`로 교체 검토). `zip` 2 → 9 전환은 압축 해제 코드 및 Cargo 피처 구성 변경을 수반한다.

3. **프론트엔드 빌드·테스트 스택 메이저 업그레이드 (`vite 8`, `typescript 7`, `vitest 5`, `immer 11`)**
   - **이유**: `vite 8`(Rolldown 전환)과 `typescript 7`은 내부 컴파일러·번들러 교체 수준의 메이저 변경이며 `@tailwindcss/vite`, `@vitejs/plugin-react 6`, `vitest 5`, `jsdom 31`, `@testing-library/jest-dom 8`과의 동시 호환성 검증 및 설정 마이그레이션이 필요하다.

4. **핵심 Rust 시스템 크레이트 메이저 업그레이드 (`windows 0.101`, `rusqlite 0.44`, `reqwest 0.13`, `sysinfo 0.40`, `toml 1.2`)**
   - **이유**: DXGI 어댑터 열거, SQLite 마이그레이션, 온디맨드 스트리밍 다운로드, 프로세스 트리 종료 확인 로직 전반에 브레이킹 API 변경이 포함되므로 일괄 교체 시 Windows·Linux 양쪽 빌드 및 E2E 재검증이 필요하다.
