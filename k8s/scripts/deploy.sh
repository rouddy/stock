#!/usr/bin/env bash
set -euo pipefail

k8s_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

if grep -q 'newTag: "unpublished"' "$k8s_dir/app/kustomization.yaml"; then
  echo 'k8s/docker/build_and_push.sh로 이미지를 먼저 게시하세요.' >&2
  exit 1
fi

secret_status="$(kubectl -n stock get secret stock-secret --ignore-not-found \
  -o go-template='{{if and (index .data "ROCKET_DATABASE_PATH") (index .data "ROCKET_GOOGLE_CLIENT_ID") (index .data "ROCKET_GOOGLE_CLIENT_SECRET")}}ready{{end}}')"
if [[ "$secret_status" != ready ]]; then
  echo 'k8s/scripts/configure-secret.sh로 stock-secret을 먼저 설정하세요.' >&2
  exit 1
fi

broker_auth="$(kubectl -n stock get secret stock-broker-worker-auth --ignore-not-found -o name)"
if [[ -z "$broker_auth" ]]; then
  openssl rand -hex 32 | kubectl -n stock create secret generic stock-broker-worker-auth --from-file=token=/dev/stdin
fi

kubectl apply -f "$k8s_dir/setup/storage.yaml"
kubectl apply -f "$k8s_dir/setup/web-storage.yaml"
kubectl apply -k "$k8s_dir/app"
kubectl -n stock rollout status deployment/stock --timeout=5m
kubectl -n stock rollout status deployment/stock-broker-worker --timeout=8m
kubectl -n stock wait --for=create certificate/stock-tls --timeout=90s
kubectl -n stock wait --for=condition=Ready certificate/stock-tls --timeout=5m
