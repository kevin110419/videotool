// 앱을 한 번만 빌드하고 user(현재 사용자용)와 admin(관리자 권한, 모든 사용자용) 설치 파일을 만든다.
import { execSync } from "node:child_process";
import { readFileSync, renameSync } from "node:fs";

const version = readFileSync("src-tauri/Cargo.toml", "utf8").match(/^version = "(.+)"$/m)[1];
const installer = `src-tauri/target/release/bundle/nsis/videotool_${version}_x64`;

for (const [edition, command] of [
  ["user", "build"],
  ["admin", "bundle --config src-tauri/tauri.admin.conf.json"],
]) {
  execSync(`pnpm tauri ${command}`, { stdio: "inherit" });
  // Tauri는 두 설치 파일을 같은 이름으로 만들므로 다음 빌드가 덮어쓰기 전에 이름을 바꾼다.
  renameSync(`${installer}-setup.exe`, `${installer}-${edition}-setup.exe`);
}
