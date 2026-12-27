// 서명한 릴리즈 파일(.sig)로 앱이 새 버전을 확인할 때 읽는 latest.json을 만든다.
// 사용법: node scripts/create-latest-json.mjs <파일 폴더> <릴리즈 노트 파일>
import { existsSync, readFileSync, writeFileSync } from "node:fs";

const [dir, notesFile] = process.argv.slice(2);
const version = readFileSync("src-tauri/Cargo.toml", "utf8").match(/^version = "(.+)"$/m)[1];
const { pubkey } = JSON.parse(readFileSync("src-tauri/tauri.conf.json", "utf8")).plugins.updater;

// minisign 형식의 둘째 줄은 알고리즘 2바이트, 키 ID 8바이트 순으로 시작한다.
const keyId = (encoded) =>
  Buffer.from(Buffer.from(encoded, "base64").toString().split("\n")[1] ?? "", "base64")
    .subarray(2, 10)
    .toString("hex");

const platforms = {};
for (const [target, file] of [
  ["windows-x86_64-user", `videotool_${version}_x64-user-setup.exe`],
  ["windows-x86_64-admin", `videotool_${version}_x64-admin-setup.exe`],
  ["linux-x86_64-appimage", `videotool_${version}_amd64.AppImage`],
  ["linux-x86_64-deb", `videotool_${version}_amd64.deb`],
]) {
  if (!existsSync(`${dir}/${file}`)) {
    if (target.startsWith("windows")) throw new Error(`${file} 파일이 없습니다.`);
    continue;
  }
  const signature = readFileSync(`${dir}/${file}.sig`, "utf8").trim();
  // 다른 키로 서명한 파일을 배포하면 설치된 앱이 모두 업데이트를 거부한다.
  if (!keyId(pubkey) || keyId(signature) !== keyId(pubkey)) {
    throw new Error(`${file}의 서명 키가 tauri.conf.json의 pubkey와 다릅니다.`);
  }
  platforms[target] = {
    signature,
    url: `https://github.com/kevin110419/videotool/releases/download/v${version}/${file}`,
  };
}

const latest = {
  version,
  notes: readFileSync(notesFile, "utf8").trim(),
  pub_date: new Date().toISOString(),
  platforms,
};
writeFileSync(`${dir}/latest.json`, `${JSON.stringify(latest, null, 2)}\n`);
