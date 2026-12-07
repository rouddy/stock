#!/usr/bin/env bash
set -euo pipefail

k8s_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
archive=${1:-}
if [[ $# != 1 || ! -f "$archive" || ! -r "$archive" || ! ${archive##*/} =~ ^stock-web_([0-9A-Za-z][0-9A-Za-z.+_-]*)\.zip$ ]]; then
  echo '사용법: deploy-web.sh <stock-web_VERSION.zip>' >&2
  exit 1
fi
version=${BASH_REMATCH[1]}

kubectl apply -f "$k8s_dir/setup/namespace.yaml"
kubectl apply -f "$k8s_dir/setup/web-storage.yaml"
pod=$(kubectl create -f "$k8s_dir/tools/web-release.yaml" -o name)
trap 'kubectl -n stock delete "$pod" --ignore-not-found --wait=false' EXIT
kubectl -n stock wait --for=condition=Ready "$pod" --timeout=3m
kubectl -n stock exec -i "$pod" -- python3 -c "$(cat "$k8s_dir/scripts/install-web.py")" /web "$version" < "$archive"
