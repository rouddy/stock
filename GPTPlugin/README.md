# Stock 가족 포트폴리오 플러그인

ChatGPT에서 **Stock 가족 포트폴리오**를 설치하고 Stock 계정의 OAuth 연결을 승인합니다. 설치 후 시작 안내를 실행하거나 플러그인을 선택하고 **“처음인데 뭐부터 하면 좋을까?”**라고 요청하세요. 연결만으로 질문이 자동 전송되지는 않습니다.

| 대화 예시 | 기대하는 동작 |
|---|---|
| 처음부터 하나씩 도와줘 | 저장한 설정을 확인하고 첫 미완료 단계에서 한 가지씩 묻습니다. 기존 메모를 보존한 투자 원칙 초안을 승인받고 저장합니다. |
| 지난번에 정한 섹터부터 이어서 해 줘 | 투자 철학과 기존 섹터를 확인하고 포함·제외 기준을 함께 정합니다. |
| 섹터별 ETF 후보만 한 번에 보여 줘 | 이유와 한계를 한 표에서 비교하고 저장하지 않습니다. |
| 방금 제안한 것 중 반도체와 전력망만 적용해 줘 | 승인한 섹터만 모아 한 번에 저장합니다. 벤치마크는 **설정 → 자산배분 → 벤치마크 ETF**에서 수정할 수 있습니다. |
| 설정은 그대로 두고 투자 방향 보고서만 작성해 줘 | 보유 현황과 목표의 차이, 위험과 다음 검토 순서를 대화에 정리합니다. 부족한 자료는 따로 표시합니다. |

본인 원장에 저장한 내용부터 이어집니다. 승인 전 초안과 보고서는 대화에만 남습니다. 이 스킬은 목표 비중과 잔고를 변경하지 않으며 매매 기능은 없습니다.

## 패키지 만들기

저장소 루트에서 Python 3 표준 라이브러리로 빌드합니다.

```sh
python3 GPTPlugin/build.py
python3 -m zipfile -t GPTPlugin/dist/stock-0.1.0.zip
```

생성된 ZIP의 루트에는 [매니페스트](.codex-plugin/plugin.json), [MCP 연결 설정](.mcp.json), [시작 스킬](skills/stock-onboarding/SKILL.md)과 표시 정보, 아이콘, 라이선스가 포함됩니다. 파일 이름은 매니페스트의 버전을 따릅니다. 빌드에는 계정이나 네트워크 연결이 필요하지 않습니다.

CircleCI에서는 `master` 빌드의 **build-gpt-plugin → Artifacts → gpt-plugin/stock-<버전>.zip**에서 같은 패키지를 내려받을 수 있습니다.

## 연결 및 배포 확인

1. [MCP 서버](../docs/mcp.md#투자-전략-처음-설정하기)를 먼저 배포하고 도구 목록에서 `get_onboarding_status`를 확인합니다. 이미 연결한 클라이언트의 도구 목록은 새로고침합니다.
2. 기본 연결 주소는 `https://stock.ster.pe.kr/mcp`입니다. OAuth 동적 클라이언트 등록(DCR)과 `portfolio` 범위를 사용합니다. 별도 서버에서 테스트할 때는 [MCP 연결 설정](.mcp.json)의 서버·인증 주소와 [스킬 의존성](skills/stock-onboarding/agents/openai.yaml)의 URL을 함께 변경하세요. 토큰, 비밀번호, 클라이언트 시크릿은 패키지에 넣지 않습니다.
3. [OpenAI 플러그인 업로드 안내](https://developers.openai.com/plugins/deploy/submission)에 따라 ZIP을 개발자 대시보드에 올리고 테스트 계정으로 위 대화를 점검합니다. 지원 링크는 문의처가 표시된 서비스 약관 페이지를 사용합니다. 빌드 자체는 업로드나 공개를 수행하지 않습니다.

[OpenAI의 Codex 패키지 형식](https://developers.openai.com/plugins/build/plugins)을 사용합니다. `extensions.com.openai.onboardingSkill`이 설치 후 실행할 스킬을 가리킵니다. 일반 MCP 클라이언트에서는 [서버 연결](../docs/mcp.md#2-연결하기) 후 자연어로 시작하거나 [`start_onboarding` 프롬프트](../docs/mcp.md#start_onboarding)를 선택할 수 있습니다.
