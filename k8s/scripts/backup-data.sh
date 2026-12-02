#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 1 ]]; then
  echo '백업 파일 경로를 지정하세요. k8s/scripts/backup-data.sh <백업경로.tar.gz>' >&2
  exit 1
fi

output="$1"
if [[ -e "$output" || -L "$output" ]]; then
  echo "$output 경로가 이미 있습니다." >&2
  exit 1
fi

replicas="$(kubectl -n stock get deployment stock --ignore-not-found -o jsonpath='{.spec.replicas}')"
pods="$(kubectl -n stock get pods -l app.kubernetes.io/name=stock,app.kubernetes.io/component=server -o name)"
if [[ ( -n "$replicas" && "$replicas" != 0 ) || -n "$pods" ]]; then
  echo '백업 전에 stock Deployment를 0으로 줄이고 서버 Pod가 종료되기를 기다리세요.' >&2
  exit 1
fi

umask 077
temporary="$(mktemp "$output.XXXXXX")"
trap 'rm -f -- "$temporary"' EXIT
# WAL과 계정별 원장, KB 키를 함께 보관한다.
kubectl -n stock exec stock-data-shell -- sh -ec \
  'cd /data; test -f portfolio.db; tar -czf - portfolio.db*' > "$temporary"
tar -tzf "$temporary" >/dev/null
ln -- "$temporary" "$output"
echo "$output 파일로 백업했습니다."
