# Kubernetes 배포

[https://stock.ster.pe.kr](https://stock.ster.pe.kr)에서 React 대시보드, Rocket API, MCP(`/mcp`)를 제공합니다. Traefik이 HTTP를 HTTPS로 리다이렉트하고, cert-manager가 기존 `letsencrypt-prod` ClusterIssuer로 `stock-tls` 인증서를 발급·갱신합니다.

| 경로 | 구성 |
|---|---|
| `docker/` | React와 Rust를 함께 빌드하는 Dockerfile, 빌드 컨텍스트 허용 목록, 이미지 게시 스크립트 |
| `app/` | Kustomize 구성, Deployment, Service, Ingress, Traefik Middleware |
| `setup/` | `stock` 네임스페이스, Longhorn `stock-data` PVC, Secret 환경 변수 예제 |
| `scripts/` | Secret 등록, 앱 배포, SQLite 원장 백업 |
| `tools/` | 백업과 복구에 사용하는 PVC 작업용 Pod |

## 첫 배포

1. `stock.ster.pe.kr`의 DNS 레코드를 공개 Traefik 주소로 지정합니다. 현재 클러스터에서는 `cashbook.ster.pe.kr`과 동일한 Ingress 주소를 사용합니다. 외부에서 80번 포트는 Let's Encrypt HTTP-01 검증에, 443번 포트는 HTTPS 접속에 연결되어야 합니다.
2. Google Cloud의 웹 애플리케이션 OAuth 클라이언트에 승인된 리디렉션 URI `https://stock.ster.pe.kr/api/auth/google/callback`을 추가합니다.
3. 저장소 루트에서 Secret 입력 파일을 만들고 OAuth 클라이언트 ID와 보안 비밀을 채웁니다. 값을 따옴표 없이 입력합니다. 기존 원장을 가져오는 경우, 그 원장을 이어받을 계정의 이메일을 첫 로그인 전에 `ROCKET_LEGACY_OWNER_EMAIL`에 지정합니다.

   ```bash
   (umask 077; cp -n k8s/setup/secret.env.example k8s/setup/secret.env)
   ```

4. 연결된 클러스터를 확인하고 Secret을 등록한 뒤, 이미지를 게시하고 배포합니다.

   ```bash
   kubectl config current-context
   k8s/scripts/configure-secret.sh
   docker login -u rouddy
   k8s/docker/build_and_push.sh
   k8s/scripts/deploy.sh
   ```

`build_and_push.sh`의 기본 이미지는 `rouddy/stock`, 플랫폼은 현재 노드에 맞춘 `linux/amd64`입니다. `IMAGE`, `PLATFORMS`, `TAG` 환경 변수로 바꿀 수 있습니다. 기본 태그는 Git 커밋과 UTC 빌드 시각으로 생성합니다. 푸시가 끝나면 `app/kustomization.yaml`의 이미지 경로와 태그가 갱신됩니다. 비공개 레지스트리를 사용하면 `stock` 네임스페이스에 레지스트리 Secret을 만들고 Deployment의 `spec.template.spec.imagePullSecrets`에 추가합니다.

`deploy.sh`는 PVC와 앱을 적용한 뒤 Deployment와 TLS 인증서가 준비될 때까지 기다립니다. 이후 업데이트는 이미지 게시와 배포 명령을 다시 실행합니다. Secret 값만 바뀌면 `configure-secret.sh`를 다시 실행하고 `kubectl -n stock rollout restart deployment/stock`으로 반영합니다.

```bash
curl -fsS https://stock.ster.pe.kr/api/health
curl -sSI http://stock.ster.pe.kr/
kubectl -n stock get pods,pvc,ingress,certificate
kubectl -n stock logs deployment/stock
```

배포 후 Google로 로그인하고 **설정 → MCP 토큰**에서 계정별 HTTP MCP 토큰을 발급합니다. 토큰 해시는 원장과 함께 PVC에 저장됩니다. 기존 공용 MCP 토큰을 사용하던 클라이언트에는 새 계정 토큰을 등록합니다.

## CircleCI 빌드와 이미지 게시

CircleCI에 `rouddy/stock` GitHub 저장소를 연결하고 GitHub 푸시 트리거를 설정합니다. 프로젝트 환경 변수 `DOCKERHUB_TOKEN`에는 `rouddy` 계정의 쓰기 권한이 있는 Docker Hub 액세스 토큰을 등록합니다. 빌드는 `master` 브랜치에서만 실행합니다. `web/package.json`의 `version`을 읽어 이미지에 포함하는 React 파일을 `stock-web_{version}.zip`으로 묶고 빌드 잡의 **Artifacts**에 저장합니다.

Docker Hub에는 `linux/amd64`와 `linux/arm64` 이미지를 `rouddy/stock:<version>` 태그 하나로 게시합니다. 태그는 `server/Cargo.toml`의 `[package].version`을 사용하며, 같은 버전을 다시 게시하면 해당 태그가 갱신됩니다. CI에서 게시한 이미지를 배포하려면 `app/kustomization.yaml`의 `newTag`에 이 버전을 넣고 `k8s/scripts/deploy.sh`를 실행합니다.

## 데이터 보관과 백업

`stock-data` PVC의 `/data`에 기본 SQLite 원장, 개인 원장이 있는 `portfolio.db.members/`, KB 연결 암호화 키를 함께 저장합니다. Deployment는 `replicas: 1`과 `Recreate`로 동작하므로 새 버전을 시작할 때 짧게 접속이 끊깁니다. PVC는 `app/`과 별도로 관리되어 앱을 삭제한 뒤에도 남습니다. 현재 클러스터의 `longhorn` StorageClass는 `Retain` 정책을 사용합니다.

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
