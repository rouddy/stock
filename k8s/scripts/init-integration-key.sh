#!/usr/bin/env bash
# 새 설치와 기존 대칭키에서 최초 이관할 때 한 번만 실행한다.
set -euo pipefail
umask 077
private="$(kubectl -n stock get secret stock-integration-private --ignore-not-found -o name)"
public="$(kubectl -n stock get configmap stock-integration-public --ignore-not-found -o name)"
if [[ -n "$private" || -n "$public" ]]; then
  echo '연동 키가 이미 존재합니다. 누락된 리소스는 기존 키로 복원하세요.' >&2
  exit 1
fi
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:3072 -out "$work/private.pem"
openssl pkey -in "$work/private.pem" -pubout -outform DER -out "$work/public.der"
create_immutable() {
  kubectl -n stock create "$@" --dry-run=client -o json |
    python3 -c 'import json,sys; obj=json.load(sys.stdin); obj["immutable"]=True; json.dump(obj,sys.stdout)' |
    kubectl -n stock create -f -
}
create_immutable secret generic stock-integration-private --from-file="$work/private.pem"
create_immutable configmap stock-integration-public --from-file="$work/public.der"
echo '배포 전에 개인키를 클러스터 외부에 암호화해 백업하세요.'
