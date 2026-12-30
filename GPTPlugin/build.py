"""저장소의 라이선스와 플러그인 실행에 필요한 파일만 ZIP으로 묶는다."""
import json
import re
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo


ROOT = Path(__file__).resolve().parent
MANIFEST = ".codex-plugin/plugin.json"
FILES = (
    MANIFEST,
    ".mcp.json",
    "assets/logo.svg",
    "skills/stock-onboarding/SKILL.md",
    "skills/stock-onboarding/agents/openai.yaml",
)


def build():
    files = {name: (ROOT / name).read_bytes() for name in FILES}
    files["LICENSE.md"] = (ROOT.parent / "LICENSE.md").read_bytes()
    plugin = json.loads(files[MANIFEST])
    name, version = plugin["name"], plugin["version"]
    if not re.fullmatch(r"[a-z0-9-]+", name) or not re.fullmatch(r"\d+\.\d+\.\d+", version):
        raise ValueError("플러그인 이름과 버전을 확인하세요")
    for path in (
        plugin["mcpServers"],
        plugin["extensions"]["com.openai"]["onboardingSkill"],
        plugin["interface"]["composerIcon"],
        plugin["interface"]["logo"],
    ):
        if Path(path).as_posix() not in files:
            raise ValueError(f"배포 파일 목록에서 {path}을 찾을 수 없습니다")
    server = json.loads(files[".mcp.json"])["mcpServers"][name]
    auth = server["extensions"]["com.openai"]["auth"]
    if auth["type"] != "oauth" or auth["client"] != {"mode": "dcr"}:
        raise ValueError("원격 MCP 연결에는 OAuth 동적 클라이언트 등록을 사용하세요")

    archive = ROOT / "dist" / f"{name}-{version}.zip"
    archive.parent.mkdir(exist_ok=True)
    with ZipFile(archive, "w") as package:
        for path, data in files.items():
            # ZipInfo 기본 시각을 사용해 수정 시간에 관계없이 같은 결과를 만든다.
            info = ZipInfo(path)
            info.create_system = 3
            info.external_attr = 0o100644 << 16
            package.writestr(info, data, compress_type=ZIP_DEFLATED)
    return archive


if __name__ == "__main__":
    print(build())
