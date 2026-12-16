# Kubernetes 배포

[https://stock.ster.pe.kr](https://stock.ster.pe.kr)에서 React 대시보드, Rocket API, MCP(`/mcp`)를 제공합니다. Traefik이 HTTP를 HTTPS로 리다이렉트하고, cert-manager가 기존 `letsencrypt-prod` ClusterIssuer로 `stock-tls` 인증서를 발급·갱신합니다.

| 경로 | 구성 |
|---|---|
| `docker/` | 서버 이미지와 웹 ZIP에 쓰는 별도 빌드 스테이지가 있는 Dockerfile, 빌드 컨텍스트 허용 목록, 이미지 게시 스크립트 |
| `app/` | Kustomize 구성, Deployment, Service, Ingress, Traefik Middleware |
| `setup/` | `stock` 네임스페이스, Longhorn 원장·웹·증권사 세션 PVC, Secret 환경 변수 예제 |
| `scripts/` | Secret 등록, 서버·웹 배포, SQLite 원장 백업 |
| `tools/` | 데이터 백업·복구 및 웹 ZIP 설치용 Pod |

## 첫 배포

1. `stock.ster.pe.kr`의 DNS 레코드를 공개 Traefik 주소로 지정합니다. 현재 클러스터에서는 `cashbook.ster.pe.kr`과 동일한 Ingress 주소를 사용합니다. 외부에서 80번 포트는 Let's Encrypt HTTP-01 검증에, 443번 포트는 HTTPS 접속에 연결되어야 합니다.
2. Google Cloud의 웹 애플리케이션 OAuth 클라이언트에 승인된 리디렉션 URI `https://stock.ster.pe.kr/api/auth/google/callback`을 추가합니다.
3. 저장소 루트에서 Secret 입력 파일을 만들고 OAuth 클라이언트 ID, 보안 비밀, 아래의 DB 연결 값을 채웁니다. 값을 따옴표 없이 입력합니다. 기존 원장을 가져오는 경우, 그 원장을 이어받을 계정의 이메일을 첫 로그인 전에 `ROCKET_LEGACY_OWNER_EMAIL`에 지정합니다.

   ```bash
   (umask 077; cp -n k8s/setup/secret.env.example k8s/setup/secret.env)
   ```

4. CircleCI의 성공한 `master` 워크플로에서 **build-web → Artifacts → web/stock-web_<버전>.zip**을 내려받습니다. ZIP 루트에는 `index.html`, `assets/`, `version`이 있습니다. 아래 예의 파일명을 내려받은 버전으로 바꿉니다.
5. 연결된 클러스터를 확인하고 Secret을 등록한 뒤, 웹 ZIP을 먼저 배포하고 서버를 시작합니다. 노드에서 Longhorn의 ReadWriteMany(NFSv4) 볼륨을 마운트할 수 있어야 합니다.

   ```bash
   kubectl config current-context
   k8s/scripts/configure-secret.sh
   k8s/scripts/deploy-web.sh "$HOME/Downloads/stock-web_0.1.0.zip"
   k8s/scripts/deploy.sh
   ```

서버 이미지는 `app/kustomization.yaml`의 `newName`과 `newTag`로 선택합니다. 직접 이미지를 게시하려면 서버 배포 전에 다음 명령을 실행합니다.

```bash
docker login -u rouddy
k8s/docker/build_and_push.sh
```

`build_and_push.sh`의 기본 이미지는 `rouddy/stock`, 플랫폼은 현재 노드에 맞춘 `linux/amd64`입니다. `IMAGE`, `PLATFORMS`, `TAG` 환경 변수로 바꿀 수 있습니다. 기본 태그는 Git 커밋과 UTC 빌드 시각으로 생성합니다. 푸시가 끝나면 `app/kustomization.yaml`의 이미지 경로와 태그가 갱신됩니다. 비공개 레지스트리를 사용하면 `stock` 네임스페이스에 레지스트리 Secret을 만들고 Deployment의 `spec.template.spec.imagePullSecrets`에 추가합니다.

`deploy.sh`는 PVC와 앱을 적용한 뒤 Deployment와 TLS 인증서가 준비될 때까지 기다립니다. 서버만 업데이트할 때는 이미지 태그를 바꾸고 `deploy.sh`를 다시 실행합니다. 서버가 시작할 때 init container는 웹 PVC에 `current/index.html`이 준비될 때까지 기다립니다. Secret 값만 바뀌면 `configure-secret.sh`를 다시 실행하고 `kubectl -n stock rollout restart deployment/stock`으로 반영합니다.

```bash
curl -fsS https://stock.ster.pe.kr/api/health
curl -sSI http://stock.ster.pe.kr/
kubectl -n stock get pods,pvc,ingress,certificate
kubectl -n stock logs deployment/stock
```

OAuth를 포함한 서버 이미지를 배포한 뒤 ChatGPT에서 `https://stock.ster.pe.kr/mcp`를 **OAuth**로 연결합니다. stock의 Google 계정으로 로그인한 뒤 연결을 승인합니다. 클라이언트 등록 방식이 표시되면 **동적 클라이언트 등록(DCR)**을 선택합니다. [MCP 연결 안내](../docs/mcp.md#chatgpt-커스텀-mcp-앱)

배포 설정의 `ROCKET_MCP_OAUTH_ALLOW_DYNAMIC_REDIRECTS=true`는 Gemini나 CLI처럼 DCR을 사용하는 에이전트가 HTTPS 또는 루프백 HTTP 콜백을 직접 등록하도록 허용합니다. 연결 승인 화면에서 Google 계정과 콜백 주소를 확인합니다. [MCP 인증 설정](../docs/mcp.md#32-인증과-origin-검사)

```bash
curl -fsS https://stock.ster.pe.kr/.well-known/oauth-protected-resource/mcp
curl -fsS https://stock.ster.pe.kr/.well-known/oauth-authorization-server
curl -sSI https://stock.ster.pe.kr/mcp
```

마지막 요청의 `401` 응답에 `WWW-Authenticate` 헤더와 OAuth 리소스 메타데이터 주소가 표시됩니다. 수동 토큰을 사용하는 클라이언트는 **설정 → MCP 토큰**에서 계정별 토큰을 발급받습니다.

## 증권사 조회 워커

Stock 서버의 자동 조회와 수동 `Sync`는 `stock-broker-worker` 내부 서비스에 원장별 보유종목 조회를 한 건씩 요청합니다. 워커는 다이제스트로 고정한 [Oh-My-Stock-MCP GHCR 이미지](https://github.com/rootnix/Oh-My-Stock-MCP/pkgs/container/oh-my-stock-mcp)를 사용합니다. 외부 API 연동 결과의 검증과 원장 쓰기는 Stock 서버에서 수행합니다. KB증권은 Stock 서버가 직접 조회합니다.

워커 이미지는 `linux/amd64`이므로 클러스터에 amd64 노드가 필요합니다. `deploy.sh`는 첫 배포 때 OpenSSL로 공유 토큰을 생성하고, cert-manager가 내부 HTTPS 인증서를 발급합니다. 기존 설치를 업데이트하려면 워커 연동 코드가 포함된 서버 이미지를 먼저 게시하고 `k8s/app/kustomization.yaml`의 태그를 해당 이미지로 바꾼 뒤 `deploy.sh`를 실행합니다.

브라우저 세션과 API 토큰 캐시는 워커 전용 `stock-broker-sessions` PVC에 저장됩니다. 화면에서 증권사 로그인 정보를 등록한 원장은 다음 조회에서 그 정보를 사용합니다. 기존에 수동 브라우저 세션만 사용한 원장은 세션 파일을 워커 볼륨의 `/data/<원장 ID>/<증권사 ID>/manual/sessions/<증권사 ID>.storage.json`으로 옮길 수 있습니다. 예를 들어 기본 원장의 삼성증권 세션 경로는 `/data/0/samsungpop/manual/sessions/samsungpop.storage.json`입니다.

## DB 선택 및 기존 배포 업데이트

`setup/secret.env`의 `ROCKET_DATABASE_PATH`를 다음 중 하나로 지정합니다. 실제 접속 정보는 로컬 Secret 파일에만 입력합니다.

| 데이터베이스 | Secret 값 예시 | 저장 위치 |
|---|---|---|
| SQLite | `/data/portfolio.db` | 기존 `stock-data` PVC |
| MySQL 8.0.16 이상 | `mysql://stock_app:PASSWORD@mysql.example:3306/stock?ssl-mode=VERIFY_IDENTITY` | 외부 MySQL 서버 |

앱은 인증 정보와 모든 원장을 지정된 DB 하나에 저장합니다. MySQL은 DB(예: `stock`)를 먼저 만들어 앱 계정에 다음 권한을 부여합니다. DB 이름은 영문·숫자·밑줄·하이픈 1~64자입니다. URL의 사용자명과 비밀번호에 쓰이는 특수문자는 퍼센트 인코딩합니다. 사설 CA를 쓰면 인증서를 Pod에 마운트하고 URL의 `ssl-ca`로 경로를 지정합니다.

```sql
CREATE DATABASE IF NOT EXISTS stock CHARACTER SET utf8mb4;
GRANT CREATE, REFERENCES, SELECT, INSERT, UPDATE, DELETE ON stock.* TO 'stock_app'@'%';
```

기존 배포는 **같은 `ROCKET_DATABASE_PATH`로 업데이트**합니다. 업데이트 전에 서버와 CLI 쓰기를 중지하고 기존 DB 전체와 KB 키를 백업합니다. 새 서버의 첫 시작에서 기본 원장과 기존 개인 원장을 자동으로 합칩니다. SQLite는 `portfolio.db.members/`의 개인 원장 파일을 읽고, MySQL은 `stock_p_<원장 키>` DB를 읽습니다. MySQL 앱 계정에는 이관이 끝날 때까지 기존 개인 DB의 `SELECT` 권한이 필요합니다. 이관 중 오류가 나면 시작에 실패하며, 원본 DB를 복구한 뒤 다시 시작하면 이관을 재시도합니다.

업데이트 후 MySQL은 지정한 DB 하나를 백업합니다. KB 연결을 사용하면 `stock-data` PVC의 `/data/mysql-keys/`도 함께 백업합니다. 아래의 `backup-data.sh`는 SQLite 배포용입니다. SQLite에서 MySQL로 저장소 종류를 바꿀 때는 별도 데이터 이관이 필요합니다.

## 웹 ZIP 업데이트와 롤백

`stock-web`은 서버와 임시 배포 Pod가 공유하는 1Gi Longhorn PVC입니다. 서버는 이 PVC를 `/app/web`에 읽기 전용으로 마운트하고 `/app/web/current`에서 정적 파일을 제공합니다. 기존에 이미지 안의 웹을 서비스하던 배포도 **웹 ZIP 업로드 → 새 매니페스트 적용** 순서로 전환합니다.

새 웹 버전은 CircleCI에서 해당 ZIP을 내려받아 다음과 같이 배포합니다. 저장소 루트에서 실행하며, 실행 계정에는 `stock` 네임스페이스에 작업 Pod를 생성하고 `exec`한 뒤 삭제할 권한이 필요합니다.

```bash
k8s/scripts/deploy-web.sh "$HOME/Downloads/stock-web_0.2.0.zip"
kubectl -n stock exec deployment/stock -- readlink /app/web/current
curl -fsS https://stock.ster.pe.kr/ -o /dev/null
```

스크립트는 ZIP을 임시 디렉터리에 풀고 `index.html`을 확인한 뒤 `releases/<버전>/`에 저장합니다. 마지막에 `current` 링크를 원자적으로 교체하므로 서버 재시작 없이 새 웹이 반영됩니다. 이전 버전은 PVC에 보관합니다. 롤백하려면 이전에 배포한 ZIP 원본을 같은 명령에 전달합니다. 동일 버전의 다른 ZIP은 거부하므로 웹 내용이 바뀌면 `web/package.json`의 버전을 올립니다. 서버와 웹이 함께 사용하는 API가 바뀐 경우에는 호환되는 버전 조합을 선택합니다.

## CircleCI 빌드와 이미지 게시

CircleCI에 `rouddy/stock` GitHub 저장소를 연결하고 GitHub 푸시 트리거를 설정합니다. 프로젝트 환경 변수 `DOCKERHUB_TOKEN`에는 `rouddy` 계정의 쓰기 권한이 있는 Docker Hub 액세스 토큰을 등록합니다. 빌드는 `master` 브랜치에서만 실행합니다.

`build-web`은 [운영 웹 버전](https://stock.ster.pe.kr/version)을 조회해 `web/package.json`의 `version`과 같으면 빌드와 ZIP 생성을 건너뜁니다. 버전이 다르거나 조회에 실패하면 `npm run build`를 실행하고 결과를 `stock-web_{version}.zip`으로 묶어 **Artifacts**에 저장합니다. 빌드가 `dist/version`에 기록한 버전은 ZIP에 포함되며, 배포 후 `/version`에서 조회할 수 있습니다. 이전 ZIP에 `version` 파일이 없으면 해당 배포가 활성화된 동안 CI는 빌드를 실행합니다.

Docker Hub에는 `linux/amd64`와 `linux/arm64` 이미지를 `rouddy/stock:<version>` 태그 하나로 게시합니다. 태그는 `server/Cargo.toml`의 `[package].version`을 사용하며, 이미 게시된 서버 태그는 건너뜁니다. 서버 변경을 릴리스할 때는 Cargo 패키지 버전과 잠금 파일을 함께 갱신합니다. CI에서 게시한 이미지를 배포하려면 `app/kustomization.yaml`의 `newTag`에 이 버전을 넣고 `k8s/scripts/deploy.sh`를 실행합니다.

## 데이터 보관과 백업

`stock-data` PVC의 `/data`에 SQLite DB `portfolio.db`와 KB 연결 암호화 키를 저장합니다. 개인 원장의 KB 키는 `portfolio.db.members/` 아래에 있습니다. Deployment는 `replicas: 1`과 `Recreate`로 동작하므로 새 버전을 시작할 때 짧게 접속이 끊깁니다. PVC는 `app/`과 별도로 관리되어 앱을 삭제한 뒤에도 남습니다. 현재 클러스터의 `longhorn` StorageClass는 `Retain` 정책을 사용합니다.

전체 데이터를 한 시점으로 백업하려면 서버를 중지한 뒤 다음 명령을 실행합니다. 백업에는 금융 데이터와 KB 연결 키가 들어갑니다.

```bash
kubectl -n stock scale deployment/stock --replicas=0
kubectl -n stock wait --for=delete pod -l app.kubernetes.io/name=stock,app.kubernetes.io/component=server --timeout=3m
kubectl apply -f k8s/tools/pvc-shell.yaml
kubectl -n stock wait --for=condition=Ready pod/stock-data-shell --timeout=3m
k8s/scripts/backup-data.sh "$HOME/stock-$(date +%Y%m%d-%H%M%S).tar.gz"
kubectl delete -f k8s/tools/pvc-shell.yaml
kubectl -n stock scale deployment/stock --replicas=1
kubectl -n stock rollout status deployment/stock
```

새 환경에서 복구할 때는 `setup/namespace.yaml`, `setup/storage.yaml`, `tools/pvc-shell.yaml` 순으로 적용합니다. 작업 Pod가 준비되면 빈 PVC에 백업을 풉니다. 기존 로컬 원장을 옮기려면 로컬 서버와 CLI 쓰기 작업을 중지한 뒤 `server/data`에서 `portfolio.db*`를 같은 형식으로 묶습니다.

```bash
kubectl -n stock exec -i stock-data-shell -- sh -ec \
  'cd /data; test -z "$(find . -maxdepth 1 -name "portfolio.db*" -print)"; tar -xzf -' \
  < "$HOME/stock-backup.tar.gz"
kubectl delete -f k8s/tools/pvc-shell.yaml
```

복구가 끝나면 첫 배포 절차에 따라 Secret을 등록하고 앱을 시작합니다.
