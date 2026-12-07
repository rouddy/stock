#!/usr/bin/env bash
set -euo pipefail

k8s_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
env_file="${1:-$k8s_dir/setup/secret.env}"

for key in ROCKET_DATABASE_PATH ROCKET_GOOGLE_CLIENT_ID ROCKET_GOOGLE_CLIENT_SECRET; do
  if ! grep -qE "^$key=[[:space:]]*[^[:space:]]" "$env_file"; then
    echo "$env_file 파일에 $key 값을 설정하세요." >&2
    exit 1
  fi
done

kubectl apply -f "$k8s_dir/setup/namespace.yaml"
kubectl -n stock create secret generic stock-secret --from-env-file="$env_file" \
  --dry-run=client -o yaml | kubectl apply --server-side --field-manager=stock-secret-config -f -
